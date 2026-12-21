//! Main window: sidebar with the mounted Btrfs filesystems
//! and, on the right, the overview of the selected one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::balance;
use crate::balance_ui::{Balance, BalanceView};
use crate::ops::Ops;
use crate::routines;
use crate::routines_ui::RoutinesView;
use crate::systemd::Systemd;
use crate::overview;
use crate::refresh::{Coalescer, Queue, Reason};
use crate::scrub::{self, Control, State};
use crate::scrub_ui::{Scrub, ScrubState, ScrubView};
use crate::sysfs::{self, Filesystem};

#[path = "sidebar.rs"]
mod sidebar;
#[allow(unused_imports)]
pub(crate) use sidebar::*;
#[path = "scrub_run.rs"]
mod scrub_run;
#[allow(unused_imports)]
pub(crate) use scrub_run::*;
#[path = "storage.rs"]
mod storage;
#[allow(unused_imports)]
pub(crate) use storage::*;
#[path = "routines_run.rs"]
mod routines_run;
#[allow(unused_imports)]
pub(crate) use routines_run::*;
#[path = "balance_run.rs"]
mod balance_run;
#[allow(unused_imports)]
pub(crate) use balance_run::*;

#[path = "management.rs"]
mod management;
#[path = "check_ui.rs"]
mod check_ui;

pub struct Ui {
    pub window: adw::ApplicationWindow,
    split: adw::NavigationSplitView,
    list: gtk::ListBox,
    title: adw::WindowTitle,
    stack: gtk::Stack,
    header: adw::HeaderBar,
    switcher: adw::ViewSwitcher,
    switcher_bar: adw::ViewSwitcherBar,
    /// Status, Management and Maintenance tabs; each with its view inside
    info_bin: adw::Bin,
    manage_bin: adw::Bin,
    maint_bin: adw::Bin,
    view_stack: adw::ViewStack,
    toasts: adw::ToastOverlay,
    /// Operations indicator (at the foot of the sidebar; with the window
    /// collapsed, at the foot of the window)
    ops: Rc<Ops>,
    sidebar_overlay: gtk::Overlay,
    window_overlay: gtk::Overlay,
    /// Scrub of each filesystem, by UUID
    scrubs: RefCell<HashMap<String, Rc<Scrub>>>,
    /// Balance of each filesystem, by UUID
    balances: RefCell<HashMap<String, Rc<Balance>>>,
    /// Routines of each filesystem, by UUID
    routines: RefCell<HashMap<String, Rc<RoutinesView>>>,
    /// Subvolume list of each filesystem, by UUID
    subvols: RefCell<HashMap<String, Rc<crate::subvol_ui::SubvolView>>>,
    systemd: RefCell<Option<Systemd>>,
    /// Single-command changes in progress (“UUID quotas”, “UUID compression”):
    /// another identical one is not started on the same filesystem until it ends
    busy: RefCell<std::collections::HashSet<String>>,
    /// Pending systemd queries (by UUID): one at a time, without duplicates
    systemd_queue: Queue<String>,
    /// Timer changes in progress: one at a time per unit
    timer_changes: crate::refresh::PerKey<String, bool>,
    /// Administrator session (one password) that unlocks “Maintenance”
    root: RefCell<Option<Rc<crate::session::RootHelper>>>,
    unlocking: std::cell::Cell<bool>,
    lock_page: adw::StatusPage,
    /// What was read last time (so the view is not rebuilt if nothing changed).
    filesystems: RefCell<Vec<Filesystem>>,
    /// A single read of /sys at a time (requests made meanwhile are merged)
    scan: Coalescer,
    /// While a read is being applied (the rest is queried afterwards, all at once)
    in_scan: std::cell::Cell<bool>,
    /// Sidebar rows (UUID, row, icons on the right), to
    /// update them in place if the filesystems are the same
    sidebar_rows: RefCell<Vec<VolumeRow>>,
    /// UUID of the selected filesystem.
    selected: RefCell<Option<String>>,
    /// The one shown now and its scroll position (to keep it when rebuilding the view)
    shown: RefCell<Option<String>>,
    /// Scroller of each tab (0 = Status, 1 = Maintenance, 2 = Management). It is always the
    /// same one: when the view is rebuilt only its content changes, so it keeps the
    /// scroll position without jumps.
    scrollers: [gtk::ScrolledWindow; 3],
    /// While the sidebar is being rebuilt (so as not to rebuild the view twice)
    filling: std::cell::Cell<bool>,
}

/// How often the state is read again while the window is open.
const REFRESH_SECONDS: u32 = 5;

pub fn build(app: &adw::Application) {
    // ── Sidebar ─────────────────────────────────────────────────────
    let list = gtk::ListBox::new();
    list.add_css_class("navigation-sidebar");

    let menu = gio::Menu::new();
    menu.append(Some(crate::i18n::tr("Check unmounted filesystem…")), Some("win.check-unmounted"));
    menu.append_submenu(Some(crate::i18n::tr("Appearance")), &crate::appearance::menu());
    menu.append_submenu(Some(crate::i18n::tr("Language")), &crate::i18n::language_menu());
    menu.append(Some(crate::i18n::tr("Keyboard shortcuts")), Some("win.show-help-overlay"));
    menu.append(Some(crate::i18n::tr("About btrfs Volumes")), Some("win.about"));
    let main_menu = gtk::PopoverMenu::from_model(Some(&menu));
    crate::i18n::limit_submenu(&main_menu, crate::i18n::tr("Language"), 13);
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text(crate::i18n::tr("Main menu"))
        .popover(&main_menu)
        .primary(true)
        .build();
    let sidebar_header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new(crate::app_name(), ""))
        .build();
    sidebar_header.pack_end(&menu_btn);
    let sidebar_view = adw::ToolbarView::new();
    sidebar_view.add_top_bar(&sidebar_header);
    let sidebar_overlay = gtk::Overlay::new();
    sidebar_overlay.set_child(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build(),
    ));
    sidebar_view.set_content(Some(&sidebar_overlay));
    let sidebar_page = adw::NavigationPage::builder()
        .title(crate::app_name())
        .child(&sidebar_view)
        .build();

    // ── Content ─────────────────────────────────────────────────────
    let title = adw::WindowTitle::new("", "");
    // Three tabs, with the switcher at the top (or at the bottom, with a narrow window)
    let info_bin = adw::Bin::new();
    let manage_bin = adw::Bin::new();
    let maint_bin = adw::Bin::new();
    let view_stack = adw::ViewStack::new();
    view_stack.add_titled_with_icon(&info_bin, Some("info"), crate::i18n::tr("Status"), "drive-harddisk-symbolic");
    view_stack.add_titled_with_icon(&manage_bin, Some("manage"), crate::i18n::tr("Management"), "folder-symbolic");
    view_stack.add_titled_with_icon(&maint_bin, Some("maint"), crate::i18n::tr("Maintenance"), "emblem-system-symbolic");
    let switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let switcher_bar = adw::ViewSwitcherBar::builder().stack(&view_stack).build();
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();

    let empty = adw::StatusPage::builder()
        .icon_name("drive-harddisk-symbolic")
        .title(crate::i18n::tr("No mounted Btrfs filesystems"))
        .description(crate::i18n::tr("When you mount one, it will appear here."))
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&view_stack, Some("fs"));
    stack.add_named(&empty, Some("empty"));

    let content_view = adw::ToolbarView::new();
    content_view.add_top_bar(&header);
    content_view.set_content(Some(&stack));
    content_view.add_bottom_bar(&switcher_bar);
    let content_page = adw::NavigationPage::builder()
        .title(crate::i18n::tr("Status"))
        .child(&content_view)
        .build();

    let split = adw::NavigationSplitView::builder()
        .sidebar(&sidebar_page)
        .content(&content_page)
        .build();

    let ops = Ops::new();
    sidebar_overlay.add_overlay(ops.widget());
    let window_overlay = gtk::Overlay::new();
    window_overlay.set_child(Some(&split));
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&window_overlay));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(crate::app_name())
        .default_width(960)
        .default_height(680)
        .width_request(360)
        .height_request(294)
        .content(&toasts)
        .build();
    // The other applications of the project, after this one's own item
    if let Some(related) = crate::related::install(&window, crate::APP_ID) {
        menu.insert_section(1, None, &related);
    }
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        790.0,
        adw::LengthUnit::Sp,
    ));
    bp.add_setter(&split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    let ui = Rc::new(Ui {
        window,
        split,
        list,
        title,
        stack,
        header,
        switcher,
        switcher_bar,
        info_bin,
        manage_bin,
        maint_bin,
        view_stack,
        toasts,
        ops,
        sidebar_overlay,
        window_overlay,
        scrubs: RefCell::default(),
        balances: RefCell::default(),
        routines: RefCell::default(),
        subvols: RefCell::default(),
        systemd: RefCell::default(),
        busy: RefCell::default(),
        systemd_queue: Queue::default(),
        timer_changes: Default::default(),
        root: RefCell::default(),
        unlocking: std::cell::Cell::new(false),
        lock_page: if sysfs::fake_mode() {
            // Fixture data: query only, without an unlock button
            adw::StatusPage::builder()
                .icon_name("system-lock-screen-symbolic")
                .title(crate::i18n::tr("Simulated data: read-only"))
                .description(crate::i18n::tr("With BTRFS_GTK_ROOT, the app displays data from that path, not the live system: it does not ask for a password or change anything."))
                .build()
        } else {
            let button = gtk::Button::builder()
                .label(crate::i18n::tr("Unlock"))
                .halign(gtk::Align::Center)
                .css_classes(["pill", "suggested-action"])
                .action_name("win.unlock")
                .build();
            adw::StatusPage::builder()
                .icon_name("system-lock-screen-symbolic")
                .title(crate::i18n::tr("Maintenance requires administrator permissions"))
                .description(crate::i18n::tr("Unlocking asks for your password once. It applies to this entire tab while the app is open."))
                .child(&button)
                .build()
        },
        filesystems: RefCell::default(),
        scan: Coalescer::default(),
        in_scan: std::cell::Cell::new(false),
        sidebar_rows: RefCell::default(),
        selected: RefCell::default(),
        shown: RefCell::default(),
        scrollers: std::array::from_fn(|_| {
            // With its own viewport, also fixed: otherwise the scroller would create a
            // new one with each content and the scroll position would be reset
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&gtk::Viewport::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>))
                .build()
        }),
        filling: std::cell::Cell::new(false),
    });

    {
        let ui2 = ui.clone();
        ui.list.connect_row_selected(move |_, row| {
            mark_current(&ui2);
            let Some(row) = row else { return };
            let uuid = ui2.filesystems.borrow().get(row.index() as usize).map(|f| f.uuid.clone());
            if let Some(uuid) = uuid {
                ui2.selected.replace(Some(uuid));
                if !ui2.filling.get() {
                    show_selected(&ui2);
                }
            }
        });
    }
    {
        let ui2 = ui.clone();
        ui.list.connect_row_activated(move |_, _| ui2.split.set_show_content(true));
    }
    {
        let ui2 = ui.clone();
        ui.split.connect_collapsed_notify(move |_| mark_current(&ui2));
    }

    add_actions(&ui);
    {
        let ui2 = ui.clone();
        ui.split.connect_collapsed_notify(move |_| {
            place_ops_indicator(&ui2);
            place_switcher(&ui2);
        });
    }
    place_switcher(&ui);
    {
        // When “Maintenance” is opened while locked, the password is asked for (once per session)
        let ui2 = ui.clone();
        ui.view_stack.connect_visible_child_name_notify(move |s| {
            if matches!(s.visible_child_name().as_deref(), Some("maint" | "manage")) {
                unlock(&ui2);
            }
        });
    }
    refresh(&ui, Reason::Rebuild);

    // Periodic read: it is cheap (only /sys and /proc) and that way the
    // changes of a balance or of a disk appearing or disappearing are shown. Afterwards
    // what does not come from /sys (timers and, with the session open,
    // scrub and balance) is queried when due, even if /sys has not changed.
    {
        let weak = Rc::downgrade(&ui);
        glib::timeout_add_seconds_local(REFRESH_SECONDS, move || {
            let Some(ui) = weak.upgrade() else { return glib::ControlFlow::Break };
            if ui.window.is_visible() {
                refresh(&ui, Reason::Periodic);
            }
            glib::ControlFlow::Continue
        });
    }

    ui.window.present();
}

/// Reads /sys and applies what was read. There is only one read at a time: whatever is
/// requested meanwhile is merged into one more read, when it ends (that way a stale
/// result never arrives after a new one).
fn refresh(ui: &Rc<Ui>, reason: Reason) {
    if ui.scan.request(reason) {
        scan(ui.clone(), reason);
    }
}

fn scan(ui: Rc<Ui>, reason: Reason) {
    let root = sysfs::root();
    glib::spawn_future_local(async move {
        if let Ok(list) = gio::spawn_blocking(move || sysfs::scan(&root)).await {
            let changed = *ui.filesystems.borrow() != list;
            if changed {
                ui.filesystems.replace(list);
            }
            if changed || reason >= Reason::Rebuild {
                ui.in_scan.set(true);
                fill_sidebar(&ui);
                ui.in_scan.set(false);
            }
        }
        // What does not come from /sys, when due (with F5, right away)
        follow_up(&ui, reason == Reason::Full);
        if let Some(next) = ui.scan.finish() {
            scan(ui, next);
        }
    });
}

/// Queries what does not come from /sys: the timers of the selected one and, with the
/// administrator session open, scrub and balance. `full` (F5): the
/// scope is in `refresh::scope`.
fn follow_up(ui: &Rc<Ui>, force: bool) {
    let selected = ui.selected.borrow().clone();
    let list = ui.filesystems.borrow().clone();
    for f in &list {
        follow_up_fs(ui, f, selected.as_deref() == Some(f.uuid.as_str()), force);
    }
}

fn follow_up_fs(ui: &Rc<Ui>, f: &Filesystem, selected: bool, full: bool) {
    use crate::refresh::Scope;
    let now = glib::monotonic_time();
    let scope = crate::refresh::scope(selected, full);
    let force = scope == Scope::Now;
    if scope == Scope::Invalidate {
        // F5 with another one selected: this one's data is read as soon as it is selected
        routines_for(ui, &f.uuid).checked.set(None);
        scrub_for(ui, &f.uuid).state.borrow_mut().checked = None;
        subvol_for(ui, &f.uuid).dirty.set(true);
    }
    if selected && routines_for(ui, &f.uuid).should_refresh(&f.mounts, now, force) {
        refresh_routines(ui, &f.uuid);
    }
    if root(ui).is_none() || f.mounts.is_empty() {
        return;
    }
    // A running balance (visible in /sys) that nobody is following, whichever one is
    // selected: for example, one that was being followed when the session closed, or one
    // started from outside
    if balance_for(ui, &f.uuid).state.borrow().should_follow(f.exclusive_op.as_deref(), now, force) {
        run_balance(ui, &f.uuid, "watch", Vec::new());
    }
    // The scrub is only visible as root: that of the selected one, when due (or right away, with F5)
    if selected && scrub_for(ui, &f.uuid).state.borrow().should_query(now, force) {
        run_session(ui, &f.uuid, "watch", Vec::new());
    }
    let sv = subvol_for(ui, &f.uuid);
    if selected && !sv.loading.get() && (force || sv.needs_load()) {
        load_subvolumes(ui, &f.uuid);
    }
}

fn show_selected(ui: &Rc<Ui>) {
    let Some(f) = ui.selected.borrow().clone().and_then(|u| current_fs(ui, &u)) else { return };
    let f = &f;
    ui.title.set_title(&f.title());
    ui.title.set_subtitle(if f.label.is_empty() { "" } else { f.mounts.first().map(String::as_str).unwrap_or("") });
    // Same filesystem with new data: the scroll position of each tab
    // is kept. It is read before building the new views, which
    // take the scrub groups away from the old ones and would make it shrink.
    let same = ui.shown.borrow().as_deref() == Some(f.uuid.as_str());
    ui.shown.replace(Some(f.uuid.clone()));

    let scrub = scrub_for(ui, &f.uuid);
    scrub.view.update(&scrub.state.borrow(), !f.mounts.is_empty());
    let balance = balance_for(ui, &f.uuid);
    balance.view.update(&balance.state.borrow(), f.exclusive_op.as_deref(), !f.mounts.is_empty(), f.low_unallocated());
    let routines = routines_for(ui, &f.uuid);
    let busy = ui.busy.borrow().contains(&format!("{} manage", f.uuid));
    let pages = overview::build(
        f,
        &scrub.view.group,
        scrub.state.borrow().status.as_ref(),
        &balance.view.group,
        &routines.group,
        routines.alert.borrow().as_ref(),
        &management::device_actions(ui, f, busy),
        busy,
    );
    ui.view_stack.page(&ui.manage_bin).set_needs_attention(f.quota.enabled().is_some_and(|q| q.inconsistent));
    let attention = f.low_unallocated()
        || routines.alert.borrow().is_some()
        || scrub.state.borrow().status.as_ref().is_some_and(|s| s.has_errors());
    ui.view_stack.page(&ui.maint_bin).set_needs_attention(attention);
    place_view(&ui.manage_bin, &ui.scrollers[2], &management::view(ui, f), !same);
    place_view(&ui.info_bin, &ui.scrollers[0], &pages.info, !same);
    // “Maintenance” only with the administrator session open
    if root(ui).is_some() {
        place_view(&ui.maint_bin, &ui.scrollers[1], &pages.maintenance, !same);
    } else {
        if ui.lock_page.parent().is_some() && ui.maint_bin.child().as_ref() != Some(ui.lock_page.upcast_ref()) {
            if let Some(b) = ui.lock_page.parent().and_downcast::<adw::Bin>() {
                b.set_child(None::<&gtk::Widget>);
            }
        }
        ui.maint_bin.set_child(Some(&ui.lock_page));
    }
    ui.stack.set_visible_child_name("fs");
    // When another one is selected (or on unlock), its data is queried right away, without waiting for
    // the next read. If it comes from a read, that read does it when it ends.
    if !ui.in_scan.get() {
        follow_up_fs(ui, f, true, false);
    }
}

/// Puts the new content of a tab in its scroller. The scroller is always
/// the same one, so it keeps the scroll position (except with another
/// filesystem: `reset`, and it goes back to the top).
fn place_view(bin: &adw::Bin, scroller: &gtk::ScrolledWindow, content: &adw::Clamp, reset: bool) {
    if let Some(viewport) = scroller.child().and_downcast::<gtk::Viewport>() {
        viewport.set_child(Some(content));
    }
    if reset {
        scroller.vadjustment().set_value(0.0);
    }
    if bin.child().as_ref() != Some(scroller.upcast_ref()) {
        bin.set_child(Some(scroller));
    }
}

/// With a wide window, the tab switcher goes in the header; with a
/// narrow one, at the bottom, and the title returns to the header.
fn place_switcher(ui: &Rc<Ui>) {
    let narrow = ui.split.is_collapsed();
    ui.switcher_bar.set_reveal(narrow);
    if narrow {
        ui.header.set_title_widget(Some(&ui.title));
    } else {
        ui.header.set_title_widget(Some(&ui.switcher));
    }
}

/// Indicator in the sidebar or, with the window collapsed, over the window.
fn place_ops_indicator(ui: &Rc<Ui>) {
    let w = ui.ops.widget();
    if let Some(parent) = w.parent().and_downcast::<gtk::Overlay>() {
        parent.remove_overlay(w);
    }
    if ui.split.is_collapsed() {
        ui.window_overlay.add_overlay(w);
    } else {
        ui.sidebar_overlay.add_overlay(w);
    }
}

fn current_fs(ui: &Ui, uuid: &str) -> Option<Filesystem> {
    ui.filesystems.borrow().iter().find(|f| f.uuid == uuid).cloned()
}

// ── Administrator session ───────────────────────────────────────────

/// The administrator session, if open.
fn root(ui: &Ui) -> Option<Rc<crate::session::RootHelper>> {
    ui.root.borrow().clone().filter(|h| h.alive())
}

fn unlock(ui: &Rc<Ui>) {
    let ui = ui.clone();
    glib::spawn_future_local(async move { ensure_session(&ui).await });
}

/// Device actions can await authorization without switching tabs.
async fn ensure_session(ui: &Rc<Ui>) {
    if sysfs::fake_mode() || root(ui).is_some() || ui.unlocking.replace(true) {
        return;
    }
    let res = crate::session::RootHelper::start().await;
    ui.unlocking.set(false);
    match res {
        Ok(h) => {
            let (weak, me) = (Rc::downgrade(ui), Rc::downgrade(&h));
            h.set_on_exit(move || {
                let Some(ui) = weak.upgrade() else { return };
                // Only if it is the current session (not an earlier one that ends late)
                let current = ui.root.borrow().as_ref().is_some_and(|r| std::rc::Weak::ptr_eq(&Rc::downgrade(r), &me));
                if !current {
                    return;
                }
                ui.root.replace(None);
                session_lost(&ui);
                ui.toasts.add_toast(adw::Toast::new(crate::i18n::tr("The administrator session has closed: “Maintenance” is locked again")));
                fill_sidebar(&ui);
            });
            // A command to a running job that could not be carried out
            // (for example, stopping a scrub on a path that is no longer its own)
            let weak = Rc::downgrade(ui);
            h.set_on_notice(move |text| {
                if let Some(ui) = weak.upgrade() {
                    ui.toasts.add_toast(adw::Toast::new(text));
                }
            });
            ui.root.replace(Some(h));
            show_selected(ui);
            // Balances running on the other filesystems
            follow_up(ui, false);
        }
        // The session already gives its errors translated
        Err(e) if e == crate::i18n::tr("Authentication cancelled") => {}
        Err(e) => ui.toasts.add_toast(adw::Toast::new(&e)),
    }
}

/// The administrator session was closed: whatever was being followed is no longer
/// valid. On the next unlock everything is queried again (and the scrub or
/// balance still running are followed again).
fn session_lost(ui: &Rc<Ui>) {
    for s in ui.scrubs.borrow().values() {
        s.state.borrow_mut().session_lost();
    }
    for b in ui.balances.borrow().values() {
        b.state.borrow_mut().session_lost();
    }
    for v in ui.subvols.borrow().values() {
        v.session_lost();
    }
}

fn add_actions(ui: &Rc<Ui>) {
    crate::appearance::install(&ui.window, &ui.toasts);
    crate::i18n::install_action(&ui.window, &ui.toasts);
    let refresh_action = gio::SimpleAction::new("refresh", None);
    {
        let ui2 = ui.clone();
        // F5: everything that can be read with the current permissions, without clearing
        // what is shown first
        refresh_action.connect_activate(move |_, _| refresh(&ui2, Reason::Full));
    }
    ui.window.add_action(&refresh_action);

    let unlock_action = gio::SimpleAction::new("unlock", None);
    {
        let ui2 = ui.clone();
        unlock_action.connect_activate(move |_, _| unlock(&ui2));
    }
    ui.window.add_action(&unlock_action);

    let check = gio::SimpleAction::new("check-unmounted", None);
    {
        let ui2 = ui.clone();
        check.connect_activate(move |_, _| check_ui::open(&ui2));
    }
    ui.window.add_action(&check);

    let about = gio::SimpleAction::new("about", None);
    {
        let w = ui.window.clone();
        about.connect_activate(move |_, _| {
            adw::AboutDialog::builder()
                .application_name(crate::app_name())
                .application_icon(crate::APP_ID)
                .version(env!("CARGO_PKG_VERSION"))
                .comments(crate::i18n::tr("Btrfs status and maintenance"))
                .license_type(gtk::License::Gpl30)
                .build()
                .present(Some(&w));
        });
    }
    ui.window.add_action(&about);

    if let Some(w) = gtk::Builder::from_string(&crate::i18n::shortcuts_xml(SHORTCUTS_UI, &[crate::i18n::mark("General"), crate::i18n::mark("Keyboard shortcuts"), crate::i18n::mark("Close"), crate::i18n::mark("Refresh")])).object::<gtk::ShortcutsWindow>("help_overlay") {
        ui.window.set_help_overlay(Some(&w));
    }
}

const SHORTCUTS_UI: &str = r#"<interface>
  <object class="GtkShortcutsWindow" id="help_overlay">
    <property name="modal">true</property>
    <child>
      <object class="GtkShortcutsSection">
        <child>
          <object class="GtkShortcutsGroup">
            <property name="title">General</property>
            <child><object class="GtkShortcutsShortcut">
              <property name="title">Refresh</property>
              <property name="accelerator">F5</property></object></child>
            <child><object class="GtkShortcutsShortcut">
              <property name="title">Keyboard shortcuts</property>
              <property name="accelerator">&lt;Control&gt;question</property></object></child>
            <child><object class="GtkShortcutsShortcut">
              <property name="title">Close</property>
              <property name="accelerator">&lt;Control&gt;q</property></object></child>
          </object>
        </child>
      </object>
    </child>
  </object>
</interface>"#;
