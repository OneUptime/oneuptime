//! Reads of earlier days, kept in this process. Those days do not change, so one check of an
//! hour reads them and the others find them here. Keeping only saves a read: a check that finds
//! nothing reads and judges the same.

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many entries the reads that are kept may hold together, about 100 bytes each.
const MAX_ENTRIES: usize = 500_000;

#[derive(Debug)]
struct Kept<T> {
    until: Instant,
    entries: usize,
    read: Arc<T>,
}

/// The digest of a statement, which can be long.
type StatementKey = [u8; 32];

fn key_of(statement: &str) -> StatementKey {
    Sha256::digest(statement.as_bytes()).into()
}

/// What was read, by the statement that read it.
#[derive(Debug)]
pub(crate) struct KeptReads<T> {
    by_statement: Mutex<HashMap<StatementKey, Kept<T>>>,
}

impl<T> Default for KeptReads<T> {
    fn default() -> Self {
        Self {
            by_statement: Mutex::new(HashMap::new()),
        }
    }
}

impl<T> KeptReads<T> {
    pub(crate) fn get(&self, statement: &str) -> Option<Arc<T>> {
        let kept = self.by_statement.lock();
        let kept = kept.get(&key_of(statement))?;
        (kept.until > Instant::now()).then(|| Arc::clone(&kept.read))
    }

    /// Keeps `read` for `lasts`. `entries` is how much it holds: past the limit of all of them,
    /// the ones that end first make room.
    pub(crate) fn keep(&self, statement: &str, read: &Arc<T>, entries: usize, lasts: Duration) {
        let entries = entries.max(1);
        if entries > MAX_ENTRIES {
            return;
        }
        let now = Instant::now();
        let mut kept = self.by_statement.lock();
        kept.retain(|_, read| read.until > now);
        let mut room = MAX_ENTRIES.saturating_sub(kept.values().map(|read| read.entries).sum());
        if room < entries {
            let mut ends: Vec<(Instant, usize, StatementKey)> = kept
                .iter()
                .map(|(key, read)| (read.until, read.entries, *key))
                .collect();
            ends.sort_unstable();
            for (_, freed, key) in ends {
                if room >= entries {
                    break;
                }
                kept.remove(&key);
                room += freed;
            }
        }
        kept.insert(
            key_of(statement),
            Kept {
                until: now + lasts,
                entries,
                read: Arc::clone(read),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_is_kept_until_it_ends_or_others_need_its_room() {
        let kept: KeptReads<&str> = KeptReads::default();
        assert_eq!(kept.get("one"), None);
        kept.keep("one", &Arc::new("first"), 10, Duration::from_secs(60));
        kept.keep("gone", &Arc::new("over"), 10, Duration::ZERO);
        assert_eq!(kept.get("one").as_deref(), Some(&"first"));
        assert_eq!(kept.get("gone"), None);
        // The one that ends first makes room, and one that is too large is not kept at all.
        kept.keep("two", &Arc::new("second"), 100, Duration::from_secs(600));
        let most = MAX_ENTRIES - 100;
        kept.keep("three", &Arc::new("third"), most, Duration::from_secs(300));
        kept.keep(
            "vast",
            &Arc::new("too much"),
            MAX_ENTRIES + 1,
            Duration::from_secs(300),
        );
        let found = ["one", "two", "three", "vast"].map(|name| kept.get(name).is_some());
        assert_eq!(found, [false, true, true, false]);
        // A later read of the same statement takes the place of the one before.
        kept.keep(
            "two",
            &Arc::new("second again"),
            1,
            Duration::from_secs(600),
        );
        assert_eq!(kept.get("two").as_deref(), Some(&"second again"));
    }
}
