//! “Quotas” and “Compression” groups of Management, and the
//! subvolume list. Queries without root come from /sys and mountinfo;
//! the subvolume list and the changes ask for the password.

use adw::prelude::*;
use gtk::{gio, glib};

use crate::sysfs::{Filesystem, QuotaState};

fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// “zstd:3” → “zstd, level 3”; with “(forced)” if it is compress-force.
pub fn compression_label(value: &str, forced: bool) -> String {
    let mut s = match value.split_once(':') {
        Some((alg, level)) => crate::trf!("{alg}, level {level}", alg = alg, level = level),
        None => value.to_string(),
    };
    if forced {
        s.push_str(crate::i18n::tr(" (forced: tries to compress everything)"));
    }
    s
}

/// What the buttons do (set by the window, which has the session and the warnings).
pub struct Actions {
    pub quota_enable: Box<dyn Fn()>,
    pub quota_disable: Box<dyn Fn()>,
    pub quota_rescan: Box<dyn Fn()>,
    pub folder_compression: Box<dyn Fn()>,
}

fn button(label: &str) -> gtk::Button {
    gtk::Button::builder().label(label).valign(gtk::Align::Center).build()
}

pub fn groups(f: &Filesystem, actions: std::rc::Rc<Actions>) -> [adw::PreferencesGroup; 2] {
    let mounted = !f.mounts.is_empty();

    // ── Quotas ──
    let g = adw::PreferencesGroup::builder().title(crate::i18n::tr("Quotas")).build();
    let quota = adw::ActionRow::builder().use_markup(false).build();
    quota.add_prefix(&gtk::Image::from_icon_name("drive-harddisk-symbolic"));
    quota.set_subtitle_lines(0);
    match &f.quota {
        QuotaState::Enabled(q) => {
            quota.set_title(if q.mode.as_deref() == Some("squota") { crate::i18n::tr("Enabled (simple)") } else { crate::i18n::tr("Enabled") });
            let mut sub = crate::trf!("{arg0} quota groups", arg0 = q.groups.len());
            if q.inconsistent {
                sub.push_str(crate::i18n::tr(" · Out of date: rescan recommended"));
                let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
                icon.add_css_class("warning");
                quota.add_suffix(&icon);
            }
            quota.set_subtitle(&sub);
            g.add(&quota);
            for (title, icon, rescan) in [
                (crate::i18n::tr("Rescan"), "view-refresh-symbolic", true),
                (crate::i18n::tr("Disable…"), "go-next-symbolic", false),
            ] {
                let row = adw::ActionRow::builder().title(title).activatable(true).sensitive(mounted).build();
                row.add_suffix(&gtk::Image::from_icon_name(icon));
                let a = actions.clone();
                row.connect_activated(move |_| if rescan { (a.quota_rescan)() } else { (a.quota_disable)() });
                g.add(&row);
            }
        }
        // Without knowing it, neither “Enable” nor “Disable”
        QuotaState::Unknown => {
            quota.set_title(crate::i18n::tr("Whether quotas are enabled is unknown"));
            quota.set_subtitle(crate::i18n::tr("This kernel does not expose it in /sys, or it could not be read."));
            g.add(&quota);
        }
        QuotaState::Disabled => {
            quota.set_title(crate::i18n::tr("Disabled"));
            quota.set_subtitle(crate::i18n::tr("Track the space used by each subvolume and snapshot, at a performance cost."));
            let enable = button(crate::i18n::tr("Enable…"));
            enable.set_sensitive(mounted);
            let a = actions.clone();
            enable.connect_clicked(move |_| (a.quota_enable)());
            quota.add_suffix(&enable);
            g.add(&quota);
        }
    }

    // ── Compression ──
    let c = adw::PreferencesGroup::builder()
        .title(crate::i18n::tr("Compression"))
        .build();
    let mount = adw::ActionRow::builder()
        .title(crate::i18n::tr("Mount option"))
        .subtitle(match &f.compression {
            Some((v, forced)) => compression_label(v, *forced),
            None => crate::i18n::tr("No compression (mount “compress” option)").into(),
        })
        .use_markup(false)
        .build();
    c.add(&mount);
    let folder = adw::ActionRow::builder()
        .title(crate::i18n::tr("A folder or file"))
        .subtitle(format!("{}\n{}", crate::i18n::tr("View or change its own compression (btrfs property)"), crate::i18n::tr("Only affects future writes; existing data is unchanged.")))
        .build();
    folder.set_activatable(true);
    folder.set_sensitive(mounted);
    folder.set_subtitle_lines(0);
    folder.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    folder.connect_activated(move |_| (actions.folder_compression)());
    c.add(&folder);

    // Groups of level 1 or higher (for example, the one snapper uses to measure its snapshots)
    if let Some(q) = f.quota.enabled() {
        for ((l, id), (r, x)) in q.groups.iter().filter(|((l, _), _)| *l > 0) {
            let row = adw::ActionRow::builder()
                .title(crate::trf!("Quota group {l}/{id}", l = l, id = id))
                .subtitle(quota_sizes(*r, *x).unwrap_or_else(|| crate::i18n::tr("Unknown sizes").into()))
                .build();
            g.add(&row);
        }
    }

    [g, c]
}

/// `btrfs property get <path> compression` as the user: `Ok("")` if it has
/// none, `Ok(value)` if it has one, and `Err` if it could not be read or the
/// response cannot be parsed (which is not the same as having none).
pub async fn read_compression(path: &str) -> Result<String, String> {
    let proc = gio::Subprocess::newv(
        &[std::ffi::OsStr::new("btrfs"), "property".as_ref(), "get".as_ref(), path.as_ref(), "compression".as_ref()],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
    )
    .map_err(|e| e.to_string())?;
    let (out, err) = proc.communicate_utf8_future(None).await.map_err(|e| e.to_string())?;
    if !proc.is_successful() {
        let err = err.map(|s| s.trim().to_string()).unwrap_or_default();
        return Err(if err.is_empty() { crate::trf!("btrfs exited with code {arg0}", arg0 = proc.exit_status()) } else { err });
    }
    compression_value(out.as_deref().unwrap_or(""))
}

/// “1 GB referenced, 300 MB exclusive”; only what is known (a value
/// that could not be read is not shown as 0). `None` if nothing is known.
pub fn quota_sizes(referenced: Option<u64>, exclusive: Option<u64>) -> Option<String> {
    match (referenced, exclusive) {
        (Some(r), Some(x)) => Some(crate::trf!("{arg0} referenced, {arg1} exclusive", arg0 = size(r), arg1 = size(x))),
        (Some(r), None) => Some(crate::trf!("{arg0} referenced", arg0 = size(r))),
        (None, Some(x)) => Some(crate::trf!("{arg0} exclusive", arg0 = size(x))),
        (None, None) => None,
    }
}

/// Result of enabling or disabling quotas, verified in /sys
/// (`enabled_now`: whether they are enabled now; `None` if the filesystem
/// can no longer be found). btrfs finishing successfully is not enough.
pub fn quota_outcome(cmd: &str, enabled_now: Option<bool>) -> Result<String, String> {
    match (cmd, enabled_now) {
        ("enable", Some(true)) => Ok(crate::i18n::tr("Quotas enabled").into()),
        ("disable", Some(false)) => Ok(crate::i18n::tr("Quotas disabled").into()),
        ("enable", Some(false)) => Err(crate::i18n::tr("btrfs reported no error, but quotas are still disabled").into()),
        ("disable", Some(true)) => Err(crate::i18n::tr("btrfs reported no error, but quotas are still enabled").into()),
        _ => Err(crate::i18n::tr("Could not verify quota status").into()),
    }
}

/// Value of `btrfs property get … compression`: `Ok("")` if it has none (no
/// output, or an empty “compression=”); `Ok(value)` with a known algorithm
/// (with or without a level; “no” is “none”); `Err` with anything else.
pub fn compression_value(output: &str) -> Result<String, String> {
    let lines: Vec<&str> = output.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let v = match lines.as_slice() {
        [] => return Ok(String::new()),
        [line] => line.strip_prefix("compression=").ok_or_else(|| crate::trf!("unrecognized btrfs response: “{line}”", line = line))?,
        _ => return Err(crate::trf!("unrecognized btrfs response: “{arg0}”", arg0 = lines.join(" "))),
    };
    let algo = v.split(':').next().unwrap_or("");
    match algo {
        "" => Ok(String::new()),
        "no" => Ok("none".into()),
        "zstd" | "lzo" | "zlib" | "none" => Ok(v.to_string()),
        _ => Err(crate::trf!("unrecognized compression: “{v}”", v = v)),
    }
}

/// Compares the requested compression with what btrfs says it ended up as
/// (`read_back`: what the session returns after changing it). The error is
/// always “could not be verified”: the change was requested and btrfs gave no
/// error, but the result is not known, or it is not the requested one.
pub fn compression_outcome(requested: &str, read_back: Option<&str>) -> Result<(), String> {
    let Some(text) = read_back else { return Err(crate::i18n::tr("btrfs did not report the resulting compression").into()) };
    if let Some(err) = text.strip_prefix("@@UNREAD@@") {
        let err = err.trim();
        return Err(if err.is_empty() { crate::i18n::tr("could not read the resulting compression").into() } else { crate::trf!("could not read the resulting compression ({err})", err = err) });
    }
    match compression_value(text)? {
        v if v == requested => Ok(()),
        v if v.is_empty() => Err(crate::i18n::tr("btrfs reported no error, but the path still uses the mount compression setting").into()),
        v => Err(crate::trf!("btrfs reported no error, but the resulting compression is “{v}”", v = v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(compression_label("zstd:3", false), "zstd, level 3");
        assert_eq!(compression_label("lzo", true), "lzo (forced: tries to compress everything)");
    }

    // With `size()`, not with fixed text: the format depends on the language
    #[test]
    fn verified_results() {
        assert_eq!(quota_outcome("enable", Some(true)), Ok("Quotas enabled".into()));
        assert!(quota_outcome("enable", Some(false)).is_err());
        assert!(quota_outcome("disable", Some(true)).is_err());
        assert!(quota_outcome("disable", None).is_err());
        assert_eq!(compression_value("compression=zstd\n"), Ok("zstd".into()));
        assert_eq!(compression_value("compression=zstd:3\n"), Ok("zstd:3".into()));
        // Absent
        assert_eq!(compression_value(""), Ok(String::new()));
        assert_eq!(compression_value("compression=\n"), Ok(String::new()));
        assert_eq!(compression_value("compression=no"), Ok("none".into()));
        // Invalid response: error, not “no compression”
        assert!(compression_value("ERROR: algo").is_err());
        assert!(compression_value("compression=brotli").is_err());
        assert!(compression_value("compression=zstd\nro=false").is_err());
        assert!(compression_outcome("", Some("basura")).is_err());
        // Changed but unreadable: not verified (and not “no compression”)
        assert!(compression_outcome("", Some("@@UNREAD@@\nERROR: algo\n")).is_err());
        assert!(compression_outcome("zstd", Some("@@UNREAD@@\n")).is_err_and(|e| e.contains("could not read")));
        assert_eq!(compression_outcome("zstd", Some("compression=zstd\n")), Ok(()));
        assert_eq!(compression_outcome("", Some("")), Ok(()));
        assert!(compression_outcome("lzo", Some("compression=zstd")).is_err());
        assert!(compression_outcome("none", Some("")).is_err());
        assert!(compression_outcome("zstd", None).is_err());
    }

    #[test]
    fn unknown_quota_sizes() {
        assert_eq!(quota_sizes(Some(0), Some(0)), Some(format!("{} referenced, {} exclusive", size(0), size(0))));
        assert_eq!(quota_sizes(Some(1000), None), Some(format!("{} referenced", size(1000))));
        assert_eq!(quota_sizes(None, None), None);
    }
}
