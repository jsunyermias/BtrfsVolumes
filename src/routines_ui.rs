//! “Routines” group of the overview: the distribution's timers
//! that affect this filesystem, with a switch and the last run.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::routines::Routine;
use crate::systemd::TimerStatus;

fn date(ts: i64) -> String {
    glib::DateTime::from_unix_local(ts)
        .ok()
        .and_then(|d| d.format("%e %b %Y, %H:%M").ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// “Next: 1 Jan 2027, 00:00 · Last: 1 Dec 2026, 00:12 (finished successfully)”
pub fn status_text(st: &TimerStatus) -> String {
    let mut parts = Vec::new();
    if st.enabled {
        match st.next {
            Some(n) => parts.push(crate::trf!("Next: {arg0}", arg0 = date(n))),
            None if !st.active => parts.push(crate::i18n::tr("Enabled, but the timer is not running").into()),
            None => {}
        }
    }
    if let Some(l) = st.last {
        let result = match st.last_result.as_ref().map(|(r, c)| (r.as_str(), *c)) {
            Some(("success", _)) => crate::i18n::tr(" (completed successfully)").to_string(),
            // btrfs scrub start -B exits with 3 if it finds errors it cannot correct
            Some(("exit-code", 3)) => crate::i18n::tr(" (found uncorrectable errors)").to_string(),
            Some(("exit-code", c)) => crate::trf!(" (failed with code {c})", c = c),
            Some(("signal", _)) => crate::i18n::tr(" (was interrupted)").to_string(),
            Some((r, _)) => format!(" ({r})"),
            None => String::new(),
        };
        parts.push(crate::trf!("Last: {arg0}{result}", arg0 = date(l), result = result));
    } else if st.enabled {
        parts.push(crate::i18n::tr("Has not run yet").into());
    }
    parts.join(" · ")
}

pub struct RoutinesView {
    pub group: adw::PreferencesGroup,
    rows: RefCell<Vec<gtk::Widget>>,
    /// Switch of each timer, to update them in place (without
    /// rebuilding the rows, which would take their focus away).
    switches: RefCell<Vec<(String, adw::SwitchRow)>>,
    /// While the switches are set from the state that was read (so as not to
    /// take it as a user change).
    updating: Rc<Cell<bool>>,
    /// Last time systemd was queried (monotonic µs).
    pub checked: Cell<Option<i64>>,
    /// Mount points used for the query (if they change, it has to be queried again).
    pub mounts: RefCell<Option<Vec<String>>>,
    /// Number of the latest query: the result of an earlier one is discarded.
    pub generation: crate::refresh::Generation,
    /// Switches changed that have not finished applying yet: meanwhile
    /// the state that was read is not applied (it would be the one before the change).
    pub toggling: Cell<u32>,
    /// Warning for “Needs attention” if the last scheduled run went wrong.
    pub alert: RefCell<Option<(String, String)>>,
    /// Query only (fixture data): the switches cannot be changed.
    pub read_only: Cell<bool>,
}

/// Does systemd have to be queried again? Not while a change is being applied;
/// otherwise, when it is due, if the mount points changed or with `force`.
pub fn routines_due(queried: Option<&[String]>, mounts: &[String], checked: Option<i64>, toggling: u32, now: i64, force: bool) -> bool {
    toggling == 0 && (force || queried != Some(mounts) || crate::refresh::due(checked, now, crate::refresh::MAX_AGE))
}

/// Warning if a routine that includes this filesystem ended badly.
pub fn alert_for(routines: &[Routine]) -> Option<(String, String)> {
    routines.iter().filter(|r| r.covers_this).find_map(|r| match r.status.last_result.as_ref() {
        Some((res, 3)) if res == "exit-code" && r.title.starts_with("Scrub") => Some((
            crate::i18n::tr("The last scheduled scrub found uncorrectable errors").to_string(),
            crate::trf!("Reported by {arg0}. Check scrub status under “Maintenance” for details.", arg0 = r.service),
        )),
        Some((res, code)) if res != "success" => Some((
            crate::trf!("The last run of “{arg0}” failed", arg0 = r.title),
            crate::trf!("{arg0} ended with “{res}” (code {code}). See the system log (journalctl -u {arg1}) for details.", arg0 = r.service, res = res, code = code, arg1 = r.service),
        )),
        _ => None,
    })
}

impl RoutinesView {
    pub fn new() -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(crate::i18n::tr("Routines"))
            .description(crate::i18n::tr("systemd timers running btrfs scrub or btrfs balance on this filesystem: distribution timers and any you add."))
            .build();
        let v = Rc::new(RoutinesView {
            group,
            rows: RefCell::default(),
            switches: RefCell::default(),
            updating: Rc::default(),
            checked: Cell::new(None),
            mounts: RefCell::default(),
            generation: Default::default(),
            toggling: Cell::new(0),
            alert: RefCell::default(),
            read_only: Cell::new(false),
        });
        v.set_message(crate::i18n::tr("Checking…"), "");
        v
    }

    pub fn should_refresh(&self, mounts: &[String], now: i64, force: bool) -> bool {
        routines_due(self.mounts.borrow().as_deref(), mounts, self.checked.get(), self.toggling.get(), now, force)
    }

    fn clear(&self) {
        self.switches.borrow_mut().clear();
        for w in self.rows.borrow_mut().drain(..) {
            self.group.remove(&w);
        }
    }

    pub fn set_message(&self, title: &str, subtitle: &str) {
        self.clear();
        let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
        self.group.add(&row);
        self.rows.borrow_mut().push(row.upcast());
    }

    /// Rebuilds the rows. `on_toggle(timer, enable)` is called when a switch changes.
    pub fn show(&self, routines: &[Routine], on_toggle: Rc<dyn Fn(String, bool)>) {
        if routines.is_empty() {
            self.set_message(
                crate::i18n::tr("No maintenance timers"),
                crate::i18n::tr("The distribution does not provide any for Btrfs; the btrfsmaintenance package adds them. If you create a timer whose service runs btrfs scrub or btrfs balance on this filesystem, it will appear here."),
            );
            if let Some(r) = self.rows.borrow().first().and_then(|w| w.downcast_ref::<adw::ActionRow>()) {
                r.set_subtitle_lines(0);
            }
            return;
        }
        let subtitle = |r: &Routine| {
            let mut subtitle = r.scope.clone();
            let st = status_text(&r.status);
            if !st.is_empty() {
                subtitle.push('\n');
                subtitle.push_str(&st);
            }
            subtitle
        };
        // The same timers: the existing rows are updated
        let same = {
            let sw = self.switches.borrow();
            sw.len() == routines.len() && sw.iter().zip(routines).all(|((t, _), r)| *t == r.timer)
        };
        if same {
            self.updating.set(true);
            for ((_, row), r) in self.switches.borrow().iter().zip(routines) {
                row.set_title(&r.title);
                row.set_subtitle(&subtitle(r));
                row.set_active(r.status.enabled);
            }
            self.updating.set(false);
            return;
        }
        self.clear();
        for r in routines {
            let row = adw::SwitchRow::builder()
                .title(&r.title)
                .subtitle(subtitle(r))
                .use_markup(false)
                .active(r.status.enabled)
                .sensitive(!self.read_only.get())
                .build();
            let (timer, f, updating, read_only) = (r.timer.clone(), on_toggle.clone(), self.updating.clone(), self.read_only.get());
            row.connect_active_notify(move |s| {
                if !updating.get() && !read_only {
                    f(timer.clone(), s.is_active());
                }
            });
            self.group.add(&row);
            self.rows.borrow_mut().push(row.clone().upcast());
            self.switches.borrow_mut().push((r.timer.clone(), row));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_to_ask_systemd() {
        let m = vec!["/".to_string()];
        let max = crate::refresh::MAX_AGE;
        assert!(routines_due(None, &m, None, 0, 0, false));
        assert!(!routines_due(Some(&m), &m, Some(0), 0, 1, false));
        assert!(routines_due(Some(&m), &m, Some(0), 0, max, false));
        // Other mount points: right away
        assert!(routines_due(Some(&["/mnt".to_string()]), &m, Some(0), 0, 1, false));
        assert!(routines_due(Some(&m), &m, Some(0), 0, 1, true));
        // With a change halfway applied, never (the state before it would be read)
        assert!(!routines_due(Some(&m), &m, None, 1, max, true));
    }
}
