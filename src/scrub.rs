//! Scrub with `btrfs scrub` (start, resume, cancel, status).
//!
//! The scrub status can only be read as root: the status file
//! (`/var/lib/btrfs/scrub.status.<UUID>`) is created with mode 0600 and the
//! progress query needs privileges. That is why each session is a single
//! `pkexec` (a single password): it starts or resumes the scrub if requested,
//! and writes its status every 2 seconds until it is no longer running.
//! To stop it, the app writes “cancel” to the session's input
//! (see `session.rs`).

/// State according to the “Status:” line of `btrfs scrub status`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Running,
    Finished,
    /// Stopped with `btrfs scrub cancel`; it can be resumed.
    Aborted,
    /// Interrupted (e.g. on shutdown); it can be resumed.
    Interrupted,
    /// A scrub has never been run on this filesystem.
    Never,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub state: State,
    /// Start date as btrfs gives it.
    pub started: Option<String>,
    pub resumed: bool,
    pub duration: Option<String>,
    pub time_left: Option<String>,
    pub total: Option<u64>,
    pub scrubbed: Option<u64>,
    pub percent: Option<f64>,
    /// Bytes per second.
    pub rate: Option<u64>,
    /// Counters of the error summary (`csum=72 read=1…`).
    pub errors: Vec<(String, u64)>,
    /// Whether the output included the error summary. Without it, it is unknown
    /// whether there were errors (which is not the same as having none).
    pub errors_known: bool,
    pub corrected: Option<u64>,
    pub uncorrectable: Option<u64>,
    pub unverified: Option<u64>,
    /// Full output, in case the format is not the expected one.
    pub raw: String,
}

/// What is known about the errors of a scrub.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Errors {
    /// btrfs gave the summary and there are none.
    None,
    Found,
    /// btrfs did not give the summary: unknown (not the same as none).
    Unknown,
}

impl Status {
    pub fn errors(&self) -> Errors {
        if self.has_errors() {
            Errors::Found
        } else if self.errors_known {
            Errors::None
        } else {
            Errors::Unknown
        }
    }

    pub fn has_errors(&self) -> bool {
        self.errors.iter().any(|(_, n)| *n > 0) || self.uncorrectable.unwrap_or(0) > 0
    }

    pub fn resumable(&self) -> bool {
        matches!(self.state, State::Aborted | State::Interrupted)
    }

    /// Fraction done (0–1), if known.
    pub fn fraction(&self) -> Option<f64> {
        if let Some(p) = self.percent {
            return Some(p / 100.0);
        }
        match (self.scrubbed, self.total) {
            (Some(s), Some(t)) if t > 0 => Some(s as f64 / t as f64),
            _ => None,
        }
    }
}

/// First number of a value (`"14774829056  (48.59%)"` → 14774829056).
/// `None` if it comes with units (`28.32GiB`), that is, without `--raw`.
fn leading_u64(v: &str) -> Option<u64> {
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest = &v[digits.len()..];
    if digits.is_empty() || rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '.') {
        return None;
    }
    digits.parse().ok()
}

fn percent_in(v: &str) -> Option<f64> {
    let start = v.find('(')? + 1;
    let end = v[start..].find('%')? + start;
    v[start..end].trim().parse().ok()
}

/// Parses the output of `btrfs scrub status [--raw]`.
pub fn parse(text: &str) -> Status {
    let mut s = Status {
        state: State::Unknown,
        started: None,
        resumed: false,
        duration: None,
        time_left: None,
        total: None,
        scrubbed: None,
        percent: None,
        rate: None,
        errors: Vec::new(),
        errors_known: false,
        corrected: None,
        uncorrectable: None,
        unverified: None,
        raw: text.trim_end().to_string(),
    };
    for line in text.lines() {
        let line = line.trim();
        if line.contains("no stats available") {
            s.state = State::Never;
            continue;
        }
        // Old format: “total bytes scrubbed: 1.2GiB with 3 errors”
        if let Some(rest) = line.strip_prefix("total bytes scrubbed:") {
            if let Some(n) = rest.split(" with ").nth(1).and_then(|t| t.split_whitespace().next()).and_then(|n| n.parse::<u64>().ok()) {
                s.errors_known = true;
                if n > 0 {
                    s.errors = vec![("total".to_string(), n)];
                }
            }
            continue;
        }
        // Old btrfs-progs format: “scrub started at … and finished after …”
        if line.starts_with("scrub started at") {
            s.state = if line.contains("running for") {
                State::Running
            } else if line.contains("finished after") {
                State::Finished
            } else if line.contains("aborted") || line.contains("cancel") {
                State::Aborted
            } else if line.contains("interrupted") {
                State::Interrupted
            } else {
                s.state
            };
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "Scrub started" => s.started = Some(value.to_string()),
            "Scrub resumed" => {
                s.started = Some(value.to_string());
                s.resumed = true;
            }
            "Status" => {
                s.state = match value {
                    "running" => State::Running,
                    "finished" => State::Finished,
                    "aborted" => State::Aborted,
                    "interrupted" => State::Interrupted,
                    _ => State::Unknown,
                }
            }
            "Duration" => s.duration = Some(value.to_string()),
            "Time left" => s.time_left = Some(value.to_string()),
            "Total to scrub" => s.total = leading_u64(value),
            "Bytes scrubbed" => {
                s.scrubbed = leading_u64(value);
                s.percent = percent_in(value);
            }
            "Rate" => s.rate = leading_u64(value),
            "Error summary" => {
                // It is only considered known if everything is understood: “no errors found”,
                // or a list of “type=number”. Empty, partial or with something
                // unrecognized: unknown (not “no errors”). The counters
                // that are understood are kept anyway.
                if value == "no errors found" {
                    s.errors_known = true;
                } else {
                    let tokens: Vec<&str> = value.split_whitespace().collect();
                    let parsed: Vec<(String, u64)> = tokens
                        .iter()
                        .filter_map(|t| {
                            let (k, n) = t.split_once('=')?;
                            (!k.is_empty()).then_some((k.to_string(), n.parse().ok()?))
                        })
                        .collect();
                    s.errors_known = !tokens.is_empty() && parsed.len() == tokens.len();
                    s.errors = parsed;
                }
            }
            "Corrected" => s.corrected = value.parse().ok(),
            "Uncorrectable" => s.uncorrectable = value.parse().ok(),
            "Unverified" => s.unverified = value.parse().ok(),
            _ => {}
        }
    }
    s
}

/// Translated label of each counter of the error summary.
pub fn error_label(key: &str) -> &str {
    match key {
        "csum" => crate::i18n::tr("checksum"),
        "read" => crate::i18n::tr("read"),
        "verify" => crate::i18n::tr("verification"),
        "super" => crate::i18n::tr("superblock"),
        "total" => crate::i18n::tr("total"),
        other => other,
    }
}

/// Session program (bash, as root, inside the helper, which provides `t` and
/// `check_fs`). Arguments: action, UUID, mount point and options of
/// `scrub start`/`resume`.
pub const SESSION: &str = r#"
set -u
action="$1"; uuid="$2"; mnt="$3"; shift 3
grace=0; check=0; before=""
case "$action" in
  start|resume)
    before=$(t btrfs scrub status --raw "$mnt" 2>/dev/null)
    # In its own session (setsid): the process doing the scrub does not depend on
    # this one, and closing the app does not interrupt it. Its errors go to a file, so
    # that nothing stays open towards the app while it lasts.
    err=$(mktemp) || exit 1
    t setsid -w btrfs scrub "$action" "$@" "$mnt" </dev/null >/dev/null 2>"$err"
    rc=$?
    if [ $rc != 0 ]; then cat "$err" >&2; rm -f "$err"; exit $rc; fi
    rm -f "$err"
    grace=10; check=1 ;;
  watch)  ;;
  *) exit 2 ;;
esac
while :; do
  out=$(t btrfs scrub status --raw "$mnt" 2>/dev/null) || out=$(t btrfs scrub status "$mnt" 2>&1) || { printf '%s\n' "$out" >&2; exit 1; }
  running=0
  case "$out" in *"Status:"*running*|*"running for"*) running=1 ;; esac
  # Right after starting, the status may still be that of the previous scrub
  if [ $running = 0 ] && [ $grace -gt 0 ]; then grace=$((grace - 1)); sleep 0.5; continue; fi
  # btrfs saying it went well is not enough: the status has to be different
  if [ $running = 0 ] && [ $check = 1 ] && [ "$out" = "$before" ]; then
    echo "btrfs did not start scrub: its state has not changed" >&2
    exit 4
  fi
  [ $running = 1 ] && check=0
  printf '%s\n@@END@@\n' "$out"
  [ $running = 1 ] || exit 0
  grace=0
  if read -r -t 2 cmd; then
    # Before stopping it, check that the mount point still belongs to
    # this filesystem. If it cannot be checked, the app knows right away.
    if [ "$cmd" = cancel ]; then
      if ! check_fs "$uuid" "$mnt" 2>/dev/null; then
        echo "@@ERR@@ Could not stop scrub: “$mnt” no longer belongs to this filesystem"
      elif ! btrfs scrub cancel "$mnt" >/dev/null 2>&1; then
        echo "@@ERR@@ btrfs could not stop scrub"
      fi
    fi
  else
    # End of input (the app closed): nobody is watching, stop querying.
    # The scrub continues in the kernel.
    [ $? -gt 128 ] || exit 0
  fi
done
"#;

pub use crate::session::Control;

/// A session: `action` is “start”, “resume” or “watch” (query only).
/// Calls `on_status` with each status read. Ends when the scrub is no longer
/// running (or right away, with “watch”, if it was not).
/// `uuid` and `mount` are checked again as root before anything else.
pub async fn session(
    helper: &std::rc::Rc<crate::session::RootHelper>,
    action: &str,
    uuid: &str,
    mount: &str,
    options: &[&str],
    control: std::rc::Rc<Control>,
    mut on_status: impl FnMut(Status) + 'static,
) -> Result<(), String> {
    let mut args = vec![action, uuid, mount];
    args.extend_from_slice(options);
    helper.run("scrub", &args, Some(&control), move |block| on_status(parse(block))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_raw() {
        let s = parse(
            "UUID:             76fac721-2294-4f89-a1af-620cde7a1980\n\
             Scrub started:    Wed Apr 10 12:34:56 2023\n\
             Status:           running\n\
             Duration:         0:00:05\n\
             Time left:        0:00:05\n\
             ETA:              Wed Apr 10 12:35:01 2023\n\
             Total to scrub:   30408704000\n\
             Bytes scrubbed:   14774829056  (48.59%)\n\
             Rate:             2952790016/s\n\
             Error summary:    no errors found\n",
        );
        assert_eq!(s.state, State::Running);
        assert_eq!(s.total, Some(30408704000));
        assert_eq!(s.scrubbed, Some(14774829056));
        assert_eq!(s.percent, Some(48.59));
        assert_eq!(s.rate, Some(2952790016));
        assert_eq!(s.time_left.as_deref(), Some("0:00:05"));
        assert!(!s.has_errors());
    }

    #[test]
    fn finished_with_errors_and_units() {
        let s = parse(
            "UUID:             x\nScrub started:    Wed Apr 10 12:34:56 2023\nStatus:           finished\n\
             Duration:         0:00:10\nTotal to scrub:   28.32GiB\nRate:             2.75GiB/s\n\
             Error summary:    csum=72\n  Corrected:      2\n  Uncorrectable:  72\n  Unverified:     0\n",
        );
        assert_eq!(s.state, State::Finished);
        // Without --raw sizes come with units: no numbers are made up
        assert_eq!(s.total, None);
        assert_eq!(s.errors, vec![("csum".to_string(), 72)]);
        assert_eq!(s.uncorrectable, Some(72));
        assert!(s.has_errors());
    }

    #[test]
    fn error_summary_must_be_understood() {
        let summary = |v: &str| parse(&format!("Status: finished\nError summary:    {v}\n"));
        assert_eq!(summary("no errors found").errors(), Errors::None);
        assert_eq!(summary("csum=72 read=1").errors(), Errors::Found);
        assert!(summary("csum=72 read=1").errors_known);
        // Empty, partial or unknown: not “no errors”
        assert_eq!(summary("").errors(), Errors::Unknown);
        assert_eq!(summary("csum=").errors(), Errors::Unknown);
        assert_eq!(summary("csum=0 verify").errors(), Errors::Unknown);
        assert_eq!(summary("errors found").errors(), Errors::Unknown);
        assert_eq!(summary("=3").errors(), Errors::Unknown);
        assert_eq!(summary("csum=0 read=0").errors(), Errors::None);
        // What is understood counts: an error read is an error
        let partial = summary("csum=2 ???");
        assert!(!partial.errors_known);
        assert_eq!(partial.errors(), Errors::Found);
    }

    #[test]
    fn missing_error_summary_is_unknown() {
        // Without “Error summary” it is unknown whether there were errors
        let s = parse("Status:           finished\nDuration:         0:00:10\n");
        assert!(!s.errors_known);
        assert!(parse("Status: finished\nError summary:    no errors found\n").errors_known);
        // Old format
        let s = parse("scrub status for x\n\tscrub started at Mon Jan  1 10:00:00 2024 and finished after 00:10:01\n\ttotal bytes scrubbed: 1.20GiB with 3 errors\n");
        assert!(s.errors_known && s.has_errors());
        assert!(parse("\ttotal bytes scrubbed: 1.20GiB with 0 errors\n").errors_known);
    }

    #[test]
    fn other_states() {
        assert_eq!(parse("UUID: x\n\tno stats available\n").state, State::Never);
        assert!(parse("Status: aborted\n").resumable());
        assert!(parse("Status: interrupted\n").resumable());
        assert_eq!(
            parse("scrub status for x\n\tscrub started at Mon Jan  1 10:00:00 2024 and finished after 00:10:01\n").state,
            State::Finished
        );
        assert_eq!(parse("scrub started at Mon, running for 00:00:10\n").state, State::Running);
    }
}
