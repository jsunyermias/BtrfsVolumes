//! Balance of the selected filesystem: confirmation, cancel and the running session.
use super::*;

// ── Balance ─────────────────────────────────────────────────────────

pub(super) fn balance_for(ui: &Rc<Ui>, uuid: &str) -> Rc<Balance> {
    if let Some(b) = ui.balances.borrow().get(uuid) {
        return b.clone();
    }
    let b = Rc::new(Balance { view: BalanceView::new(), state: RefCell::default() });
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        b.view.start.connect_clicked(move |_| confirm_balance(&ui, &uuid));
    }
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        b.view.follow.connect_clicked(move |_| run_balance(&ui, &uuid, "watch", Vec::new()));
    }
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        b.view.resume.connect_clicked(move |_| run_balance(&ui, &uuid, "resume", Vec::new()));
    }
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        b.view.pause.connect_clicked(move |_| {
            let Some(b) = ui.balances.borrow().get(&uuid).cloned() else { return };
            let sent = b.state.borrow_mut().request("pause");
            if let Err(e) = sent {
                ui.toasts.add_toast(adw::Toast::new(&crate::trf!("Could not pause balance: {e}", e = e)));
            }
            if let Some(f) = current_fs(&ui, &uuid) {
                b.view.update(&b.state.borrow(), f.exclusive_op.as_deref(), true, f.low_unallocated());
            }
        });
    }
    {
        let (ui, uuid) = (ui.clone(), uuid.to_string());
        b.view.cancel.connect_clicked(move |_| confirm_balance_cancel(&ui, &uuid));
    }
    ui.balances.borrow_mut().insert(uuid.to_string(), b.clone());
    b
}

pub(super) fn confirm_balance(ui: &Rc<Ui>, uuid: &str) {
    let Some(f) = current_fs(ui, uuid) else { return };
    let presets: [(&str, u32); 4] = [
        (crate::i18n::tr("Empty only"), 0),
        (crate::i18n::tr("Used < 10%"), 10),
        (crate::i18n::tr("Used < 25%"), 25),
        (crate::i18n::tr("Used < 50%"), 50),
    ];
    let labels: Vec<&str> = presets.iter().map(|p| p.0).collect();
    let usage = adw::ComboRow::builder()
        .title(crate::i18n::tr("Data chunks to compact"))
        .subtitle(crate::i18n::tr("Higher: frees more space and takes longer"))
        .model(&gtk::StringList::new(&labels))
        .selected(1)
        .build();
    let metadata = adw::SwitchRow::builder()
        .title(crate::i18n::tr("Include metadata"))
        .subtitle(crate::i18n::tr("Usually unnecessary"))
        .build();
    let fields = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    fields.append(&usage);
    fields.append(&metadata);
    let dialog = adw::AlertDialog::new(
        Some(&crate::trf!("Start a balance on “{arg0}”?", arg0 = f.title())),
        Some(crate::i18n::tr("Btrfs will move the contents of underused chunks into other chunks and return their space to “unallocated”. It involves intensive disk access and may take a while. The kernel performs it: it continues even if you close the window, and can be paused or cancelled.")),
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
        let pct = presets[usage.selected() as usize].1;
        run_balance(&ui, &uuid, "start", balance::filters(pct, metadata.is_active()));
    });
}

pub(super) fn confirm_balance_cancel(ui: &Rc<Ui>, uuid: &str) {
    let Some(b) = ui.balances.borrow().get(uuid).cloned() else { return };
    let dialog = adw::AlertDialog::new(
        Some(crate::i18n::tr("Cancel balance?")),
        Some(crate::i18n::tr("Data already moved stays where it is; the remaining work will not be done. If it is running, the current chunk finishes before stopping.")),
    );
    dialog.add_responses(&[("keep", crate::i18n::tr("_Continue")), ("cancel", crate::i18n::tr("_Cancel balance"))]);
    dialog.set_response_appearance("cancel", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("keep"));
    dialog.set_close_response("keep");
    let (ui, uuid) = (ui.clone(), uuid.to_string());
    glib::spawn_future_local(async move {
        if dialog.choose_future(Some(&ui.window)).await != "cancel" {
            return;
        }
        // In a session it is sent through it; otherwise (paused), with one of its own
        let in_session = b.state.borrow().control.is_some();
        if in_session {
            let sent = b.state.borrow_mut().request("cancel");
            if let Err(e) = sent {
                ui.toasts.add_toast(adw::Toast::new(&crate::trf!("Could not cancel balance: {e}", e = e)));
            }
            if let Some(f) = current_fs(&ui, &uuid) {
                b.view.update(&b.state.borrow(), f.exclusive_op.as_deref(), true, f.low_unallocated());
            }
        } else {
            run_balance(&ui, &uuid, "cancel", Vec::new());
        }
    });
}

/// Balance session: one password; follows the progress until it finishes,
/// is paused or is cancelled.
pub(super) fn run_balance(ui: &Rc<Ui>, uuid: &str, action: &str, options: Vec<String>) {
    let Some(helper) = root(ui) else { return };
    let Some(f) = current_fs(ui, uuid) else { return };
    let Some(mount) = f.mounts.first().cloned() else { return };
    let b = balance_for(ui, uuid);
    if b.state.borrow().control.is_some() {
        return;
    }
    // Btrfs only does one exclusive operation at a time (it checks this itself too)
    if let Some(why) = crate::balance_ui::blocked(action, f.exclusive_op.as_deref()) {
        ui.toasts.add_toast(adw::Toast::new(&why));
        return;
    }
    let control = Rc::new(Control::default());
    let run = {
        let mut st = b.state.borrow_mut();
        st.control = Some(control.clone());
        st.status = None;
        st.cancel_sent = false;
        st.checked = Some(glib::monotonic_time());
        if action == "start" || action == "resume" {
            st.unallocated_before = f.unallocated();
            // Each run has its identifier: its result is not confused with another
            st.run = Some(glib::uuid_string_random().to_string());
        }
        st.run.clone().unwrap_or_default()
    };
    b.view.update(&b.state.borrow(), f.exclusive_op.as_deref(), true, f.low_unallocated());

    let (ui, action, title, uuid) = (ui.clone(), action.to_string(), f.title(), uuid.to_string());
    glib::spawn_future_local(async move {
        let opts: Vec<&str> = options.iter().map(String::as_str).collect();
        let cancel_seen = Rc::new(std::cell::Cell::new(action == "cancel"));
        let recovering = crate::balance_ui::recovering(&action, &run);
        let seen = Rc::new(std::cell::Cell::new(0usize));
        let res = {
            let fs_uuid = uuid.clone();
            let (ui, b, title, uuid, cancel_seen, seen) = (ui.clone(), b.clone(), title.clone(), uuid.clone(), cancel_seen.clone(), seen.clone());
            balance::session(&helper, &action, &fs_uuid, &mount, &opts, &run, control, move |status| {
                // When collecting an earlier run, a first “running” may
                // belong to another balance: neither its progress nor its state belong to this one
                // (“no balance” and “paused” do count)
                seen.set(seen.get() + 1);
                if !crate::balance_ui::status_is_ours(recovering, seen.get(), status.state) {
                    return;
                }
                if status.cancel_requested {
                    cancel_seen.set(true);
                }
                {
                    let mut st = b.state.borrow_mut();
                    if status.state == balance::State::Running {
                        let op = st.op.get_or_insert_with(|| ui.ops.start(&crate::trf!("Balance of “{title}”", title = title)));
                        let frac = status.fraction();
                        let counter = frac.map(|f| format!("{:.0} %", f * 100.0)).unwrap_or_default();
                        op.progress_fraction(frac, &counter, &crate::balance_ui::progress_text(&status));
                    }
                    st.status = Some(status);
                }
                if let Some(f) = current_fs(&ui, &uuid) {
                    b.view.update(&b.state.borrow(), f.exclusive_op.as_deref(), true, f.low_unallocated());
                }
            })
            .await
        };

        // Freed space: /sys is read again
        let root = sysfs::root();
        let after = gio::spawn_blocking(move || sysfs::scan(&root))
            .await
            .ok()
            .and_then(|l| l.into_iter().find(|f| f.uuid == uuid).and_then(|f| f.unallocated()));

        let finish = res.as_ref().ok().and_then(|f| f.as_ref());
        let (op, last, before) = {
            let mut st = b.state.borrow_mut();
            st.control = None;
            // If the session closed, how it ended is unknown: it stays pending
            if res.as_ref().err().map(String::as_str) != Some(crate::session::CLOSED) {
                let last_state = st.status.as_ref().map(|s| s.state);
                st.session_ended(finish.is_some(), last_state);
            }
            (st.op.take(), st.status.clone(), st.unallocated_before.take())
        };
        // Only what is verified: the btrfs result or its state
        let outcome = crate::balance_ui::outcome(&action, last.as_ref().map(|s| s.state), finish, cancel_seen.get(), before, after);
        let message = match &outcome {
            Ok(t) => t.clone(),
            Err((t, d)) => format!("{t}. {d}"),
        };
        match (&res, op) {
            (Err(e), Some(op)) if e == crate::session::CLOSED => op.warning(
                crate::i18n::tr("Monitoring stopped"),
                crate::i18n::tr("The balance continues in the kernel. Unlock “Maintenance” to resume monitoring."),
            ),
            (Err(e), None) if e == crate::session::CLOSED => {}
            (Err(e), Some(op)) => op.failed(e),
            (Err(e), None) => ui.toasts.add_toast(adw::Toast::new(crate::i18n::tr(e))),
            (Ok(_), Some(op)) => match &outcome {
                Ok(t) => op.done(t),
                Err((t, d)) => op.warning(t, d),
            },
            // The collected result of an earlier run is reported separately
            (Ok(_), None) if recovering && finish.is_some() => {
                ui.toasts.add_toast(adw::Toast::new(&crate::trf!("Previous balance of “{title}”: {message}", title = title, message = message)))
            }
            (Ok(_), None) if crate::balance_ui::announce(&action, finish.is_some()) => ui.toasts.add_toast(adw::Toast::new(&message)),
            (Ok(_), None) => {}
        }
        if res.is_ok() && crate::balance_ui::announce(&action, finish.is_some()) {
            b.state.borrow_mut().last_result = Some(message);
        }
        // Make the view and the sidebar reflect the new state of /sys
        refresh(&ui, Reason::Rebuild);
    });
}
