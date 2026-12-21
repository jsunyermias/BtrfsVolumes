mod appearance;
mod balance;
mod balance_ui;
mod ops;
mod i18n;
mod overview;
mod refresh;
mod related;
mod routines;
mod routines_ui;
mod scrub;
mod scrub_ui;
mod session;
mod storage_ui;
mod subvol;
mod subvol_ui;
mod sysfs;
mod systemd;
mod window;

use adw::prelude::*;
use gtk::glib;

fn app_name() -> &'static str {
    i18n::tr("btrfs Volumes")
}

const APP_ID: &str = "io.github.jsunyermias.BtrfsVolumes";

/// Where the packages install the administrator helper and the translations.
/// Set when building (`make`); without them, the development layout in /usr/local.
const LIBEXECDIR: &str = match option_env!("LIBEXECDIR") { Some(d) => d, None => "/usr/local/libexec" };
const LOCALEDIR: &str = match option_env!("LOCALEDIR") { Some(d) => d, None => "/usr/local/share/locale" };

/// The administrator helper, run through pkexec.
fn helper_path() -> String {
    format!("{LIBEXECDIR}/btrfs-volumes-admin")
}

fn main() -> glib::ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--print-admin-helper")) {
        print!("#!/bin/bash -p\n{}", session::helper_script());
        return glib::ExitCode::SUCCESS;
    }
    i18n::init("btrfs-gtk");
    glib::set_application_name(app_name());
    let id = if cfg!(debug_assertions) && std::env::var_os("CHECKPOINTS_PREVIEW").is_some() {
        "io.github.jsunyermias.BtrfsVolumes.Devel"
    } else {
        APP_ID
    };
    let app = adw::Application::builder().application_id(id).build();

    app.set_accels_for_action("window.close", &["<Control>w", "<Control>q"]);
    app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    app.set_accels_for_action("win.show-help-overlay", &["<Control>question"]);

    app.connect_startup(|_| {
        i18n::apply_direction();
        #[cfg(debug_assertions)]
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::IconTheme::for_display(&display)
                .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons"));
        }
        gtk::Window::set_default_icon_name(APP_ID);
    });

    app.connect_activate(|app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        window::build(app);
    });

    app.run()
}
