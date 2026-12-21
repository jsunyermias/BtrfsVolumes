# btrfs Volumes architecture

## Process boundaries

`src/main.rs` initializes GTK, localization and the application ID
`io.github.jsunyermias.BtrfsVolumes`. The desktop process runs as the signed-in user.
`src/related.rs` discovers installed sibling launchers. Opening another app
does not transfer the current authorization session.

The overview reads sysfs and mount information without administrator access.
`src/sysfs.rs`, `src/refresh.rs` and `src/sidebar.rs` group mounts and devices by
filesystem. Keep fixture mode read-only. The management and maintenance views
submit validated requests through `src/session.rs`. The built binary emits the
Bash helper with `--print-admin-helper`. Change its source and rebuild it.

`src/management.sh` handles operations on devices and subvolumes. Before a
mutation the mount must still correspond to the intended filesystem UUID.
`src/check_ui.rs` handles offline checks separately. Preserve the read-only
check and mounted-device refusal. See the scrub, balance and routines modules
for progress, cancellation and ownership of long-running operations.

## Installed resources

The Makefile builds the program and prepares its helper, Polkit policy and
catalogs in a single build. Rust reads `LIBEXECDIR` and `LOCALEDIR` at compile
time. The policy template must resolve to the same executable path. The default
prefix is `/usr/local`. Packages use `/usr` and may override the helper directory.
`DESTDIR` stages files without changing those runtime paths.

The gettext domain is `btrfs-gtk` in every installation. User catalogs take
precedence over the installed catalogs. The directory containing the checkout
or release archive may have any name.

## Manual verification

Run `tools/test-btrfs-vm.sh` on Fedora x86_64 with QEMU and cpio. It creates temporary disks, exercises management operations and expects `BTRFS_TEST_OK` and `VM EXIT 0`.

Test authentication separately on a GNOME desktop with a Polkit agent. Check
cancellation, retry, a second operation in the same window and a fresh launch.

## Structure

- `window.rs`, `overview.rs` and `storage_ui.rs` assemble the pages.
- `storage.rs`, `management.rs` and `subvol.rs` hold storage operations and data.
- `scrub_run.rs`, `balance_run.rs` and `routines_run.rs` handle execution.
- `ops.rs` tracks operations. `systemd.rs` handles systemd integration.

See [operation details](DETAILS.md) for the checks on each operation.
