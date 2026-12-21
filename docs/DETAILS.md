# btrfs Volumes: detailed documentation

Btrfs status and maintenance with Rust, GTK4 and libadwaita.

Principle: the app only shows and starts what Btrfs and `btrfs-progs` already do. It adds
no features of its own and creates no systemd timers or units. Checkpoints handles Snapper configurations, and `btrfs check --repair` is left out.

## Status (overview, scrub, balance, routines, subvolumes, quotas and compression)

- **Sidebar** with the mounted Btrfs filesystems: label (or mount point), devices,
  and two indicators: operation running (balance, adding or removing a device…) and a
  warning if something needs attention.
- **Check unmounted filesystem…** (main menu): lists the Btrfs filesystems that `lsblk`
  sees and that are not mounted (nor open in the kernel, `/sys/fs/btrfs/UUID`), and runs
  `btrfs check --readonly` on one of them, showing its output as it goes. It changes
  nothing and can be cancelled. As root, the helper checks again that the device holds
  that filesystem (`blkid`) and that it is not mounted. Repairs (`--repair`) are not offered.
- Each filesystem has **three tabs**, with the switcher in the header (at the bottom, with
  a narrow window): **Status** for warnings, space, filesystem information and device controls, **Management** for subvolumes, quotas, compression and backups,
  and **Maintenance** for balance, scrub, speed limits and routines. A dot on “Maintenance” means there is something
  pending there.
- **Status** of each one:
  - **Needs attention**: missing devices, errors recorded on the disks and little
    unallocated space (when a new metadata chunk does not fit).
  - **Space**: bar with the distribution of the disks and, per type (data, metadata,
    system), used and allocated space, the profile (single, DUP, RAID1…) and what it takes
    on the disks. Unallocated space and device size.
  - **Devices** and their error counters (those of `btrfs device stats`).
  - **Information**: UUID, label, mount points, checksum, node and sector sizes,
    features.
- **Scrub** (`btrfs scrub`): start (with the check-only option, `-r`), stop,
  resume and query the last one. While it runs, progress, time left, speed and errors
  are shown in the view and in the operations indicator (at the foot of the sidebar). If
  the last scrub found errors, it appears under “Needs attention”.
- **Filtered balance** (`btrfs balance`): start by compacting data chunks with little use
  (only empty ones, or used less than 10, 25 or 50 %; with the option to include
  metadata), follow the progress, pause, resume and cancel. When it finishes it says how
  much unallocated space was gained. “Start” is highlighted when little unallocated space
  is left. There is no full balance: always with a filter.
- **Routines**: the maintenance timers the distribution already ships, with a
  switch (`systemctl enable/disable --now`, over D-Bus with polkit), next and last run
  and how it ended. If the last scheduled run failed or found uncorrected errors, it
  appears under “Needs attention”. The app does not create timers of its own:
  - `btrfs-scrub@.timer` (the btrfs-progs package of Arch and others): one instance per
    mount point (`btrfs-scrub@-.timer` for “/”, names as with `systemd-escape --path`).
  - btrfsmaintenance (openSUSE and others): `btrfs-scrub.timer` and `btrfs-balance.timer`,
    global. Their frequency is shown and whether they include this filesystem, according to
    `/etc/sysconfig/btrfsmaintenance` or `/etc/default/btrfsmaintenance`.
  - Timers added by you or by other packages: they are recognized by what their service
    runs (`ExecStart`, with the specifiers already resolved by systemd). They appear if
    the command is `btrfs scrub …` or `btrfs balance …` on a mount point or a device of
    this filesystem (also through links like `/dev/disk/by-uuid/…`). Those that call a
    script which runs btrfs internally, and cron jobs, are not recognized.
  - If there are none, it says so.
- **Subvolumes** in Management: path, ID, which one is the
  default, which are read-only and how much each takes if quotas are enabled. Snapshots
  are grouped, expandable, under their source subvolume.
- **Quotas**: whether they are enabled (and in which mode) is shown without a password from
  `/sys/fs/btrfs/<UUID>/qgroups`. Enable, disable and rescan (`btrfs quota`).
  If btrfs reports that they are out of date, it appears under “Needs attention”.
- **Compression**: that of the mount options (`compress=`, `compress-force=`) and, for a
  folder or a file, view and change its property (`btrfs property … compression`: the
  mount's, zstd, lzo, zlib or none). It only affects what is written afterwards.
- Updates itself while the window is open (see “Updates”). F5 reads everything again
  right away.

## Updates

- **Every 5 seconds** `/sys` and `/proc/self/mountinfo` are read (it is cheap). If anything
  changed, the sidebar and the view are updated.
- **Every 30 seconds**, even if `/sys` has not changed, what does not come from there is
  queried: the timers of the selected filesystem (systemd) and, with “Maintenance”
  unlocked, the status of its scrub. That way a scrub started by a timer or from the
  terminal, or a timer enabled from outside, are shown. It is also queried right away when
  another filesystem is selected or if its mount points change.
- With “Maintenance” unlocked, a **running balance** that nobody is following (started from
  outside, or one that was being followed when the session closed) starts being followed
  automatically: `/sys` says there is one, and the session reads its progress.
- **F5** reads everything shown again right away, with the current permissions:
  - `/sys` of all filesystems (the sidebar);
  - for the selected one: the timers and, with “Maintenance” unlocked, the scrub, the
    balance and the subvolume list;
  - for the others, what is only queried for the selected one (timers, scrub and
    subvolumes) is marked as expired and read as soon as they are selected. Running
    balances are always followed, whichever filesystem is selected.

  It does not clear what is shown first: the subvolume list stays on screen while it is
  read and, if the read fails, it is kept and a warning is shown.
- **There are never two reads of the same thing at once**. `/sys` reads go one at a time:
  whatever is requested while one is running is merged into one more read, when it ends.
  systemd queries go in a queue, one at a time for the whole app (a single connection) and
  without duplicates: if a filesystem that is already waiting is requested, no other entry
  is added. systemd and subvolume queries carry a number; if the result of one earlier than
  the latest arrives, it is discarded. A scrub or a balance that is already being followed
  is not queried again.
- **Each query of the administrator session releases its resources when it ends**: the
  helper closes the descriptor used to send it commands, deletes its FIFO and reaps the
  process (at most 5 seconds after it ends). Periodic queries do not accumulate anything.
- **If the administrator session closes**, whatever was being followed becomes
  “unknown” (it does not stay “running” with stale progress) and the operations
  indicator says it is no longer being followed; the scrub or the balance continue in the
  kernel. On the next unlock everything is queried again and followed again.
- **What is shown is preserved**: the selection and focus of the sidebar (its rows are
  updated in place), the scroll position of each tab (each one always has the same
  scroller and only its content changes), the expanded subvolume rows (and they are not
  rebuilt if the list has not changed) and the routine switches.
- **Unknown is not zero**: a value from `/sys` that cannot be read is reported as
  unknown. If what some block type takes is missing, the unallocated space is not
  calculated and the bar is not drawn (it would show more free space than there is); if a
  quota group lacks a size, only the other one is shown.
- **Block types that do not exist and block types that cannot be read** are different
  things. One not existing is normal (with mixed groups, “Data and metadata” replaces “Data”
  and “Metadata”), and it is simply not shown. One that exists but cannot be read appears as
  “Could not read”, and then the unallocated space is not calculated and the bar is not
  drawn. Neither if one that must be there is missing (always “System”; and “Data” and
  “Metadata”, or “Data and metadata”).
- **Unknown scrub errors are not “no errors”**. If `btrfs scrub status` does not include
  the error summary, the errors row says so, the icon is not the “success” one and, when it
  finishes, the operations indicator marks it as a warning, not a success. The same if how
  it ended could not be read. An empty, partial or unparseable summary counts as unknown.
  And the errors warning only says they were corrected if btrfs confirms it (some
  corrected and none uncorrected).

## Permissions

The **Status** tab loads without root, from `/sys/fs/btrfs/<UUID>/` and
`/proc/self/mountinfo` (including whether a balance is running or paused, through
`exclusive_operation`).

Device actions in **Status**, **Management** and **Maintenance** share one administrator session. When it is opened the password is
asked for once (polkit, with `pkexec`) and an administrator session stays open while the
app is open. Everything in that tab goes through it without asking again: scrub, balance,
subvolume list, quotas, compression and enabling or disabling timers. If cancelled, the tab
stays locked with an “Unlock” button; if the session closes (for example, because the
process is killed), the tab is locked again.

The app never runs as root: only the session does, which is a small bash program (in
`src/session.rs`) started with `pkexec`. It has the **least privilege** needed for what the
tab does: a closed list of commands, each with its arguments validated, and no `btrfs` with
free-form arguments:

| Command | What it allows |
|---|---|
| scrub | follow, start (with `-r` as the only option) or resume |
| balance | follow, pause, resume, cancel or start, only with the usage filters `-dusage=N` (required) and `-musage=N` (N from 0 to 100) |
| subvolumes | read the list (read-only) |
| manage | Fixed operations from `src/management.sh` with filesystem identity and argument checks |
| quotas | `btrfs quota enable`, `disable` or `rescan` |
| compression | `btrfs property … compression` with `zstd`, `lzo`, `zlib`, `none` or nothing, on an absolute path that exists and is not a link |
| timer | `systemctl enable/disable --now` only on Btrfs routines: an installed timer whose service runs `btrfs scrub` or `btrfs balance` (btrfs-progs, your own) or the btrfsmaintenance scripts. The real unit is checked, not its name. One command at a time per unit |

Before touching a filesystem, the session **checks again as root** that the path is still
the mount point (or, for paths on the volume, is inside) of the Btrfs filesystem with the UUID shown
in the app, with `findmnt` (or `btrfs filesystem show` if `findmnt` does not give the UUID).
If anything changed (it was unmounted, there is another disk on that path), it does nothing
and says so. The session sets `LC_ALL=C` (the btrfs output being parsed is the original
one) and a restrictive permission mask; pkexec cleans the rest of the environment.

Each command is a job with its output tagged; running jobs can be sent “cancel” or
“pause”. Before doing so, the job checks the filesystem again; if it does not match, or
btrfs cannot do it, the app says so. When it ends, each job releases its descriptor, its
FIFO and its process.

**Nothing is left waiting.** If a command cannot be sent to the session, or the session
cannot prepare the job, the app receives the error immediately. One-off btrfs and systemctl
commands, and each status query, are killed if they do not respond within 5 minutes.

**Verified results.** btrfs finishing without an error is not enough to say that something
went well:

- Scrub: it has to be seen running or with a state different from the previous one; if it
  stays the same, the app says it did not start. When it ends, it is only “no errors” if
  btrfs gives the summary.
- Balance: it is started (or resumed) in the foreground inside its own session, without any
  descriptor of the app, and when it ends it records how btrfs ended (its exit code and
  messages) in `/run/btrfs-gtk/balance-<UUID>-<run>`. Each start or resume has its own
  identifier: its result is read (and deleted) only by whoever started it, also if it is
  followed again after losing the session, even if it has already finished. If its result
  is already there when queried, it is collected and no later balance is followed with that
  identifier; and as soon as btrfs says no balance is running, the run is considered closed
  (a stale result is not looked for in another balance). That result is the only thing that
  says whether it finished successfully: “Finished” if btrfs ended without an error,
  “Cancelled” or “Paused” if btrfs says so. Without it (a balance started outside the app),
  “Paused” only if btrfs shows it as paused, and “Cancelled” only if the cancel command
  finished successfully and there is no balance anymore: “cancel requested” only says it
  was requested. An unrecognized `btrfs balance status` response (or one with an exit code
  that does not match it) is an error, not “no balance”. It no longer running, or there
  being more unallocated space, proves nothing: the freed space is only added as
  information. If it cannot be confirmed, it is a warning.
- Quotas: enabling or disabling is verified in `/sys` (`qgroups/`). If `/sys` does not tell
  (kernel older than 5.9, or it cannot be read), it is not assumed to be done. Rescan is
  only started, and that is what is reported.
- Compression: the session returns the resulting value (`btrfs property get`) and it is
  compared with the requested one. A path without its own compression, an unparseable
  response and a failed read are different things; the last two are errors. If btrfs
  accepts the change but it cannot be verified, the app does not say it was not changed:
  it says it could not be verified.

**Incompatible operations.** A balance is not started if another exclusive operation is
running (another balance, adding, removing or replacing a device, resizing…), and one that
is not paused or running is not resumed or cancelled. A scrub is not started if one is
already running or while a device is being replaced. And two quota changes, or two
compression changes, are not started at once on the same filesystem. Btrfs checks this too;
the app warns first.

**When the app closes**, the session ends and releases everything, without cancelling
anything: scrub and balance are started in their own session (`setsid`) and continue in the
kernel; the jobs that were following them stop querying.

**Unknown quotas.** `qgroups/` not existing only means “disabled” since kernel 5.9, which is
when they are published in `/sys`. Before that, or if it cannot be read, the app says it is
unknown and offers neither enabling nor disabling them.

**Fixture data** (`BTRFS_GTK_ROOT`): the app only queries. What it shows is not the real
system, so “Maintenance” cannot be unlocked (no password is asked for) and the routine
switches cannot be changed.

Why root is needed: the scrub status file (`/var/lib/btrfs/scrub.status.<UUID>`) can only
be read by root, and the same goes for scrub and balance progress and for the subvolume
list.

## Known limitations

- Error counters in `/sys` exist since kernel 5.14; on older kernels the app says so.
- The size of each device is that of the block device. If the filesystem does not take up
  the whole device, the unallocated space appears larger than it really is.
- With several devices, errors are shown by Btrfs device number: by reading `/sys` that
  number cannot be matched to the device name.

## Management

Choose a volume, then open Management. Use the plus button to create a subvolume.
Each subvolume and snapshot has a menu. Its actions check the selected ID and
UUID against the mounted path. If there is no matching mount, select the path
manually. Quota limits appear when quotas are enabled. The Compression group
separates the policy for future writes from recursive recompression.
 Select a folder or type an absolute
path. For a new subvolume, choose its parent and append a name. The destination
must be unused. The dialog shows the mount, UUID and parameters before changes.
Raw Btrfs snapshots are independent of Snapper. Manage Snapper snapshots in
Checkpoints to keep their metadata in sync.

- Use a read-only snapshot for export. Leave the parent blank for a full
  stream. For an incremental stream, first receive the matching parent at
  the destination. Import only trusted files. Exports use root-only permissions.
- Enable quotas before setting a subvolume limit. Use `none` to remove it.
  A scrub speed of `0` removes the speed limit.
- In **Status → Devices**, use the minus button next to a disk to remove it.
  The last disk cannot be removed. The controls below the list add and replace
  devices. The overflow menu shows device IDs, converts the data profile and
  resets error counters. Resize accepts `1:max` or a signed
  change such as `-2G`. The conversion changes the data profile only.
- Recursive defragmentation and recompression can break shared extents.
  Swap file creation does not activate swap. Repair is outside the app.

Run `tools/test-btrfs-vm.sh` from the project root on Fedora x86_64 with QEMU,
cpio, btrfs-progs and a kernel with built-in Btrfs and virtio support. The
test boots without networking and uses three new temporary disk images.

## Tests

`cargo test` tests the `/sys` reader with a fake tree and the parser of
`btrfs scrub status` and `btrfs balance status` with examples of each format, systemd name
escaping, the btrfsmaintenance configuration, the output of `btrfs subvolume list` and
reading quotas and compression. And, for updates: that reads do not overlap and stale ones
are discarded, when the scrub, the balance and systemd are due for a query, what happens
when the session is lost, that reading the subvolume list again does not erase the previous
one, that unknown values are not shown as zero, the scope of F5, the systemd queue, block
types that do not exist or cannot be read, the scrub indicators with unknown errors and that
the administrator helper does not accumulate descriptors, FIFOs or processes.
For permissions: the helper really runs, without root, with a fake `btrfs` and `findmnt`
that record each command, to check that what is not allowed never runs, that the
filesystem is checked again before modifying (also when stopping or pausing during a
follow-up), that a scrub that does not start is not reported as started, that the balance
result comes from btrfs and belongs to its run, that the balance process does not keep the
app's output, that an unrecognized `balance status` response is an error, that only Btrfs
routines are changed (by their real unit) and one at a time per unit, that a job that cannot
be prepared or a compression that cannot be read give an error and that closing the app
cancels nothing. The verified results of balance, quotas and compression, the incompatible
operations and that fixture data is query-only are tested too. Tests that check sizes
compare them with `glib::format_size`, not with fixed text, so they do not depend on the
language.

To see the app with made-up data (query only): `BTRFS_GTK_ROOT=/path/to/tree cargo run`,
with `sys/fs/btrfs/…` and `proc/self/mountinfo` inside that path.

## Build

Rust 1.92 or later, GTK 4.14 and libadwaita 1.5: `cargo run --release`.

## License

GPL-3.0 or later.
