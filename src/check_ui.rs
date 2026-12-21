//! `btrfs check --readonly` of an unmounted filesystem (it refuses mounted ones).
//! The sidebar only lists mounted filesystems, so this has its own dialog.
use super::*;
use crate::i18n::tr;

/// An unmounted Btrfs filesystem, from `lsblk` (no privileges needed).
#[derive(Debug, PartialEq)]
pub(super) struct Unmounted {
    pub uuid: String,
    pub label: String,
    /// Every device of it, in lsblk's order; any one can be checked.
    pub devices: Vec<String>,
    pub size: u64,
}

/// Decodes lsblk's `-P` escapes (`\x20` and the like).
fn unescape(s: &str) -> String {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && bytes.get(i + 1) == Some(&b'x') {
            if let Some(b) = s.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `lsblk -P -b -o PATH,FSTYPE,UUID,LABEL,SIZE,MOUNTPOINT` output; `mounted`
/// says whether the kernel has a filesystem open (`/sys/fs/btrfs/UUID`),
/// which also covers mounts lsblk cannot see.
pub(super) fn parse_lsblk(text: &str, mounted: impl Fn(&str) -> bool) -> Vec<Unmounted> {
    let mut found: Vec<Unmounted> = Vec::new();
    let mut seen_mounted = Vec::new();
    for line in text.lines() {
        let mut fields = std::collections::HashMap::new();
        let mut rest = line.trim();
        while let Some(eq) = rest.find("=\"") {
            let key = rest[..eq].trim();
            let Some(end) = rest[eq + 2..].find('"') else { break };
            fields.insert(key, unescape(&rest[eq + 2..eq + 2 + end]));
            rest = &rest[eq + 2 + end + 1..];
        }
        let get = |k: &str| fields.get(k).cloned().unwrap_or_default();
        let (uuid, path) = (get("UUID"), get("PATH"));
        if get("FSTYPE") != "btrfs" || uuid.is_empty() || !path.starts_with("/dev/") {
            continue;
        }
        if !get("MOUNTPOINT").is_empty() || mounted(&uuid) {
            seen_mounted.push(uuid);
            continue;
        }
        let size = get("SIZE").parse().unwrap_or(0);
        match found.iter_mut().find(|f| f.uuid == uuid) {
            Some(f) if !f.devices.contains(&path) => {
                f.devices.push(path);
                f.size += size;
            }
            Some(_) => {}
            None => found.push(Unmounted { uuid, label: get("LABEL"), devices: vec![path], size }),
        }
    }
    // A device of it mounted: the whole filesystem is
    found.retain(|f| !seen_mounted.contains(&f.uuid));
    found
}

async fn unmounted() -> Vec<Unmounted> {
    gio::spawn_blocking(|| {
        let out = std::process::Command::new("lsblk")
            .args(["-P", "-b", "-o", "PATH,FSTYPE,UUID,LABEL,SIZE,MOUNTPOINT"])
            .env("LC_ALL", "C")
            .output();
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        parse_lsblk(&text, |uuid| std::path::Path::new("/sys/fs/btrfs").join(uuid).exists())
    })
    .await
    .unwrap_or_default()
}

pub(super) fn open(ui: &Rc<Ui>) {
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        let volumes = unmounted().await;
        let page = overview::new_page();
        let group = adw::PreferencesGroup::builder()
            .description(tr("btrfs check --readonly reads the whole filesystem and reports any errors. It changes nothing. On large disks it can take a long time."))
            .build();
        page.append(&group);
        if !crate::session::check_supported() {
            group.add(
                &adw::ActionRow::builder()
                    .title(tr("Update the administrator helper before using these actions"))
                    .subtitle("./preview.sh --install-permissions")
                    .build(),
            );
        }
        let dialog = adw::Dialog::builder()
            .title(tr("Check unmounted filesystem"))
            .content_width(560)
            .content_height(420)
            .build();
        if volumes.is_empty() {
            group.add(&adw::ActionRow::builder().title(tr("No unmounted Btrfs filesystems")).build());
        }
        for v in volumes {
            let title = if v.label.is_empty() { tr("No label").to_string() } else { v.label.clone() };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&title))
                .subtitle(glib::markup_escape_text(&format!(
                    "{} · {} · {}",
                    v.devices.join(", "),
                    overview::size(v.size),
                    v.uuid
                )))
                .build();
            let button = gtk::Button::builder()
                .label(tr("Check"))
                .valign(gtk::Align::Center)
                .sensitive(!sysfs::fake_mode() && crate::session::check_supported())
                .build();
            row.add_suffix(&button);
            row.set_activatable_widget(Some(&button));
            group.add(&row);
            let (ui, dialog) = (ui.clone(), dialog.clone());
            button.connect_clicked(move |_| run(&ui, &dialog, &v.uuid, &v.devices[0], &title));
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&overview::clamped(&page))
                .build(),
        ));
        dialog.set_child(Some(&view));
        dialog.present(Some(&ui.window));
    });
}

/// How a check ended.
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Clean,
    Errors,
    Cancelled,
    Failed(String),
}

/// btrfs check exits with 1 when it finds errors, and also when it cannot run
/// (then it prints “ERROR:” and stops before the first step).
pub(super) fn outcome(status: Result<(), String>, output: &str, cancelled: bool) -> Outcome {
    match status {
        _ if cancelled => Outcome::Cancelled,
        Ok(()) => Outcome::Clean,
        Err(_) if output.contains("[1/") => Outcome::Errors,
        Err(e) => Outcome::Failed(e),
    }
}

fn run(ui: &Rc<Ui>, dialog: &adw::Dialog, uuid: &str, device: &str, title: &str) {
    let (ui, dialog) = (ui.clone(), dialog.clone());
    let (uuid, device, title) = (uuid.to_string(), device.to_string(), title.to_string());
    glib::spawn_future_local(async move {
        ensure_session(&ui).await;
        let Some(helper) = root(&ui) else { return };
        let Some(busy) = begin(&ui, &uuid, "check", tr("A check is already running on this filesystem")) else { return };
        // The dialog now shows the check as it goes
        let text = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(12)
            .bottom_margin(12)
            .left_margin(12)
            .right_margin(12)
            .build();
        let scroll = gtk::ScrolledWindow::builder().child(&text).vexpand(true).build();
        let status = gtk::Spinner::builder().spinning(true).build();
        let heading = gtk::Label::builder().label(tr("Checking…")).css_classes(["heading"]).xalign(0.0).hexpand(true).build();
        let cancel = gtk::Button::with_label(tr("Cancel"));
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        top.set_margin_start(12);
        top.set_margin_end(12);
        top.set_margin_top(6);
        top.append(&status);
        top.append(&heading);
        top.append(&cancel);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        body.append(&top);
        body.append(&scroll);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new(&title, &device)).build());
        view.set_content(Some(&body));
        dialog.set_child(Some(&view));

        let control = Rc::new(crate::session::Control::default());
        let cancelled = Rc::new(std::cell::Cell::new(false));
        {
            let (control, cancelled, toasts) = (control.clone(), cancelled.clone(), ui.toasts.clone());
            cancel.connect_clicked(move |b| match control.cancel() {
                Ok(()) => {
                    cancelled.set(true);
                    b.set_sensitive(false);
                }
                Err(e) => toasts.add_toast(adw::Toast::new(&e)),
            });
        }
        // Closing the dialog stops the check too
        {
            let (control, cancelled) = (control.clone(), cancelled.clone());
            dialog.connect_closed(move |_| {
                if control.cancel().is_ok() {
                    cancelled.set(true);
                }
            });
        }
        let output = Rc::new(RefCell::new(String::new()));
        let result = {
            let (buffer, output, scroll) = (text.buffer(), output.clone(), scroll.clone());
            helper
                .run("check", &[&device, &uuid], Some(&control), move |line| {
                    output.borrow_mut().push_str(line);
                    buffer.insert(&mut buffer.end_iter(), line);
                    let adj = scroll.vadjustment();
                    adj.set_value(adj.upper());
                })
                .await
        };
        drop(busy);
        cancel.set_visible(false);
        let (icon, message) = match outcome(result, &output.borrow(), cancelled.get()) {
            Outcome::Clean => ("emblem-ok-symbolic", tr("No errors found").to_string()),
            Outcome::Errors => ("dialog-warning-symbolic", tr("Errors found").to_string()),
            Outcome::Cancelled => ("process-stop-symbolic", tr("Check cancelled").to_string()),
            Outcome::Failed(e) => {
                let buffer = text.buffer();
                buffer.insert(&mut buffer.end_iter(), &e);
                ("dialog-error-symbolic", tr("Operation failed").to_string())
            }
        };
        let image = gtk::Image::from_icon_name(icon);
        top.remove(&status);
        top.prepend(&image);
        heading.set_label(&message);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const LSBLK: &str = concat!(
        "PATH=\"/dev/vda\" FSTYPE=\"\" UUID=\"\" LABEL=\"\" SIZE=\"21474836480\" MOUNTPOINT=\"\"\n",
        "PATH=\"/dev/vda3\" FSTYPE=\"btrfs\" UUID=\"aaaa\" LABEL=\"fedora\" SIZE=\"1000\" MOUNTPOINT=\"/\"\n",
        "PATH=\"/dev/vdb\" FSTYPE=\"btrfs\" UUID=\"bbbb\" LABEL=\"My\\x20data\" SIZE=\"2000\" MOUNTPOINT=\"\"\n",
        "PATH=\"/dev/vdc\" FSTYPE=\"btrfs\" UUID=\"bbbb\" LABEL=\"My\\x20data\" SIZE=\"3000\" MOUNTPOINT=\"\"\n",
        "PATH=\"/dev/vdd\" FSTYPE=\"btrfs\" UUID=\"cccc\" LABEL=\"\" SIZE=\"4000\" MOUNTPOINT=\"\"\n",
        "PATH=\"/dev/vde\" FSTYPE=\"btrfs\" UUID=\"dddd\" LABEL=\"\" SIZE=\"5000\" MOUNTPOINT=\"\"\n",
        "PATH=\"/dev/vdf\" FSTYPE=\"btrfs\" UUID=\"dddd\" LABEL=\"\" SIZE=\"5000\" MOUNTPOINT=\"/srv\"\n",
        "PATH=\"/dev/vdg\" FSTYPE=\"ext4\" UUID=\"eeee\" LABEL=\"\" SIZE=\"6000\" MOUNTPOINT=\"\"\n",
    );

    #[test]
    fn only_unmounted_btrfs_grouped_by_filesystem() {
        // cccc is open in the kernel (mounted where lsblk does not see it)
        let found = parse_lsblk(LSBLK, |uuid| uuid == "cccc");
        assert_eq!(
            found,
            [Unmounted {
                uuid: "bbbb".into(),
                label: "My data".into(),
                devices: vec!["/dev/vdb".into(), "/dev/vdc".into()],
                size: 5000
            }]
        );
    }

    #[test]
    fn outcomes() {
        let ran = "Opening filesystem to check...\n[1/7] checking root items\n";
        assert_eq!(outcome(Ok(()), ran, false), Outcome::Clean);
        assert_eq!(outcome(Err("btrfs exited with code 1".into()), ran, false), Outcome::Errors);
        assert_eq!(outcome(Err("x".into()), ran, true), Outcome::Cancelled);
        let refused = "ERROR: /dev/vdb is currently mounted, use --force if you really intend to check the filesystem\n";
        assert_eq!(outcome(Err("e".into()), refused, false), Outcome::Failed("e".into()));
    }
}
