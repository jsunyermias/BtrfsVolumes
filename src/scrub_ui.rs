//! “Scrub” group of the overview: status, progress and buttons. One is created
//! per filesystem and kept across updates of the view,
//! so that the progress updates in place.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::ops;
use crate::scrub::{self, Control, Errors, State, Status};

fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// “Wed Apr 10 12:34:56 2023” (btrfs format) → readable local date.
pub fn local_date(text: &str) -> String {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let parsed = (|| {
        let [_, mon, day, time, year] = parts.as_slice() else { return None };
        let m = months.iter().position(|x| x == mon)? as i32 + 1;
        let mut t = time.split(':').map(|x| x.parse::<i32>().ok());
        let (h, mi, s) = (t.next()??, t.next()??, t.next()??);
        glib::DateTime::from_local(year.parse().ok()?, m, day.parse().ok()?, h, mi, s as f64).ok()
    })();
    parsed
        .and_then(|d| d.format("%e %b %Y, %H:%M").ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| text.to_string())
}

pub fn errors_summary(s: &Status) -> String {
    match s.errors() {
        Errors::Unknown => return crate::i18n::tr("btrfs did not report an error summary").into(),
        Errors::None => return crate::i18n::tr("No errors").into(),
        Errors::Found => {}
    }
    let mut parts: Vec<String> = s
        .errors
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| format!("{n} {}", scrub::error_label(k)))
        .collect();
    if let Some(c) = s.corrected.filter(|c| *c > 0) {
        parts.push(crate::trf!("{c} corrected", c = c));
    }
    if let Some(u) = s.uncorrectable.filter(|u| *u > 0) {
        parts.push(crate::trf!("{u} uncorrected", u = u));
    }
    parts.join(", ")
}

/// Status icon. The “success” mark only for a finished scrub whose
/// summary says there are no errors; if unknown, the neutral icon.
pub fn status_icon(s: Option<&Status>) -> &'static str {
    match s.map(|s| (s.state, s.errors())) {
        Some((State::Finished, Errors::Found)) => "dialog-warning-symbolic",
        Some((State::Finished, Errors::None)) => "emblem-ok-symbolic",
        _ => "emblem-synchronizing-symbolic",
    }
}

/// How the operation ends in the indicator when a scrub finishes: `Ok(text)`
/// if it went well and is verified; `Err((title, details))` for a warning
/// (with errors, or without knowing whether there were any).
pub fn finished_outcome(s: &Status) -> Result<&'static str, (&'static str, String)> {
    match s.errors() {
        Errors::None => Ok(crate::i18n::tr("Completed without errors")),
        Errors::Found => Err((crate::i18n::tr("Completed with errors"), errors_summary(s))),
        Errors::Unknown => Err((
            crate::i18n::tr("Completed without an error summary"),
            crate::i18n::tr("btrfs did not report an error summary: it is unknown whether errors were found. Check scrub status.").into(),
        )),
    }
}

/// Can a scrub be started or resumed? `None` if so; otherwise, the reason.
/// Not if one is already running (or being followed) nor while btrfs
/// is replacing a device, which does its own read.
pub fn blocked(st: &ScrubState, exclusive_op: Option<&str>) -> Option<String> {
    if st.control.is_some() || st.running() {
        Some(crate::i18n::tr("A scrub is already running").into())
    } else if exclusive_op == Some("device replace") {
        Some(crate::i18n::tr("Cannot scrub while a device is being replaced").into())
    } else {
        None
    }
}

/// What is known about the scrub of a filesystem.
#[derive(Default)]
pub struct ScrubState {
    /// Last state read (nothing until the first query).
    pub status: Option<Status>,
    /// Present while a session lasts (one password).
    pub control: Option<Rc<Control>>,
    /// Operation in the indicator, while the scrub is running.
    pub op: Option<ops::Handle>,
    /// When the last query started (monotonic µs); `None` if never or
    /// if what was known is no longer valid.
    pub checked: Option<i64>,
}

impl ScrubState {
    pub fn running(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.state == State::Running)
    }

    /// Does the state have to be queried? Never while it is already being followed;
    /// otherwise, when due (or always, with `force`).
    pub fn should_query(&self, now: i64, force: bool) -> bool {
        self.control.is_none() && (force || crate::refresh::due(self.checked, now, crate::refresh::MAX_AGE))
    }

    /// The administrator session was closed: if it was running, it is no longer
    /// known how it is going (unknown, not “running” with stale progress), and
    /// it is queried right away on the next unlock.
    pub fn session_lost(&mut self) {
        if self.running() {
            self.status = None;
        }
        self.checked = None;
    }
}

pub struct ScrubView {
    pub group: adw::PreferencesGroup,
    status_row: adw::ActionRow,
    icon: gtk::Image,
    progress_row: adw::PreferencesRow,
    progress: gtk::ProgressBar,
    progress_label: gtk::Label,
    errors_row: adw::ActionRow,
    pub query: gtk::Button,
    pub start: gtk::Button,
    pub stop: gtk::Button,
    pub resume: gtk::Button,
}

impl ScrubView {
    pub fn new() -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(crate::i18n::tr("Scrub"))
            .description(crate::i18n::tr("Reads all data and metadata and verifies their checksums. With redundant copies (DUP, RAID1…), it repairs damaged data."))
            .build();
        let icon = gtk::Image::from_icon_name("emblem-synchronizing-symbolic");
        let status_row = adw::ActionRow::builder().use_markup(false).build();
        status_row.add_prefix(&icon);
        let button = |label: &str| gtk::Button::builder().label(label).valign(gtk::Align::Center).build();
        // Querying is secondary (the state can be read again at any time): icon
        let query = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(crate::i18n::tr("Check status"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        query.update_property(&[gtk::accessible::Property::Label(crate::i18n::tr("Check scrub status"))]);
        let start = button(crate::i18n::tr("Start…"));
        let stop = button(crate::i18n::tr("Stop"));
        let resume = button(crate::i18n::tr("Resume"));
        status_row.add_suffix(&query);
        // The buttons go on their own row: in a narrow window they do not fit
        // next to the status without squashing the text
        let buttons = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::End)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        for b in [&resume, &stop, &start] {
            buttons.append(b);
        }
        let actions_row = adw::PreferencesRow::builder().activatable(false).child(&buttons).build();

        let progress = gtk::ProgressBar::builder().valign(gtk::Align::Center).build();
        let progress_label = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build();
        let pbox = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        pbox.append(&progress);
        pbox.append(&progress_label);
        let progress_row = adw::PreferencesRow::builder().activatable(false).child(&pbox).build();

        let errors_row = adw::ActionRow::builder().title(crate::i18n::tr("Errors")).use_markup(false).build();
        group.add(&status_row);
        group.add(&progress_row);
        group.add(&errors_row);
        group.add(&actions_row);

        let v = Rc::new(ScrubView { group, status_row, icon, progress_row, progress, progress_label, errors_row, query, start, stop, resume });
        v.update(&ScrubState::default(), true);
        v
    }

    /// Adjusts texts and buttons to the state. `mounted`: without a mount point
    /// nothing can be done (btrfs scrub needs the path).
    pub fn update(&self, st: &ScrubState, mounted: bool) {
        let in_session = st.control.is_some();
        let s = st.status.as_ref();
        let state = s.map(|s| s.state);

        self.progress_row.set_visible(state == Some(State::Running));
        self.errors_row.set_visible(matches!(state, Some(State::Finished | State::Aborted | State::Interrupted | State::Running)));
        self.icon.set_icon_name(Some(status_icon(s)));

        let (title, subtitle) = match (s, in_session) {
            (None, true) => (crate::i18n::tr("Checking…").to_string(), String::new()),
            (None, false) => (crate::i18n::tr("Unknown status").to_string(), crate::i18n::tr("Press refresh to check").to_string()),
            (Some(s), _) => {
                let when = s.started.as_deref().map(local_date).unwrap_or_default();
                let started = if s.resumed { crate::trf!("Resumed on {when}", when = when) } else { crate::trf!("Started on {when}", when = when) };
                let lasted = s.duration.as_deref().map(|d| crate::trf!(" · took {d}", d = d)).unwrap_or_default();
                match s.state {
                    State::Running => (crate::i18n::tr("Scrub running").into(), crate::trf!("{started} · continues even if you close the window", started = started)),
                    State::Finished => (crate::i18n::tr("Last scrub completed").into(), format!("{started}{lasted}")),
                    State::Aborted => (crate::i18n::tr("Last scrub stopped").into(), crate::trf!("{started}{lasted} · can be resumed", started = started, lasted = lasted)),
                    State::Interrupted => (crate::i18n::tr("Last scrub interrupted").into(), crate::trf!("{started}{lasted} · can be resumed", started = started, lasted = lasted)),
                    State::Never => (crate::i18n::tr("A scrub has never been run").into(), String::new()),
                    State::Unknown => (crate::i18n::tr("Unrecognized status").into(), s.raw.clone()),
                }
            }
        };
        self.status_row.set_title(&title);
        self.status_row.set_subtitle(&subtitle);

        if let Some(s) = s {
            self.errors_row.set_subtitle(&errors_summary(s));
            if s.state == State::Running {
                match s.fraction() {
                    Some(f) => self.progress.set_fraction(f.clamp(0.0, 1.0)),
                    None => self.progress.pulse(),
                }
                self.progress_label.set_text(&progress_text(s));
            }
        }

        let running = state == Some(State::Running);
        self.query.set_visible(!in_session && !running);
        self.start.set_visible(!running);
        self.resume.set_visible(!running && s.is_some_and(Status::resumable));
        self.stop.set_visible(running && in_session);
        for b in [&self.query, &self.start, &self.resume] {
            b.set_sensitive(mounted && !in_session);
        }
        self.stop.set_sensitive(true);
    }
}

/// “48 % · 13.8 GB of 28.3 GB · 0:00:05 left · 2.9 GB/s”
pub fn progress_text(s: &Status) -> String {
    let mut parts = Vec::new();
    if let Some(f) = s.fraction() {
        parts.push(format!("{:.0} %", f * 100.0));
    }
    if let (Some(done), Some(total)) = (s.scrubbed, s.total) {
        parts.push(crate::trf!("{arg0} of {arg1}", arg0 = size(done), arg1 = size(total)));
    }
    if let Some(t) = &s.time_left {
        parts.push(crate::trf!("{t} remaining", t = t));
    }
    if let Some(r) = s.rate {
        parts.push(format!("{}/s", size(r)));
    }
    parts.join(" · ")
}

/// State shared per filesystem.
pub struct Scrub {
    pub view: Rc<ScrubView>,
    pub state: RefCell<ScrubState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_session_loss() {
        let mut st = ScrubState::default();
        assert!(st.should_query(0, false));
        st.checked = Some(0);
        assert!(!st.should_query(1, false));
        assert!(st.should_query(1, true));
        assert!(st.should_query(crate::refresh::MAX_AGE, false));
        // While following, never another query
        st.control = Some(Rc::default());
        assert!(!st.should_query(crate::refresh::MAX_AGE, true));

        // Losing the session with a scrub running: unknown state, and it is
        // queried again as soon as possible
        st.status = Some(scrub::parse("Status: running\n"));
        st.session_lost();
        st.control = None;
        assert!(st.status.is_none());
        assert!(st.should_query(1, false));
        // A finished one is kept (what is known about it does not expire)
        st.status = Some(scrub::parse("Status: finished\nError summary: csum=1\n"));
        st.session_lost();
        assert!(st.status.as_ref().is_some_and(|s| s.has_errors()));
    }

    #[test]
    fn incompatible_scrubs() {
        let mut st = ScrubState::default();
        assert!(blocked(&st, None).is_none());
        assert!(blocked(&st, Some("balance")).is_none());
        assert!(blocked(&st, Some("device replace")).is_some());
        st.status = Some(scrub::parse("Status: running\n"));
        assert!(blocked(&st, None).is_some());
        st.status = None;
        st.control = Some(Rc::default());
        assert!(blocked(&st, None).is_some());
    }

    #[test]
    fn unknown_errors_are_not_success() {
        let clean = scrub::parse("Status: finished\nError summary:    no errors found\n");
        let found = scrub::parse("Status: finished\nError summary:    csum=3\n");
        let unknown = scrub::parse("Status: finished\nDuration: 0:00:10\n");
        // Icon
        assert_eq!(status_icon(Some(&clean)), "emblem-ok-symbolic");
        assert_eq!(status_icon(Some(&found)), "dialog-warning-symbolic");
        assert_ne!(status_icon(Some(&unknown)), "emblem-ok-symbolic");
        // Errors row
        assert_eq!(errors_summary(&clean), "No errors");
        assert_ne!(errors_summary(&unknown), "No errors");
        // Result of the operation
        assert_eq!(finished_outcome(&clean), Ok("Completed without errors"));
        assert!(finished_outcome(&found).is_err());
        assert!(finished_outcome(&unknown).is_err_and(|(t, _)| !t.contains("no errors")));
    }
}
