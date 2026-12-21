use adw::prelude::*;
use gtk::{gio, glib};
use crate::i18n::tr;

fn scheme(id: &str) -> Option<adw::ColorScheme> {
    match id {
        "system" => Some(adw::ColorScheme::Default),
        "light" => Some(adw::ColorScheme::ForceLight),
        "dark" => Some(adw::ColorScheme::ForceDark),
        _ => None,
    }
}

pub fn menu() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some(tr("Follow system")), Some("win.appearance::system"));
    menu.append(Some(tr("Light")), Some("win.appearance::light"));
    menu.append(Some(tr("Dark")), Some("win.appearance::dark"));
    menu
}

pub fn install(window: &adw::ApplicationWindow, toasts: &adw::ToastOverlay) {
    let path = glib::user_config_dir().join(env!("CARGO_PKG_NAME")).join("appearance");
    let saved = std::fs::read_to_string(&path).unwrap_or_default();
    let id = saved.trim();
    let selected = if scheme(id).is_some() { id } else { "system" };
    let manager = adw::StyleManager::default();
    manager.set_color_scheme(scheme(selected).unwrap());
    let action = gio::SimpleAction::new_stateful(
        "appearance", Some(glib::VariantTy::STRING), &selected.to_variant(),
    );
    let toasts = toasts.clone();
    action.connect_activate(move |action, value| {
        let Some(id) = value.and_then(|v| v.str()) else { return };
        let Some(choice) = scheme(id) else { return };
        manager.set_color_scheme(choice);
        action.set_state(&id.to_variant());
        if glib::file_set_contents(&path, id.as_bytes()).is_err() {
            toasts.add_toast(adw::Toast::new(tr("Could not save appearance")));
        }
    });
    window.add_action(&action);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appearance_choices() {
        assert_eq!(scheme("system"), Some(adw::ColorScheme::Default));
        assert_eq!(scheme("light"), Some(adw::ColorScheme::ForceLight));
        assert_eq!(scheme("dark"), Some(adw::ColorScheme::ForceDark));
        assert_eq!(scheme("invalid"), None);
    }
}
