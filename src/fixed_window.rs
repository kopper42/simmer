//! One fixed-window rate limiter for every place that counts attempts: logins
//! ([`crate::auth`]), changes without a login ([`crate::access::OpenWriteLimiter`]) and wrong
//! setup codes ([`crate::setup`]). The counting rule lives only here, so the three cannot
//! drift apart again.
//!
//! A key counts hits in a window that starts with its first hit. The window is over when
//! `now - start >= window`; the next hit then starts a new one. A hit over the limit is
//! refused and not counted, so a count never goes past its limit.
//!
//! The table holds at most a fixed number of keys, so a sender with ever-new keys cannot grow
//! memory. What happens when it is full of live entries is the caller's choice ([`WhenFull`]).
//! Time comes in as seconds from the caller, so tests need no clock.

use std::collections::HashMap;

/// The limit of one key: at most `limit` hits per `window` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub limit: u32,
    pub window: u64,
}

/// What a hit with a new key does when the table is full of live entries. Expired entries are
/// always dropped first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenFull {
    /// Forget the oldest entry that is below its limit. An entry at its limit is never
    /// forgotten, since that would lift a live lock-out; if every entry is at its limit the
    /// hit is refused (fail closed) until the first entry expires.
    Refuse,
    /// Forget the oldest entry, whatever its count. Never refuses because the table is full.
    EvictOldest,
    /// Do not store the new key: count it in one bucket shared by every key that found no room.
    Shared,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    start: u64,
    count: u32,
    bucket: Bucket,
}

impl Entry {
    fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.start) >= self.bucket.window
    }

    fn at_limit(&self, now: u64) -> bool {
        !self.expired(now) && self.count >= self.bucket.limit
    }

    /// Seconds until this window ends: at least 1, never more than the window.
    fn left(&self, now: u64) -> u64 {
        (self.start.saturating_add(self.bucket.window)).saturating_sub(now).clamp(1, self.bucket.window.max(1))
    }

    /// Count one hit: `Err(seconds left)` when the key is at its limit.
    fn hit(&mut self, now: u64, bucket: Bucket) -> Result<(), u64> {
        self.bucket = bucket;
        if self.expired(now) {
            self.start = now;
            self.count = 0;
        }
        if self.count >= bucket.limit {
            return Err(self.left(now));
        }
        self.count += 1;
        Ok(())
    }
}

/// Counts hits per key in fixed windows, in a table of at most `max_keys` keys.
#[derive(Debug)]
pub struct FixedWindow {
    max_keys: usize,
    when_full: WhenFull,
    entries: HashMap<String, Entry>,
    /// The bucket of [`WhenFull::Shared`].
    shared: Option<Entry>,
}

impl FixedWindow {
    pub fn new(max_keys: usize, when_full: WhenFull) -> Self {
        Self { max_keys: max_keys.max(1), when_full, entries: HashMap::new(), shared: None }
    }

    /// Count one hit of `key` at `now` (seconds) under `bucket`. `Err(seconds until this
    /// bucket's window ends)` when refused, at least 1 and never more than the window; with
    /// [`WhenFull::Refuse`] and a full table, the seconds until the first entry expires.
    pub fn hit(&mut self, now: u64, key: &str, bucket: Bucket) -> Result<(), u64> {
        if let Some(e) = self.entries.get_mut(key) {
            return e.hit(now, bucket);
        }
        if self.entries.len() >= self.max_keys {
            self.entries.retain(|_, e| !e.expired(now));
        }
        if self.entries.len() >= self.max_keys {
            match self.when_full {
                WhenFull::Refuse => {
                    let victim = self.entries.iter().filter(|(_, e)| !e.at_limit(now)).min_by_key(|(_, e)| e.start).map(|(k, _)| k.clone());
                    match victim {
                        Some(k) => {
                            self.entries.remove(&k);
                        }
                        None => return Err(self.entries.values().map(|e| e.left(now)).min().unwrap_or(1)),
                    }
                }
                WhenFull::EvictOldest => {
                    if let Some(k) = self.entries.iter().min_by_key(|(_, e)| e.start).map(|(k, _)| k.clone()) {
                        self.entries.remove(&k);
                    }
                }
                WhenFull::Shared => {
                    return self.shared.get_or_insert(Entry { start: now, count: 0, bucket }).hit(now, bucket);
                }
            }
        }
        self.entries.entry(key.to_string()).or_insert(Entry { start: now, count: 0, bucket }).hit(now, bucket)
    }

    /// Without counting: `Some(seconds left)` when `key` is at its limit now. A key that is not
    /// in the table answers for the shared bucket under [`WhenFull::Shared`], else `None`.
    pub fn over(&self, now: u64, key: &str) -> Option<u64> {
        let e = match self.entries.get(key) {
            Some(e) => e,
            None if self.when_full == WhenFull::Shared => self.shared.as_ref()?,
            None => return None,
        };
        e.at_limit(now).then(|| e.left(now))
    }

    /// Hits counted for `key` in its current window (0 when unknown or expired); the shared
    /// bucket is not looked at.
    pub fn count(&self, now: u64, key: &str) -> u32 {
        self.entries.get(key).filter(|e| !e.expired(now)).map_or(0, |e| e.count)
    }

    /// Keys in the table, expired ones included until they are dropped.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Bucket = Bucket { limit: 3, window: 60 };

    #[test]
    fn a_window_ends_when_its_length_has_passed() {
        let mut w = FixedWindow::new(10, WhenFull::Refuse);
        for _ in 0..3 {
            assert!(w.hit(1000, "a", B).is_ok());
        }
        assert_eq!(w.hit(1000, "a", B), Err(60), "the fourth hit waits the whole window");
        assert_eq!(w.hit(1059, "a", B), Err(1), "one second before the edge it still waits");
        assert_eq!(w.over(1059, "a"), Some(1));
        assert_eq!(w.over(1060, "a"), None, "at start + window the window is over");
        assert!(w.hit(1060, "a", B).is_ok(), "a new window starts at the edge");
        assert_eq!(w.count(1060, "a"), 1, "and counts from zero");
    }

    #[test]
    fn retry_seconds_count_down_and_stay_inside_the_window() {
        let mut w = FixedWindow::new(10, WhenFull::Refuse);
        for _ in 0..3 {
            w.hit(1000, "a", B).unwrap();
        }
        assert_eq!(w.hit(1020, "a", B), Err(40));
        assert_eq!(w.count(1020, "a"), 3, "a refused hit is not counted");
        // a clock that went back does not make the wait longer than the window
        assert_eq!(w.hit(900, "a", B), Err(60));
        assert_eq!(w.over(1000, "b"), None, "an unknown key is free");
        // each key keeps its own bucket
        let long = Bucket { limit: 1, window: 900 };
        w.hit(1000, "n", long).unwrap();
        assert_eq!(w.hit(1100, "n", long), Err(800));
    }

    fn fill(w: &mut FixedWindow, n: usize, now: u64, hits: u32) {
        for i in 0..n {
            for _ in 0..hits {
                w.hit(now + i as u64, &format!("k{i}"), B).unwrap();
            }
        }
    }

    #[test]
    fn refuse_evicts_the_oldest_below_its_limit_and_otherwise_fails_closed() {
        let mut w = FixedWindow::new(4, WhenFull::Refuse);
        fill(&mut w, 4, 1000, 1);
        // k0 is at its limit, so it is kept; k1 is the oldest below its limit
        w.hit(1000, "k0", B).unwrap();
        w.hit(1000, "k0", B).unwrap();
        assert!(w.hit(1010, "new", B).is_ok());
        assert_eq!(w.len(), 4);
        assert_eq!(w.count(1010, "k1"), 0, "k1 was forgotten");
        assert_eq!(w.over(1010, "k0"), Some(50), "the lock-out of k0 stands");

        // every entry at its limit: a new key is refused until the first one expires
        let mut w = FixedWindow::new(4, WhenFull::Refuse);
        fill(&mut w, 4, 1000, 3);
        assert_eq!(w.hit(1010, "new", B), Err(50), "k0 started at 1000 and ends at 1060");
        assert_eq!(w.len(), 4);
        assert!(w.hit(1060, "new", B).is_ok(), "k0 expired and made room");
        assert_eq!(w.over(1060, "k1"), Some(1), "the others are still locked out");
    }

    #[test]
    fn evict_oldest_forgets_the_oldest_whatever_its_count() {
        let mut w = FixedWindow::new(4, WhenFull::EvictOldest);
        fill(&mut w, 4, 1000, 3);
        assert!(w.hit(1010, "new", B).is_ok(), "a full table never refuses a new key");
        assert_eq!(w.len(), 4);
        assert_eq!(w.over(1010, "k0"), None, "the oldest, k0, was forgotten");
        assert_eq!(w.over(1010, "k1"), Some(51), "the others keep their counts");
        assert_eq!(w.count(1010, "new"), 1);
    }

    #[test]
    fn shared_counts_keys_without_room_in_one_bucket() {
        let mut w = FixedWindow::new(4, WhenFull::Shared);
        fill(&mut w, 4, 1000, 1);
        for _ in 0..3 {
            assert!(w.hit(1010, "x", B).is_ok());
        }
        assert_eq!(w.len(), 4, "x was not stored");
        assert_eq!(w.hit(1010, "y", B), Err(60), "y shares the bucket x filled");
        assert_eq!(w.over(1010, "z"), Some(60));
        assert_eq!(w.over(1010, "k0"), None, "stored keys keep their own counts");
        assert!(w.hit(1010, "k0", B).is_ok());
        // once entries expire there is room again
        assert!(w.hit(1070, "y", B).is_ok());
        assert_eq!(w.count(1070, "y"), 1, "y now has its own entry");
    }

    #[test]
    fn memory_stays_bounded_with_ever_new_keys() {
        for when in [WhenFull::Refuse, WhenFull::EvictOldest, WhenFull::Shared] {
            let mut w = FixedWindow::new(100, when);
            for i in 0..5_000u64 {
                let _ = w.hit(1000 + i / 100, &format!("k{i}"), B);
                assert!(w.len() <= 100, "{when:?}");
            }
            assert_eq!(w.len(), 100, "{when:?}");
        }
    }
}
