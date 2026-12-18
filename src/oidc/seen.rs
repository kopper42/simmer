//! Which tokens were seen lately, so that each gets one log line and not one per request.
//!
//! Only a SHA-256 of the token is kept, never the token. An entry is dropped when its time is
//! up (the token's `exp` for a token that was checked, a fixed time for one that was refused
//! before its claims could be trusted), and when the set is full the oldest goes first.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// How many fingerprints are kept at most.
pub const CAPACITY: usize = 4096;
/// How long a refused token is remembered.
pub const REFUSED_FOR: Duration = Duration::from_secs(15 * 60);
/// The longest an accepted token is remembered, whatever its `exp` says.
pub const MAX_KEEP: Duration = Duration::from_secs(24 * 3600);

pub type Fingerprint = [u8; 32];

pub fn fingerprint(token: &str) -> Fingerprint {
    Sha256::digest(token.as_bytes()).into()
}

#[derive(Debug)]
pub struct Seen {
    cap: usize,
    /// fingerprint -> (until, order)
    entries: HashMap<Fingerprint, (Instant, u64)>,
    /// order -> fingerprint, oldest first
    order: BTreeMap<u64, Fingerprint>,
    next: u64,
}

impl Default for Seen {
    fn default() -> Self {
        Self::with_capacity(CAPACITY)
    }
}

impl Seen {
    pub fn with_capacity(cap: usize) -> Self {
        Self { cap: cap.max(1), entries: HashMap::new(), order: BTreeMap::new(), next: 0 }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True the first time `fp` is offered while its earlier entry (if any) is still kept;
    /// then remembers it until `now + keep`.
    pub fn first_time(&mut self, fp: Fingerprint, keep: Duration, now: Instant) -> bool {
        if let Some((until, _)) = self.entries.get(&fp) {
            if *until > now {
                return false;
            }
            self.remove(&fp);
        }
        if self.entries.len() >= self.cap {
            self.entries.retain(|_, (until, _)| *until > now);
            let live: std::collections::HashSet<u64> = self.entries.values().map(|(_, o)| *o).collect();
            self.order.retain(|o, _| live.contains(o));
        }
        while self.entries.len() >= self.cap {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            self.entries.remove(&oldest);
        }
        let o = self.next;
        self.next += 1;
        self.entries.insert(fp, (now + keep.min(MAX_KEEP), o));
        self.order.insert(o, fp);
        true
    }

    fn remove(&mut self, fp: &Fingerprint) {
        if let Some((_, o)) = self.entries.remove(fp) {
            self.order.remove(&o);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_new_once_until_its_time_is_up() {
        let mut s = Seen::default();
        let t0 = Instant::now();
        let a = fingerprint("a.b.c");
        assert!(s.first_time(a, Duration::from_secs(60), t0));
        assert!(!s.first_time(a, Duration::from_secs(60), t0 + Duration::from_secs(59)));
        assert!(s.first_time(a, Duration::from_secs(60), t0 + Duration::from_secs(61)), "expired: new again");
        assert!(s.first_time(fingerprint("a.b.d"), Duration::from_secs(60), t0));
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn when_full_the_expired_go_first_then_the_oldest() {
        let mut s = Seen::with_capacity(3);
        let t0 = Instant::now();
        let short = Duration::from_secs(1);
        let long = Duration::from_secs(600);
        assert!(s.first_time(fingerprint("1"), long, t0));
        assert!(s.first_time(fingerprint("2"), short, t0));
        assert!(s.first_time(fingerprint("3"), long, t0));
        let later = t0 + Duration::from_secs(5);
        assert!(s.first_time(fingerprint("4"), long, later));
        assert_eq!(s.len(), 3);
        assert!(!s.first_time(fingerprint("1"), long, later), "1 was kept: 2 had expired");
        assert!(s.first_time(fingerprint("5"), long, later));
        assert_eq!(s.len(), 3);
        assert!(s.first_time(fingerprint("1"), long, later), "1 was the oldest and went");
    }

    #[test]
    fn the_fingerprint_is_a_hash_not_the_token() {
        let fp = fingerprint("secret-token");
        assert_eq!(fp.len(), 32);
        assert!(!fp.windows(6).any(|w| w == b"secret"));
    }
}
