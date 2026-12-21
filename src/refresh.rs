//! Coordination of reads: a single read of /sys at a time, stale results
//! discarded and how often to query again what does not come from
//! /sys (scrub, balance, timers). Without GTK, so it can be tested.

use std::cell::{Cell, RefCell};

/// Why it is read. If several requests are merged, the widest one counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// The periodic read: the view is only rebuilt if /sys changed.
    Periodic,
    /// Something changed outside /sys (an operation finished): the view is
    /// rebuilt even if /sys is unchanged.
    Rebuild,
    /// F5: everything that can be read with the current permissions, right now.
    Full,
}

/// One read at a time. Whatever is requested while one is running is merged
/// into a single one, done when that one finishes. That way results arrive in
/// order and a stale one never overwrites a new one.
#[derive(Default)]
pub struct Coalescer {
    running: Cell<bool>,
    pending: Cell<Option<Reason>>,
}

impl Coalescer {
    /// `true` if it has to start now; otherwise it stays pending.
    pub fn request(&self, reason: Reason) -> bool {
        if self.running.get() {
            self.pending.set(Some(self.pending.get().map_or(reason, |p| p.max(reason))));
            false
        } else {
            self.running.set(true);
            true
        }
    }

    /// When a read finishes: `Some` if another one has to be done (and it stays “running”).
    pub fn finish(&self) -> Option<Reason> {
        let next = self.pending.take();
        if next.is_none() {
            self.running.set(false);
        }
        next
    }
}

/// Query number: each new one makes the previous ones obsolete, and their
/// result is discarded when it arrives.
#[derive(Default)]
pub struct Generation(Cell<u64>);

impl Generation {
    pub fn next(&self) -> u64 {
        let n = self.0.get().wrapping_add(1);
        self.0.set(n);
        n
    }

    pub fn is_current(&self, g: u64) -> bool {
        self.0.get() == g
    }

    pub fn current(&self) -> u64 {
        self.0.get()
    }
}

/// Queue of queries done one at a time (systemd ones: a single
/// connection, and in order). What is already waiting is not repeated.
pub struct Queue<K> {
    running: Cell<bool>,
    pending: RefCell<Vec<K>>,
}

impl<K> Default for Queue<K> {
    fn default() -> Self {
        Queue { running: Cell::new(false), pending: RefCell::new(Vec::new()) }
    }
}

impl<K: PartialEq> Queue<K> {
    /// Puts `k` in the queue (if it was not there already). `true` if no
    /// query was running and it has to start being served.
    pub fn push(&self, k: K) -> bool {
        {
            let mut p = self.pending.borrow_mut();
            if !p.contains(&k) {
                p.push(k);
            }
        }
        !self.running.replace(true)
    }

    /// The next query; `None` (and the queue stops) if there are no more.
    pub fn pop(&self) -> Option<K> {
        let mut p = self.pending.borrow_mut();
        if p.is_empty() {
            self.running.set(false);
            None
        } else {
            Some(p.remove(0))
        }
    }
}

/// Changes one at a time per key (each systemd timer). Whatever is
/// requested while one is running waits, and of what waits only the latest
/// counts: enabling and disabling in a row do not launch two commands at once.
pub struct PerKey<K, V> {
    busy: RefCell<std::collections::HashMap<K, Option<V>>>,
}

impl<K, V> Default for PerKey<K, V> {
    fn default() -> Self {
        PerKey { busy: RefCell::default() }
    }
}

impl<K: std::hash::Hash + Eq, V> PerKey<K, V> {
    /// `true` if it has to be done now; otherwise it waits (replacing what
    /// was waiting).
    pub fn begin(&self, k: K, v: V) -> bool {
        let mut busy = self.busy.borrow_mut();
        match busy.get_mut(&k) {
            Some(waiting) => {
                *waiting = Some(v);
                false
            }
            None => {
                busy.insert(k, None);
                true
            }
        }
    }

    /// When one finishes: the next thing to do, or `None` (and the key
    /// becomes free).
    pub fn next(&self, k: &K) -> Option<V> {
        let mut busy = self.busy.borrow_mut();
        let next = busy.get_mut(k).and_then(Option::take);
        if next.is_none() {
            busy.remove(k);
        }
        next
    }
}

/// What is done with what does not come from /sys for a filesystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Query now (F5, the selected one).
    Now,
    /// What is known expires and is queried as soon as it is selected (F5, the others).
    Invalidate,
    /// Query when due (the periodic read).
    WhenDue,
}

/// Scope of F5: everything shown is read now (/sys of all of them, and for the
/// selected one, timers, scrub, balance and subvolumes); what is only
/// queried for the selected one expires for the others. Without F5, when due.
pub fn scope(selected: bool, full: bool) -> Scope {
    match (full, selected) {
        (true, true) => Scope::Now,
        (true, false) => Scope::Invalidate,
        (false, _) => Scope::WhenDue,
    }
}

/// How often the scrub, the balance and the timers are queried
/// again, in µs.
pub const MAX_AGE: i64 = 30_000_000;

/// Is a query due? `last` is when it was last done (`None`: never, or
/// what was known is no longer valid).
pub fn due(last: Option<i64>, now: i64, max_age: i64) -> bool {
    last.is_none_or(|l| now.saturating_sub(l) >= max_age)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_scan_at_a_time() {
        let c = Coalescer::default();
        assert!(c.request(Reason::Periodic));
        // While it lasts, the other requests are merged, with the widest scope
        assert!(!c.request(Reason::Full));
        assert!(!c.request(Reason::Periodic));
        assert_eq!(c.finish(), Some(Reason::Full));
        // The next one is still running: another one does not start
        assert!(!c.request(Reason::Rebuild));
        assert_eq!(c.finish(), Some(Reason::Rebuild));
        assert_eq!(c.finish(), None);
        assert!(c.request(Reason::Periodic));
    }

    #[test]
    fn stale_results() {
        let g = Generation::default();
        let first = g.next();
        let second = g.next();
        assert!(!g.is_current(first));
        assert!(g.is_current(second));
    }

    #[test]
    fn systemd_queue() {
        let q = Queue::default();
        assert!(q.push("a"));
        // While it is being served, another does not start; repeated ones are merged
        assert!(!q.push("b"));
        assert!(!q.push("b"));
        assert!(!q.push("a"));
        assert_eq!(q.pop(), Some("a"));
        // “a” is requested again while being queried: it goes back to the queue
        assert!(!q.push("a"));
        assert_eq!(q.pop(), Some("b"));
        assert_eq!(q.pop(), Some("a"));
        assert_eq!(q.pop(), None);
        assert!(q.push("c"));
    }

    #[test]
    fn one_change_per_unit() {
        let p = PerKey::default();
        assert!(p.begin("a.timer", true));
        // Another unit, at the same time, yes
        assert!(p.begin("b.timer", false));
        // The same one waits; and only the latest counts
        assert!(!p.begin("a.timer", false));
        assert!(!p.begin("a.timer", true));
        assert_eq!(p.next(&"a.timer"), Some(true));
        assert_eq!(p.next(&"a.timer"), None);
        assert!(p.begin("a.timer", false));
        assert_eq!(p.next(&"b.timer"), None);
    }

    #[test]
    fn f5_scope() {
        assert_eq!(scope(true, true), Scope::Now);
        assert_eq!(scope(false, true), Scope::Invalidate);
        assert_eq!(scope(true, false), Scope::WhenDue);
        assert_eq!(scope(false, false), Scope::WhenDue);
    }

    #[test]
    fn when_due() {
        assert!(due(None, 5, MAX_AGE));
        assert!(!due(Some(0), MAX_AGE - 1, MAX_AGE));
        assert!(due(Some(0), MAX_AGE, MAX_AGE));
        assert!(due(Some(10), 10, 0));
    }
}
