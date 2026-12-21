//! Maintenance routines (systemd timers) of the selected filesystem.
use super::*;

// ── Routines ────────────────────────────────────────────────────────

pub(super) fn routines_for(ui: &Rc<Ui>, uuid: &str) -> Rc<RoutinesView> {
    if let Some(r) = ui.routines.borrow().get(uuid) {
        return r.clone();
    }
    let r = RoutinesView::new();
    // Fixture data: the switches only display
    r.read_only.set(sysfs::fake_mode());
    ui.routines.borrow_mut().insert(uuid.to_string(), r.clone());
    r
}

pub(super) async fn systemd(ui: &Rc<Ui>) -> Result<Systemd, String> {
    if let Some(s) = ui.systemd.borrow().clone() {
        return Ok(s);
    }
    let s = Systemd::connect().await.map_err(|e| e.to_string())?;
    ui.systemd.replace(Some(s.clone()));
    Ok(s)
}

/// Requests a systemd query for a filesystem. Queries are done
/// one at a time (see `query_routines`); if it was already requested, it is not repeated. Whatever
/// is being queried right now for this same filesystem becomes
/// obsolete and is discarded when it arrives.
pub(super) fn refresh_routines(ui: &Rc<Ui>, uuid: &str) {
    let Some(f) = current_fs(ui, uuid) else { return };
    let view = routines_for(ui, uuid);
    view.checked.set(Some(glib::monotonic_time()));
    view.mounts.replace(Some(f.mounts.clone()));
    view.generation.next();
    if ui.systemd_queue.push(uuid.to_string()) {
        let ui = ui.clone();
        glib::spawn_future_local(async move {
            while let Some(uuid) = ui.systemd_queue.pop() {
                query_routines(&ui, &uuid).await;
            }
        });
    }
}

/// A systemd query. If meanwhile another one is requested for the same
/// filesystem, or a switch is changed, the result is discarded.
pub(super) async fn query_routines(ui: &Rc<Ui>, uuid: &str) {
    let Some(f) = current_fs(ui, uuid) else { return };
    let view = routines_for(ui, uuid);
    let generation = view.generation.current();
    let ui = ui.clone();
    let uuid = uuid.to_string();
    let current = |v: &RoutinesView| v.generation.is_current(generation) && v.toggling.get() == 0;
    let sd = match systemd(&ui).await {
        Ok(s) => s,
        Err(e) => {
            if current(&view) {
                view.set_message(crate::i18n::tr("Could not query systemd"), &e);
            }
            return;
        }
    };
    let list = routines::detect(&sd, &f, &sysfs::root()).await;
    if !current(&view) {
        return;
    }
    let toggle: Rc<dyn Fn(String, bool)> = {
        let (ui, uuid, view) = (ui.clone(), uuid.clone(), Rc::downgrade(&view));
        Rc::new(move |timer: String, on: bool| {
            let Some(view) = view.upgrade() else { return };
            // One at a time per unit: if there is already one, this one waits (and if
            // more arrive, only the last one counts)
            if !ui.timer_changes.begin(timer.clone(), on) {
                return;
            }
            // Whatever is being queried right now is from before the change
            view.toggling.set(view.toggling.get() + 1);
            view.generation.next();
            let (ui, uuid) = (ui.clone(), uuid.clone());
            glib::spawn_future_local(async move {
                let mut want = on;
                loop {
                    let res = match root(&ui) {
                        Some(h) => h.run("timer", &[if want { "enable" } else { "disable" }, &timer], None, |_| {}).await,
                        None => Err(crate::i18n::tr("“Maintenance” is locked").into()),
                    };
                    if let Err(e) = res {
                        ui.toasts.add_toast(adw::Toast::new(&crate::trf!("Could not change {timer}: {e}", timer = timer, e = e)));
                    }
                    match ui.timer_changes.next(&timer) {
                        Some(next) => want = next,
                        None => break,
                    }
                }
                view.toggling.set(view.toggling.get() - 1);
                // It is always read again: that way the switch shows the real state
                refresh_routines(&ui, &uuid);
            });
        })
    };
    view.show(&list, toggle);
    // If the last-run warning changes, the view and the sidebar are rebuilt
    let alert = crate::routines_ui::alert_for(&list);
    if *view.alert.borrow() != alert {
        view.alert.replace(alert);
        fill_sidebar(&ui);
    }
}
