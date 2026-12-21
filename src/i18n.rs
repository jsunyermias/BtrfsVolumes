// SPDX-License-Identifier: GPL-3.0-or-later
//! Application translations. English source messages are the only built-in catalog.
//! Other catalogs are data, never Rust code, CSS, shell commands or command arguments.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;
static I18N: OnceLock<Translator> = OnceLock::new();

#[derive(Default)]
struct Translator {
    config: PathBuf,
    /// Where catalogs are looked up: the user's own first, then the installed ones.
    dirs: Vec<PathBuf>,
    domain: String,
    catalogs: Vec<gettext::Catalog>,
    /// Ids of the loaded catalogs, most preferred first.
    ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Language {
    pub id: String,
    pub name: String,
}

fn locale_id(value: &str) -> Option<String> {
    let value = value.trim();
    let (base, modifier) = value.split_once('@').map_or((value, None), |(base, modifier)| (base, Some(modifier)));
    let base = base.split('.').next()?.replace('_', "-");
    let value = match modifier {
        Some(m) if !m.is_empty() => format!("{base}-{m}"),
        _ => base,
    };
    if value.is_empty() || value.len() > 63 ||
        !value.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())) {
        return None;
    }
    let id = value.to_ascii_lowercase();
    Some(if id == "c" || id == "posix" { "en".into() } else { id })
}

/// Languages without a catalog of their own that are written with another
/// language's catalog: Levantine Arabic with Arabic, Wu and Jin with Chinese,
/// and Southern Min with Cantonese (traditional characters).
const WRITTEN_AS: &[(&str, &str)] = &[("apc", "ar"), ("cjy", "zh"), ("nan", "yue"), ("wuu", "zh")];

fn parents(id: &str) -> Vec<String> {
    let mut parts = id.split('-').collect::<Vec<_>>();
    let base = parts.first().and_then(|lang| WRITTEN_AS.iter().find(|(l, _)| l == lang)).map(|(_, b)| *b);
    let mut out = Vec::new();
    while !parts.is_empty() {
        out.push(parts.join("-"));
        parts.pop();
    }
    out.extend(base.map(String::from));
    out
}

fn preference(config: &Path) -> String {
    read_limited(&config.join("language"), 256)
        .ok()
        .and_then(|s| {
            let value = s.trim();
            if value.eq_ignore_ascii_case("auto") { Some("auto".into()) }
            else { locale_id(value) }
        })
        .unwrap_or_else(|| "auto".into())
}

fn read_limited(path: &Path, max: u64) -> io::Result<String> {
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Language file is too large"));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// gettext's conventional layout: <dir>/<locale>/LC_MESSAGES/<domain>.mo.
// A language found in an earlier directory wins.
fn catalog_paths(dirs: &[PathBuf], domain: &str) -> BTreeMap<String, PathBuf> {
    let mut paths = BTreeMap::new();
    for dir in dirs {
        catalog_paths_in(dir, domain, &mut paths);
    }
    paths
}

fn catalog_paths_in(dir: &Path, domain: &str, paths: &mut BTreeMap<String, PathBuf>) {
    let Ok(items) = fs::read_dir(dir) else { return };
    let mut dirs: Vec<_> = items.flatten().collect();
    dirs.sort_by_key(|entry| entry.file_name());
    for entry in dirs {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) { continue; }
        let name = entry.file_name();
        let Some(stem) = name.to_str() else { continue };
        let Some(id) = locale_id(stem) else { continue };
        // English is always source text, never an overridable catalog.
        if id == "auto" || id == "en" || id.starts_with("en-") { continue; }
        let path = entry.path().join("LC_MESSAGES").join(format!("{domain}.mo"));
        if path.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_CATALOG_BYTES) {
            paths.entry(id).or_insert(path);
        }
    }
}

fn read_catalog(path: &Path) -> Result<gettext::Catalog, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Not a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_CATALOG_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_CATALOG_BYTES {
        return Err("Language catalog is too large".into());
    }
    // Parse the standardized binary format using a dedicated gettext library.
    gettext::Catalog::parse(bytes.as_slice()).map_err(|e| e.to_string())
}

fn system_languages() -> Vec<String> {
    // GLib has the same locale preference resolution as the GTK application.
    // Includes LC_ALL, LC_MESSAGES, LANG and LANGUAGE with regional variants.
    gtk::glib::language_names().iter().filter_map(|s| locale_id(s.as_str())).collect()
}

fn candidates(pref: &str, system: &[String]) -> Vec<String> {
    let requested = if pref == "auto" { system.to_vec() } else { vec![pref.to_owned()] };
    let mut result = Vec::new();
    for id in requested {
        for parent in parents(&id) {
            if parent == "en" || parent.starts_with("en-") {
                return result;
            }
            if !result.contains(&parent) { result.push(parent); }
        }
    }
    result
}

fn load(config: PathBuf, dirs: Vec<PathBuf>, domain: &str, system: &[String]) -> Translator {
    let paths = catalog_paths(&dirs, domain);
    let mut catalogs = Vec::new();
    let mut ids = Vec::new();
    for id in candidates(&preference(&config), system) {
        if let Some(path) = paths.get(&id) {
            match read_catalog(path) {
                Ok(catalog) => {
                    catalogs.push(catalog);
                    ids.push(id);
                }
                Err(e) => eprintln!("Cannot load language {id}: {e}"),
            }
        }
    }
    Translator { config, dirs, domain: domain.into(), catalogs, ids }
}

/// Catalogs of languages written right to left.
const RIGHT_TO_LEFT: &[&str] = &["ar", "fa", "pnb", "ur"];

fn right_to_left(ids: &[String]) -> bool {
    ids.first().is_some_and(|id| RIGHT_TO_LEFT.contains(&id.as_str()))
}

/// GTK takes the text direction from the process locale; the interface follows
/// the language actually shown (English if there is no catalog). Call once GTK
/// is initialized, before building windows.
pub fn apply_direction() {
    let rtl = I18N.get().is_some_and(|t| right_to_left(&t.ids));
    gtk::Widget::set_default_direction(if rtl { gtk::TextDirection::Rtl } else { gtk::TextDirection::Ltr });
}

/// Initialize before constructing any widgets. The selected language is immutable
/// for this process, so translations can safely be borrowed for its lifetime.
/// No process locale is changed: subprocess output keeps its existing locale.
pub fn init(app_name: &str) {
    let config = gtk::glib::user_config_dir().join(app_name);
    let _ = fs::create_dir_all(config.join("locales"));
    let dirs = vec![config.join("locales"), PathBuf::from(crate::LOCALEDIR)];
    let _ = I18N.set(load(config, dirs, app_name, &system_languages()));
}

fn translation<'a>(catalogs: &'a [gettext::Catalog], english: &'a str) -> &'a str {
    // The empty gettext msgid is the catalog metadata header, not UI copy.
    if english.is_empty() { return english; }
    catalogs.iter().map(|cat| cat.gettext(english))
        .find(|value| !value.is_empty() && !value.contains('\0') && *value != english)
        .unwrap_or(english)
}

/// Mark English strings in static tables for the translation extractor.
pub const fn mark(english: &'static str) -> &'static str { english }

/// Translate an English source message. Missing entries use English.
pub fn tr(english: &str) -> &str {
    I18N.get().map(|t| translation(&t.catalogs, english)).unwrap_or(english)
}

/// Disambiguate identical source strings in separate contexts.
/// Kept for translators' use (see TRANSLATIONS.md) even while no message needs it.
#[allow(dead_code)]
pub fn trc(context: &'static str, english: &'static str) -> &'static str {
    I18N.get().and_then(|t| t.catalogs.iter()
        .map(|cat| cat.pgettext(context, english))
        .find(|value| !value.is_empty() && !value.contains('\0') && *value != english))
        .unwrap_or(english)
}

/// Use the catalog's own Plural-Forms rule rather than English grammar.
pub fn trn(one: &'static str, many: &'static str, count: u64) -> &'static str {
    let fallback = if count == 1 { one } else { many };
    I18N.get().and_then(|t| t.catalogs.iter()
        .map(|cat| cat.ngettext(one, many, count))
        .find(|value| !value.is_empty() && !value.contains('\0') && *value != fallback))
        .unwrap_or(fallback)
}

/// Render named placeholders from a localized template. All names must appear
/// in both templates; unknown or omitted fields make us use the English text.
/// Interpolated values are not parsed again.
fn render(template: &str, args: &[(&str, String)]) -> Option<String> {
    let mut out = String::new();
    let mut seen = vec![false; args.len()];
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => { chars.next(); out.push('{'); }
            '}' if chars.peek() == Some(&'}') => { chars.next(); out.push('}'); }
            '{' => {
                let mut key = String::new();
                loop {
                    match chars.next()? {
                        '}' => break,
                        c if c.is_ascii_alphanumeric() || c == '_' => key.push(c),
                        _ => return None,
                    }
                }
                if key.is_empty() { return None; }
                let index = args.iter().position(|(name, _)| *name == key)?;
                seen[index] = true;
                out.push_str(&args[index].1);
            }
            '}' => return None,
            c => out.push(c),
        }
    }
    seen.iter().all(|&x| x).then_some(out)
}

pub fn format(english: &'static str, args: &[(&str, String)]) -> String {
    render(tr(english), args)
        .or_else(|| render(english, args))
        .unwrap_or_else(|| english.to_owned())
}

/// Use named parameters in every translated format expression. Rust itself
/// formats the arguments, including precision, so the catalog cannot change types.
#[macro_export]
macro_rules! trf {
    ($message:literal $(, $name:ident = $value:expr)* $(,)?) => {{
        $crate::i18n::format($message, &[$((stringify!($name), ::std::format!("{}", $value))),*])
    }};
}

/// Format a plural translation, validating every required placeholder.
pub fn format_plural(one: &'static str, many: &'static str, count: u64, args: &[(&str, String)]) -> String {
    let source = if count == 1 { one } else { many };
    render(trn(one, many, count), args)
        .or_else(|| render(source, args))
        .unwrap_or_else(|| source.to_owned())
}

#[macro_export]
macro_rules! trnf {
    ($one:literal, $many:literal, $count:expr $(, $name:ident = $value:expr)* $(,)?) => {{
        $crate::i18n::format_plural($one, $many, $count as u64,
            &[$((stringify!($name), ::std::format!("{}", $value))),*])
    }};
}

/// Build the language menu from catalogs actually available in the user's directory.
pub fn language_menu() -> gtk::gio::Menu {
    use gtk::gio;
    use gtk::glib::variant::ToVariant;
    let menu = gio::Menu::new();
    for lang in installed() {
        let item = gio::MenuItem::new(Some(&lang.name), None);
        item.set_action_and_target_value(Some("win.language"), Some(&lang.id.to_variant()));
        menu.append_item(&item);
    }
    menu
}

/// Calls `f` for `widget` and every widget inside it.
fn walk(widget: &gtk::Widget, f: &mut dyn FnMut(&gtk::Widget)) {
    use gtk::prelude::*;
    f(widget);
    let mut child = widget.first_child();
    while let Some(c) = child {
        walk(&c, f);
        child = c.next_sibling();
    }
}

/// Limits a submenu to `rows` visible items: they scroll below its title row,
/// which stays in place. Does nothing if the submenu is shorter.
pub fn limit_submenu(menu: &gtk::PopoverMenu, label: &str, rows: i32) {
    use gtk::prelude::*;
    // The submenu's title row (with the back arrow) carries its label
    let mut title = None;
    walk(menu.upcast_ref(), &mut |w| {
        if title.is_none() && w.css_name() == "modelbutton" && w.has_css_class("title") {
            let mut matches = false;
            walk(w, &mut |l| {
                matches |= l.downcast_ref::<gtk::Label>().is_some_and(|l| l.label() == label);
            });
            if matches {
                title = Some(w.clone());
            }
        }
    });
    let Some(title) = title else { return };
    // The items are in a box right after the title, inside the submenu's page
    let Some(page) = title.parent().and_then(|p| p.downcast::<gtk::Box>().ok()) else { return };
    let Some(list) = title.next_sibling().and_then(|w| w.downcast::<gtk::Box>().ok()) else { return };
    let mut count = 0;
    let mut next = list.first_child();
    while let Some(w) = next {
        count += 1;
        next = w.next_sibling();
    }
    if count <= rows {
        return;
    }
    page.remove(&list);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&list)
        .build();
    page.append(&scroller);
    // Row height is only known once styled: measure it when shown
    scroller.connect_map(move |s| {
        if let Some(row) = list.first_child() {
            let height = row.measure(gtk::Orientation::Vertical, -1).1;
            if height > 0 {
                s.set_max_content_height(height * rows);
            }
        }
    });
}

/// Install a stateful selection action. Applying on next launch avoids
/// destroying an open window or interrupting filesystem jobs.
pub fn install_action(window: &adw::ApplicationWindow, toasts: &adw::ToastOverlay) {
    use adw::prelude::*;
    use gtk::{gio, glib};
    let action = gio::SimpleAction::new_stateful(
        "language", Some(glib::VariantTy::STRING), &selected().to_variant());
    let toasts = toasts.clone();
    action.connect_activate(move |action, value| {
        let Some(id) = value.and_then(|v| v.get::<String>()) else { return };
        match select(&id) {
            Ok(()) => {
                action.set_state(&id.to_variant());
                toasts.add_toast(adw::Toast::new(tr("Language saved. Restart the application to apply it.")));
            }
            Err(error) => {
                toasts.add_toast(adw::Toast::new(&crate::trf!(
                    "Could not save language: {error}", error = error)));
            }
        }
    });
    window.add_action(&action);
}

/// Translate only the static shortcut titles. Runtime translations are XML-escaped.
pub fn shortcuts_xml(xml: &str, labels: &[&str]) -> String {
    let mut result = xml.to_owned();
    for label in labels {
        let english = format!("<property name=\"title\">{label}</property>");
        let localized = format!("<property name=\"title\">{}</property>",
            gtk::glib::markup_escape_text(tr(label)));
        result = result.replace(&english, &localized);
    }
    result
}

pub fn installed() -> Vec<Language> {
    let mut languages = vec![
        Language { id: "auto".into(), name: tr("System language").into() },
        Language { id: "en".into(), name: "English".into() },
    ];
    let Some(t) = I18N.get() else { return languages };
    for (id, path) in catalog_paths(&t.dirs, &t.domain) {
        if let Ok(catalog) = read_catalog(&path) {
            // The context lets translators supply their language's native name.
            let name = catalog.pgettext("language autonym", "English");
            languages.push(Language { name: if name == "English" || name.is_empty() {
                id.clone()
            } else { format!("{name} ({id})") }, id });
        }
    }
    languages
}

pub fn selected() -> String {
    I18N.get().map(|t| preference(&t.config)).unwrap_or_else(|| "auto".into())
}

/// Save the preference atomically. Do not restart the process or interrupt
/// filesystem maintenance: the new language is used on the next launch.
pub fn select(id: &str) -> io::Result<()> {
    let t = I18N.get().ok_or_else(|| io::Error::other("Translations not initialized"))?;
    if !installed().iter().any(|lang| lang.id == id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Unknown language"));
    }
    fs::create_dir_all(&t.config)?;
    let dest = t.config.join("language");
    for attempt in 0..100 {
        let temp = t.config.join(format!(".language-{}-{attempt}.tmp", std::process::id()));
        match fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(mut file) => {
                let result = (|| {
                    writeln!(file, "{id}")?;
                    file.sync_all()?;
                    drop(file);
                    fs::rename(&temp, &dest)
                })();
                if result.is_err() { let _ = fs::remove_file(&temp); }
                return result;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Cannot create preference file"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_follows_the_language_shown() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(right_to_left(&ids(&["ar"])) && right_to_left(&ids(&["ur", "hi"])));
        assert!(!right_to_left(&ids(&["es", "ar"])) && !right_to_left(&[]));
        // Levantine Arabic is shown with the Arabic catalog
        assert!(parents("apc").contains(&"ar".to_string()));
    }

    #[test]
    fn regional_fallback_and_invalid_paths() {
        assert_eq!(locale_id("ca_ES.UTF-8"), Some("ca-es".into()));
        assert_eq!(locale_id("C.UTF-8"), Some("en".into()));
        assert_eq!(locale_id("../es"), None);
        assert_eq!(locale_id("es/ES"), None);
        assert_eq!(candidates("auto", &["ca-es".into(), "es".into(), "en".into(), "fr".into()]),
            vec!["ca-es", "ca", "es"]);
    }

    #[test]
    fn safely_reorders_and_checks_fields() {
        let args = [("name", "{count}".into()), ("count", "3".into())];
        assert_eq!(render("{count}: {name}", &args).as_deref(), Some("3: {count}"));
        assert_eq!(render("Only {name}", &args), None);
        assert_eq!(render("{count}: {wrong}", &args), None);
        assert_eq!(render("{{{name}}} {count}", &args).as_deref(), Some("{{count}} 3"));
        assert_eq!(render("Broken {name", &args), None);
    }

    fn test_catalog() -> Vec<u8> {
        let header = "Content-Type: text/plain; charset=UTF-8\nPlural-Forms: nplurals=2; plural=(n != 1);\n";
        let entries = [("", header), ("Open", "Abrir")];
        let count = entries.len() as u32;
        let original_table = 28;
        let translation_table = original_table + count * 8;
        let mut offset = translation_table + count * 8;
        let mut original_offsets = Vec::new();
        let mut translation_offsets = Vec::new();
        let mut strings = Vec::new();
        for (original, _) in entries {
            original_offsets.extend([original.len() as u32, offset]);
            strings.extend_from_slice(original.as_bytes());
            strings.push(0);
            offset += original.len() as u32 + 1;
        }
        for (_, translated) in entries {
            translation_offsets.extend([translated.len() as u32, offset]);
            strings.extend_from_slice(translated.as_bytes());
            strings.push(0);
            offset += translated.len() as u32 + 1;
        }
        let mut bytes = Vec::new();
        for value in [0x950412de, 0, count, original_table, translation_table, 0, 0]
            .into_iter().chain(original_offsets).chain(translation_offsets) {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend(strings);
        bytes
    }

    #[test]
    fn parses_gettext_and_falls_back_to_english() {
        let catalog = gettext::Catalog::parse(test_catalog().as_slice()).unwrap();
        assert_eq!(translation(std::slice::from_ref(&catalog), "Open"), "Abrir");
        assert_eq!(translation(std::slice::from_ref(&catalog), "Close"), "Close");
        assert_eq!(translation(&[catalog], ""), "");
    }

    #[test]
    fn regional_override_is_normalized() {
        assert_eq!(locale_id("ca_ES.UTF-8@valencia"), Some("ca-es-valencia".into()));
        assert_eq!(candidates("es-mx", &["ca".into()]), vec!["es-mx", "es"]);
        assert_eq!(candidates("wuu", &[]), vec!["wuu", "zh"]);
        assert_eq!(candidates("auto", &["nan-tw".into(), "apc".into()]), vec!["nan-tw", "nan", "yue", "apc", "ar"]);
    }

    #[test]
    fn missing_language_is_english() {
        let t = load(PathBuf::from("/nonexistent-checkpoints-config"), Vec::new(), "snapper-gtk", &["es".into()]);
        assert!(t.catalogs.is_empty());
    }

    #[test]
    fn the_users_catalogs_come_before_the_installed_ones() {
        let root = std::env::temp_dir().join(format!("i18n-dirs-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        for (dir, locale) in [(&user, "es"), (&system, "es"), (&system, "fr_FR")] {
            let messages = dir.join(locale).join("LC_MESSAGES");
            fs::create_dir_all(&messages).unwrap();
            fs::write(messages.join("domain.mo"), b"").unwrap();
        }
        let paths = catalog_paths(&[user.clone(), system.clone(), root.join("missing")], "domain");
        let _ = fs::remove_dir_all(&root);
        assert_eq!(paths.keys().collect::<Vec<_>>(), ["es", "fr-fr"]);
        assert!(paths["es"].starts_with(&user));
        assert!(paths["fr-fr"].starts_with(&system));
    }
}
