//! What a server without Valkey keeps in its own process ends with the process. Of some of it a
//! copy is kept outside, with which the next process of the server goes on: whoever keeps it asks
//! every few seconds, and once more as the server stops, what changed since the last time.

use crate::local_backend::{LocalCacheBackend, TimedEntry};
use crate::own_keys::Held;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A key of the server's own cache, as its copy outside the process has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedKey {
    pub key: String,
    /// `None` for a key that is gone.
    pub value: Option<CopiedValue>,
}

/// What a key holds, written as text, and how long it still does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedValue {
    pub text: String,
    pub left: Duration,
}

/// The keys of which a copy is kept outside: those that start with one of `starts`.
#[derive(Debug)]
pub(crate) struct Copied {
    starts: Vec<&'static str>,
    /// Those whose copy is out of date.
    changed: Mutex<HashSet<String>>,
}

/// What a key holds, by Valkey's types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Written {
    Text(String),
    Hash(HashMap<String, String>),
    Set(HashSet<String>),
    SortedSet(HashMap<String, f64>),
    List(VecDeque<String>),
    Stream(VecDeque<(String, Vec<(String, String)>)>),
}

impl Written {
    fn of(held: &Held) -> Self {
        match held {
            Held::Text(text) => Self::Text(text.clone()),
            Held::Hash(hash) => Self::Hash(hash.lock().clone()),
            Held::Set(set) => Self::Set(set.lock().clone()),
            Held::SortedSet(set) => Self::SortedSet(set.lock().clone()),
            Held::List(list) => Self::List(list.lock().clone()),
            Held::Stream(stream) => Self::Stream(stream.lock().clone()),
        }
    }

    fn hold(self) -> Held {
        fn shared<T>(structure: T) -> Arc<Mutex<T>> {
            Arc::new(Mutex::new(structure))
        }
        match self {
            Self::Text(text) => Held::Text(text),
            Self::Hash(hash) => Held::Hash(shared(hash)),
            Self::Set(set) => Held::Set(shared(set)),
            Self::SortedSet(set) => Held::SortedSet(shared(set)),
            Self::List(list) => Held::List(shared(list)),
            Self::Stream(stream) => Held::Stream(shared(stream)),
        }
    }
}

impl LocalCacheBackend {
    /// The same store, of whose keys that start with one of `starts` a copy is kept outside:
    /// it says what of them [`changed`](Self::changed).
    pub fn with_a_copy_of(mut self, starts: impl IntoIterator<Item = &'static str>) -> Self {
        self.copied = Some(Arc::new(Copied {
            starts: starts.into_iter().collect(),
            changed: Mutex::new(HashSet::new()),
        }));
        self
    }

    /// Notes that `key` was written or deleted.
    pub(crate) fn note_change(&self, key: &str) {
        if let Some(copied) = &self.copied {
            if copied.starts.iter().any(|start| key.starts_with(start)) {
                copied.changed.lock().insert(key.to_string());
            }
        }
    }

    /// Those of the keys whose copy is out of date that `is_due` names, as they are now. Each is
    /// answered once: one whose copy could not be written is [`not_copied`](Self::not_copied).
    pub fn changed(&self, is_due: impl Fn(&str) -> bool) -> Vec<CopiedKey> {
        let Some(copied) = &self.copied else {
            return Vec::new();
        };
        let now = Instant::now();
        let changed: Vec<(String, Option<TimedEntry>)> = {
            let _alone = self.scripts.write();
            let due: Vec<String> = copied
                .changed
                .lock()
                .extract_if(|key| is_due(key))
                .collect();
            due.into_iter()
                .map(|key| {
                    let entry = self.cache.get(&key);
                    (key, entry)
                })
                .collect()
        };
        // Written once the cache is free again: what changes meanwhile is noted once more.
        let written = changed.into_iter().map(|(key, entry)| {
            let value = entry.map(|entry| {
                Ok::<_, serde_json::Error>(CopiedValue {
                    text: serde_json::to_string(&Written::of(&entry.value))?,
                    left: entry.expires_at.saturating_duration_since(now),
                })
            });
            (key, value.transpose())
        });
        written
            .filter_map(|(key, value)| match value {
                Ok(value) => Some(CopiedKey { key, value }),
                Err(error) => {
                    tracing::warn!(%error, key, "A value of the server's cache cannot be copied, so a restart forgets it");
                    None
                }
            })
            .collect()
    }

    /// The copy of `keys` is still out of date.
    pub fn not_copied(&self, keys: Vec<CopiedKey>) {
        if let Some(copied) = &self.copied {
            let mut changed = copied.changed.lock();
            changed.extend(keys.into_iter().map(|copied| copied.key));
        }
    }

    /// Takes back what a process before this one kept: how many keys. What this one holds
    /// already is newer and stays, and so does what cannot be read where it is.
    pub fn take_back(&self, copies: Vec<CopiedKey>) -> usize {
        let _alone = self.scripts.write();
        let now = Instant::now();
        let mut taken = 0;
        for CopiedKey { key, value } in copies {
            let Some(value) = value.filter(|value| !value.left.is_zero()) else {
                continue;
            };
            let written = match serde_json::from_str::<Written>(&value.text) {
                Ok(written) => written,
                Err(error) => {
                    tracing::warn!(%error, key, "A value this server kept before its restart cannot be read, so it starts anew");
                    continue;
                }
            };
            if !self.cache.contains_key(&key) {
                let entry = TimedEntry {
                    value: written.hold(),
                    expires_at: now + value.left,
                };
                self.cache.insert(key, entry);
                taken += 1;
            }
        }
        taken
    }
}
