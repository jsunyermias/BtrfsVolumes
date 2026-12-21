//! Filtered balance with `btrfs balance` (start --bg, resume, pause, cancel, status).
//!
//! Whether a balance is running or paused is known without root (`exclusive_operation`
//! in `/sys`), but its progress is only given by `btrfs balance status` as root.
//! Same as the scrub: a session with a single password (see `session.rs`).

use std::rc::Rc;

use crate::session::Control;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// There is no balance (“No balance found”).
    Idle,
    Running,
    Paused,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub state: State,
    pub cancel_requested: bool,
    pub pause_requested: bool,
    /// Chunks already moved, those expected to be moved and those considered.
    pub completed: Option<u64>,
    pub expected: Option<u64>,
    pub considered: Option<u64>,
    /// Percentage left, according to btrfs.
    pub left: Option<f64>,
    pub raw: String,
}

impl Status {
    pub fn fraction(&self) -> Option<f64> {
        match (self.completed, self.expected) {
            (Some(c), Some(e)) if e > 0 => Some((c as f64 / e as f64).min(1.0)),
            _ => self.left.map(|l| (1.0 - l / 100.0).clamp(0.0, 1.0)),
        }
    }
}

/// Parses the output of `btrfs balance status`:
/// “Balance on '/' is running[, cancel requested]” or “… is paused”, and
/// “2 out of about 10 chunks balanced (3 considered),  80% left”;
/// or “No balance found on '/'”.
pub fn parse(text: &str) -> Status {
    let mut s = Status {
        state: State::Unknown,
        cancel_requested: false,
        pause_requested: false,
        completed: None,
        expected: None,
        considered: None,
        left: None,
        raw: text.trim_end().to_string(),
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("No balance found") {
            s.state = State::Idle;
        } else if line.starts_with("Balance on") {
            if line.contains("is running") {
                s.state = State::Running;
            } else if line.contains("is paused") {
                s.state = State::Paused;
            }
            s.cancel_requested = line.contains("cancel requested");
            s.pause_requested = line.contains("pause requested");
        } else if line.contains("chunks balanced") {
            let nums: Vec<u64> = line
                .split(|c: char| !c.is_ascii_digit())
                .filter(|t| !t.is_empty())
                .filter_map(|t| t.parse().ok())
                .collect();
            // completed, expected, considered, % left
            if nums.len() >= 3 {
                s.completed = Some(nums[0]);
                s.expected = Some(nums[1]);
                s.considered = Some(nums[2]);
            }
            if let Some(p) = line.split(',').nth(1).and_then(|t| t.trim().split('%').next()) {
                s.left = p.trim().parse().ok();
            }
        }
    }
    s
}

/// Session program (bash, as root, inside the helper, which provides `t`,
/// `check_fs` and `$state`). Arguments: action, UUID, mount point,
/// run identifier (empty if it is not from the app) and filters of
/// `balance start`.
///
/// The balance (start or resume) runs in the foreground inside its own
/// session (`setsid`), without any descriptor of the helper: closing the app does not
/// interrupt it or leave it with the channel open. When it ends it records how it ended (the
/// btrfs exit code and its messages) in `$state/balance-<UUID>-<run>`: one
/// file per run, read (and deleted) only by whoever started it. It is the only thing
/// that says whether it finished successfully; it is returned in a `@@RESULT@@` block.
pub const SESSION: &str = r#"
set -u
action="$1"; uuid="$2"; mnt="$3"; run="$4"; shift 4
res=""
[ -n "$run" ] && res="$state/balance-$uuid-$run"
grace=0
run_bg() {
  [ -n "$res" ] || { echo "missing run identifier" >&2; exit 2; }
  mkdir -p -m 700 "$state" || exit 1
  # Nothing inherited: neither the input, nor the output towards the app, nor other
  # descriptors of the helper
  setsid -f bash -c '
    for f in /proc/$$/fd/*; do n=${f##*/}; [ "$n" -gt 2 ] && eval "exec $n>&-"; done 2>/dev/null
    btrfs balance "$@" 2>"$0.err"; rc=$?
    { echo "rc=$rc"; cat "$0.err"; } > "$0.new" && mv -f "$0.new" "$0"; rm -f "$0.err"' "$res" "$@" </dev/null >/dev/null 2>&1
}
case "$action" in
  start)  run_bg start "$@" "$mnt"; grace=10 ;;
  resume) run_bg resume "$mnt"; grace=10 ;;
  pause)  t btrfs balance pause "$mnt" >/dev/null || exit $? ;;
  cancel) t btrfs balance cancel "$mnt" >/dev/null || exit $? ;;
  watch)  ;;
  *) exit 2 ;;
esac
while :; do
  out=$(t btrfs balance status "$mnt" 2>&1); rc=$?
  # Only recognized states, with their code (0: none; 1: running or
  # paused). Any other response is an error, not “no balance”.
  case "$rc:$out" in
    0:*"No balance found"*) bstate=idle ;;
    1:*"Balance on"*"is running"*) bstate=running ;;
    1:*"Balance on"*"is paused"*) bstate=paused ;;
    *) printf 'unrecognized response from btrfs balance status (code %s):\n%s\n' "$rc" "$out" >&2; exit 1 ;;
  esac
  # Right after starting, it may not show up yet (unless it has
  # already finished: then its result is there)
  if [ $bstate != running ] && [ $grace -gt 0 ] && ! [ -f "$res" ]; then grace=$((grace - 1)); sleep 0.5; continue; fi
  printf '%s\n@@END@@\n' "$out"
  # If the result of this run is already there, it has finished: it is returned and
  # this ends here, even if another balance is running now (started later by
  # someone else), which is not this one and is not followed with its identifier
  if [ -n "$res" ] && [ -f "$res" ]; then
    printf '@@RESULT@@\n'; cat "$res"; printf '@@END@@\n'
    rm -f "$res"
    exit 0
  fi
  if [ $bstate != running ]; then
    # The balance process writes the result when it returns: give it a moment
    if [ -n "$res" ]; then
      n=20
      while [ ! -f "$res" ] && [ $n -gt 0 ]; do n=$((n - 1)); sleep 0.25; done
      if [ -f "$res" ]; then
        printf '@@RESULT@@\n'; cat "$res"; printf '@@END@@\n'
        rm -f "$res"
      fi
    fi
    exit 0
  fi
  grace=0
  if read -r -t 2 cmd; then
    # Pause and cancel wait until the current chunk finishes: in the
    # background, to keep reporting meanwhile. Before that, check that
    # the mount point still belongs to this filesystem.
    case "$cmd" in
      pause|cancel)
        if ! check_fs "$uuid" "$mnt" 2>/dev/null; then
          echo "@@ERR@@ Command not sent: “$mnt” no longer belongs to this filesystem"
        else
          ( btrfs balance "$cmd" "$mnt" >/dev/null 2>&1 || echo "@@ERR@@ btrfs could not $( [ "$cmd" = pause ] && echo pause || echo cancel ) the balance" ) &
        fi ;;
    esac
  else
    [ $? -gt 128 ] || exit 0
  fi
done
"#;

/// Filters: `-dusage=N` and, if requested, `-musage=N`.
pub fn filters(usage: u32, metadata: bool) -> Vec<String> {
    let mut f = vec![format!("-dusage={usage}")];
    if metadata {
        f.push(format!("-musage={usage}"));
    }
    f
}

/// `uuid` and `mount` are checked again as root before anything else. `run`:
/// the run (of `start`/`resume`) whose result is wanted; empty if it is not
/// from this app.
#[allow(clippy::too_many_arguments)]
pub async fn session(
    helper: &Rc<crate::session::RootHelper>,
    action: &str,
    uuid: &str,
    mount: &str,
    options: &[&str],
    run: &str,
    control: Rc<Control>,
    mut on_status: impl FnMut(Status) + 'static,
) -> Result<Option<Finish>, String> {
    let mut args = vec![action, uuid, mount, run];
    args.extend_from_slice(options);
    let finish = Rc::new(std::cell::RefCell::new(None));
    let f = finish.clone();
    helper
        .run("balance", &args, Some(&control), move |block| match parse_result(block) {
            Some(r) => {
                f.replace(Some(r));
            }
            None => on_status(parse(block)),
        })
        .await?;
    Ok(finish.take())
}

/// How a balance started by the app ended: the exit code of `btrfs balance
/// start/resume` (`None` if it could not be read) and its messages.
#[derive(Debug, Clone, PartialEq)]
pub struct Finish {
    pub code: Option<i32>,
    pub messages: String,
}

/// `@@RESULT@@` block of the session. `None` if the block is a status one.
pub fn parse_result(block: &str) -> Option<Finish> {
    let rest = block.strip_prefix("@@RESULT@@\n")?;
    let (first, messages) = rest.split_once('\n').unwrap_or((rest, ""));
    Some(Finish {
        code: first.trim().strip_prefix("rc=").and_then(|c| c.parse().ok()),
        messages: messages.trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running() {
        let s = parse("Balance on '/mnt/copias' is running\n2 out of about 10 chunks balanced (3 considered),  80% left\n");
        assert_eq!(s.state, State::Running);
        assert_eq!((s.completed, s.expected, s.considered), (Some(2), Some(10), Some(3)));
        assert_eq!(s.left, Some(80.0));
        assert_eq!(s.fraction(), Some(0.2));
        assert!(!s.cancel_requested);
    }

    #[test]
    fn paused_and_requests() {
        let s = parse("Balance on '/' is paused\n5 out of about 9 chunks balanced (6 considered),  44% left\n");
        assert_eq!(s.state, State::Paused);
        let s = parse("Balance on '/' is running, cancel requested\n1 out of about 4 chunks balanced (1 considered),  75% left\n");
        assert!(s.cancel_requested);
        assert_eq!(parse("No balance found on '/'\n").state, State::Idle);
    }

    #[test]
    fn result_block() {
        assert_eq!(parse_result("Balance on '/' is running\n"), None);
        assert_eq!(
            parse_result("@@RESULT@@\nrc=0\nbalance canceled by user\n"),
            Some(Finish { code: Some(0), messages: "balance canceled by user".into() })
        );
        assert_eq!(parse_result("@@RESULT@@\nrc=1\nERROR: error during balancing '/'\n").unwrap().code, Some(1));
        // Unreadable: unknown code (not “0”)
        assert_eq!(parse_result("@@RESULT@@\nrc=\n").unwrap().code, None);
        assert_eq!(parse_result("@@RESULT@@\n").unwrap().code, None);
    }

    #[test]
    fn filter_args() {
        assert_eq!(filters(25, false), vec!["-dusage=25"]);
        assert_eq!(filters(0, true), vec!["-dusage=0", "-musage=0"]);
    }
}
