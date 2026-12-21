//! Reading the Btrfs state without root: `/sys/fs/btrfs/<UUID>/` and
//! `/proc/self/mountinfo`.
//!
//! Reference: the “sysfs” chapter of the btrfs-progs documentation
//! (btrfs.readthedocs.io). Everything is read from a configurable root so it can be
//! tested with a fake tree (variable `BTRFS_GTK_ROOT`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Root from which `/sys`, `/proc` and `/dev` are read (normally `/`).
pub fn root() -> PathBuf {
    std::env::var_os("BTRFS_GTK_ROOT").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Fixture data mode (`BTRFS_GTK_ROOT`): query only. What is shown is not
/// the real system, so no password is asked for and nothing is changed (neither
/// filesystems nor timers).
pub fn fake_mode() -> bool {
    fake_mode_for(std::env::var_os("BTRFS_GTK_ROOT").as_deref())
}

fn fake_mode_for(var: Option<&std::ffi::OsStr>) -> bool {
    var.is_some()
}

/// A mounted Btrfs filesystem.
#[derive(Debug, Clone, PartialEq)]
pub struct Filesystem {
    pub uuid: String,
    /// Label (empty if it has none).
    pub label: String,
    /// Mount points, the shortest first.
    pub mounts: Vec<String>,
    /// Block devices (node name and size in bytes).
    pub devices: Vec<Device>,
    /// Error counters per device id (kernel 5.14+).
    pub dev_errors: BTreeMap<u64, DevErrors>,
    /// Device ids the kernel considers missing.
    pub missing: Vec<u64>,
    pub data: SpaceGroup,
    pub metadata: SpaceGroup,
    pub system: SpaceGroup,
    /// Data and metadata together (filesystems with mixed groups,
    /// usually small ones): then there is no “data” or “metadata”.
    pub mixed: SpaceGroup,
    /// Size of a new metadata chunk (kernel 6.0+).
    pub metadata_chunk: Option<u64>,
    /// Exclusive operation running (“balance”, “device add”…), if any.
    pub exclusive_op: Option<String>,
    pub checksum: Option<String>,
    pub nodesize: Option<u64>,
    pub sectorsize: Option<u64>,
    /// Enabled features (names in `features/`).
    pub features: Vec<String>,
    /// Compression from the mount options (`zstd:3`, `lzo`…), and whether it is forced.
    pub compression: Option<(String, bool)>,
    /// Quotas (qgroups): enabled, disabled or unknown.
    pub quota: QuotaState,
}

/// Whether quotas are enabled. `qgroups/` only exists if they are, but
/// only since kernel 5.9: before that, or if it cannot be read, it is unknown (which
/// is not the same as “disabled”).
#[derive(Debug, Clone, PartialEq)]
pub enum QuotaState {
    Disabled,
    Unknown,
    Enabled(Quota),
}

impl QuotaState {
    pub fn enabled(&self) -> Option<&Quota> {
        match self {
            QuotaState::Enabled(q) => Some(q),
            _ => None,
        }
    }

    /// `Some(true/false)` if known; `None` otherwise.
    pub fn known(&self) -> Option<bool> {
        match self {
            QuotaState::Enabled(_) => Some(true),
            QuotaState::Disabled => Some(false),
            QuotaState::Unknown => None,
        }
    }
}

/// Quota state according to `qgroups/` (the directory only exists if they are enabled).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Quota {
    /// If 1, btrfs recommends recalculating them (kernel 6.1+).
    pub inconsistent: bool,
    /// “qgroup” (full accounting) or “squota” (simple), kernel 6.7+.
    pub mode: Option<String>,
    /// Per group (level, id): referenced and exclusive bytes (`None` if they
    /// could not be read: unknown, which is not the same as zero).
    pub groups: BTreeMap<(u16, u64), (Option<u64>, Option<u64>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// Node name, e.g. `sda2` or `dm-0`.
    pub node: String,
    /// Size of the block device in bytes (may be larger than what
    /// Btrfs uses if the filesystem has not been grown).
    pub size: Option<u64>,
}

/// Counters of `error_stats` (the same as `btrfs device stats`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DevErrors {
    pub write: u64,
    pub read: u64,
    pub flush: u64,
    pub corruption: u64,
    pub generation: u64,
}

impl DevErrors {
    pub fn total(&self) -> u64 {
        self.write + self.read + self.flush + self.corruption + self.generation
    }

    fn parse(text: &str) -> Self {
        let mut e = DevErrors::default();
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let (Some(k), Some(v)) = (it.next(), it.next().and_then(|v| v.parse().ok())) else { continue };
            match k {
                "write_errs" => e.write = v,
                "read_errs" => e.read = v,
                "flush_errs" => e.flush = v,
                "corruption_errs" => e.corruption = v,
                "generation_errs" => e.generation = v,
                _ => {}
            }
        }
        e
    }
}

/// A block type from `allocation/`. Not existing is not the same as not
/// being readable: the first is normal (there is no “mixed” if the groups are not
/// mixed); the second leaves the unallocated space impossible to calculate.
#[derive(Debug, Clone, PartialEq)]
pub enum SpaceGroup {
    Absent,
    /// It exists, but could not be read (or is not a directory).
    Unreadable,
    Read(Space),
}

impl SpaceGroup {
    pub fn space(&self) -> Option<&Space> {
        match self {
            SpaceGroup::Read(s) => Some(s),
            _ => None,
        }
    }
}

/// Space of a block type (data, metadata or system). Each value is
/// `None` if its file does not exist or could not be read: unknown, which is not
/// the same as zero.
#[derive(Debug, Clone, PartialEq)]
pub struct Space {
    /// Allocated and used size, in logical bytes.
    pub total: Option<u64>,
    pub used: Option<u64>,
    /// The same, as taken on the disks (with DUP or RAID1, double).
    pub disk_total: Option<u64>,
    pub disk_used: Option<u64>,
    /// Profiles in use: “single”, “dup”, “raid1”… (more than one during a conversion).
    pub profiles: Vec<String>,
}

impl Space {
    /// Copies kept by the profile (to know how much a new chunk takes).
    pub fn copies(&self) -> u64 {
        self.profiles
            .iter()
            .map(|p| match p.as_str() {
                "dup" | "raid1" | "raid10" => 2,
                "raid1c3" => 3,
                "raid1c4" => 4,
                _ => 1,
            })
            .max()
            .unwrap_or(1)
    }
}

impl Filesystem {
    /// Sum of the disk sizes, if all of them are known.
    pub fn device_total(&self) -> Option<u64> {
        self.devices.iter().map(|d| d.size).sum()
    }

    /// Are all the block types that should be there present? There is always
    /// “system”; and “data” and “metadata”, or “mixed” instead.
    pub fn allocation_complete(&self) -> bool {
        let present = |g: &SpaceGroup| *g != SpaceGroup::Absent;
        present(&self.system) && (present(&self.mixed) || (present(&self.data) && present(&self.metadata)))
    }

    /// Physical bytes, including replicas, on the same basis as device_total.
    pub fn physical_usage(&self) -> Option<(u64, u64)> {
        if !self.missing.is_empty() || !self.allocation_complete() {
            return None;
        }
        let total = self.device_total()?;
        let mut used = 0u64;
        for group in [&self.data, &self.mixed, &self.metadata, &self.system] {
            match group {
                SpaceGroup::Absent => continue,
                SpaceGroup::Unreadable => return None,
                SpaceGroup::Read(space) => used = used.checked_add(space.disk_used?)?,
            }
        }
        (total > 0 && used <= total).then_some((used, total))
    }

    /// Disk space not yet allocated to any block
    /// type. `None` if the size of some disk is unknown, if some block
    /// type could not be read (or one that must be there is missing) or if
    /// what it takes on the disks is unknown: a calculation without it would give more
    /// free space than there is.
    pub fn unallocated(&self) -> Option<u64> {
        if !self.allocation_complete() {
            return None;
        }
        let mut allocated = 0u64;
        for g in [&self.data, &self.metadata, &self.system, &self.mixed] {
            match g {
                SpaceGroup::Absent => {}
                SpaceGroup::Unreadable => return None,
                SpaceGroup::Read(s) => allocated += s.disk_total?,
            }
        }
        Some(self.device_total()?.saturating_sub(allocated))
    }

    /// What a new metadata chunk would take on the disks. If it does not fit
    /// in the unallocated space, Btrfs may report “no space” even though the
    /// data has room.
    pub fn metadata_chunk_need(&self) -> u64 {
        let chunk = self.metadata_chunk.unwrap_or(256 * 1024 * 1024);
        let meta = self.metadata.space().or(self.mixed.space());
        chunk * meta.map(Space::copies).unwrap_or(1)
    }

    pub fn low_unallocated(&self) -> bool {
        self.unallocated().is_some_and(|u| u < self.metadata_chunk_need())
    }

    pub fn error_total(&self) -> u64 {
        self.dev_errors.values().map(DevErrors::total).sum()
    }

    /// Display name: the label or, if it has none, the mount point.
    pub fn title(&self) -> String {
        if !self.label.is_empty() {
            self.label.clone()
        } else if let Some(m) = self.mounts.first() {
            m.clone()
        } else {
            self.uuid.clone()
        }
    }
}

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

fn read_u64(p: &Path) -> Option<u64> {
    read_trim(p)?.parse().ok()
}

/// Undoes the kernel's octal escapes in mountinfo (`\040` = space).
pub(crate) fn unescape_mount(field: &str) -> String {
    let b = field.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            let digits = &b[i + 1..i + 4];
            if digits.iter().all(|c| (b'0'..=b'7').contains(c)) {
                let v = digits.iter().fold(0u32, |a, c| a * 8 + u32::from(c - b'0'));
                if let Ok(byte) = u8::try_from(v) {
                    out.push(byte);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Btrfs mounts from mountinfo: (source, mount point, filesystem options).
fn btrfs_mounts(mountinfo: &str) -> Vec<(String, String, String)> {
    mountinfo
        .lines()
        .filter_map(|line| {
            // id parent major:minor root point options [optional…] - type source options
            let (left, right) = line.split_once(" - ")?;
            let mut r = right.split(' ');
            if r.next()? != "btrfs" {
                return None;
            }
            let source = unescape_mount(r.next()?);
            let options = r.next().unwrap_or("").to_string();
            let point = unescape_mount(left.split(' ').nth(4)?);
            Some((source, point, options))
        })
        .collect()
}

/// Block node name of a mount source (`/dev/mapper/x` → `dm-0`).
fn node_of(root: &Path, source: &str) -> Option<String> {
    let p = root.join(source.trim_start_matches('/'));
    let real = fs::canonicalize(&p).unwrap_or(p);
    real.file_name()?.to_str().map(str::to_string)
}

/// `compress=zstd:3` or `compress-force=lzo` from the mount options.
fn compression_of(options: &str) -> Option<(String, bool)> {
    options.split(',').find_map(|o| {
        if let Some(v) = o.strip_prefix("compress-force=") {
            Some((v.to_string(), true))
        } else {
            o.strip_prefix("compress=").map(|v| (v.to_string(), false))
        }
    })
}

/// `qgroups_in_sysfs`: the kernel publishes quotas in /sys (5.9 or later).
fn read_quota(dir: &Path, qgroups_in_sysfs: bool) -> QuotaState {
    match fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && qgroups_in_sysfs => return QuotaState::Disabled,
        Ok(m) if m.is_dir() => {}
        _ => return QuotaState::Unknown,
    }
    let Ok(entries) = fs::read_dir(dir) else { return QuotaState::Unknown };
    let mut q = Quota {
        inconsistent: read_u64(&dir.join("inconsistent")) == Some(1),
        mode: read_trim(&dir.join("mode")),
        groups: BTreeMap::new(),
    };
    for e in entries.flatten() {
        let Some(name) = e.file_name().into_string().ok() else { continue };
        let Some((level, id)) = name.split_once('_') else { continue };
        let (Ok(level), Ok(id)) = (level.parse::<u16>(), id.parse::<u64>()) else { continue };
        let r = read_u64(&e.path().join("referenced"));
        let x = read_u64(&e.path().join("exclusive"));
        q.groups.insert((level, id), (r, x));
    }
    QuotaState::Enabled(q)
}

/// Is the kernel (according to `proc/sys/kernel/osrelease`) at least `major.minor`?
/// `false` if it cannot be read.
fn kernel_at_least(root: &Path, major: u32, minor: u32) -> bool {
    let Some(release) = read_trim(&root.join("proc/sys/kernel/osrelease")) else { return false };
    let mut parts = release.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse::<u32>().unwrap_or(0));
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => (a, b) >= (major, minor),
        _ => false,
    }
}

fn read_space(dir: &Path) -> SpaceGroup {
    match fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return SpaceGroup::Absent,
        Ok(m) if m.is_dir() => {}
        _ => return SpaceGroup::Unreadable,
    }
    let Ok(entries) = fs::read_dir(dir) else { return SpaceGroup::Unreadable };
    let mut profiles: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    profiles.sort();
    SpaceGroup::Read(Space {
        total: read_u64(&dir.join("total_bytes")),
        used: read_u64(&dir.join("bytes_used")),
        disk_total: read_u64(&dir.join("disk_total")),
        disk_used: read_u64(&dir.join("disk_used")),
        profiles,
    })
}

/// Reads a filesystem from `/sys/fs/btrfs/<uuid>`.
fn read_fs(dir: &Path, uuid: &str, qgroups_in_sysfs: bool) -> Filesystem {
    let mut devices: Vec<Device> = fs::read_dir(dir.join("devices"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let node = e.file_name().into_string().ok()?;
            // The link points to the device directory; “size” is in 512-byte sectors
            let size = read_u64(&e.path().join("size")).map(|s| s * 512);
            Some(Device { node, size })
        })
        .collect();
    devices.sort_by(|a, b| a.node.cmp(&b.node));

    let mut dev_errors = BTreeMap::new();
    let mut missing = Vec::new();
    for e in fs::read_dir(dir.join("devinfo")).into_iter().flatten().flatten() {
        let Some(id) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else { continue };
        if let Some(text) = read_trim(&e.path().join("error_stats")) {
            dev_errors.insert(id, DevErrors::parse(&text));
        }
        if read_u64(&e.path().join("missing")) == Some(1) {
            missing.push(id);
        }
    }
    missing.sort();

    let alloc = dir.join("allocation");
    let mut features: Vec<String> = fs::read_dir(dir.join("features"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    features.sort();

    Filesystem {
        uuid: uuid.to_string(),
        label: read_trim(&dir.join("label")).unwrap_or_default(),
        mounts: Vec::new(),
        devices,
        dev_errors,
        missing,
        data: read_space(&alloc.join("data")),
        metadata: read_space(&alloc.join("metadata")),
        system: read_space(&alloc.join("system")),
        mixed: read_space(&alloc.join("mixed")),
        metadata_chunk: read_u64(&alloc.join("metadata").join("chunk_size")),
        exclusive_op: read_trim(&dir.join("exclusive_operation")).filter(|s| !s.is_empty() && s != "none"),
        checksum: read_trim(&dir.join("checksum")),
        nodesize: read_u64(&dir.join("nodesize")),
        sectorsize: read_u64(&dir.join("sectorsize")),
        features,
        compression: None,
        quota: read_quota(&dir.join("qgroups"), qgroups_in_sysfs),
    }
}

/// All mounted Btrfs filesystems, with their mount points.
/// The one containing “/” goes first; the rest, by name.
pub fn scan(root: &Path) -> Vec<Filesystem> {
    let base = root.join("sys/fs/btrfs");
    let qgroups_in_sysfs = kernel_at_least(root, 5, 9);
    let mut list: Vec<Filesystem> = fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("devinfo").is_dir() || e.path().join("allocation").is_dir())
        .filter_map(|e| {
            let uuid = e.file_name().into_string().ok()?;
            Some(read_fs(&e.path(), &uuid, qgroups_in_sysfs))
        })
        .collect();

    // Each mount is matched by its device: the node appears in devices/
    let mountinfo = fs::read_to_string(root.join("proc/self/mountinfo")).unwrap_or_default();
    for (source, point, options) in btrfs_mounts(&mountinfo) {
        let Some(node) = node_of(root, &source) else { continue };
        if let Some(f) = list.iter_mut().find(|f| f.devices.iter().any(|d| d.node == node)) {
            if !f.mounts.contains(&point) {
                f.mounts.push(point);
            }
            // Btrfs options belong to the filesystem, not to each mount
            if f.compression.is_none() {
                f.compression = compression_of(&options);
            }
        }
    }
    for f in &mut list {
        f.mounts.sort_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
    }
    list.sort_by(|a, b| {
        let ra = !a.mounts.iter().any(|m| m == "/");
        let rb = !b.mounts.iter().any(|m| m == "/");
        (ra, a.title()).cmp(&(rb, b.title()))
    });
    list
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Creates a fake tree with a single-disk filesystem and a two-disk one.
    pub fn fake_root(dir: &Path) {
        let w = |p: &str, s: &str| {
            let p = dir.join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, s).unwrap();
        };
        let a = "sys/fs/btrfs/1111-aaaa";
        w(&format!("{a}/label"), "fedora\n");
        w(&format!("{a}/checksum"), "crc32c (crc32c-intel)\n");
        w(&format!("{a}/nodesize"), "16384\n");
        w(&format!("{a}/sectorsize"), "4096\n");
        w(&format!("{a}/exclusive_operation"), "none\n");
        w(&format!("{a}/features/free_space_tree"), "0x1\n");
        w(&format!("{a}/devices/nvme0n1p3/size"), &format!("{}\n", 100u64 * 1024 * 1024 * 1024 / 512));
        w(
            &format!("{a}/devinfo/1/error_stats"),
            "write_errs 0\nread_errs 0\nflush_errs 0\ncorruption_errs 0\ngeneration_errs 0\n",
        );
        w(&format!("{a}/devinfo/1/missing"), "0\n");
        let gib = 1024u64 * 1024 * 1024;
        for (t, total, used, prof, copies) in
            [("data", 90 * gib, 80 * gib, "single", 1), ("metadata", 4 * gib, 2 * gib, "dup", 2), ("system", 32 << 20, 16 << 10, "dup", 2)]
        {
            w(&format!("{a}/allocation/{t}/total_bytes"), &format!("{total}\n"));
            w(&format!("{a}/allocation/{t}/bytes_used"), &format!("{used}\n"));
            w(&format!("{a}/allocation/{t}/disk_total"), &format!("{}\n", total * copies));
            w(&format!("{a}/allocation/{t}/disk_used"), &format!("{}\n", used * copies));
            w(&format!("{a}/allocation/{t}/{prof}/total_bytes"), &format!("{total}\n"));
        }
        w(&format!("{a}/allocation/metadata/chunk_size"), &format!("{}\n", 256u64 << 20));
        w(&format!("{a}/qgroups/enabled"), "1\n");
        w(&format!("{a}/qgroups/inconsistent"), "1\n");
        w(&format!("{a}/qgroups/mode"), "qgroup\n");
        w(&format!("{a}/qgroups/0_256/referenced"), "1000\n");
        w(&format!("{a}/qgroups/0_256/exclusive"), "300\n");
        w(&format!("{a}/qgroups/1_0/referenced"), "5000\n");

        let b = "sys/fs/btrfs/2222-bbbb";
        w(&format!("{b}/label"), "\n");
        w(&format!("{b}/exclusive_operation"), "balance\n");
        w(&format!("{b}/devices/sdb/size"), &format!("{}\n", 2 * gib / 512));
        w(&format!("{b}/devices/sdc/size"), &format!("{}\n", 2 * gib / 512));
        w(&format!("{b}/devinfo/1/error_stats"), "write_errs 0\nread_errs 3\nflush_errs 0\ncorruption_errs 1\ngeneration_errs 0\n");
        w(&format!("{b}/devinfo/2/error_stats"), "write_errs 0\nread_errs 0\nflush_errs 0\ncorruption_errs 0\ngeneration_errs 0\n");
        w(&format!("{b}/devinfo/2/missing"), "1\n");
        w(&format!("{b}/allocation/data/disk_total"), &format!("{}\n", 3 * gib));
        w(&format!("{b}/allocation/data/raid1/total_bytes"), "0\n");
        w(&format!("{b}/allocation/metadata/disk_total"), &format!("{}\n", 512u64 << 20));
        w(&format!("{b}/allocation/metadata/raid1/total_bytes"), "0\n");
        w(&format!("{b}/allocation/system/disk_total"), &format!("{}\n", 64u64 << 20));

        w("proc/sys/kernel/osrelease", "6.1.0-arch1-1\n");
        w("dev/nvme0n1p3", "");
        w("dev/sdb", "");
        w(
            "proc/self/mountinfo",
            "22 1 0:21 / /proc rw - proc proc rw\n\
             30 1 0:30 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,compress=zstd:1,ssd,subvol=/root\n\
             31 30 0:30 /home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p3 rw,subvol=/home\n\
             40 30 0:40 / /mnt/my\\040backup\\040disk rw - btrfs /dev/sdb rw\n",
        );
    }

    #[test]
    fn scan_fake_tree() {
        let dir = std::env::temp_dir().join(format!("btrfs-gtk-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fake_root(&dir);
        let list = scan(&dir);
        assert_eq!(list.len(), 2);

        let root_fs = &list[0];
        assert_eq!(root_fs.label, "fedora");
        assert_eq!(root_fs.mounts, vec!["/", "/home"]);
        assert_eq!(root_fs.metadata.space().unwrap().profiles, vec!["dup"]);
        assert_eq!(root_fs.metadata.space().unwrap().copies(), 2);
        // Without mixed groups, “mixed” does not exist (and it is not an error)
        assert_eq!(root_fs.mixed, SpaceGroup::Absent);
        assert_eq!(root_fs.error_total(), 0);
        assert_eq!(root_fs.exclusive_op, None);
        let gib = 1024u64 * 1024 * 1024;
        // 100 GiB − (90 data + 8 DUP metadata + 64 MiB DUP system)
        assert_eq!(root_fs.unallocated(), Some(100 * gib - 98 * gib - (64 << 20)));
        assert!(!root_fs.low_unallocated());
        assert_eq!(root_fs.compression, Some(("zstd:1".to_string(), false)));
        let q = root_fs.quota.enabled().unwrap();
        assert!(q.inconsistent);
        assert_eq!(q.mode.as_deref(), Some("qgroup"));
        assert_eq!(q.groups.get(&(0, 256)), Some(&(Some(1000), Some(300))));
        // Without “exclusive”: unknown, not zero
        assert_eq!(q.groups.get(&(1, 0)), Some(&(Some(5000), None)));

        let other = &list[1];
        assert_eq!(other.title(), "/mnt/my backup disk");
        assert_eq!(other.compression, None);
        // Kernel 6.1: without qgroups/, disabled (and not “unknown”)
        assert_eq!(other.quota, QuotaState::Disabled);
        assert_eq!(other.exclusive_op.as_deref(), Some("balance"));
        assert_eq!(other.error_total(), 4);
        assert_eq!(other.missing, vec![2]);
        // Without total_bytes or bytes_used: unknown, not zero
        let d = other.data.space().unwrap();
        assert_eq!((d.total, d.used, d.disk_total), (None, None, Some(3 * gib)));
        // 4 GiB − 3.5 GiB − 64 MiB allocated = 448 MiB; a RAID1
        // metadata chunk of 256 MiB needs 512 MiB: it does not fit
        assert_eq!(other.unallocated(), Some(448 << 20));
        assert!(other.low_unallocated());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quotas_disabled_or_unknown() {
        let dir = std::env::temp_dir().join(format!("btrfs-gtk-quota-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("proc/sys/kernel")).unwrap();
        let q = dir.join("qgroups");
        // Without qgroups/: disabled only if the kernel publishes them in /sys
        assert_eq!(read_quota(&q, true), QuotaState::Disabled);
        assert_eq!(read_quota(&q, false), QuotaState::Unknown);
        assert_eq!(QuotaState::Unknown.known(), None);
        // qgroups/ that cannot be read (here, a file): unknown
        fs::write(&q, "x").unwrap();
        assert_eq!(read_quota(&q, true), QuotaState::Unknown);
        fs::remove_file(&q).unwrap();
        fs::create_dir(&q).unwrap();
        assert!(matches!(read_quota(&q, true), QuotaState::Enabled(_)));
        // Kernel version
        let w = |v: &str| fs::write(dir.join("proc/sys/kernel/osrelease"), v).unwrap();
        w("5.9.0\n");
        assert!(kernel_at_least(&dir, 5, 9));
        w("5.8.18-100.fc31.x86_64\n");
        assert!(!kernel_at_least(&dir, 5, 9));
        w("6.12.1-arch1-1\n");
        assert!(kernel_at_least(&dir, 5, 9));
        w("rara\n");
        assert!(!kernel_at_least(&dir, 5, 9));
        fs::remove_file(dir.join("proc/sys/kernel/osrelease")).unwrap();
        assert!(!kernel_at_least(&dir, 5, 9));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_root_is_read_only() {
        assert!(!fake_mode_for(None));
        assert!(fake_mode_for(Some(std::ffi::OsStr::new("/tmp/arbol"))));
        // Any value, also “/”: with the variable set, query only
        assert!(fake_mode_for(Some(std::ffi::OsStr::new("/"))));
    }

    #[test]
    fn mountinfo_escapes() {
        assert_eq!(unescape_mount("/a\\040b"), "/a b");
        assert_eq!(unescape_mount("/a\\777b"), "/a\\777b");
        assert_eq!(unescape_mount("/fin\\04"), "/fin\\04");
        let m = btrfs_mounts("1 0 0:1 / /x rw - ext4 /dev/a rw\n2 0 0:2 / /y rw shared:1 - btrfs /dev/b rw\n");
        assert_eq!(m, vec![("/dev/b".to_string(), "/y".to_string(), "rw".to_string())]);
        assert_eq!(compression_of("rw,compress-force=lzo,ssd"), Some(("lzo".to_string(), true)));
        assert_eq!(compression_of("rw,ssd"), None);
    }

    /// A filesystem on a 10 GiB disk, with all values known.
    pub(crate) fn sample() -> Filesystem {
        Filesystem {
            uuid: "u".into(),
            label: String::new(),
            mounts: vec![],
            devices: vec![Device { node: "sda".into(), size: Some(10 << 30) }],
            dev_errors: BTreeMap::new(),
            missing: vec![],
            data: SpaceGroup::Read(Space { total: Some(9 << 30), used: Some(8 << 30), disk_total: Some(9 << 30), disk_used: Some(8 << 30), profiles: vec!["single".into()] }),
            metadata: SpaceGroup::Read(Space { total: Some(384 << 20), used: Some(100 << 20), disk_total: Some(768 << 20), disk_used: Some(200 << 20), profiles: vec!["dup".into()] }),
            system: SpaceGroup::Read(Space { total: Some(32 << 20), used: Some(16 << 10), disk_total: Some(64 << 20), disk_used: Some(32 << 10), profiles: vec!["dup".into()] }),
            mixed: SpaceGroup::Absent,
            metadata_chunk: Some(256 << 20),
            exclusive_op: None,
            checksum: None,
            nodesize: None,
            sectorsize: None,
            features: vec![],
            compression: None,
            quota: QuotaState::Disabled,
        }
    }

    #[test]
    fn sidebar_usage_counts_replicas_and_rejects_partial_data() {
        let mut f = sample();
        let used = (8 << 30) + (200 << 20) + (32 << 10);
        assert_eq!(f.physical_usage(), Some((used, 10 << 30)));
        f.devices[0].size = Some(0);
        assert_eq!(f.physical_usage(), None);
        f.devices[0].size = Some(10 << 30);
        f.missing.push(1);
        assert_eq!(f.physical_usage(), None);
        f.missing.clear();
        f.mixed = f.data.clone();
        f.data = SpaceGroup::Absent;
        f.metadata = SpaceGroup::Absent;
        assert_eq!(f.physical_usage(), Some(((8 << 30) + (32 << 10), 10 << 30)));
        f.system = SpaceGroup::Unreadable;
        assert_eq!(f.physical_usage(), None);
    }

    #[test]
    fn low_unallocated() {
        let mut f = sample();
        // 192 MiB unallocated; a DUP chunk needs 512 MiB
        assert!(f.low_unallocated());
        f.devices[0].size = None;
        assert_eq!(f.unallocated(), None);
        assert!(!f.low_unallocated());
        // The same if what a block type takes on the disks is unknown:
        // it is not counted as zero (that would give more unallocated space than there is)
        f.devices[0].size = Some(10 << 30);
        if let SpaceGroup::Read(m) = &mut f.metadata {
            m.disk_total = None;
        }
        assert_eq!(f.unallocated(), None);
    }

    #[test]
    fn absent_and_unreadable_groups() {
        let mut f = sample();
        assert_eq!(f.unallocated(), Some((10 << 30) - (9 << 30) - (768 << 20) - (64 << 20)));
        // A block type that could not be read: not calculated
        f.system = SpaceGroup::Unreadable;
        assert_eq!(f.unallocated(), None);
        // One that must be there and is not, neither
        f.system = SpaceGroup::Absent;
        assert!(!f.allocation_complete());
        assert_eq!(f.unallocated(), None);
        // Mixed groups: no “data” or “metadata”, with “mixed”
        let mut m = sample();
        let mixed = Space { total: Some(1 << 30), used: Some(1 << 29), disk_total: Some(2 << 30), disk_used: Some(1 << 30), profiles: vec!["dup".into()] };
        m.data = SpaceGroup::Absent;
        m.metadata = SpaceGroup::Absent;
        m.mixed = SpaceGroup::Read(mixed);
        assert_eq!(m.unallocated(), Some((10 << 30) - (2 << 30) - (64 << 20)));
        assert_eq!(m.metadata_chunk_need(), 512 << 20);
        // Real directories: nonexistent versus unreadable (a file where
        // there should be a directory)
        let dir = std::env::temp_dir().join(format!("btrfs-gtk-groups-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("system"), "x").unwrap();
        assert_eq!(read_space(&dir.join("mixed")), SpaceGroup::Absent);
        assert_eq!(read_space(&dir.join("system")), SpaceGroup::Unreadable);
        let _ = fs::remove_dir_all(&dir);
    }
}
