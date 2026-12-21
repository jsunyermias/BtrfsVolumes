//! Administrator session: a single `pkexec` (a single password) that lasts
//! while the app is open. Everything in the Maintenance tab goes through
//! it.
//!
//! The helper is a bash program that reads commands from its input, one per
//! line, and only accepts those in a closed list, with their arguments validated
//! (least privilege: no `btrfs` with free-form arguments): follow, start
//! or resume a scrub; follow, start, resume, pause or cancel a filtered
//! balance; read the subvolume list; enable, disable or rescan
//! quotas; change the compression of a path; and enable or disable a
//! timer. Before touching a filesystem, it checks as root that
//! the mount point still belongs to that UUID. Each command is
//! a job with its number; its output comes back tagged with that number:
//! `N O text` (output), `N E text` (errors) and `N X code` (finished).
//! Status blocks are separated by `@@END@@` lines. A running job
//! can be sent control commands (“cancel”, “pause”).
//!
//! If the app closes, the helper's input closes and it ends without
//! cancelling anything: scrub and balance are started in their own session
//! (`setsid`) and keep running in the kernel.
//!
//! pkexec cleans the environment (with a safe PATH); the helper also sets
//! `LC_ALL=C`, so that btrfs output is the one being parsed, and a
//! restrictive permission mask.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use futures_channel::oneshot;
use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

/// Encodes an argument for the helper's command line (base64 with
/// an “x” in front, so that an empty argument does not disappear).
fn encode(arg: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = arg.as_bytes();
    let mut out = String::from("x");
    for chunk in b.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The helper program. The functions for each job are the scrub, balance
/// and subvolume programs from their modules.
pub(crate) fn management_supported() -> bool {
    let path = crate::helper_path();
    !std::path::Path::new(&path).is_file() || std::fs::read_to_string(&path)
        .is_ok_and(|s| s.contains("management_job() {"))
}

/// Same for `btrfs check` of unmounted filesystems.
pub(crate) fn check_supported() -> bool {
    let path = crate::helper_path();
    !std::path::Path::new(&path).is_file() || std::fs::read_to_string(&path)
        .is_ok_and(|s| s.contains("check_job() {"))
}

pub(crate) fn helper_script() -> String {
    format!(
        r#"
set -u
export LC_ALL=C
umask 077
dir=$(mktemp -d "${{TMPDIR:-/tmp}}/btrfs-gtk.XXXXXX") || exit 1
chmod 700 "$dir"
trap 'rm -rf "$dir"' EXIT
# What outlives the session (how a balance ended, timer
# locks). pkexec cleans the environment: in real use, always /run.
state=${{BTRFS_GTK_STATE:-/run/btrfs-gtk}}
declare -A ctl pid
# No one-off command waits forever: if btrfs or systemctl do not
# respond, they are killed and the app receives the error
t() {{
  timeout 300 "$@"
  local rc=$?
  [ $rc = 124 ] && echo "“$1 ${{2:-}}” did not respond within 5 minutes" >&2
  return $rc
}}
dec() {{ printf '%s' "${{1#x}}" | base64 -d; }}
scrub_session() {{
{scrub}
}}
balance_session() {{
{balance}
}}
subvol_query() {{
{subvols}
}}
# Type and UUID of the filesystem of a mount point (-M) or of the one
# containing a path (-T): the visible mount (the last one, if there are several on the
# same path). If findmnt does not give the UUID, btrfs is asked.
fs_of() {{
  local t="" u="" mnt
  mnt=$(findmnt -n -o TARGET "$1" "$2" 2>/dev/null | tail -n 1)
  if [ -n "$mnt" ]; then
    t=$(findmnt -n -o FSTYPE -M "$mnt" 2>/dev/null | tail -n 1)
    u=$(findmnt -n -o UUID -M "$mnt" 2>/dev/null | tail -n 1)
    if [ "$t" = btrfs ] && [ -z "$u" ]; then
      u=$(btrfs filesystem show "$mnt" 2>/dev/null | sed -n 's/.*uuid: *\([0-9a-fA-F-]*\).*/\1/p' | head -n 1)
    fi
  fi
  printf '%s %s\n' "${{t:--}}" "${{u:--}}"
}}
# Before modifying anything: “$2” must still be the mount point
# (or, with -T, be inside) of the Btrfs filesystem with UUID “$1”. What
# the app saw may have changed (unmounted, another disk on that path…).
check_fs() {{
  local uuid=$1 path=$2 how=${{3:--M}} t u
  case "$uuid" in *[!0-9a-fA-F-]*|"") echo "Invalid UUID" >&2; return 3 ;; esac
  case "$path" in /*) ;; *) echo "Invalid path" >&2; return 3 ;; esac
  read -r t u < <(fs_of "$how" "$path")
  if [ "${{t:-}}" != btrfs ] || [ "${{u,,}}" != "${{uuid,,}}" ]; then
    echo "“$path” no longer belongs to the displayed Btrfs filesystem: try again" >&2
    return 3
  fi
}}
# scrub action uuid mount [-r]
scrub_job() {{
  local action=$1 uuid=$2 mnt=$3 o; shift 3
  case "$action" in start|resume|watch) ;; *) echo "Action not allowed" >&2; return 2 ;; esac
  for o in "$@"; do
    [ "$o" = -r ] && [ "$action" = start ] || {{ echo "Option not allowed: $o" >&2; return 2; }}
  done
  check_fs "$uuid" "$mnt" || return
  scrub_session "$action" "$uuid" "$mnt" "$@"
}}
# balance action uuid mount run [usage filters]. The run is the
# identifier the app gives to each start or resume (a UUID); empty if it is not
# the app's.
balance_job() {{
  local action=$1 uuid=$2 mnt=$3 run=$4 o; shift 4
  case "$action" in start|resume|pause|cancel|watch) ;; *) echo "Action not allowed" >&2; return 2 ;; esac
  [[ $run =~ ^([0-9a-f]{{8}}-[0-9a-f]{{4}}-[0-9a-f]{{4}}-[0-9a-f]{{4}}-[0-9a-f]{{12}})?$ ]] || {{ echo "Invalid run identifier" >&2; return 2; }}
  case "$action" in start|resume) [ -n "$run" ] || {{ echo "Missing run identifier" >&2; return 2; }} ;; esac
  for o in "$@"; do
    [[ "$action" = start && "$o" =~ ^-[dm]usage=([0-9]|[1-9][0-9]|100)$ ]] || {{ echo "Option not allowed: $o" >&2; return 2; }}
  done
  # Without a data filter there is no balance (it would be a full one)
  if [ "$action" = start ]; then
    case " $* " in *" -dusage="*) ;; *) echo "Missing usage filter" >&2; return 2 ;; esac
  fi
  check_fs "$uuid" "$mnt" || return
  balance_session "$action" "$uuid" "$mnt" "$run" "$@"
}}
# subvols uuid mount (read-only)
subvol_job() {{
  check_fs "$1" "$2" || return
  subvol_query "$2"
}}
{management}
# quota command uuid mount
quota_job() {{
  case "$1" in enable|disable|rescan) ;; *) echo "Command not allowed" >&2; return 2 ;; esac
  check_fs "$2" "$3" || return
  t btrfs quota "$1" "$3"
}}
# compression uuid path value: changes the property and returns the resulting one
compression_job() {{
  local uuid=$1 path=$2 value=$3
  case "$value" in ""|zstd|lzo|zlib|none) ;; *) echo "Compression not allowed" >&2; return 2 ;; esac
  [ -e "$path" ] && [ ! -L "$path" ] || {{ echo "“$path” does not exist or is a link" >&2; return 3; }}
  check_fs "$uuid" "$path" -T || return
  t btrfs property set "$path" compression "$value" || return
  # The resulting one. If it cannot be read, this is reported with @@UNREAD@@ (the change
  # was made; what is missing is verifying it), never as “no compression”
  local now
  if now=$(t btrfs property get "$path" compression 2>&1); then
    printf '%s\n@@END@@\n' "$now"
  else
    printf '@@UNREAD@@\n%s\n@@END@@\n' "$now"
  fi
}}
# timer enable|disable name: only Btrfs routines, and one command at a time per
# timer (also across several app windows). The real unit is checked,
# not its name: an installed timer whose service runs
# btrfs scrub or btrfs balance (btrfs-progs and those you add) or the
# btrfsmaintenance scripts.
timer_cmd() {{
  local action=$1 name=$2 load svc cmd lk
  local progs='argv\[\]=([^ ;]*/)?btrfs (scrub|balance) '
  local maint='argv\[\]=[^ ;]*/btrfsmaintenance/btrfs-(scrub|balance)\.sh( |;)'
  case "$action" in enable|disable) ;; *) echo "Command not allowed" >&2; return 2 ;; esac
  case "$name" in *[!A-Za-z0-9@:._\\-]*|"") echo "Invalid timer name" >&2; return 2 ;; esac
  case "$name" in *.timer) ;; *) echo "Invalid timer name" >&2; return 2 ;; esac
  load=$(t systemctl show -p LoadState --value -- "$name" 2>/dev/null)
  [ "$load" = loaded ] || {{ echo "“$name” is not an installed timer" >&2; return 2; }}
  svc=$(t systemctl show -p Unit --value -- "$name" 2>/dev/null)
  case "$svc" in ?*.service) ;; *) echo "“$name” does not start a service" >&2; return 2 ;; esac
  cmd=$(t systemctl show -p ExecStart --value -- "$svc" 2>/dev/null)
  [[ $cmd =~ $progs || $cmd =~ $maint ]] || {{ echo "“$name” is not a Btrfs routine: $svc runs neither btrfs scrub nor btrfs balance" >&2; return 2; }}
  mkdir -p -m 700 "$state" && exec {{lk}}>"$state/$name.lock" && flock -w 300 "$lk" || {{ echo "“$name” is busy" >&2; return 75; }}
  t systemctl "$action" --now -- "$name"
}}
# check device uuid: btrfs check --readonly of an unmounted filesystem. It
# reads only; “cancel” stops it. Each line is sent as it comes.
check_job() {{
  [ $# = 2 ] || return 2
  local dev=$1 uuid=$2 p cmd
  case "$uuid" in *[!0-9a-fA-F-]*|"") echo "Invalid UUID" >&2; return 3 ;; esac
  block_device "$dev" || {{ echo "Invalid device" >&2; return 2; }}
  if [ "$(blkid -p -o value -s TYPE -- "$dev" 2>/dev/null)" != btrfs ] ||
     [ "$(blkid -p -o value -s UUID -- "$dev" 2>/dev/null)" != "${{uuid,,}}" ]; then
    echo "“$dev” no longer holds the displayed Btrfs filesystem: try again" >&2
    return 3
  fi
  if [ -e "/sys/fs/btrfs/${{uuid,,}}" ]; then
    echo "The filesystem is mounted: unmount it first" >&2
    return 3
  fi
  # Line-buffered, so its report and its progress (stderr) keep their order
  stdbuf -oL btrfs check --readonly -- "$dev" </dev/null > >(sed -u 's/$/\n@@END@@/') 2>&1 &
  p=$!
  while kill -0 "$p" 2>/dev/null; do
    if read -r -t 1 cmd && [ "$cmd" = cancel ]; then kill "$p" 2>/dev/null; fi
  done
  wait "$p"
}}
start_job() {{
  local id=$1 kind=$2; shift 2
  local f="$dir/$id" fd=""
  # If it cannot be prepared, this is reported: the app is not left waiting
  if [ -n "${{ctl[$id]:-}}" ] || ! mkfifo "$f" 2>/dev/null || ! {{ exec {{fd}}<>"$f"; }} 2>/dev/null || [ -z "$fd" ]; then
    echo "$id E Could not prepare command"
    echo "$id X 70"
    return
  fi
  ctl[$id]=$fd
  {{
    # The FIFO descriptors belong to the helper: if the job kept
    # any of them (its own included), it would never see the end of its input and
    # would keep running after the app closes
    local x
    for x in "${{ctl[@]}}"; do exec {{x}}>&-; done
    (
      # Closed list: nothing else runs as root
      case "$kind" in
        scrub)       scrub_job "$@" ;;
        balance)     balance_job "$@" ;;
        subvols)     subvol_job "$@" ;;
        manage)      management_job "$@" ;;
        quota)       quota_job "$@" ;;
        compression) compression_job "$@" ;;
        timer)       timer_cmd "$@" ;;
        check)       check_job "$@" ;;
        *) echo "Command not allowed: $kind" >&2; exit 2 ;;
      esac
    ) <"$f" 2>"$f.err" | sed -u "s/^/$id O /"
    rc=${{PIPESTATUS[0]}}
    # The errors, whole and before the end (if they were separate, they could
    # arrive later and get lost)
    # (when the app closes, the directory may already be gone)
    sed "s/^/$id E /" "$f.err" 2>/dev/null
    rm -f "$f.err"
    echo "$id X $rc"
  }} &
  pid[$id]=$!
}}
# Releases what belongs to each finished job: its process, its FIFO and the
# descriptor used to send it commands. Without this, each periodic
# query would leave a descriptor and a FIFO open.
reap() {{
  local id fd
  for id in "${{!pid[@]}}"; do
    kill -0 "${{pid[$id]}}" 2>/dev/null && continue
    wait "${{pid[$id]}}" 2>/dev/null
    fd=${{ctl[$id]:-}}
    [ -n "$fd" ] && exec {{fd}}>&-
    rm -f "$dir/$id" "$dir/$id.err"
    unset "pid[$id]" "ctl[$id]"
  done
}}
echo "@@READY"
while :; do
  # With a timeout: that way the resources of jobs that finish
  # while the app sends nothing are also released
  if read -r -t 5 id kind rest; then
    case "$id" in *[!0-9]*|"") continue ;; esac
    args=()
    for a in $rest; do args+=("$(dec "$a")"); done
    if [ "$kind" = "@ctl" ]; then
      fd=${{ctl[$id]:-}}
      [ -n "$fd" ] && printf '%s\n' "${{args[0]:-}}" >&"$fd"
    else
      start_job "$id" "$kind" "${{args[@]}}"
    fi
  elif [ $? -le 128 ]; then
    # End of input: the app closed
    break
  fi
  reap
done
"#,
        management = include_str!("management.sh"),
        scrub = crate::scrub::SESSION,
        balance = crate::balance::SESSION,
        subvols = crate::subvol::QUERY,
    )
}

/// Error when trying to open the session with fixture data.
pub const FAKE_MODE: &str = crate::i18n::mark("The app is read-only with simulated data (BTRFS_GTK_ROOT)");

/// Error with which running jobs end if the session closes.
pub const CLOSED: &str = crate::i18n::mark("The administrator session has closed");

type Notice = Box<dyn Fn(&str)>;

struct Job {
    block: String,
    err: String,
    on_block: Box<dyn FnMut(&str)>,
    done: Option<oneshot::Sender<Result<(), String>>>,
}

pub struct RootHelper {
    stdin: gio::OutputStream,
    jobs: RefCell<HashMap<u64, Job>>,
    next: Cell<u64>,
    alive: Cell<bool>,
    /// Called when the session ends (for example, if the process is killed).
    on_exit: RefCell<Option<Box<dyn Fn()>>>,
    /// Warnings from a running job (a control command that could not
    /// be carried out): `@@ERR@@ text` lines.
    on_notice: RefCell<Option<Notice>>,
    _proc: gio::Subprocess,
}

/// To send commands to a running job (stop, pause).
#[derive(Default)]
pub struct Control {
    target: RefCell<Option<(Weak<RootHelper>, u64)>>,
}

impl Control {
    /// Sends a command to the job. Error if it is no longer running, if the
    /// session has closed or if it could not be written: whoever sends it
    /// has to report it (it is not considered sent).
    pub fn send(&self, command: &str) -> Result<(), String> {
        let target = self.target.borrow();
        let Some((h, id)) = target.as_ref() else { return Err(crate::i18n::tr("The operation is no longer running").into()) };
        let Some(h) = h.upgrade().filter(|h| h.alive()) else { return Err(CLOSED.into()) };
        h.write_line(&format!("{id} @ctl {}", encode(command)))
    }

    pub fn cancel(&self) -> Result<(), String> {
        self.send("cancel")
    }
}

impl RootHelper {
    /// Opens the session: asks for the password (polkit). Error if cancelled.
    pub async fn start() -> Result<Rc<Self>, String> {
        // With fixture data, never: what is shown is not the real system
        if crate::sysfs::fake_mode() {
            return Err(FAKE_MODE.into());
        }
        let program = crate::helper_path();
        let script;
        let words: &[&str] = if std::path::Path::new(&program).is_file() {
            &["/usr/bin/pkexec", &program]
        } else {
            script = helper_script();
            &["/usr/bin/pkexec", "/bin/bash", "-c", script.as_str(), "btrfs-gtk"]
        };
        let argv: Vec<&std::ffi::OsStr> = words.iter().map(std::ffi::OsStr::new).collect();
        let proc = gio::Subprocess::newv(
            &argv,
            gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
        )
        .map_err(|e| e.to_string())?;
        let stdin = proc.stdin_pipe().ok_or(crate::i18n::tr("no input"))?;
        let out = gio::DataInputStream::new(&proc.stdout_pipe().ok_or(crate::i18n::tr("no output"))?);

        // The first line says it is already root; if pkexec fails, it never arrives
        match out.read_line_utf8_future(glib::Priority::DEFAULT).await {
            Ok(Some(l)) if l == "@@READY" => {}
            _ => {
                let _ = proc.wait_future().await;
                return Err(match proc.exit_status() {
                    126 => crate::i18n::tr("Authentication cancelled").into(),
                    127 => crate::i18n::tr("Not authorized").into(),
                    c => crate::trf!("Could not open the administrator session (code {c})", c = c),
                });
            }
        }
        let helper = Rc::new(RootHelper {
            stdin,
            jobs: RefCell::default(),
            next: Cell::new(1),
            alive: Cell::new(true),
            on_exit: RefCell::default(),
            on_notice: RefCell::default(),
            _proc: proc,
        });
        let weak = Rc::downgrade(&helper);
        glib::spawn_future_local(async move {
            while let Ok(Some(line)) = out.read_line_utf8_future(glib::Priority::DEFAULT).await {
                let Some(h) = weak.upgrade() else { return };
                h.dispatch(&line);
            }
            if let Some(h) = weak.upgrade() {
                h.alive.set(false);
                for (_, mut job) in h.jobs.borrow_mut().drain() {
                    if let Some(tx) = job.done.take() {
                        let _ = tx.send(Err(CLOSED.into()));
                    }
                }
                if let Some(f) = h.on_exit.borrow().as_ref() {
                    f();
                }
            }
        });
        Ok(helper)
    }

    pub fn alive(&self) -> bool {
        self.alive.get()
    }

    pub fn set_on_exit(&self, f: impl Fn() + 'static) {
        self.on_exit.replace(Some(Box::new(f)));
    }

    pub fn set_on_notice(&self, f: impl Fn(&str) + 'static) {
        self.on_notice.replace(Some(Box::new(f)));
    }

    fn write_line(&self, line: &str) -> Result<(), String> {
        self.stdin
            .write_all(format!("{line}\n").as_bytes(), None::<&gio::Cancellable>)
            .and_then(|_| self.stdin.flush(None::<&gio::Cancellable>))
            .map_err(|e| crate::trf!("Could not send the command to the administrator session: {e}", e = e))
    }

    fn dispatch(&self, line: &str) {
        let mut parts = line.splitn(3, ' ');
        let (Some(id), Some(kind)) = (parts.next().and_then(|i| i.parse::<u64>().ok()), parts.next()) else { return };
        let text = parts.next().unwrap_or("");
        if kind == "O" {
            if let Some(notice) = text.strip_prefix("@@ERR@@ ") {
                if let Some(f) = self.on_notice.borrow().as_ref() {
                    f(notice);
                }
                return;
            }
        }
        let mut jobs = self.jobs.borrow_mut();
        let Some(job) = jobs.get_mut(&id) else { return };
        match kind {
            "O" if text == "@@END@@" => {
                let block = std::mem::take(&mut job.block);
                (job.on_block)(&block);
            }
            "O" => {
                job.block.push_str(text);
                job.block.push('\n');
            }
            "E" => {
                job.err.push_str(text);
                job.err.push('\n');
            }
            "X" => {
                let mut job = jobs.remove(&id).unwrap();
                let res = match text.trim().parse::<i32>() {
                    Ok(0) => Ok(()),
                    Ok(code) => {
                        let err = job.err.trim().to_string();
                        Err(if err.is_empty() { crate::trf!("btrfs exited with code {code}", code = code) } else { err })
                    }
                    Err(_) => Err(crate::i18n::tr("Unexpected response from the administrator session").into()),
                };
                if let Some(tx) = job.done.take() {
                    let _ = tx.send(res);
                }
            }
            _ => {}
        }
    }

    /// Starts a job (`kind`: scrub, balance, subvols, btrfs, timer) and waits
    /// until it finishes. `on_block` receives each block terminated by `@@END@@`.
    pub async fn run(
        self: &Rc<Self>,
        kind: &str,
        args: &[&str],
        control: Option<&Rc<Control>>,
        on_block: impl FnMut(&str) + 'static,
    ) -> Result<(), String> {
        if !self.alive.get() {
            return Err(crate::i18n::tr("No administrator session").into());
        }
        let id = self.next.get();
        self.next.set(id + 1);
        let (tx, rx) = oneshot::channel();
        self.jobs.borrow_mut().insert(
            id,
            Job { block: String::new(), err: String::new(), on_block: Box::new(on_block), done: Some(tx) },
        );
        if let Some(c) = control {
            c.target.replace(Some((Rc::downgrade(self), id)));
        }
        let encoded: Vec<String> = args.iter().map(|a| encode(a)).collect();
        // If it cannot be sent, do not wait for a response that will never come
        if let Err(e) = self.write_line(&format!("{id} {kind} {}", encoded.join(" "))) {
            self.jobs.borrow_mut().remove(&id);
            if let Some(c) = control {
                c.target.replace(None);
            }
            return Err(e);
        }
        let res = rx.await.unwrap_or_else(|_| Err(CLOSED.into()));
        if let Some(c) = control {
            c.target.replace(None);
        }
        res
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_validates_targets_and_preserves_arguments() {
        let mut fx = Fixture::new("manage");
        let m = fx.mnt.clone();
        let dir = format!("{m}/dir");
        let new = format!("{m}/a new snapshot");
        let outside = format!("{}/new", fx.other);
        for (i,(cmd,a,b)) in [
            ("create", outside.as_str(), ""), ("create", &dir, ""),
            ("delete", &m, ""), ("snapshot", &dir, &outside),
            ("resize", "--help", ""), ("raid", "raid1 -f", ""),
            ("add", "/dev/null", ""), ("scrub", "-a", ""),
            ("send", &dir, &dir), ("remove", "0", ""), ("unknown", "", ""),
        ].iter().enumerate() {
            assert_ne!(fx.run(i as u64 + 1, "manage", &[cmd,UUID,&m,a,b,""]).0,0,"{cmd}");
        }
        assert!(fx.log().is_empty());
        for (i,(cmd,a,b)) in [
            ("create", new.as_str(), ""), ("snapshot-ro", &dir, &new),
            ("quota", &dir, "10G"), ("scrub", "50M", ""), ("label", "My volume", ""),
            ("resize", "-2G", ""), ("ro", &dir, ""), ("delete", &dir, ""),
        ].iter().enumerate() {
            let (rc,output,err)=fx.run(30+i as u64, "manage", &[cmd,UUID,&m,a,b,""]);
            assert_eq!(rc,0,"{cmd} {err}");
            assert!(output.contains("@@END@@"));
        }
        let log=fx.log();
        for line in [
            format!("subvolume create {new}"), format!("subvolume snapshot -r {dir} {new}"),
            format!("qgroup limit 10G {dir}"), format!("scrub limit -a -l 50M {m}"),
            format!("filesystem label {m} My volume"), format!("filesystem resize -- -2G {m}"),
            format!("property set -t subvol {dir} ro true"), format!("subvolume delete -c {dir}"),
        ] { assert!(log.lines().any(|s|s==line),"{line}"); }
    }

    /// The helper program is valid bash.
    #[test]
    fn helper_script_parses() {
        let out = std::process::Command::new("bash").args(["-n", "-c", &helper_script()]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    use std::io::{BufRead, BufReader, Write};
    use std::path::PathBuf;

    const UUID: &str = "5f1c2e7a-9b3d-4c8e-a1f0-2d6b8e4c9a71";
    const RUN: &str = "0d3f6a52-1c7b-4e8a-9b21-5a6c7d8e9f01";

    /// The real helper, without root, with a fake `btrfs` and `findmnt`
    /// that record each command. There is a Btrfs “mount” (a temporary directory)
    /// with UUID `UUID`, and another directory that is not Btrfs.
    struct Fixture {
        base: PathBuf,
        mnt: String,
        other: String,
        child: std::process::Child,
        stdin: Option<std::process::ChildStdin>,
        out: BufReader<std::process::ChildStdout>,
        /// Lines read from other jobs while waiting for one
        others: Vec<String>,
    }

    fn script(path: &std::path::Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let base = std::env::temp_dir().join(format!("btrfs-gtk-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            for d in ["bin", "tmp", "state", "mnt/dir", "other"] {
                std::fs::create_dir_all(base.join(d)).unwrap();
            }
            let mnt = base.join("mnt").display().to_string();
            let other = base.join("other").display().to_string();
            std::fs::write(base.join("state/mounts"), format!("{mnt}\tbtrfs\t{UUID}\n{other}\text4\t\n")).unwrap();
            script(
                &base.join("bin/btrfs"),
                r#"#!/bin/bash
echo "$*" >> "$FAKE_DIR/log"
case "$1 $2" in
  "scrub status") cat "$FAKE_DIR/scrub" 2>/dev/null || printf '\tno stats available\n' ;;
  "scrub start") [ -f "$FAKE_DIR/scrub-starts" ] && printf 'Status: running\n' > "$FAKE_DIR/scrub" ;;
  "property get") [ -f "$FAKE_DIR/prop-get-fails" ] && { echo "ERROR: cannot read" >&2; exit 1; }; cat "$FAKE_DIR/prop" 2>/dev/null ;;
  "balance start"|"balance resume")
    echo running > "$FAKE_DIR/balance"; sleep "$(cat "$FAKE_DIR/balance-sleep" 2>/dev/null || echo 1.5)"; rm -f "$FAKE_DIR/balance"
    cat "$FAKE_DIR/balance-msg" >&2 2>/dev/null
    exit "$(cat "$FAKE_DIR/balance-rc" 2>/dev/null || echo 0)" ;;
  "balance status")
    [ -f "$FAKE_DIR/balance-weird" ] && { cat "$FAKE_DIR/balance-weird"; exit "$(cat "$FAKE_DIR/balance-weird-rc")"; }
    if [ -f "$FAKE_DIR/balance" ]; then
      printf "Balance on '%s' is running\n1 out of about 2 chunks balanced (1 considered),  50%% left\n" "$3"; exit 1
    fi
    printf "No balance found on '%s'\n" "$3" ;;
  "property set") [ -n "$5" ] && echo "compression=$5" > "$FAKE_DIR/prop" || rm -f "$FAKE_DIR/prop" ;;
esac
exit 0
"#,
            );
            // findmnt -n -o COLUMN (-M|-T) PATH
            script(
                &base.join("bin/findmnt"),
                r#"#!/bin/bash
col=$3 how=$4 path=$5 best="" bt="" bu=""
while IFS=$'\t' read -r m t u; do
  if [ "$how" = -M ]; then [ "$path" = "$m" ] || continue
  else case "$path/" in "$m"/*) ;; *) continue ;; esac; fi
  [ ${#m} -ge ${#best} ] && { best=$m; bt=$t; bu=$u; }
done < "$FAKE_DIR/mounts"
[ -n "$best" ] || exit 1
case "$col" in TARGET) echo "$best" ;; FSTYPE) echo "$bt" ;; UUID) echo "$bu" ;; esac
"#,
            );
            // systemctl show -p Unit|ExecStart --value -- unit; enable|disable --now -- unit
            std::fs::write(base.join("state/units"), "").unwrap();
            script(
                &base.join("bin/systemctl"),
                r#"#!/bin/bash
case "$1" in
  show) found=""
        while IFS=$'\t' read -r timer svc exec; do
          [ "$3" = LoadState ] && [ "$6" = "$timer" ] && found=1
          [ "$3" = Unit ] && [ "$6" = "$timer" ] && echo "$svc"
          [ "$3" = ExecStart ] && [ "$6" = "$svc" ] && echo "$exec"
        done < "$FAKE_DIR/units"
        [ "$3" = LoadState ] && { [ -n "$found" ] && echo loaded || echo not-found; } ;;
  enable|disable) echo "start $1 $4" >> "$FAKE_DIR/log"; sleep "$(cat "$FAKE_DIR/systemctl-delay" 2>/dev/null || echo 0)"; echo "end $1 $4" >> "$FAKE_DIR/log" ;;
esac
"#,
            );
            let path = format!("{}:{}", base.join("bin").display(), std::env::var("PATH").unwrap_or_default());
            let mut child = std::process::Command::new("bash")
                .args(["-c", &helper_script(), "btrfs-gtk"])
                .env("PATH", path)
                .env("TMPDIR", base.join("tmp"))
                .env("FAKE_DIR", base.join("state"))
                .env("BTRFS_GTK_STATE", base.join("run"))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take();
            let mut out = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "@@READY");
            Fixture { base, mnt, other, child, stdin, out, others: Vec::new() }
        }

        fn send(&mut self, id: u64, kind: &str, args: &[&str]) {
            let encoded: Vec<String> = args.iter().map(|a| encode(a)).collect();
            let stdin = self.stdin.as_mut().unwrap();
            writeln!(stdin, "{id} {kind} {}", encoded.join(" ")).unwrap();
            stdin.flush().unwrap();
        }

        /// Waits until job `id` finishes: (code, output, errors).
        fn wait(&mut self, id: u64) -> (i32, String, String) {
            let (mut out, mut err) = (String::new(), String::new());
            let prefix = format!("{id} ");
            // First, what was already read for this job while waiting for another
            let mut queued: std::collections::VecDeque<String> = self.others.iter().filter(|l| l.starts_with(&prefix)).cloned().collect();
            self.others.retain(|l| !l.starts_with(&prefix));
            loop {
                let line = match queued.pop_front() {
                    Some(l) => l,
                    None => {
                        let mut line = String::new();
                        assert!(self.out.read_line(&mut line).unwrap() > 0, "the helper has closed");
                        line
                    }
                };
                if !line.starts_with(&prefix) {
                    self.others.push(line);
                    continue;
                }
                let mut parts = line.trim_end_matches('\n').splitn(3, ' ');
                parts.next();
                let (kind, text) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                match kind {
                    "X" => return (text.trim().parse().unwrap(), out, err),
                    "O" => out.push_str(&format!("{text}\n")),
                    "E" => err.push_str(&format!("{text}\n")),
                    _ => {}
                }
            }
        }

        fn run(&mut self, id: u64, kind: &str, args: &[&str]) -> (i32, String, String) {
            self.send(id, kind, args);
            self.wait(id)
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.base.join("state/log")).unwrap_or_default()
        }

        fn pid(&self) -> u32 {
            self.child.id()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    /// Many jobs in a row (like the periodic queries) leave no
    /// descriptors, FIFOs or processes behind.
    #[test]
    fn jobs_release_their_resources() {
        let mut fx = Fixture::new("reap");
        let pid = fx.pid();
        let tmp = fx.base.join("tmp");
        let fds = || std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().count();
        let fifos = || {
            std::fs::read_dir(&tmp).unwrap().flatten().flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten()).count()
        };
        let children = || {
            std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default().split_whitespace().count()
        };
        let before = fds();
        const N: u64 = 40;
        let mnt = fx.mnt.clone();
        for id in 1..=N {
            fx.send(id, "quota", &["rescan", UUID, &mnt]);
        }
        for id in 1..=N {
            assert_eq!(fx.wait(id).0, 0);
        }
        // It is released, at most, on the next wait cycle (5 s)
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while (fds() != before || fifos() != 0 || children() != 0) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert_eq!(fds(), before, "open descriptors");
        assert_eq!(fifos(), 0, "FIFOs not removed");
        assert_eq!(children(), 0, "unreaped processes");
    }

    /// Least privilege: anything not on the list, or with arguments that are not
    /// allowed, never runs.
    #[test]
    fn only_allowed_commands_run_as_root() {
        let mut fx = Fixture::new("allow");
        let mnt = fx.mnt.clone();
        let file = format!("{mnt}/dir");
        let rejected: &[(&str, &[&str])] = &[
            ("btrfs", &["device", "remove", "/dev/sda", &mnt]),
            ("sh", &["-c", "id"]),
            ("quota", &["delete", UUID, &mnt]),
            ("scrub", &["start", UUID, &mnt, "-f"]),
            ("scrub", &["resume", UUID, &mnt, "-r"]),
            ("scrub", &["cancel", UUID, &mnt]),
            // Without a filter: it would be a full balance
            ("balance", &["start", UUID, &mnt, RUN]),
            ("balance", &["start", UUID, &mnt, RUN, "-dusage=10", "-f"]),
            ("balance", &["start", UUID, &mnt, RUN, "-dusage=101"]),
            ("balance", &["start", UUID, &mnt, RUN, "-dusage=10", "-dconvert=raid0"]),
            ("balance", &["pause", UUID, &mnt, "", "-dusage=10"]),
            // Without a run, or with one that is not a UUID (it cannot be a path)
            ("balance", &["start", UUID, &mnt, "", "-dusage=10"]),
            ("balance", &["start", UUID, &mnt, "../../etc/x", "-dusage=10"]),
            ("compression", &[UUID, &file, "zstd:15"]),
            ("compression", &[UUID, "dir", "zstd"]),
            ("timer", &["enable", "evil.service"]),
            ("timer", &["mask", "btrfs-scrub@-.timer"]),
            ("timer", &["enable", "a;b.timer"]),
            // Only an unmounted block device holding that filesystem
            ("check", &["/etc/passwd", UUID]),
            ("check", &["/dev/null", UUID]),
            ("check", &[&mnt, UUID]),
            ("check", &["/dev/../etc/passwd", UUID]),
            ("check", &["/dev/null", "x; rm"]),
            ("check", &["/dev/null"]),
        ];
        for (n, (kind, args)) in rejected.iter().enumerate() {
            let (rc, _, _) = fx.run(n as u64 + 1, kind, args);
            assert_ne!(rc, 0, "{kind} {args:?} was accepted");
        }
        assert_eq!(fx.log(), "", "btrfs was run with disallowed arguments");
        // What is allowed, yes
        assert_eq!(fx.run(100, "balance", &["start", UUID, &mnt, RUN, "-dusage=10", "-musage=5"]).0, 0);
        assert!(fx.log().contains(&format!("balance start -dusage=10 -musage=5 {mnt}")));
    }

    /// Before modifying, the UUID and the mount point are checked as root.
    #[test]
    fn filesystem_is_revalidated() {
        let mut fx = Fixture::new("check");
        let (mnt, other) = (fx.mnt.clone(), fx.other.clone());
        let wrong = "00000000-0000-0000-0000-000000000000";
        assert_eq!(fx.run(1, "quota", &["enable", wrong, &mnt]).0, 3, "another UUID");
        assert_eq!(fx.run(2, "quota", &["enable", UUID, &other]).0, 3, "not Btrfs");
        assert_eq!(fx.run(3, "quota", &["enable", UUID, &format!("{mnt}/dir")]).0, 3, "not the mount point");
        assert_eq!(fx.run(4, "quota", &["enable", UUID, "/no/existe"]).0, 3, "not mounted");
        assert_eq!(fx.run(5, "quota", &["enable", "x; rm", &mnt]).0, 3, "Invalid UUID");
        assert_eq!(fx.run(6, "compression", &[UUID, other.as_str(), "zstd"]).0, 3, "path outside");
        assert_eq!(fx.log(), "", "something was changed without revalidation");
        assert_eq!(fx.run(7, "quota", &["enable", UUID, &mnt]).0, 0);
        assert_eq!(fx.log(), format!("quota enable {mnt}\n"));
        // Compression: it is changed and the resulting one is returned
        let (rc, out, _) = fx.run(8, "compression", &[UUID, &format!("{mnt}/dir"), "zstd"]);
        assert_eq!(rc, 0);
        assert!(out.contains("compression=zstd"), "{out}");
    }

    /// A scrub that btrfs reports as started, but whose status does not change, is not a
    /// success.
    #[test]
    fn scrub_start_is_verified() {
        let mut fx = Fixture::new("scrubstart");
        let mnt = fx.mnt.clone();
        let (rc, _, err) = fx.run(1, "scrub", &["start", UUID, &mnt]);
        assert_eq!(rc, 4, "{err}");
        assert!(err.contains("did not start scrub"));
        // If it really starts, yes
        std::fs::write(fx.base.join("state/scrub-starts"), "").unwrap();
        std::fs::write(fx.base.join("state/scrub"), "Status: finished\n").unwrap();
        fx.send(2, "scrub", &["start", UUID, &mnt]);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        // Already running: it is stopped so the job ends
        std::fs::write(fx.base.join("state/scrub"), "Status: aborted\n").unwrap();
        assert_eq!(fx.wait(2).0, 0);
    }

    /// The result of a balance is given by btrfs when it ends (@@RESULT@@ block):
    /// success, cancelled or error.
    #[test]
    fn balance_result_comes_from_btrfs() {
        let mut fx = Fixture::new("balanceres");
        let mnt = fx.mnt.clone();
        let (rc, out, _) = fx.run(1, "balance", &["start", UUID, &mnt, RUN, "-dusage=10"]);
        assert_eq!(rc, 0);
        assert!(out.contains("is running"), "not observed running: {out}");
        assert!(out.contains("@@RESULT@@\nrc=0\n"), "{out}");
        std::fs::write(fx.base.join("state/balance-rc"), "1").unwrap();
        std::fs::write(fx.base.join("state/balance-msg"), "ERROR: error during balancing\n").unwrap();
        let (_, out, _) = fx.run(2, "balance", &["start", UUID, &mnt, RUN, "-dusage=10"]);
        let finish = out.split("@@END@@\n").find_map(|b| crate::balance::parse_result(b.trim_start_matches('\n'))).unwrap();
        assert_eq!(finish.code, Some(1));
        assert!(finish.messages.contains("error during balancing"));
    }

    /// Commands during a follow-up (stopping a scrub) check the
    /// filesystem again, and if they cannot be carried out, a warning is given.
    #[test]
    fn control_commands_are_revalidated() {
        let mut fx = Fixture::new("ctl");
        let mnt = fx.mnt.clone();
        std::fs::write(fx.base.join("state/scrub"), "Status: running\n").unwrap();
        fx.send(1, "scrub", &["watch", UUID, &mnt]);
        std::thread::sleep(std::time::Duration::from_millis(500));
        // Another filesystem on that path
        std::fs::write(fx.base.join("state/mounts"), format!("{mnt}\tbtrfs\t11111111-2222-3333-4444-555555555555\n")).unwrap();
        writeln!(fx.stdin.as_mut().unwrap(), "1 @ctl {}", encode("cancel")).unwrap();
        fx.stdin.as_mut().unwrap().flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2500));
        std::fs::write(fx.base.join("state/scrub"), "Status: aborted\n").unwrap();
        let (rc, out, _) = fx.wait(1);
        assert_eq!(rc, 0);
        assert!(out.contains("@@ERR@@ Could not stop scrub"), "{out}");
        assert!(!fx.log().contains("scrub cancel"), "cancelled without revalidation");
    }

    /// Timers: only Btrfs routines, and one at a time per unit.
    #[test]
    fn timers_only_btrfs_routines_one_at_a_time() {
        let mut fx = Fixture::new("timers");
        let exec = |argv: &str| format!("{{ path=x ; argv[]={argv} ; ignore_errors=no ; start_time=[n/a] }}");
        let units = [
            // btrfs-progs (template instances)
            ("btrfs-scrub@-.timer", "btrfs-scrub@-.service", exec("/usr/bin/btrfs scrub start -B /")),
            ("btrfs-scrub@run-media-jo-disco\\x20externo.timer", "btrfs-scrub@run-media-jo-disco\\x20externo.service", exec("/usr/bin/btrfs scrub start -B /run/media/jo/disco externo")),
            // btrfsmaintenance
            ("btrfs-balance.timer", "btrfs-balance.service", exec("/usr/share/btrfsmaintenance/btrfs-balance.sh")),
            // Added by the user
            ("mi-balance.timer", "mi-balance.service", exec("/usr/bin/btrfs balance start -dusage=5 /")),
            ("backup.timer", "backup.service", exec("/usr/bin/rsync -a / /copia")),
            // With a routine name, but it runs something else
            ("btrfs-scrub.timer", "btrfs-scrub.service", exec("/usr/bin/rm -rf /srv")),
            ("btrfs-trampa.timer", "btrfs-trampa.service", exec("/usr/bin/echo btrfs scrub start /")),
        ];
        let table: String = units.iter().map(|(t, s, e)| format!("{t}\t{s}\t{e}\n")).collect();
        std::fs::write(fx.base.join("state/units"), table).unwrap();
        assert_ne!(fx.run(1, "timer", &["enable", "backup.timer"]).0, 0, "not Btrfs");
        assert_ne!(fx.run(2, "timer", &["enable", "unknown.timer"]).0, 0, "not installed");
        assert_ne!(fx.run(20, "timer", &["enable", "btrfs-scrub.timer"]).0, 0, "the name is insufficient");
        assert_ne!(fx.run(21, "timer", &["enable", "btrfs-trampa.timer"]).0, 0, "btrfs as an argument is insufficient");
        assert_ne!(fx.run(22, "timer", &["enable", "btrfs-scrub@none.timer"]).0, 0, "instance not installed");
        assert_eq!(fx.log(), "");
        assert_eq!(fx.run(3, "timer", &["enable", "mi-balance.timer"]).0, 0);
        assert_eq!(fx.run(4, "timer", &["disable", "btrfs-scrub@run-media-jo-disco\\x20externo.timer"]).0, 0);
        assert_eq!(fx.run(23, "timer", &["enable", "btrfs-balance.timer"]).0, 0);
        // Two commands at once on the same unit: one after the other
        std::fs::write(fx.base.join("state/log"), "").unwrap();
        std::fs::write(fx.base.join("state/systemctl-delay"), "1").unwrap();
        fx.send(5, "timer", &["enable", "btrfs-scrub@-.timer"]);
        fx.send(6, "timer", &["disable", "btrfs-scrub@-.timer"]);
        assert_eq!(fx.wait(5).0, 0);
        assert_eq!(fx.wait(6).0, 0);
        let log = fx.log();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 4, "{log}");
        assert!(lines[0].starts_with("start") && lines[1].starts_with("end") && lines[2].starts_with("start"), "operations overlapped: {log}");
    }

    /// If a job cannot be prepared, the helper says so (it does not stay
    /// without a response); and a compression that cannot be read is an error.
    #[test]
    fn failures_are_reported() {
        let mut fx = Fixture::new("fail");
        let mnt = fx.mnt.clone();
        std::fs::write(fx.base.join("state/scrub"), "Status: running\n").unwrap();
        fx.send(1, "scrub", &["watch", UUID, &mnt]);
        std::thread::sleep(std::time::Duration::from_millis(300));
        // The same number while the first one is still running: it cannot be prepared
        let (rc, _, err) = fx.run(1, "quota", &["rescan", UUID, &mnt]);
        assert_eq!(rc, 70, "{err}");
        std::fs::write(fx.base.join("state/scrub"), "Status: aborted\n").unwrap();
        assert_eq!(fx.wait(1).0, 0);
        std::fs::write(fx.base.join("state/prop-get-fails"), "").unwrap();
        // Changed, but the resulting one cannot be read: it is reported as
        // unreadable (not taken as read nor as “no compression”)
        let (rc, out, err) = fx.run(2, "compression", &[UUID, &format!("{mnt}/dir"), "zstd"]);
        assert_eq!(rc, 0, "{err}");
        assert!(out.starts_with("@@UNREAD@@"), "{out}");
        let block = out.split("@@END@@").next().unwrap();
        assert!(crate::storage_ui::compression_outcome("zstd", Some(block)).is_err());
    }

    /// Each run has its own result: whoever did not start it neither reads nor deletes it.
    #[test]
    fn balance_result_belongs_to_its_run() {
        let mut fx = Fixture::new("balancerun");
        let mnt = fx.mnt.clone();
        let other = "9b2a4c6e-8d0f-4a1b-9c3d-5e7f9a1b3c5d";
        std::fs::create_dir_all(fx.base.join("run")).unwrap();
        let file = fx.base.join(format!("run/balance-{UUID}-{other}"));
        std::fs::write(&file, "rc=0\nbalance canceled by user\n").unwrap();
        // A follow-up without its own run, or another run: it neither sees nor touches it
        let (rc, out, _) = fx.run(1, "balance", &["watch", UUID, &mnt, ""]);
        assert_eq!(rc, 0);
        assert!(!out.contains("@@RESULT@@"), "{out}");
        let (_, out, _) = fx.run(2, "balance", &["watch", UUID, &mnt, RUN]);
        assert!(!out.contains("@@RESULT@@"), "{out}");
        assert!(file.exists(), "another result was consumed");
        // Its own, yes (and only once)
        let (_, out, _) = fx.run(3, "balance", &["watch", UUID, &mnt, other]);
        assert!(out.contains("@@RESULT@@\nrc=0\nbalance canceled by user"), "{out}");
        assert!(!file.exists());
        // Two runs in a row: each gets its own
        let (_, a, _) = fx.run(4, "balance", &["start", UUID, &mnt, RUN, "-dusage=10"]);
        std::fs::write(fx.base.join("state/balance-rc"), "1").unwrap();
        let (_, b, _) = fx.run(5, "balance", &["start", UUID, &mnt, other, "-dusage=10"]);
        assert!(a.contains("@@RESULT@@\nrc=0\n") && b.contains("@@RESULT@@\nrc=1\n"), "{a}\n{b}");
    }

    /// A run that finished without a session is collected later, even if
    /// another balance is already running (started by someone else): its result is returned and
    /// the other one is not followed with its identifier.
    #[test]
    fn old_result_is_not_given_to_a_later_balance() {
        let mut fx = Fixture::new("oldrun");
        let mnt = fx.mnt.clone();
        std::fs::create_dir_all(fx.base.join("run")).unwrap();
        let file = fx.base.join(format!("run/balance-{UUID}-{RUN}"));
        std::fs::write(&file, "rc=0\n").unwrap();
        // Another balance, running for 3 s
        let other = fx.base.join("state/balance");
        std::fs::write(&other, "running").unwrap();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let _ = std::fs::remove_file(other);
        });
        let t0 = std::time::Instant::now();
        let (rc, out, _) = fx.run(1, "balance", &["watch", UUID, &mnt, RUN]);
        assert_eq!(rc, 0);
        assert!(out.contains("@@RESULT@@\nrc=0"), "{out}");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2), "followed the other balance");
        assert!(!file.exists());
        // The other one is followed without an identifier: there is no result to attribute to it
        stop.join().unwrap();
        let (_, out, _) = fx.run(2, "balance", &["watch", UUID, &mnt, ""]);
        assert!(!out.contains("@@RESULT@@"), "{out}");
    }

    /// The balance process keeps nothing from the helper: when the
    /// app closes, its output closes even though the balance continues.
    #[test]
    fn balance_process_is_detached() {
        let mut fx = Fixture::new("detach");
        let mnt = fx.mnt.clone();
        std::fs::write(fx.base.join("state/balance-sleep"), "6").unwrap();
        fx.send(1, "balance", &["start", UUID, &mnt, RUN, "-dusage=10"]);
        // Until it is seen running
        loop {
            let mut line = String::new();
            assert!(fx.out.read_line(&mut line).unwrap() > 0);
            if line.contains("is running") {
                break;
            }
        }
        let t0 = std::time::Instant::now();
        fx.stdin.take();
        let mut rest = String::new();
        let _ = std::io::Read::read_to_string(&mut fx.out, &mut rest);
        assert!(t0.elapsed() < std::time::Duration::from_secs(4), "output is still open {:?}", t0.elapsed());
        assert!(fx.base.join("state/balance").exists(), "balance should not have finished");
        assert!(!fx.log().contains("cancel"));
    }

    /// An unrecognized “balance status” response is an error, not
    /// “no balance”.
    #[test]
    fn unrecognized_balance_status_is_an_error() {
        let mut fx = Fixture::new("bstatus");
        let mnt = fx.mnt.clone();
        let cases = [("Something unexpected\n", "0"), ("No balance found on 'x'\n", "1"), ("Balance on 'x' is running\n", "0"), ("", "0")];
        for (n, (text, code)) in cases.iter().enumerate() {
            std::fs::write(fx.base.join("state/balance-weird"), text).unwrap();
            std::fs::write(fx.base.join("state/balance-weird-rc"), code).unwrap();
            let (rc, _, err) = fx.run(n as u64 + 1, "balance", &["watch", UUID, &mnt, ""]);
            assert_ne!(rc, 0, "{text:?} with code {code} was accepted");
            assert!(err.contains("unrecognized"), "{err}");
        }
    }

    #[test]
    fn control_without_job_is_an_error() {
        assert!(Control::default().send("cancel").is_err());
    }

    /// Closing the app (end of input) ends the helper and its jobs
    /// without cancelling the scrub or the balance.
    #[test]
    fn closing_does_not_cancel() {
        let mut fx = Fixture::new("close");
        let mnt = fx.mnt.clone();
        std::fs::write(fx.base.join("state/scrub"), "Status: running\n").unwrap();
        fx.send(1, "scrub", &["watch", UUID, &mnt]);
        std::thread::sleep(std::time::Duration::from_millis(500));
        fx.stdin.take();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while fx.child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(fx.child.try_wait().unwrap().is_some(), "the helper did not finish");
        // And its jobs do not keep querying either
        std::thread::sleep(std::time::Duration::from_millis(2500));
        let log = fx.log();
        let n = log.lines().count();
        std::thread::sleep(std::time::Duration::from_millis(2500));
        assert_eq!(fx.log().lines().count(), n, "a job is still running");
        assert!(!log.contains("cancel"), "{log}");
        assert!(!log.contains("pause"), "{log}");
    }

    #[test]
    fn base64_args() {
        assert_eq!(encode(""), "x");
        assert_eq!(encode("/"), "xLw==");
        assert_eq!(encode("/run/media/jo/disco externo"), "xL3J1bi9tZWRpYS9qby9kaXNjbyBleHRlcm5v");
        assert_eq!(encode("ab"), "xYWI=");
    }
}
