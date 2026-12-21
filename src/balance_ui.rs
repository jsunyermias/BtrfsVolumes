//! “Balance” group of the overview. One per filesystem; it is
//! kept across updates so that the progress is shown in place.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::balance::{State, Status};
use crate::ops;
use crate::session::Control;

#[derive(Default)]
pub struct BalanceState {
    /// Last state read in a session.
    pub status: Option<Status>,
    pub control: Option<Rc<Control>>,
    pub op: Option<ops::Handle>,
    /// Unallocated space at the start (to say how much was freed).
    pub unallocated_before: Option<u64>,
    /// Result of the last time, to show it when it finishes.
    pub last_result: Option<String>,
    /// Cancellation was requested in this session (even if btrfs never shows it).
    pub cancel_sent: bool,
    /// When the last follow-up started (monotonic µs).
    pub checked: Option<i64>,
    /// The run (start or resume) started by this app whose result has not
    /// been read yet: it is kept so it can be read even if the session is lost.
    pub run: Option<String>,
}

impl BalanceState {
    /// Should we start following the balance? Only if /sys says one is
    /// running, nobody is following it already and it is due (or always, with `force`).
    /// Also with a run of the app whose result has not been read yet,
    /// even if there is no balance anymore (it finished while there was no session).
    pub fn should_follow(&self, exclusive_op: Option<&str>, now: i64, force: bool) -> bool {
        (exclusive_op == Some("balance") || self.run.is_some())
            && self.control.is_none()
            && (force || crate::refresh::due(self.checked, now, crate::refresh::MAX_AGE))
    }

    /// When a follow-up ends: the app's run is closed if its result
    /// was read, or if btrfs says no balance is running anymore (if
    /// it left no result, it never will). That way a stale result is never
    /// looked for in a later balance. If unknown (following stopped while
    /// running, or with an error), it stays pending.
    pub fn session_ended(&mut self, got_finish: bool, last: Option<State>) {
        if got_finish || matches!(last, Some(State::Idle | State::Paused)) {
            self.run = None;
        }
    }

    /// The session was closed: the progress that was known is no longer valid.
    pub fn session_lost(&mut self) {
        self.status = None;
        self.checked = None;
    }

    /// Sends a command to the session and, if it arrived, reflects it right away in the
    /// state (“Pausing…”). If it did not arrive, the error (and the state does not change).
    pub fn request(&mut self, command: &str) -> Result<(), String> {
        let Some(c) = &self.control else { return Err(crate::i18n::tr("Balance is no longer being monitored").into()) };
        c.send(command)?;
        if let Some(s) = self.status.as_mut() {
            match command {
                "cancel" => s.cancel_requested = true,
                "pause" => s.pause_requested = true,
                _ => {}
            }
        }
        if command == "cancel" {
            self.cancel_sent = true;
        }
        Ok(())
    }
}

/// Does this action clash with what is running according to /sys? `None` if it
/// can be done; otherwise, the reason. Btrfs only does one exclusive operation at a time
/// (balance, adding, removing or replacing a device, resizing…).
pub fn blocked(action: &str, exclusive_op: Option<&str>) -> Option<String> {
    match (action, exclusive_op) {
        ("start", Some(op)) => Some(crate::trf!("Cannot start a balance: {arg0}", arg0 = crate::overview::exclusive_op_label(op).to_lowercase())),
        ("resume", op) if op != Some("balance paused") => Some(crate::i18n::tr("No paused balance to resume").into()),
        ("cancel", op) if !matches!(op, Some("balance" | "balance paused")) => Some(crate::i18n::tr("No balance to cancel").into()),
        _ => None,
    }
}

/// How following a balance ends. `Ok`: verified; `Err((title,
/// details))`: a warning, because what happened cannot be confirmed.
///
/// What proves it: the result of `btrfs balance start/resume`
/// (`finish`, if the app started it), the “paused” state, or that the cancel
/// command finished successfully and there is no balance anymore. “cancel requested” only says that
/// it was requested; it no longer running, or there being more unallocated space,
/// does not prove it finished successfully (the space is only added as information).
pub fn outcome(
    action: &str,
    last: Option<State>,
    finish: Option<&crate::balance::Finish>,
    cancel_requested: bool,
    before: Option<u64>,
    after: Option<u64>,
) -> Result<String, (String, String)> {
    let freed = match (before, after) {
        (Some(b), Some(a)) if a > b => crate::trf!(": {arg0} more unallocated", arg0 = crate::overview::size(a - b)),
        (Some(_), Some(_)) => crate::i18n::tr(": unallocated space has not changed").into(),
        _ => String::new(),
    };
    if let Some(f) = finish {
        let said = |m: &str| f.messages.contains(m);
        return match f.code {
            Some(0) if said("paused by user") && last == Some(State::Paused) => Ok(crate::i18n::tr("Paused; can be resumed").into()),
            Some(0) if said("paused by user") => Err((crate::i18n::tr("No longer running").into(), crate::i18n::tr("btrfs says it was paused, but it does not appear paused.").into())),
            Some(0) if said("canceled by user") || said("cancelled by user") => Ok(crate::i18n::tr("Cancelled").into()),
            Some(0) => Ok(crate::trf!("Completed{freed}", freed = freed)),
            Some(c) => Err((
                crate::i18n::tr("Balance failed").into(),
                if f.messages.is_empty() { crate::trf!("btrfs exited with code {c}.", c = c) } else { f.messages.clone() },
            )),
            None => Err((crate::i18n::tr("The outcome is unknown").into(), crate::i18n::tr("Could not read the btrfs result.").into())),
        };
    }
    match last {
        Some(State::Paused) => Ok(crate::i18n::tr("Paused; can be resumed").into()),
        Some(State::Running) => Err((crate::i18n::tr("Monitoring stopped").into(), crate::i18n::tr("btrfs still reports that it is running.").into())),
        Some(State::Unknown) => Err((crate::i18n::tr("Unknown status").into(), crate::i18n::tr("btrfs returned an unrecognized response.").into())),
        // The cancel command finished successfully and there is no balance anymore
        Some(State::Idle) if action == "cancel" => Ok(crate::i18n::tr("Cancelled").into()),
        Some(State::Idle) if cancel_requested => Err((
            crate::i18n::tr("No longer running").into(),
            crate::trf!("Cancellation requested, but btrfs did not report the outcome{freed}.", freed = freed),
        )),
        _ if action == "pause" => Err((crate::i18n::tr("Pause not confirmed").into(), crate::i18n::tr("btrfs does not show it as paused.").into())),
        _ if action == "start" || action == "resume" => Err((
            crate::i18n::tr("Successful completion not confirmed").into(),
            crate::trf!("btrfs did not return its result{freed}.", freed = freed),
        )),
        _ => Err((
            crate::i18n::tr("No longer running").into(),
            crate::trf!("The outcome is unknown: btrfs only reports it to the process that started it{freed}.", freed = freed),
        )),
    }
}

/// A follow-up that collects the result of an earlier run of the app
/// (watch with its identifier). The state seen may belong to another
/// balance, started later.
pub fn recovering(action: &str, run: &str) -> bool {
    action == "watch" && !run.is_empty()
}

/// Can this state (number `seen`, from 1) be taken as that of this
/// operation? Only one is set aside: the first “running” when collecting an
/// earlier run, which may belong to another balance (if the result was already
/// there, it arrives right after; if another state arrives, the run is still
/// running). “No balance” and “paused” do count: they say how it ended up.
pub fn status_is_ours(recovering: bool, seen: usize, state: State) -> bool {
    !(recovering && seen == 1 && state == State::Running)
}

/// Should we say how it ended? Whenever btrfs gave its result
/// (also when collecting it with watch) or if an action was requested; a plain
/// follow-up without a result, no.
pub fn announce(action: &str, has_finish: bool) -> bool {
    has_finish || action != "watch"
}

/// What is known without root: `exclusive_operation` from /sys.
pub fn state_from_sysfs(op: Option<&str>) -> State {
    match op {
        Some("balance") => State::Running,
        Some("balance paused") => State::Paused,
        _ => State::Idle,
    }
}

pub struct BalanceView {
    pub group: adw::PreferencesGroup,
    status_row: adw::ActionRow,
    progress_row: adw::PreferencesRow,
    progress: gtk::ProgressBar,
    progress_label: gtk::Label,
    pub start: gtk::Button,
    pub follow: gtk::Button,
    pub pause: gtk::Button,
    pub resume: gtk::Button,
    pub cancel: gtk::Button,
}

impl BalanceView {
    pub fn new() -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(crate::i18n::tr("Balance"))
            .description(crate::i18n::tr("Compacts underused chunks and returns their space to “unallocated”. This is not routine maintenance: it is useful when unallocated space is low."))
            .build();
        let status_row = adw::ActionRow::builder().use_markup(false).build();
        status_row.add_prefix(&gtk::Image::from_icon_name("view-sort-ascending-symbolic"));

        let progress = gtk::ProgressBar::builder().valign(gtk::Align::Center).build();
        let progress_label = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).build();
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

        let button = |label: &str| gtk::Button::builder().label(label).valign(gtk::Align::Center).build();
        let start = button(crate::i18n::tr("Start…"));
        let follow = button(crate::i18n::tr("Monitor progress"));
        let pause = button(crate::i18n::tr("Pause"));
        let resume = button(crate::i18n::tr("Resume"));
        let cancel = button(crate::i18n::tr("Cancel"));
        cancel.add_css_class("destructive-action");
        let buttons = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::End)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        for b in [&follow, &pause, &resume, &cancel, &start] {
            buttons.append(b);
        }
        let actions_row = adw::PreferencesRow::builder().activatable(false).child(&buttons).build();

        group.add(&status_row);
        group.add(&progress_row);
        group.add(&actions_row);
        Rc::new(BalanceView { group, status_row, progress_row, progress, progress_label, start, follow, pause, resume, cancel })
    }

    /// `sys_op`: exclusive operation according to /sys; `low`: little unallocated space.
    pub fn update(&self, st: &BalanceState, sys_op: Option<&str>, mounted: bool, low: bool) {
        let in_session = st.control.is_some();
        // In a session what btrfs says wins; otherwise, what /sys says
        let session_status = st.status.as_ref().filter(|_| in_session);
        let state = session_status.map(|s| s.state).unwrap_or_else(|| state_from_sysfs(sys_op));
        let other_op = sys_op.filter(|o| !o.starts_with("balance"));

        let (title, subtitle) = match state {
            State::Running => {
                let s = session_status;
                if s.is_some_and(|s| s.cancel_requested) {
                    (crate::i18n::tr("Cancelling…").to_string(), crate::i18n::tr("Finishing the current chunk").to_string())
                } else if s.is_some_and(|s| s.pause_requested) {
                    (crate::i18n::tr("Pausing…").to_string(), crate::i18n::tr("Finishing the current chunk").to_string())
                } else if s.is_some() {
                    (crate::i18n::tr("Balance running").to_string(), crate::i18n::tr("Continues even if you close the window").to_string())
                } else if in_session {
                    (crate::i18n::tr("Balance running").to_string(), crate::i18n::tr("Checking…").to_string())
                } else {
                    (crate::i18n::tr("Balance running").to_string(), crate::i18n::tr("Press “Monitor progress” to see how much remains").to_string())
                }
            }
            State::Paused => (crate::i18n::tr("Balance paused").to_string(), crate::i18n::tr("Can be resumed or cancelled").to_string()),
            _ if in_session => (crate::i18n::tr("Checking…").to_string(), String::new()),
            _ => match other_op {
                Some(op) => (
                    crate::i18n::tr("Cannot start now").to_string(),
                    crate::trf!("Another operation is in progress: {arg0}", arg0 = crate::overview::exclusive_op_label(op)),
                ),
                None => (crate::i18n::tr("No balance running").to_string(), st.last_result.clone().unwrap_or_default()),
            },
        };
        self.status_row.set_title(&title);
        self.status_row.set_subtitle(&subtitle);

        let progress = session_status.filter(|s| s.state == State::Running);
        self.progress_row.set_visible(progress.is_some());
        if let Some(s) = progress {
            match s.fraction() {
                Some(f) => self.progress.set_fraction(f),
                None => self.progress.pulse(),
            }
            self.progress_label.set_text(&progress_text(s));
        }

        let idle = state == State::Idle || state == State::Unknown;
        self.start.set_visible(idle);
        self.start.set_sensitive(mounted && !in_session && other_op.is_none());
        if low {
            self.start.add_css_class("suggested-action");
        } else {
            self.start.remove_css_class("suggested-action");
        }
        self.follow.set_visible(state == State::Running && !in_session);
        self.pause.set_visible(state == State::Running && in_session);
        self.resume.set_visible(state == State::Paused && !in_session);
        self.cancel.set_visible(state == State::Paused && !in_session || state == State::Running && in_session);
        let requested = session_status.is_some_and(|s| s.cancel_requested || s.pause_requested);
        for b in [&self.follow, &self.resume] {
            b.set_sensitive(mounted);
        }
        for b in [&self.pause, &self.cancel] {
            b.set_sensitive(mounted && !requested);
        }
    }
}

/// “2 of about 10 chunks · 3 considered · 80 % left”
pub fn progress_text(s: &Status) -> String {
    let mut parts = Vec::new();
    if let (Some(c), Some(e)) = (s.completed, s.expected) {
        parts.push(crate::trf!("{c} of about {e} chunks", c = c, e = e));
    }
    if let Some(n) = s.considered {
        parts.push(crate::trf!("{n} considered", n = n));
    }
    if let Some(l) = s.left {
        parts.push(crate::trf!("{l}% remaining", l = format!("{:.0}", l)));
    }
    parts.join(" · ")
}

pub struct Balance {
    pub view: Rc<BalanceView>,
    pub state: RefCell<BalanceState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_after_session_loss() {
        let mut st = BalanceState::default();
        assert!(!st.should_follow(None, 0, true));
        assert!(!st.should_follow(Some("balance paused"), 0, true));
        assert!(st.should_follow(Some("balance"), 0, false));
        st.control = Some(Rc::default());
        st.checked = Some(0);
        assert!(!st.should_follow(Some("balance"), crate::refresh::MAX_AGE, true));
        // The session is lost halfway: following resumes on unlock
        st.status = Some(crate::balance::parse("Balance on '/' is running\n"));
        st.session_lost();
        st.control = None;
        assert!(st.status.is_none());
        assert!(st.should_follow(Some("balance"), 1, false));
    }

    #[test]
    fn recovered_result_is_presented_alone() {
        // When collecting an earlier run, the first state is not its own
        let rec = recovering("watch", "0d3f6a52-1c7b-4e8a-9b21-5a6c7d8e9f01");
        assert!(rec);
        assert!(!status_is_ours(rec, 1, State::Running));
        assert!(status_is_ours(rec, 2, State::Running));
        // “No balance” and “paused” are its own, also the first one
        assert!(status_is_ours(rec, 1, State::Idle));
        assert!(status_is_ours(rec, 1, State::Paused));
        // In any other case, yes
        assert!(!recovering("watch", ""));
        assert!(!recovering("start", "x"));
        assert!(status_is_ours(false, 1, State::Running));
        // The collected result is reported, even with watch
        assert!(announce("watch", true));
        assert!(!announce("watch", false));
        assert!(announce("start", false));
    }

    /// What the window does when a recovery ends: which states it takes,
    /// how the run ends up and what is reported.
    fn recover(statuses: &[State], finish: Option<crate::balance::Finish>) -> (Option<String>, Result<String, (String, String)>) {
        let mut st = BalanceState { run: Some("0d3f6a52-1c7b-4e8a-9b21-5a6c7d8e9f01".into()), ..Default::default() };
        let rec = recovering("watch", st.run.as_deref().unwrap());
        let mut last = None;
        for (n, s) in statuses.iter().enumerate() {
            if status_is_ours(rec, n + 1, *s) {
                last = Some(*s);
            }
        }
        st.session_ended(finish.is_some(), last);
        (st.run.clone(), outcome("watch", last, finish.as_ref(), false, None, None))
    }

    #[test]
    fn recovery_without_result() {
        // No balance anymore and no result left: the run is closed
        // (it will not be looked for in another) and it is not considered successful
        let (run, out) = recover(&[State::Idle], None);
        assert!(run.is_none());
        assert!(out.is_err());
        // Only a first “running” (from another balance, perhaps) and nothing else: it is not
        // known how it is, it stays pending
        let (run, out) = recover(&[State::Running], None);
        assert!(run.is_some());
        assert!(out.is_err());
    }

    #[test]
    fn recovery_of_a_paused_balance() {
        // Paused (also as the first state): it is taken, and reported
        let (run, out) = recover(&[State::Paused], None);
        assert!(run.is_none());
        assert_eq!(out, Ok("Paused; can be resumed".into()));
        // With its result (“paused by user”)
        let fin = crate::balance::Finish { code: Some(0), messages: "balance paused by user".into() };
        let (run, out) = recover(&[State::Paused], Some(fin));
        assert!(run.is_none());
        assert_eq!(out, Ok("Paused; can be resumed".into()));
    }

    #[test]
    fn pending_run_is_collected_once() {
        let mut st = BalanceState { run: Some("r".into()), ..Default::default() };
        // Finished without a session: its result is looked for even if there is no balance anymore
        assert!(st.should_follow(None, 0, false));
        // Following stopped while running: it stays pending
        st.session_ended(false, Some(State::Running));
        assert!(st.run.is_some());
        // Its result read, or stopped without one: closed (not looked for in another)
        st.session_ended(true, Some(State::Running));
        assert!(st.run.is_none());
        st.run = Some("r".into());
        st.session_ended(false, Some(State::Idle));
        assert!(st.run.is_none());
        assert!(!st.should_follow(None, 0, true));
        // With an error (its state is unknown), it stays pending
        st.run = Some("r".into());
        st.session_ended(false, None);
        st.session_ended(false, Some(State::Unknown));
        assert!(st.run.is_some());
    }

    #[test]
    fn incompatible_operations() {
        assert!(blocked("start", None).is_none());
        assert!(blocked("start", Some("balance")).is_some());
        assert!(blocked("start", Some("device replace")).is_some());
        assert!(blocked("resume", Some("balance paused")).is_none());
        assert!(blocked("resume", None).is_some());
        assert!(blocked("cancel", Some("balance paused")).is_none());
        assert!(blocked("cancel", Some("resize")).is_some());
        assert!(blocked("watch", Some("balance")).is_none());
    }

    #[test]
    fn verified_outcome() {
        use crate::balance::Finish;
        let g = 1u64 << 30;
        let fin = |code: Option<i32>, m: &str| Finish { code, messages: m.into() };
        // What proves it: the btrfs result
        assert_eq!(
            outcome("start", Some(State::Idle), Some(&fin(Some(0), "")), false, Some(g), Some(3 * g)),
            Ok(format!("Completed: {} more unallocated", crate::overview::size(2 * g)))
        );
        assert_eq!(outcome("start", Some(State::Idle), Some(&fin(Some(0), "balance canceled by user")), false, None, None), Ok("Cancelled".into()));
        assert_eq!(outcome("watch", Some(State::Paused), Some(&fin(Some(0), "balance paused by user")), false, None, None), Ok("Paused; can be resumed".into()));
        assert!(outcome("start", Some(State::Idle), Some(&fin(Some(1), "ERROR: error during balancing")), false, Some(g), Some(2 * g)).is_err());
        assert!(outcome("start", Some(State::Idle), Some(&fin(None, "")), false, None, None).is_err());
        // More unallocated space does not prove it finished successfully
        assert!(outcome("start", Some(State::Idle), None, false, Some(g), Some(3 * g)).is_err());
        assert!(outcome("resume", None, None, false, Some(g), Some(3 * g)).is_err());
        // Unknown state, neither
        assert!(outcome("watch", None, None, false, None, None).is_err());
        assert!(outcome("watch", Some(State::Idle), None, false, Some(g), Some(3 * g)).is_err());
        // Pause: only if btrfs shows it as paused
        assert_eq!(outcome("watch", Some(State::Paused), None, false, None, None), Ok("Paused; can be resumed".into()));
        assert!(outcome("pause", Some(State::Idle), None, false, None, None).is_err());
        // Cancel: the command finished successfully and there is no balance anymore
        assert_eq!(outcome("cancel", Some(State::Idle), None, false, None, None), Ok("Cancelled".into()));
        // “cancel requested” and then nothing: does not confirm the cancellation
        assert!(outcome("watch", Some(State::Idle), None, true, None, None).is_err());
        assert!(outcome("start", Some(State::Idle), None, true, Some(g), Some(2 * g)).is_err());
        // Unrecognized response: neither
        assert!(outcome("watch", Some(State::Unknown), None, false, None, None).is_err());
        assert!(outcome("cancel", Some(State::Unknown), None, false, None, None).is_err());
        assert!(outcome("cancel", Some(State::Paused), None, false, None, None).is_ok_and(|t| t.starts_with("Paused")));
    }
}
