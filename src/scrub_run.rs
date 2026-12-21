//! Scrub of the selected filesystem: confirmation and the running session.
use super::*;

/// The scrub of a filesystem (created the first time, with its buttons).
pub(super) fn scrub_for(ui: &Rc<Ui>, uuid: &str) -> Rc<Scrub> {
    if let Some(s) = ui.scrubs.borrow().get(uuid) {
        return s.clone();
    }
    let scrub = Rc::new(Scrub { view: ScrubView::new(), state: RefCell::default() });
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        scrub.view.query.connect_clicked(move |_| run_session(&ui, &uuid, "watch", Vec::new()));
    }
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        scrub.view.start.connect_clicked(move |_| confirm_start(&ui, &uuid));
    }
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        scrub.view.resume.connect_clicked(move |_| run_session(&ui, &uuid, "resume", Vec::new()));
    }
    {
        let (s, ui) = (Rc::downgrade(&scrub), Rc::downgrade(ui));
        scrub.view.stop.connect_clicked(move |b| {
            let Some(s) = s.upgrade() else { return };
            // If the command does not arrive, this is reported and the button becomes available again
            let sent = s.state.borrow().control.as_ref().map(|c| c.cancel());
            match sent {
                Some(Ok(())) => b.set_sensitive(false),
                Some(Err(e)) => {
                    if let Some(ui) = ui.upgrade() {
                        ui.toasts.add_toast(adw::Toast::new(&crate::trf!("Could not stop scrub: {e}", e = e)));
                    }
                }
                None => {}
            }
        });
    }
    management::add_scrub_limit(ui, uuid, &scrub.view.group);
    ui.scrubs.borrow_mut().insert(uuid.to_string(), scrub.clone());
    scrub
}

pub(super) fn confirm_start(ui: &Rc<Ui>, uuid: &str) {
    let Some(f) = current_fs(ui, uuid) else { return };
    let read_only = adw::SwitchRow::builder()
        .title(crate::i18n::tr("Check only"))
        .subtitle(crate::i18n::tr("Does not try to repair damaged data"))
        .build();
    let fields = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    fields.append(&read_only);
    let dialog = adw::AlertDialog::new(
        Some(&crate::trf!("Start a scrub on “{arg0}”?", arg0 = f.title())),
        Some(crate::i18n::tr("Btrfs will read all data and metadata on the devices. This may take hours and involves intensive disk access. The kernel performs it: it continues even if you close the window, and can be stopped and resumed.")),
    );
    dialog.add_responses(&[("cancel", crate::i18n::tr("_Cancel")), ("start", crate::i18n::tr("_Start"))]);
    dialog.set_response_appearance("start", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("start"));
    dialog.set_close_response("cancel");
    dialog.set_extra_child(Some(&fields));
    let (ui, uuid) = (ui.clone(), uuid.to_string());
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&ui.window)).await != "start" {
            return;
        }
        let opts = if read_only.is_active() { vec!["-r".to_string()] } else { Vec::new() };
        run_session(&ui, &uuid, "start", opts);
    });
}

/// A scrub job through the administrator session: follows the state until
/// the scrub is no longer running.
pub(super) fn run_session(ui: &Rc<Ui>, uuid: &str, action: &str, options: Vec<String>) {
    let Some(helper) = root(ui) else { return };
    let Some(f) = current_fs(ui, uuid) else { return };
    let Some(mount) = f.mounts.first().cloned() else { return };
    let scrub = scrub_for(ui, uuid);
    if scrub.state.borrow().control.is_some() {
        return;
    }
    // Nothing incompatible running (btrfs checks it too)
    if action != "watch" {
        let why = crate::scrub_ui::blocked(&scrub.state.borrow(), f.exclusive_op.as_deref());
        if let Some(why) = why {
            ui.toasts.add_toast(adw::Toast::new(&why));
            return;
        }
    }
    let control = Rc::new(Control::default());
    let before = {
        let mut st = scrub.state.borrow_mut();
        st.control = Some(control.clone());
        st.checked = Some(glib::monotonic_time());
        st.status.clone()
    };
    scrub.view.update(&scrub.state.borrow(), true);

    let (ui, action, title, uuid) = (ui.clone(), action.to_string(), f.title(), uuid.to_string());
    glib::spawn_future_local(async move {
        let opts: Vec<&str> = options.iter().map(String::as_str).collect();
        let res = {
            let (ui, scrub, title) = (ui.clone(), scrub.clone(), title.clone());
            scrub::session(&helper, &action, &uuid, &mount, &opts, control, move |status| {
                let (was_running, had_errors) = {
                    let st = scrub.state.borrow();
                    (st.running(), st.status.as_ref().is_some_and(|s| s.has_errors()))
                };
                let running = status.state == State::Running;
                {
                    let mut st = scrub.state.borrow_mut();
                    if running {
                        let op = st.op.get_or_insert_with(|| ui.ops.start(&crate::trf!("Scrub of “{title}”", title = title)));
                        let frac = status.fraction();
                        let counter = frac.map(|f| format!("{:.0} %", f * 100.0)).unwrap_or_default();
                        op.progress_fraction(frac, &counter, &crate::scrub_ui::progress_text(&status));
                    }
                    st.status = Some(status);
                }
                scrub.view.update(&scrub.state.borrow(), true);
                // Sidebar and warnings only when something they show changes
                let has_errors = scrub.state.borrow().status.as_ref().is_some_and(|s| s.has_errors());
                if running != was_running || has_errors != had_errors {
                    fill_sidebar(&ui);
                }
            })
            .await
        };

        let (op, last) = {
            let mut st = scrub.state.borrow_mut();
            st.control = None;
            (st.op.take(), st.status.clone())
        };
        match (&res, op) {
            // The session was closed: the scrub continues in the kernel; following
            // resumes on unlock (the session warning is shown separately)
            (Err(e), Some(op)) if e == crate::session::CLOSED => op.warning(
                crate::i18n::tr("Monitoring stopped"),
                crate::i18n::tr("The scrub continues in the kernel. Unlock “Maintenance” to resume monitoring."),
            ),
            (Err(e), None) if e == crate::session::CLOSED => {}
            (Err(e), Some(op)) => op.failed(e),
            (Err(e), None) => ui.toasts.add_toast(adw::Toast::new(crate::i18n::tr(e))),
            (Ok(()), Some(op)) => match last.as_ref().map(|s| s.state) {
                Some(State::Finished) => match crate::scrub_ui::finished_outcome(last.as_ref().unwrap()) {
                    Ok(text) => op.done(text),
                    // With errors, or without knowing whether there were any: never as a success
                    Err((title, detail)) => op.warning(title, &detail),
                },
                Some(State::Aborted) => op.done(crate::i18n::tr("Stopped; can be resumed")),
                Some(State::Interrupted) => op.done(crate::i18n::tr("Interrupted; can be resumed")),
                // How it ended could not be read: not a success either
                _ => op.warning(crate::i18n::tr("No longer running"), crate::i18n::tr("Could not read the outcome. Check scrub status.")),
            },
            // Started or resumed, and already finished before it was seen running
            // (a small filesystem): how it ended is reported, verified
            (Ok(()), None) if action != "watch" => {
                let text = match last.as_ref().filter(|s| s.state == State::Finished) {
                    Some(s) => match crate::scrub_ui::finished_outcome(s) {
                        Ok(t) => t.to_string(),
                        Err((t, d)) => format!("{t}. {d}"),
                    },
                    None => crate::i18n::tr("The scrub is no longer running; check its status").to_string(),
                };
                ui.toasts.add_toast(adw::Toast::new(&text));
            }
            (Ok(()), None) => {}
        }
        let mounted = current_fs(&ui, &uuid).is_some_and(|f| !f.mounts.is_empty());
        scrub.view.update(&scrub.state.borrow(), mounted);
        // The periodic query does not rebuild the view if nothing changed
        let changed = scrub.state.borrow().status != before;
        if changed {
            fill_sidebar(&ui);
        }
    });
}
