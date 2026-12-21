//! Subvolume list (`btrfs subvolume list` and `get-default`). It needs
//! root, so it is requested through a single-password session.

use std::collections::HashSet;
use std::rc::Rc;


#[derive(Debug, Clone, PartialEq)]
pub struct Subvolume {
    pub id: u64,
    pub parent: Option<u64>,
    /// Path inside the filesystem (without the `<FS_TREE>/` prefix).
    pub path: String,
    pub uuid: Option<String>,
    /// UUID of the subvolume it is a snapshot of, if it is one.
    pub parent_uuid: Option<String>,
    pub read_only: bool,
}

/// One line of `btrfs subvolume list -p -u -q`:
/// `ID 257 gen 10 parent 5 top level 5 parent_uuid - uuid 4f… path @home`.
pub fn parse_line(line: &str) -> Option<Subvolume> {
    let (head, path) = match line.split_once(" path ") {
        Some((h, p)) => (h, p.to_string()),
        None => return None,
    };
    let path = path.strip_prefix("<FS_TREE>/").unwrap_or(&path).to_string();
    let toks: Vec<&str> = head.split_whitespace().collect();
    let mut sv = Subvolume { id: 0, parent: None, path, uuid: None, parent_uuid: None, read_only: false };
    let mut i = 0;
    while i < toks.len() {
        // “top level” is two words
        let (key, step) = if toks[i] == "top" && toks.get(i + 1) == Some(&"level") { ("top level", 2) } else { (toks[i], 1) };
        let value = toks.get(i + step).copied();
        match (key, value) {
            ("ID", Some(v)) => sv.id = v.parse().ok()?,
            ("parent", Some(v)) => sv.parent = v.parse().ok(),
            ("uuid", Some(v)) if v != "-" => sv.uuid = Some(v.to_string()),
            ("parent_uuid", Some(v)) if v != "-" => sv.parent_uuid = Some(v.to_string()),
            _ => {}
        }
        i += step + 1;
    }
    (sv.id != 0).then_some(sv)
}

/// Natural order: numbers are compared as numbers (2 before 10).
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn chunks(s: &str) -> Vec<(bool, &str)> {
        let mut out = Vec::new();
        let mut start = 0;
        let bytes = s.as_bytes();
        for i in 1..=bytes.len() {
            if i == bytes.len() || bytes[i].is_ascii_digit() != bytes[start].is_ascii_digit() {
                out.push((bytes[start].is_ascii_digit(), &s[start..i]));
                start = i;
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(cb.iter()) {
        let ord = match (x, y) {
            ((true, n), (true, m)) => {
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                n.len().cmp(&m.len()).then_with(|| n.cmp(m))
            }
            ((_, p), (_, q)) => p.cmp(q),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    ca.len().cmp(&cb.len())
}

/// What the query returns: the subvolumes and the id of the default one.
#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    pub subvolumes: Vec<Subvolume>,
    pub default_id: Option<u64>,
}

/// Joins the three outputs: `get-default`, `list -apuq` and `list -r` (read-only).
pub fn parse_listing(default: &str, all: &str, readonly: &str) -> Listing {
    let ro: HashSet<u64> = readonly.lines().filter_map(parse_line).map(|s| s.id).collect();
    let mut subvolumes: Vec<Subvolume> = all
        .lines()
        .filter_map(parse_line)
        .map(|mut s| {
            s.read_only = ro.contains(&s.id);
            s
        })
        .collect();
    subvolumes.sort_by(|a, b| natural_cmp(&a.path, &b.path));
    // “ID 5 (FS_TREE)” or a line like those of list
    let default_id = default
        .split_whitespace()
        .skip_while(|t| *t != "ID")
        .nth(1)
        .and_then(|v| v.parse().ok());
    Listing { subvolumes, default_id }
}

pub const QUERY: &str = r#"
set -u
mnt="$1"
t btrfs subvolume get-default "$mnt" || exit $?
echo @@END@@
t btrfs subvolume list -apuq "$mnt" || exit $?
echo @@END@@
t btrfs subvolume list -r "$mnt" || exit $?
echo @@END@@
"#;

/// The list, through the administrator session.
pub async fn list(helper: &Rc<crate::session::RootHelper>, uuid: &str, mount: &str) -> Result<Listing, String> {
    let blocks = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let b = blocks.clone();
    helper.run("subvols", &[uuid, mount], None, move |block| b.borrow_mut().push(block.to_string())).await?;
    let blocks = blocks.borrow();
    match blocks.as_slice() {
        [d, a, r] => Ok(parse_listing(d, a, r)),
        _ => Err(crate::i18n::tr("Unexpected response from btrfs subvolume list").into()),
    }
}

/// The subvolumes grouped for display: each one that is not a snapshot,
/// with its snapshots below it; at the end, the snapshots whose source is gone.
pub fn grouped(l: &Listing) -> (Vec<(&Subvolume, Vec<&Subvolume>)>, Vec<&Subvolume>) {
    let mut main: Vec<(&Subvolume, Vec<&Subvolume>)> =
        l.subvolumes.iter().filter(|s| s.parent_uuid.is_none()).map(|s| (s, Vec::new())).collect();
    let mut orphans = Vec::new();
    for s in l.subvolumes.iter().filter(|s| s.parent_uuid.is_some()) {
        // A snapshot of a snapshot hangs from the source of that one
        let mut origin = s.parent_uuid.as_deref();
        let mut hops = 0;
        let target = loop {
            match l.subvolumes.iter().find(|o| o.uuid.as_deref() == origin) {
                Some(o) if o.parent_uuid.is_none() => break Some(o.id),
                Some(o) if hops < 32 => {
                    origin = o.parent_uuid.as_deref();
                    hops += 1;
                }
                _ => break None,
            }
        };
        match target.and_then(|id| main.iter_mut().find(|(m, _)| m.id == id)) {
            Some((_, snaps)) => snaps.push(s),
            None => orphans.push(s),
        }
    }
    (main, orphans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing() {
        let all = "ID 256 gen 1200 parent 5 top level 5 parent_uuid - uuid aaaa-1 path <FS_TREE>/@\n\
                   ID 257 gen 1190 parent 5 top level 5 parent_uuid - uuid bbbb-2 path <FS_TREE>/@home\n\
                   ID 300 gen 900 parent 258 top level 258 parent_uuid aaaa-1 uuid cccc-3 path <FS_TREE>/@/.snapshots/1/snapshot\n\
                   ID 301 gen 950 parent 5 top level 5 parent_uuid - uuid dddd-4 path <FS_TREE>/data with spaces\n";
        let ro = "ID 300 gen 900 top level 258 path @/.snapshots/1/snapshot\n";
        let l = parse_listing("ID 256 gen 1200 top level 5 path @\n", all, ro);
        assert_eq!(l.default_id, Some(256));
        assert_eq!(l.subvolumes.len(), 4);
        let snap = l.subvolumes.iter().find(|s| s.id == 300).unwrap();
        assert!(snap.read_only);
        assert_eq!(snap.parent_uuid.as_deref(), Some("aaaa-1"));
        assert_eq!(snap.path, "@/.snapshots/1/snapshot");
        assert_eq!(l.subvolumes.iter().find(|s| s.id == 301).unwrap().path, "data with spaces");
        assert_eq!(parse_listing("ID 5 (FS_TREE)\n", "", "").default_id, Some(5));
        assert_eq!(parse_listing("", "", "").default_id, None);

        let mut v = vec!["@/.snapshots/10/snapshot", "@/.snapshots/2/snapshot", "@", "@home"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["@", "@/.snapshots/2/snapshot", "@/.snapshots/10/snapshot", "@home"]);
        assert_eq!(natural_cmp("", "a"), std::cmp::Ordering::Less);

        let (main, orphans) = grouped(&l);
        let root = main.iter().find(|(m, _)| m.path == "@").unwrap();
        assert_eq!(root.1.len(), 1);
        assert!(orphans.is_empty());
        assert_eq!(main.len(), 3);
    }
}
