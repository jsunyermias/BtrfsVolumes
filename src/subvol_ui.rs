//! “Subvolumes” group of the Management tab: the list, directly in
//! the tab, read through the administrator session. Snapshots are
//! grouped under their source subvolume.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;

use crate::subvol::{self, Listing, Subvolume};
use crate::sysfs::Filesystem;

#[derive(Clone, PartialEq)]
pub enum State {
    /// Not attempted yet.
    Unknown,
    /// Reading for the first time (there is no list to show yet).
    Loading,
    Error(String),
    Loaded(Listing),
}

/// State after a read. If there was already a list and the read fails, the
/// list is kept (with the error apart, to warn): reading again does not
/// erase what was there.
pub fn after_load(previous: &State, result: Result<Listing, String>) -> (State, Option<String>) {
    match (result, previous) {
        (Ok(l), _) => (State::Loaded(l), None),
        (Err(e), State::Loaded(l)) => (State::Loaded(l.clone()), Some(e)),
        (Err(e), _) => (State::Error(e), None),
    }
}

/// Id used to remember whether the “Snapshots without their source” group is expanded.
const ORPHANS: u64 = u64::MAX;

/// Builds the menu of a subvolume row.
pub type RowMenu = Box<dyn Fn(&Subvolume, bool, bool) -> gtk::MenuButton>;

pub struct Controls {
    pub create: gtk::Button,
    pub menu: RowMenu,
}

pub struct SubvolView {
    controls: Controls,
    pub group: adw::PreferencesGroup,
    pub refresh: gtk::Button,
    pub show_all: gtk::Button,
    rows: RefCell<Vec<gtk::Widget>>,
    pub state: RefCell<State>,
    /// A read is in progress (with or without a list already shown).
    pub loading: std::cell::Cell<bool>,
    /// What is shown may be outdated (F5 with another filesystem
    /// selected, or the session was closed): it is read again when shown.
    pub dirty: std::cell::Cell<bool>,
    /// Number of the latest read: the result of an earlier one is discarded.
    pub generation: crate::refresh::Generation,
    /// Expanded rows (by id), to keep them when rebuilding the list.
    expanded: Rc<RefCell<HashSet<u64>>>,
    /// What was shown last time (state and quotas): if it does not change, the
    /// rows are not rebuilt. Rebuilding them would collapse and reopen, with
    /// animation, the expanded ones (and the page would shrink for a moment).
    rendered: RefCell<Option<(State, crate::sysfs::QuotaState)>>,
}

fn details(s: &Subvolume, l: &Listing, f: &Filesystem, snapshot: bool) -> String {
    let mut parts = vec![format!("ID {}", s.id)];
    if l.default_id == Some(s.id) {
        parts.push(crate::i18n::tr("default").into());
    }
    if s.read_only {
        parts.push(crate::i18n::tr("read-only").into());
    }
    if snapshot {
        // Snapshot of another snapshot: it says which one
        if let Some(o) = s.parent_uuid.as_deref().and_then(|pu| l.subvolumes.iter().find(|o| o.uuid.as_deref() == Some(pu))) {
            if o.parent_uuid.is_some() {
                parts.push(crate::trf!("snapshot of {arg0}", arg0 = o.path));
            }
        }
    }
    if let Some(text) = f.quota.enabled().and_then(|q| q.groups.get(&(0, s.id))).and_then(|(r, x)| crate::storage_ui::quota_sizes(*r, *x)) {
        parts.push(text);
    }
    parts.join(" · ")
}

fn icon_for(s: &Subvolume, l: &Listing) -> &'static str {
    if l.default_id == Some(s.id) {
        "starred-symbolic"
    } else if s.read_only {
        "changes-prevent-symbolic"
    } else {
        "folder-symbolic"
    }
}

impl SubvolView {
    pub fn new(controls: Controls) -> Rc<Self> {
        let refresh = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(crate::i18n::tr("Reload the list"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .visible(false)
            .build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        buttons.append(&refresh);
        buttons.append(&controls.create);
        let group = adw::PreferencesGroup::builder().title(crate::i18n::tr("Subvolumes")).header_suffix(&buttons).build();
        let show_all = gtk::Button::builder().label(crate::i18n::tr("Show")).valign(gtk::Align::Center).build();
        Rc::new(SubvolView {
            group,
            controls,
            refresh,
            show_all,
            rows: RefCell::default(),
            state: RefCell::new(State::Unknown),
            loading: Default::default(),
            dirty: Default::default(),
            generation: Default::default(),
            expanded: Rc::default(),
            rendered: RefCell::default(),
        })
    }

    /// Does the list have to be read when shown?
    pub fn needs_load(&self) -> bool {
        !self.loading.get() && (*self.state.borrow() == State::Unknown || self.dirty.get())
    }

    /// The session was closed: the running read will not arrive anymore (and if
    /// it did, it is discarded), and it is read again on the next unlock.
    pub fn session_lost(&self) {
        if self.loading.replace(false) {
            self.generation.next();
        }
        if *self.state.borrow() == State::Loading {
            self.state.replace(State::Unknown);
        }
        self.dirty.set(true);
    }

    fn expander(&self, id: u64, title: &str, subtitle: &str) -> adw::ExpanderRow {
        let exp = adw::ExpanderRow::builder()
            .title(title)
            .subtitle(subtitle)
            .use_markup(false)
            .expanded(self.expanded.borrow().contains(&id))
            .build();
        let set = self.expanded.clone();
        exp.connect_expanded_notify(move |e| {
            if e.is_expanded() {
                set.borrow_mut().insert(id);
            } else {
                set.borrow_mut().remove(&id);
            }
        });
        exp
    }

    fn add(&self, w: &impl IsA<gtk::Widget>) {
        self.group.add(w);
        self.rows.borrow_mut().push(w.clone().upcast());
    }

    fn message(&self, title: &str, subtitle: &str, button: Option<(&str, bool)>) {
        let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
        row.set_subtitle_lines(0);
        if let Some((label, suggested)) = button {
            self.show_all.set_label(label);
            if suggested {
                self.show_all.add_css_class("suggested-action");
            } else {
                self.show_all.remove_css_class("suggested-action");
            }
            if let Some(p) = self.show_all.parent() {
                if let Some(r) = p.ancestor(adw::ActionRow::static_type()).and_downcast::<adw::ActionRow>() {
                    r.remove(&self.show_all);
                }
            }
            row.add_suffix(&self.show_all);
        }
        self.add(&row);
    }

    /// Rebuilds the rows according to the state (and the quota sizes of `f`).
    pub fn render(&self, f: &Filesystem) {
        // When reading again the list stays visible; the button waits until it finishes
        self.refresh.set_sensitive(!self.loading.get());
        let key = (self.state.borrow().clone(), f.quota.clone());
        if self.rendered.borrow().as_ref() == Some(&key) {
            return;
        }
        self.rendered.replace(Some(key));
        // The button may be inside a row that is about to be removed
        if let Some(r) = self.show_all.parent().and_then(|p| p.ancestor(adw::ActionRow::static_type())).and_downcast::<adw::ActionRow>() {
            r.remove(&self.show_all);
        }
        for w in self.rows.borrow_mut().drain(..) {
            self.group.remove(&w);
        }
        let state = self.state.borrow().clone();
        self.refresh.set_visible(matches!(state, State::Loaded(_) | State::Error(_)));
        self.group.set_description(None);
        match state {
            State::Unknown | State::Loading => self.message(crate::i18n::tr("Reading the list…"), "", None),
            State::Error(e) => self.message(crate::i18n::tr("Could not read the list"), &e, Some((crate::i18n::tr("Retry"), false))),
            State::Loaded(l) => {
                let (main, orphans) = subvol::grouped(&l);
                let count = l.subvolumes.len();
                let mut desc = crate::trnf!("{n} subvolume", "{n} subvolumes", count, n = count);
                if f.quota == crate::sysfs::QuotaState::Disabled {
                    desc.push_str(crate::i18n::tr(". Enable quotas to see how much space each one uses"));
                }
                if l.default_id == Some(5) {
                    desc.push_str(crate::i18n::tr(". The default is the filesystem root (ID 5)"));
                }
                self.group.set_description(Some(&format!("{desc}.")));
                let menu = |s: &Subvolume| (self.controls.menu)(s, l.default_id == Some(s.id), f.quota.enabled().is_some());
                for (s, snaps) in main {
                    if snaps.is_empty() {
                        let row = adw::ActionRow::builder()
                            .title(&s.path)
                            .subtitle(details(s, &l, f, false))
                            .use_markup(false)
                            .subtitle_selectable(true)
                            .build();
                        row.add_prefix(&gtk::Image::from_icon_name(icon_for(s, &l)));
                        row.add_suffix(&menu(s));
                        self.add(&row);
                    } else {
                        let exp = self.expander(
                            s.id,
                            &s.path,
                            &format!(
                                "{} · {}",
                                details(s, &l, f, false),
                                crate::trnf!("{n} snapshot", "{n} snapshots", snaps.len(), n = snaps.len())
                            ),
                        );
                        exp.add_prefix(&gtk::Image::from_icon_name(icon_for(s, &l)));
                        exp.add_suffix(&menu(s));
                        for sn in snaps {
                            let r = adw::ActionRow::builder()
                                .title(&sn.path)
                                .subtitle(details(sn, &l, f, true))
                                .use_markup(false)
                                .subtitle_selectable(true)
                                .build();
                            r.add_prefix(&gtk::Image::from_icon_name(icon_for(sn, &l)));
                            r.add_suffix(&menu(sn));
                            exp.add_row(&r);
                        }
                        self.add(&exp);
                    }
                }
                if !orphans.is_empty() {
                    let exp = self.expander(ORPHANS, crate::i18n::tr("Snapshots without a source"), crate::i18n::tr("The subvolume they were created from no longer exists"));
                    for sn in orphans {
                        let r = adw::ActionRow::builder()
                            .title(&sn.path)
                            .subtitle(details(sn, &l, f, true))
                            .use_markup(false)
                            .build();
                        r.add_prefix(&gtk::Image::from_icon_name(icon_for(sn, &l)));
                        r.add_suffix(&menu(sn));
                        exp.add_row(&r);
                    }
                    self.add(&exp);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(n: u64) -> Listing {
        Listing { default_id: Some(n), subvolumes: Vec::new() }
    }

    #[test]
    fn reload_keeps_the_list() {
        // First read fails: error
        let (st, err) = after_load(&State::Loading, Err("x".into()));
        assert!(st == State::Error("x".into()) && err.is_none());
        // Reading again and failing: the list is kept and a separate warning is shown
        let (st, err) = after_load(&State::Loaded(listing(5)), Err("y".into()));
        assert!(st == State::Loaded(listing(5)));
        assert_eq!(err.as_deref(), Some("y"));
        let (st, _) = after_load(&State::Loaded(listing(5)), Ok(listing(256)));
        assert!(st == State::Loaded(listing(256)));
    }
}
