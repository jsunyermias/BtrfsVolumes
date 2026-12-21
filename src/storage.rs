//! Subvolumes, quotas and folder compression of the selected filesystem.
use super::*;

// ── Subvolumes, quotas and compression ──────────────────────────────

pub(super) fn storage_actions(ui: &Rc<Ui>, uuid: &str) -> Rc<crate::storage_ui::Actions> {
    let mk = |f: fn(&Rc<Ui>, &str)| -> Box<dyn Fn()> {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        Box::new(move || f(&ui, &uuid))
    };
    Rc::new(crate::storage_ui::Actions {
        quota_enable: mk(|ui, uuid| {
            confirm_quota(
                ui,
                uuid,
                crate::i18n::tr("Enable quotas?"),
                crate::i18n::tr("Btrfs will track the space used by every subvolume and snapshot. This has a performance cost, especially with many snapshots. Snapper uses quotas if QGROUP is configured."),
                crate::i18n::tr("_Enable"),
                false,
                "enable",
            )
        }),
        quota_disable: mk(|ui, uuid| {
            confirm_quota(
                ui,
                uuid,
                crate::i18n::tr("Disable quotas?"),
                crate::i18n::tr("Subvolume sizes are no longer tracked and limits that depend on quotas, such as Snapper space limits (SPACE_LIMIT), are lost."),
                crate::i18n::tr("_Disable"),
                true,
                "disable",
            )
        }),
        quota_rescan: mk(|ui, uuid| quota_command(ui, uuid, "rescan", crate::i18n::tr("Rescanning quotas in the background"))),
        folder_compression: mk(folder_compression),
    })
}

pub(super) fn confirm_quota(ui: &Rc<Ui>, uuid: &str, heading: &str, body: &str, verb: &str, destructive: bool, cmd: &'static str) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("cancel", crate::i18n::tr("_Cancel")), ("ok", verb)]);
    dialog.set_response_appearance(
        "ok",
        if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let (ui, uuid) = (ui.clone(), uuid.to_string());
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&ui.window)).await == "ok" {
            let done = if cmd == "enable" { crate::i18n::tr("Quotas enabled") } else { crate::i18n::tr("Quotas disabled") };
            quota_command(&ui, &uuid, cmd, done);
        }
    });
}

/// A single-command operation running on a filesystem. It is
/// released when dropped (also if the task ends early).
pub(super) struct Busy {
    pub(super) ui: Rc<Ui>,
    pub(super) key: String,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.ui.busy.borrow_mut().remove(&self.key);
    }
}

/// `None` (and a warning) if an identical one is already running on that filesystem.
pub(super) fn begin(ui: &Rc<Ui>, uuid: &str, what: &str, message: &str) -> Option<Busy> {
    let key = format!("{uuid} {what}");
    if ui.busy.borrow_mut().insert(key.clone()) {
        Some(Busy { ui: ui.clone(), key })
    } else {
        ui.toasts.add_toast(adw::Toast::new(message));
        None
    }
}

/// Reads /sys right now (not the data from the last periodic read), to verify the
/// result of an operation.
pub(super) async fn fresh_fs(uuid: &str) -> Option<Filesystem> {
    let root = sysfs::root();
    let uuid = uuid.to_string();
    gio::spawn_blocking(move || sysfs::scan(&root)).await.ok()?.into_iter().find(|f| f.uuid == uuid)
}

pub(super) fn quota_command(ui: &Rc<Ui>, uuid: &str, cmd: &'static str, done: &'static str) {
    let Some(helper) = root(ui) else { return };
    let Some(mount) = current_fs(ui, uuid).and_then(|f| f.mounts.first().cloned()) else { return };
    let Some(busy) = begin(ui, uuid, "quota", crate::i18n::tr("A quota change is already in progress on this filesystem")) else { return };
    let (ui, uuid) = (ui.clone(), uuid.to_string());
    glib::spawn_future_local(async move {
        let _busy = busy;
        let msg = match helper.run("quota", &[cmd, &uuid, &mount], None, |_| {}).await {
            // “rescan” only starts it (in the background): that is what is reported
            Ok(()) if cmd == "rescan" => done.to_string(),
            // Enable or disable: /sys is checked to confirm it changed
            Ok(()) => {
                // If unknown (neither enabled nor disabled), it is not assumed to be done
                let now = fresh_fs(&uuid).await.and_then(|f| f.quota.known());
                match crate::storage_ui::quota_outcome(cmd, now) {
                    Ok(m) | Err(m) => m,
                }
            }
            Err(e) => e,
        };
        ui.toasts.add_toast(adw::Toast::new(&msg));
        refresh(&ui, Reason::Rebuild);
    });
}

pub(super) fn subvol_for(ui: &Rc<Ui>, uuid: &str) -> Rc<crate::subvol_ui::SubvolView> {
    if let Some(v) = ui.subvols.borrow().get(uuid) {
        return v.clone();
    }
    let v = crate::subvol_ui::SubvolView::new(management::controls(ui, uuid));
    for b in [&v.show_all, &v.refresh] {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        b.connect_clicked(move |_| load_subvolumes(&ui, &uuid));
    }
    ui.subvols.borrow_mut().insert(uuid.to_string(), v.clone());
    v
}

/// Reads the subvolume list. If there was already one, it stays visible
/// meanwhile; if the result of an earlier read arrives, it is discarded.
pub(super) fn load_subvolumes(ui: &Rc<Ui>, uuid: &str) {
    use crate::subvol_ui::State;
    let Some(helper) = root(ui) else { return };
    let Some(f) = current_fs(ui, uuid) else { return };
    let Some(mount) = f.mounts.first().cloned() else { return };
    let v = subvol_for(ui, uuid);
    let generation = v.generation.next();
    v.loading.set(true);
    v.dirty.set(false);
    if !matches!(*v.state.borrow(), State::Loaded(_)) {
        v.state.replace(State::Loading);
    }
    v.render(&f);
    let (ui, uuid) = (ui.clone(), uuid.to_string());
    glib::spawn_future_local(async move {
        let result = crate::subvol::list(&helper, &uuid, &mount).await;
        if !v.generation.is_current(generation) {
            return;
        }
        v.loading.set(false);
        let (state, error) = crate::subvol_ui::after_load(&v.state.borrow(), result);
        v.state.replace(state);
        if let Some(e) = error {
            ui.toasts.add_toast(adw::Toast::new(&crate::trf!("Could not reload the subvolume list: {e}", e = e)));
        }
        if let Some(f) = current_fs(&ui, &uuid) {
            v.render(&f);
        }
    });
}

pub(super) fn folder_compression(ui: &Rc<Ui>, uuid: &str) {
    let Some(f) = current_fs(ui, uuid) else { return };
    let chooser = gtk::FileDialog::builder().title(crate::i18n::tr("Choose a folder")).modal(true).build();
    if let Some(m) = f.mounts.first() {
        chooser.set_initial_folder(Some(&gio::File::for_path(m)));
    }
    let (ui, uuid) = (ui.clone(), uuid.to_string());
    glib::spawn_future_local(async move {
        let Ok(file) = chooser.select_folder_future(Some(&ui.window)).await else { return };
        let Some(path) = file.path().and_then(|p| p.to_str().map(str::to_string)) else { return };
        let current = crate::storage_ui::read_compression(&path).await;
        let values = ["", "zstd", "lzo", "zlib", "none"];
        let labels = [crate::i18n::tr("Mount setting"), "zstd", "lzo", "zlib", crate::i18n::tr("None")];
        let selected = current
            .as_deref()
            .ok()
            .and_then(|c| values.iter().position(|v| *v == c))
            .unwrap_or(0);
        let combo = adw::ComboRow::builder()
            .title(crate::i18n::tr("Compression"))
            .model(&gtk::StringList::new(&labels))
            .selected(selected as u32)
            .build();
        let fields = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        fields.append(&combo);
        let now = match current.as_deref() {
            Err(e) => crate::trf!("Could not read the current setting ({e}).", e = e),
            Ok("") => crate::i18n::tr("It currently uses the mount setting.").to_string(),
            Ok(c) => crate::trf!("It currently has its own setting: {c}.", c = c),
        };
        let dialog = adw::AlertDialog::new(
            Some(&crate::trf!("Compression of “{path}”", path = path)),
            Some(&crate::trf!("{now} The change only affects future writes. “None” disables compression even if the mount enables it.", now = now)),
        );
        dialog.add_responses(&[("cancel", crate::i18n::tr("_Cancel")), ("apply", crate::i18n::tr("_Apply"))]);
        dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("apply"));
        dialog.set_close_response("cancel");
        dialog.set_extra_child(Some(&fields));
        if dialog.choose_future(Some(&ui.window)).await != "apply" {
            return;
        }
        let value = values[combo.selected() as usize];
        let Some(helper) = root(&ui) else { return };
        let Some(_busy) = begin(&ui, &uuid, "compression", crate::i18n::tr("A compression change is already in progress on this filesystem")) else { return };
        // The helper checks that the path is still on this filesystem,
        // changes it and returns the resulting value, which is compared with the requested one
        let read_back = Rc::new(RefCell::new(None::<String>));
        let rb = read_back.clone();
        let res = helper
            .run("compression", &[&uuid, &path, value], None, move |block| {
                rb.replace(Some(block.to_string()));
            })
            .await;
        // If the command fails, nothing changed; if it succeeds but cannot be
        // verified, the change was requested and the result is unknown
        let msg = match res {
            Err(e) => crate::trf!("Could not change compression of “{path}”: {e}", path = path, e = e),
            Ok(()) => match crate::storage_ui::compression_outcome(value, read_back.borrow().as_deref()) {
                Ok(()) => crate::trf!("Compression of “{path}”: {arg0}", path = path, arg0 = labels[combo.selected() as usize]),
                Err(e) => crate::trf!("Could not verify compression of “{path}”: {e}", path = path, e = e),
            },
        };
        ui.toasts.add_toast(adw::Toast::new(&msg));
    });
}
