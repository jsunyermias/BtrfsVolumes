//! Management operations on the selected filesystem. Each dialog pins its UUID.
use super::*;
use crate::i18n::tr;

#[derive(Clone, Copy)]
enum Field {
    Folder,
    New,
    File,
    Output,
    Value,
    OptionalFolder,
}
type Input = (Field, &'static str);

pub(super) fn view(ui: &Rc<Ui>, f: &Filesystem) -> adw::Clamp {
    use Field::*;
    let list = overview::new_page();
    let clamp = overview::clamped(&list);
    if root(ui).is_none() {
        let button = gtk::Button::with_label(tr("Unlock"));
        button.set_sensitive(!sysfs::fake_mode());
        button.set_halign(gtk::Align::Center);
        button.add_css_class("suggested-action");
        let weak = Rc::downgrade(ui);
        button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                unlock(&ui)
            }
        });
        list.append(
            &adw::StatusPage::builder()
                .title(tr("Management"))
                .icon_name("system-lock-screen-symbolic")
                .child(&button)
                .build(),
        );
        return clamp;
    }
    if f.mounts.is_empty() {
        list.append(&gtk::Label::new(Some(tr("No mount point"))));
        return clamp;
    };
    if !crate::session::management_supported() {
        let notice = adw::ActionRow::builder()
            .title(tr(
                "Update the administrator helper before using these actions",
            ))
            .subtitle("./preview.sh --install-permissions")
            .build();
        list.append(&notice);
    }
    if ui.busy.borrow().contains(&format!("{} manage", f.uuid)) {
        let spinner = gtk::Spinner::new();
        spinner.start();
        list.append(&spinner);
        list.append(&gtk::Label::new(Some(tr("Operation in progress"))));
    }
    let section = |name: &str| {
        let group = adw::PreferencesGroup::builder().title(name).build();
        list.append(&group);
        group
    };
    let add =
        |g: &adw::PreferencesGroup, op: &'static str, title: &'static str, fields: Vec<Input>| {
            let row = adw::ActionRow::builder()
                .title(title)
                .activatable(true)
                .build();
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            row.set_use_markup(false);
            match op {
                "label" => row.set_subtitle(if f.label.is_empty() {
                    tr("No label")
                } else {
                    &f.label
                }),
                "send" => row.add_prefix(&gtk::Image::from_icon_name("document-send-symbolic")),
                "receive" => row.add_prefix(&gtk::Image::from_icon_name("document-open-symbolic")),
                _ => {}
            }
            let (weak, uuid) = (Rc::downgrade(ui), f.uuid.clone());
            row.connect_activated(move |_| {
                if let Some(ui) = weak.upgrade() {
                    launch(&ui, &uuid, op, title, fields.clone(), None);
                }
            });
            g.add(&row);
        };
    let sub = (Folder, tr("Subvolume"));
    let new = (New, tr("New path"));
    let path = (Folder, tr("Folder"));
    let sv = subvol_for(ui, &f.uuid);
    sv.render(f);
    list.append(overview::take(&sv.group));
    let [quotas, compression] = crate::storage_ui::groups(f, storage_actions(ui, &f.uuid));
    if f.quota.enabled().is_some() {
        add(
            &quotas,
            "quota",
            tr("Limit space"),
            vec![sub, (Value, tr("Limit (10G, none)"))],
        );
        add(&quotas, "stale", tr("Clear stale quota groups"), vec![]);
    }
    list.append(&quotas);
    add(
        &compression,
        "compress",
        tr("Recompress folder with Zstd"),
        vec![path],
    );
    list.append(&compression);
    let g = section(tr("Filesystem"));
    add(&g, "label", tr("Change label"), vec![(Value, tr("Label"))]);
    add(&g, "du", tr("Shared and exclusive space"), vec![path]);
    add(
        &g,
        "resize",
        tr("Resize filesystem"),
        vec![(Value, tr("Size (+10G, -2G, 1:max)"))],
    );
    add(&g, "sync", tr("Sync pending writes"), vec![]);
    add(
        &g,
        "swap",
        tr("Create swap file"),
        vec![new, (Value, tr("Size (2G)"))],
    );
    add(&g, "defrag", tr("Defragment folder"), vec![path]);
    let g = section(tr("Backups"));
    add(
        &g,
        "send",
        tr("Export snapshot"),
        vec![
            (Folder, tr("Read-only snapshot")),
            (Output, tr("New stream file")),
            (
                OptionalFolder,
                tr("Parent for incremental export (optional)"),
            ),
        ],
    );
    add(
        &g,
        "receive",
        tr("Import snapshot"),
        vec![
            (File, tr("Trusted stream file")),
            (Folder, tr("Destination folder")),
        ],
    );
    clamp
}

/// Resolve the filesystem-relative name against the most specific mounted root.
/// A root mounted as /home can expose @home/projects even if ID 5 is not mounted.
fn local_path(info: &str, mounts: &[String], name: &str) -> Option<String> {
    use std::path::{Component, Path};
    let name = Path::new(name);
    if name.as_os_str().is_empty()
        || name
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let absolute = Path::new("/").join(name);
    info.lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            if !right.starts_with("btrfs ") {
                return None;
            }
            let mut cols = left.split_whitespace().skip(3);
            let root = sysfs::unescape_mount(cols.next()?);
            let point = sysfs::unescape_mount(cols.next()?);
            if !mounts.contains(&point) {
                return None;
            }
            let rest = absolute.strip_prefix(&root).ok()?;
            let path = if rest.as_os_str().is_empty() {
                point
            } else {
                Path::new(&point).join(rest).to_str()?.to_owned()
            };
            Some((root.len(), std::cmp::Reverse(path.len()), path))
        })
        .max()
        .map(|(_, _, path)| path)
}

/// Device operations share the session with both protected tabs. The source
/// node is captured by the row, never inferred from its position in the list.
pub(super) fn device_actions(ui: &Rc<Ui>, f: &Filesystem, busy: bool) -> gio::SimpleActionGroup {
    let group = gio::SimpleActionGroup::new();
    let device = (Field::Value, tr("New device (/dev/…)"));
    for (op, title, fields) in [
        ("add", tr("Add device"), vec![device]),
        (
            "replace",
            tr("Replace device"),
            vec![(Field::Value, tr("Device ID")), device],
        ),
        ("remove", tr("Remove device"), vec![]),
        ("devices", tr("Device IDs"), vec![]),
        (
            "raid",
            tr("Convert data profile"),
            vec![(
                Field::Value,
                "single · dup · raid0 · raid1 · raid10 · raid1c3 · raid1c4",
            )],
        ),
        ("reset", tr("Reset error counters"), vec![]),
    ] {
        let action =
            gio::SimpleAction::new(op, (op == "remove").then_some(glib::VariantTy::STRING));
        action.set_enabled(
            !sysfs::fake_mode()
                && !busy
                && !f.mounts.is_empty()
                && (op != "remove" || f.devices.len() > 1),
        );
        let (weak, uuid) = (Rc::downgrade(ui), f.uuid.clone());
        action.connect_activate(move |_, param| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(f) = current_fs(&ui, &uuid) else {
                return;
            };
            let Some(mount) = f.mounts.first().cloned() else {
                return;
            };
            let node = param.and_then(|v| v.str()).map(str::to_owned);
            if op == "remove"
                && (f.devices.len() < 2
                    || !f.devices.iter().any(|d| Some(&d.node) == node.as_ref()))
            {
                return;
            }
            let fields = fields.clone();
            glib::spawn_future_local(async move {
                ensure_session(&ui).await;
                if root(&ui).is_some() {
                    run(
                        ui,
                        f.uuid,
                        mount,
                        op,
                        title,
                        fields,
                        node.map(Target::Device),
                    )
                    .await;
                }
            });
        });
        group.add_action(&action);
    }
    group
}

enum Target {
    Subvolume(crate::subvol::Subvolume),
    Device(String),
}

fn parse_device_id(list: &str, node: &str) -> Option<u64> {
    let wanted = std::path::Path::new("/dev").join(node);
    let mut ids = list.lines().filter_map(|line| {
        let (head, path) = line.trim().split_once(" path ")?;
        let mut words = head.split_whitespace();
        if words.next()? != "devid" || !path.starts_with("/dev/") {
            return None;
        }
        let id = words.next()?.parse::<u64>().ok()?;
        if id == 0 || words.next()? != "size" {
            return None;
        }
        let path = std::path::Path::new(path);
        (path == wanted || path.canonicalize().is_ok_and(|p| p == wanted)).then_some(id)
    });
    let first = ids.next()?;
    ids.next().is_none().then_some(first)
}

async fn device_id(
    helper: &Rc<crate::session::RootHelper>,
    uuid: &str,
    mount: &str,
    node: &str,
) -> Result<u64, String> {
    let list = Rc::new(RefCell::new(String::new()));
    let output = list.clone();
    helper
        .run(
            "manage",
            &["devices", uuid, mount, "", "", ""],
            None,
            move |s| output.borrow_mut().push_str(s),
        )
        .await?;
    parse_device_id(&list.take(), node)
        .ok_or_else(|| format!("/dev/{node} · {}", tr("Reload the list")))
}

fn launch(
    ui: &Rc<Ui>,
    uuid: &str,
    op: &'static str,
    title: &'static str,
    fields: Vec<Input>,
    target: Option<crate::subvol::Subvolume>,
) {
    let Some(f) = current_fs(ui, uuid) else {
        return;
    };
    let Some(mount) = f.mounts.first().cloned() else {
        return;
    };
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        run(
            ui,
            f.uuid,
            mount,
            op,
            title,
            fields,
            target.map(Target::Subvolume),
        )
        .await;
    });
}

pub(super) fn add_scrub_limit(ui: &Rc<Ui>, uuid: &str, g: &adw::PreferencesGroup) {
    let title = tr("Limit scrub speed per device");
    let row = adw::ActionRow::builder()
        .title(title)
        .activatable(true)
        .build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let (weak, id) = (Rc::downgrade(ui), uuid.to_owned());
    row.connect_activated(move |_| {
        if let Some(ui) = weak.upgrade() {
            launch(
                &ui,
                &id,
                "scrub",
                title,
                vec![(Field::Value, tr("Speed (50M, 0)"))],
                None,
            )
        }
    });
    g.add(&row);
}

pub(super) fn controls(ui: &Rc<Ui>, uuid: &str) -> crate::subvol_ui::Controls {
    use Field::*;
    let create = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text(tr("Create subvolume"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let (weak, id) = (Rc::downgrade(ui), uuid.to_owned());
    create.connect_clicked(move |_| {
        if let Some(ui) = weak.upgrade() {
            launch(
                &ui,
                &id,
                "create",
                tr("Create subvolume"),
                vec![(New, tr("New path"))],
                None,
            )
        }
    });
    let (weak, id) = (Rc::downgrade(ui), uuid.to_owned());
    let menu = Box::new(
        move |s: &crate::subvol::Subvolume, default: bool, quotas: bool| {
            let button = gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text(format!("{} · {}", tr("Management"), s.path))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            // Allocate menus on demand, even on filesystems with thousands of snapshots.
            let (weak, id, s) = (weak.clone(), id.clone(), s.clone());
            button.set_create_popup_func(move |button| {
                let actions = gio::SimpleActionGroup::new();
                let model = gio::Menu::new();
                let add = |section: &gio::Menu,
                           op: &'static str,
                           title: &'static str,
                           fields: Vec<Input>| {
                    let action = gio::SimpleAction::new(op, None);
                    let (weak, id, s) = (weak.clone(), id.clone(), s.clone());
                    action.connect_activate(move |_, _| {
                        if let Some(ui) = weak.upgrade() {
                            launch(&ui, &id, op, title, fields.clone(), Some(s.clone()))
                        }
                    });
                    actions.add_action(&action);
                    section.append(Some(title), Some(&format!("subvol.{op}")));
                };
                let info = gio::Menu::new();
                add(&info, "show", tr("Subvolume properties"), vec![]);
                add(&info, "du", tr("Shared and exclusive space"), vec![]);
                model.append_section(None, &info);
                let snapshots = gio::Menu::new();
                let new = (New, tr("New path"));
                add(
                    &snapshots,
                    "snapshot-ro",
                    tr("Create read-only snapshot"),
                    vec![new],
                );
                add(
                    &snapshots,
                    "snapshot",
                    tr("Create writable snapshot"),
                    vec![new],
                );
                if s.read_only {
                    add(
                        &snapshots,
                        "send",
                        tr("Export snapshot"),
                        vec![
                            (Output, tr("New stream file")),
                            (
                                OptionalFolder,
                                tr("Parent for incremental export (optional)"),
                            ),
                        ],
                    );
                }
                model.append_section(None, &snapshots);
                let edit = gio::Menu::new();
                if s.read_only {
                    add(&edit, "rw", tr("Allow writing"), vec![])
                } else {
                    add(&edit, "ro", tr("Make read-only"), vec![])
                }
                if !default {
                    add(&edit, "default", tr("Set as default"), vec![]);
                }
                if quotas {
                    add(
                        &edit,
                        "quota",
                        tr("Limit space"),
                        vec![(Value, tr("Limit (10G, none)"))],
                    );
                }
                model.append_section(None, &edit);
                if !default {
                    let delete = gio::Menu::new();
                    add(&delete, "delete", tr("Delete subvolume"), vec![]);
                    model.append_section(None, &delete);
                }
                button.insert_action_group("subvol", Some(&actions));
                button.set_popover(Some(&gtk::PopoverMenu::from_model(Some(&model))));
            });
            button
        },
    );
    crate::subvol_ui::Controls { create, menu }
}

fn matches_row(output: &str, row: &crate::subvol::Subvolume) -> bool {
    let field = |key: &str| {
        output.lines().find_map(|line| {
            let (name, value) = line.trim().split_once(':')?;
            (name == key).then_some(value.trim())
        })
    };
    field("Subvolume ID").and_then(|v| v.parse::<u64>().ok()) == Some(row.id)
        && row
            .uuid
            .as_deref()
            .is_none_or(|uuid| field("UUID") == Some(uuid))
}

fn warning(op: &str) -> &'static str {
    match op {
        "delete" => tr("This permanently deletes the selected subvolume and its files."),
        "default" => tr("This changes future mounts and may affect startup."),
        "add" | "replace" => tr("Data on the new device may be lost. Check the device carefully."),
        "raid" | "remove" | "resize" => {
            tr("This may relocate data or reduce redundancy. Check your backup first.")
        }
        "compress" | "defrag" => {
            tr("Recursive operation. Shared extents may be duplicated, increasing disk usage.")
        }
        "receive" => tr("Only import trusted streams. Untrusted streams can damage your files."),
        "send" => {
            tr("The export is private to root. A failed transfer may leave an incomplete file.")
        }
        "reset" => tr("The recorded error counts will be lost."),
        _ => "",
    }
}

fn alert(title: &str, body: &str) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(title), None);
    dialog.set_body_use_markup(false);
    dialog.set_body(body);
    dialog
}

async fn run(
    ui: Rc<Ui>,
    uuid: String,
    mount: String,
    op: &str,
    title: &str,
    mut fields: Vec<Input>,
    target: Option<Target>,
) {
    if !crate::session::management_supported() {
        ui.toasts.add_toast(adw::Toast::new(tr(
            "Update the administrator helper before using these actions",
        )));
        return;
    }
    let Some(helper) = root(&ui) else { return };
    let mut args = [String::new(), String::new(), String::new()];
    let mut summary = format!("{mount}\n{uuid}");
    let mut offset = 0;
    if let Some(Target::Device(node)) = &target {
        match device_id(&helper, &uuid, &mount, node).await {
            Ok(id) => {
                args[0] = id.to_string();
                summary.push_str(&format!("\n/dev/{node} · ID {id}"));
            }
            Err(e) => {
                ui.toasts.add_toast(adw::Toast::new(&e));
                refresh(&ui, Reason::Rebuild);
                return;
            }
        }
    }
    if let Some(Target::Subvolume(s)) = &target {
        summary = format!("{} · ID {}\n{mount}", s.path, s.id);
        let Some(f) = current_fs(&ui, &uuid) else {
            return;
        };
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        if let Some(path) = local_path(&info, &f.mounts, &s.path) {
            summary.push_str(&format!("\n{path}"));
            args[0] = path;
            offset = 1;
        } else {
            fields.insert(0, (Field::Folder, tr("Subvolume")));
        }
    }
    if !fields.is_empty() {
        let form = alert(title, &summary);
        let group = adw::PreferencesGroup::new();
        let mut rows = vec![];
        for &(kind, name) in &fields {
            let row = adw::EntryRow::builder().title(name).build();
            if !matches!(kind, Field::Value) {
                let button = gtk::Button::builder()
                    .icon_name("folder-open-symbolic")
                    .valign(gtk::Align::Center)
                    .build();
                button.add_css_class("flat");
                let (weak, win, base) = (row.downgrade(), ui.window.clone(), mount.clone());
                button.connect_clicked(move |_| {
                    let Some(row) = weak.upgrade() else { return };
                    let chooser = gtk::FileDialog::builder()
                        .modal(true)
                        .initial_folder(&gio::File::for_path(&base))
                        .build();
                    let win = win.clone();
                    glib::spawn_future_local(async move {
                        let result = match kind {
                            Field::File => chooser.open_future(Some(&win)).await,
                            Field::Output => chooser.save_future(Some(&win)).await,
                            _ => chooser.select_folder_future(Some(&win)).await,
                        };
                        if let Some(p) = result.ok().and_then(|f| f.path()) {
                            if let Some(path) = p.to_str() {
                                row.set_text(path);
                                if matches!(kind, Field::New) {
                                    row.set_text(&format!("{}/", path.trim_end_matches('/')));
                                    row.grab_focus();
                                    row.set_position(-1);
                                }
                            }
                        }
                    });
                });
                row.add_suffix(&button);
            }
            group.add(&row);
            rows.push(row);
        }
        form.set_extra_child(Some(&group));
        form.add_responses(&[("cancel", tr("_Cancel")), ("next", tr("Continue"))]);
        form.set_close_response("cancel");
        loop {
            if form.clone().choose_future(Some(&ui.window)).await != "next" {
                return;
            }
            for (val, row) in args[offset..].iter_mut().zip(&rows) {
                *val = row.text().to_string();
            }
            if fields.iter().zip(&args[offset..]).all(|((kind, _), arg)| {
                !arg.chars().any(char::is_control)
                    && match kind {
                        Field::Value => !arg.is_empty() || op == "label",
                        Field::OptionalFolder if arg.is_empty() => true,
                        _ => {
                            arg.starts_with('/')
                                && (!matches!(kind, Field::New) || !arg.ends_with('/'))
                        }
                    }
            }) {
                break;
            }
            form.set_body(tr("Fill in the required fields and use absolute paths."));
        }
        for ((_, name), val) in fields.iter().zip(&args[offset..]) {
            if !val.is_empty() {
                summary.push_str(&format!("\n{name}  {val}"));
            }
        }
    }
    let read = matches!(op, "show" | "du" | "devices");
    if !read {
        let note = warning(op);
        let dialog = alert(title, &format!("{summary}\n\n{note}"));
        dialog.add_responses(&[("cancel", tr("_Cancel")), ("ok", tr("Apply"))]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance(
            "ok",
            if note.is_empty() {
                adw::ResponseAppearance::Suggested
            } else {
                adw::ResponseAppearance::Destructive
            },
        );
        if dialog.choose_future(Some(&ui.window)).await != "ok" {
            return;
        }
    }
    let Some(guard) = begin(&ui, &uuid, "manage", tr("Operation in progress")) else {
        return;
    };
    let result = Rc::new(RefCell::new(String::new()));
    if let Some(Target::Device(node)) = &target {
        // The confirmation may have been open while the device set changed.
        let current = device_id(&helper, &uuid, &mount, node).await;
        if current.as_ref().ok().map(u64::to_string).as_ref() != Some(&args[0]) {
            drop(guard);
            ui.toasts.add_toast(adw::Toast::new(
                &current
                    .err()
                    .unwrap_or_else(|| tr("Reload the list").to_owned()),
            ));
            refresh(&ui, Reason::Rebuild);
            return;
        }
    }
    if let Some(Target::Subvolume(s)) = target {
        let valid = Rc::new(std::cell::Cell::new(false));
        let check = valid.clone();
        let preview = result.clone();
        let verify = helper
            .run(
                "manage",
                &["show", &uuid, &mount, &args[0], "", ""],
                None,
                move |output| {
                    check.set(matches_row(output, &s));
                    preview.replace(output.to_owned());
                },
            )
            .await;
        if verify.is_err() || !valid.get() {
            drop(guard);
            let error = verify
                .err()
                .unwrap_or_else(|| tr("Reload the list").to_string());
            let dialog = alert(tr("Operation failed"), &format!("{}\n{error}", args[0]));
            dialog.add_response("ok", tr("Close"));
            dialog.present(Some(&ui.window));
            load_subvolumes(&ui, &uuid);
            return;
        }
    }
    show_selected(&ui);
    let status = if op == "show" && !result.borrow().is_empty() {
        Ok(())
    } else {
        result.borrow_mut().clear();
        let output = result.clone();
        helper
            .run(
                "manage",
                &[op, &uuid, &mount, &args[0], &args[1], &args[2]],
                None,
                move |s| output.borrow_mut().push_str(s),
            )
            .await
    };
    drop(guard);
    show_selected(&ui);
    if !read {
        refresh(&ui, Reason::Rebuild);
        load_subvolumes(&ui, &uuid);
    }
    let text = match status {
        Ok(()) if result.borrow().trim().is_empty() => {
            ui.toasts
                .add_toast(adw::Toast::new(&format!("{} · {}", title, tr("Completed"))));
            return;
        }
        Ok(()) => result.take(),
        Err(e) => format!("{}\n{}", tr("Operation failed"), e),
    };
    let dialog = alert(
        title,
        if read && !args[0].is_empty() {
            &args[0]
        } else {
            &mount
        },
    );
    let label = gtk::Label::builder()
        .label(&text)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .build();
    dialog.set_extra_child(Some(
        &gtk::ScrolledWindow::builder()
            .child(&label)
            .min_content_height(150)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build(),
    ));
    dialog.add_response("ok", tr("Close"));
    dialog.present(Some(&ui.window));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_id_is_matched_by_node_not_position() {
        let listing = "Label: none  uuid: 00000000\n\tdevid    7 size 1.00GiB used 126.38MiB path /dev/vda10\n\tdevid    3 size 2.00GiB used 126.38MiB path /dev/vda1\n";
        assert_eq!(parse_device_id(listing, "vda1"), Some(3));
        assert_eq!(parse_device_id(listing, "vda10"), Some(7));
        assert_eq!(parse_device_id(listing, "vda"), None);
        assert_eq!(parse_device_id(&listing.repeat(2), "vda1"), None);
        assert_eq!(
            parse_device_id("devid 0 size 1GiB path /dev/vda1", "vda1"),
            None
        );
    }

    #[test]
    fn resolves_only_mounted_subvolumes_on_this_filesystem() {
        let mounts = vec!["/home".into(), "/backup disk".into()];
        let info="8 1 0:1 /@home /home rw - btrfs /dev/a rw\n9 1 0:1 /@home/backup /backup\\040disk rw - btrfs /dev/a rw\n10 1 0:2 / /other rw - btrfs /dev/b rw";
        assert_eq!(local_path(info, &mounts, "@home").as_deref(), Some("/home"));
        assert_eq!(
            local_path(info, &mounts, "@home/backup/data").as_deref(),
            Some("/backup disk/data")
        );
        for invalid in ["@home2", "@home/../data", "/home", ""] {
            assert_eq!(local_path(info, &mounts, invalid), None);
        }
    }

    #[test]
    fn stale_subvolume_selection_is_rejected() {
        let row = crate::subvol::parse_line("ID 256 gen 2 parent 5 uuid abc path data").unwrap();
        let show = "data\n\tUUID: abc\n\tParent UUID: -\n\tSubvolume ID: 256\n";
        assert!(matches_row(show, &row));
        assert!(!matches_row(&show.replace("abc", "def"), &row));
        assert!(!matches_row(&show.replace("256", "257"), &row));
        assert!(!matches_row("", &row));
    }
}
