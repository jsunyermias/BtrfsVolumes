# btrfs Volumes

A GNOME-style graphical interface for Btrfs status and maintenance, written
in Rust with GTK 4 and libadwaita. It exposes existing Btrfs and btrfs-progs
functionality. It does not implement a separate storage engine or create
systemd timers.

[![btrfs Volumes — Space allocation and device capacity](docs/overview.png)](docs/SCREENSHOTS.md)

[Browse all 55 screenshots by task](docs/SCREENSHOTS.md)

## Features

- Overview of mounted Btrfs filesystems, space allocation, devices, errors
  and filesystem properties.
- Scrub and filtered balance, with progress and supported control operations.
- Distribution-provided maintenance timers.
- Subvolume and snapshot management, quotas, compression and stream backups.
- Filesystem labels, resizing, device changes and data profile conversion.
- Automatic refresh, operation progress and adaptive navigation.

The overview is available without root. Management and Maintenance share a restricted
administrator session authenticated through Polkit. The UI itself does not
run as root. The application excludes `btrfs check --repair` and unfiltered balance.

See the [detailed documentation](docs/DETAILS.md) for operation safeguards,
supported functionality and limitations.

## Requirements

- Rust 1.92 or newer, GTK 4.14 or newer and libadwaita 1.5 or newer (including
  development headers).
- Btrfs, btrfs-progs, systemd and Polkit.
- GNU Make, a C compiler, pkg-config, Python 3 and GNU Gettext for the build.

## Build, test and install

Run these commands from this repository. Build as a regular user.

```sh
make check
make
sudo make install
btrfs-gtk
```

This installs the app, translations, desktop files, helper and Polkit policy.
For removal use `sudo make uninstall` from the same build tree. If you change
the prefix, use the same path settings for build, installation and removal.
For a debug build use `make preview`. To update only its helper and policy,
run `sudo make PROFILE=debug install-permissions` after building the preview.
Restart the application after updating the helper.

For a read-only fixture, set `BTRFS_GTK_ROOT` to a tree with
`sys/fs/btrfs` and `proc/self/mountinfo` before launch.

## Language support

English is the source language and the only language built into the
application. Other languages use external GNU Gettext catalogs. See
[TRANSLATIONS.md](TRANSLATIONS.md) for installation, translation and testing.

## Maintenance

See [architecture and manual testing](docs/ARCHITECTURE.md),
[contribution and release steps](CONTRIBUTING.md) and
[security reporting](SECURITY.md). AI coding agents have written and
maintained this project under human supervision.

## License

GPL-3.0-or-later.
