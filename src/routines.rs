//! Routines: the maintenance timers that the distribution already ships.
//! The app does not create units of its own; it only enables or disables the existing ones.
//!
//! - `btrfs-scrub@.timer` (the btrfs-progs package of Arch and others): one
//!   instance per mount point, with the name escaped as with
//!   `systemd-escape --path`.
//! - btrfsmaintenance (openSUSE and others): `btrfs-scrub.timer` and
//!   `btrfs-balance.timer`, global; which mount points they affect and how
//!   often is set in its configuration file.

use std::collections::HashMap;
use std::path::Path;

use crate::sysfs::Filesystem;
use crate::systemd::{Systemd, TimerStatus};

/// If a command (argument list, program included) is `btrfs scrub …`
/// or `btrfs balance …` on this filesystem, returns “scrub” or
/// “balance”. Any argument counts as belonging to this filesystem if it
/// is one of its mount points or one of its devices (`/dev/…`,
/// also through links like `/dev/disk/by-uuid/…`).
pub fn btrfs_action(argv: &[String], f: &Filesystem, root: &Path) -> Option<&'static str> {
    let prog = argv.first()?;
    if prog.rsplit('/').next() != Some("btrfs") {
        return None;
    }
    let action = match argv.iter().skip(1).find(|a| !a.starts_with('-'))?.as_str() {
        "scrub" => "scrub",
        "balance" => "balance",
        _ => return None,
    };
    let is_ours = |a: &String| {
        if f.mounts.iter().any(|m| m == a) {
            return true;
        }
        if a.starts_with("/dev/") {
            let p = root.join(a.trim_start_matches('/'));
            let real = std::fs::canonicalize(&p).unwrap_or(p);
            if let Some(node) = real.file_name().and_then(|n| n.to_str()) {
                return f.devices.iter().any(|d| d.node == node);
            }
        }
        false
    };
    argv.iter().skip(2).any(is_ours).then_some(action)
}

/// Escapes a path like `systemd-escape --path` (`/` → `-`, `/mnt/a b` →
/// `mnt-a\x20b`).
pub fn escape_path(path: &str) -> String {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        return "-".into();
    }
    let mut out = String::new();
    for (i, b) in trimmed.bytes().enumerate() {
        match b {
            b'/' => out.push('-'),
            b'.' if i == 0 => out.push_str("\\x2e"),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'.' => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out
}

/// `KEY="value"` assignments of a shell-style configuration file.
pub fn parse_config(text: &str) -> HashMap<String, String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            let k = k.trim();
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let v = v.trim();
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(v);
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// Does the btrfsmaintenance list of mount points (separated by “:”,
/// or “auto” for all) include `mount`?
pub fn covers(list: &str, mounts: &[String]) -> bool {
    list.split(':')
        .map(str::trim)
        .any(|m| m == "auto" || mounts.iter().any(|x| x == m))
}

const MAINT_CONFIGS: &[&str] = &["etc/sysconfig/btrfsmaintenance", "etc/default/btrfsmaintenance"];

#[derive(Debug, Clone, PartialEq)]
pub struct Routine {
    pub timer: String,
    pub service: String,
    pub title: String,
    /// Text below the title: what it affects and how often.
    pub scope: String,
    /// `false` if it is a global routine that does not include this filesystem.
    pub covers_this: bool,
    pub status: TimerStatus,
}

/// Routines available for a filesystem with these mount points.
/// Empty if the distribution ships none.
pub async fn detect(sd: &Systemd, f: &Filesystem, root: &Path) -> Vec<Routine> {
    let mounts = &f.mounts;
    let mut out = Vec::new();
    if let Some(mount) = mounts.first() {
        if sd.installed("btrfs-scrub@.timer").await {
            let esc = escape_path(mount);
            let timer = format!("btrfs-scrub@{esc}.timer");
            let service = format!("btrfs-scrub@{esc}.service");
            let status = sd.status(&timer, &service).await;
            out.push(Routine {
                timer,
                service,
                title: crate::i18n::tr("Periodic scrub").into(),
                scope: crate::trf!("Distribution timer for {mount}", mount = mount),
                covers_this: true,
                status,
            });
        }
    }
    if sd.installed("btrfs-scrub.timer").await || sd.installed("btrfs-balance.timer").await {
        let (path, config) = MAINT_CONFIGS
            .iter()
            .find_map(|p| std::fs::read_to_string(root.join(p)).ok().map(|t| (format!("/{p}"), parse_config(&t))))
            .unwrap_or_else(|| (String::new(), HashMap::new()));
        for (what, key) in [("scrub", "SCRUB"), ("balance", "BALANCE")] {
            let timer = format!("btrfs-{what}.timer");
            if !sd.installed(&timer).await {
                continue;
            }
            let list = config.get(&format!("BTRFS_{key}_MOUNTPOINTS")).cloned().unwrap_or_default();
            let period = config.get(&format!("BTRFS_{key}_PERIOD")).cloned();
            let covers_this = covers(&list, mounts);
            let mut scope = String::from(crate::i18n::tr("btrfsmaintenance, for all filesystems it configures"));
            if let Some(p) = period.filter(|p| !p.is_empty()) {
                scope.push_str(&format!(" · {}", period_label(&p)));
            }
            if !covers_this {
                scope.push_str(&crate::trf!(" · Does not include this filesystem{arg0}", arg0 = if path.is_empty() { String::new() } else { crate::trf!(" (configured in {path})", path = path) }));
            }
            let service = format!("btrfs-{what}.service");
            let status = sd.status(&timer, &service).await;
            out.push(Routine {
                timer,
                service,
                title: if what == "scrub" { crate::i18n::tr("Periodic scrub").into() } else { crate::i18n::tr("Periodic balance").into() },
                scope,
                covers_this,
                status,
            });
        }
    }
    // Own timers (or from other packages): they are recognized by what
    // their service runs, not by the name
    for timer in sd.timers().await {
        if out.iter().any(|r| r.timer == timer) || timer == "btrfs-scrub.timer" || timer == "btrfs-balance.timer" {
            continue;
        }
        let Some((service, description, cmds)) = sd.timer_command(&timer).await else { continue };
        let Some(action) = cmds.iter().find_map(|argv| btrfs_action(argv, f, root)) else { continue };
        let status = sd.status(&timer, &service).await;
        let mut scope = crate::trf!("Additional timer: {timer}", timer = timer);
        if !description.is_empty() && description != timer {
            scope.push_str(&format!(" · {description}"));
        }
        out.push(Routine {
            timer,
            service,
            title: if action == "scrub" { crate::i18n::tr("Periodic scrub").into() } else { crate::i18n::tr("Periodic balance").into() },
            scope,
            covers_this: true,
            status,
        });
    }
    out
}

fn period_label(p: &str) -> String {
    match p {
        "daily" => crate::i18n::tr("daily").into(),
        "weekly" => crate::i18n::tr("weekly").into(),
        "monthly" => crate::i18n::tr("monthly").into(),
        "none" => crate::i18n::tr("disabled in its configuration").into(),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping() {
        assert_eq!(escape_path("/"), "-");
        assert_eq!(escape_path("/mnt/copias"), "mnt-copias");
        assert_eq!(escape_path("/run/media/jo/disco externo"), "run-media-jo-disco\\x20externo");
        assert_eq!(escape_path("/mnt/my-data"), "mnt-my\\x2ddata");
        assert_eq!(escape_path("/.hidden/"), "\\x2ehidden");
    }

    #[test]
    fn own_timer_commands() {
        let dir = std::env::temp_dir().join(format!("btrfs-gtk-routines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dev/disk/by-uuid")).unwrap();
        std::fs::write(dir.join("dev/sdb"), "").unwrap();
        std::os::unix::fs::symlink("../../sdb", dir.join("dev/disk/by-uuid/aaaa")).unwrap();
        let f = Filesystem {
            uuid: "u".into(),
            label: String::new(),
            mounts: vec!["/mnt/copias".into()],
            devices: vec![crate::sysfs::Device { node: "sdb".into(), size: None }],
            dev_errors: Default::default(),
            missing: vec![],
            data: crate::sysfs::SpaceGroup::Absent,
            metadata: crate::sysfs::SpaceGroup::Absent,
            system: crate::sysfs::SpaceGroup::Absent,
            mixed: crate::sysfs::SpaceGroup::Absent,
            metadata_chunk: None,
            exclusive_op: None,
            checksum: None,
            nodesize: None,
            sectorsize: None,
            features: vec![],
            compression: None,
            quota: crate::sysfs::QuotaState::Disabled,
        };
        let v = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(btrfs_action(&v("/usr/bin/btrfs scrub start -B /mnt/copias"), &f, &dir), Some("scrub"));
        assert_eq!(btrfs_action(&v("btrfs -q balance start -dusage=20 /mnt/copias"), &f, &dir), Some("balance"));
        assert_eq!(btrfs_action(&v("/usr/sbin/btrfs scrub start /dev/disk/by-uuid/aaaa"), &f, &dir), Some("scrub"));
        assert_eq!(btrfs_action(&v("/usr/bin/btrfs scrub start -B /"), &f, &dir), None);
        assert_eq!(btrfs_action(&v("/usr/bin/btrfs subvolume list /mnt/copias"), &f, &dir), None);
        assert_eq!(btrfs_action(&v("/usr/bin/rsync -a /mnt/copias /backup"), &f, &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn maintenance_config() {
        let c = parse_config("# comment\nBTRFS_SCRUB_MOUNTPOINTS=\"/:/home\"\nBTRFS_SCRUB_PERIOD='monthly'\nBTRFS_BALANCE_MOUNTPOINTS=auto\n");
        assert_eq!(c["BTRFS_SCRUB_MOUNTPOINTS"], "/:/home");
        assert_eq!(c["BTRFS_SCRUB_PERIOD"], "monthly");
        let mounts = vec!["/".to_string(), "/home".to_string()];
        assert!(covers(&c["BTRFS_SCRUB_MOUNTPOINTS"], &mounts));
        assert!(!covers("/srv", &mounts));
        assert!(covers(&c["BTRFS_BALANCE_MOUNTPOINTS"], &["/mnt/x".to_string()]));
    }
}
