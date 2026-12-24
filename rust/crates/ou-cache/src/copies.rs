//! What a server without Valkey keeps in its own process ends with the process. Of some of it a
//! copy is kept outside, with which the next process of the server goes on: whoever keeps it asks
//! every few seconds, and once more as the server stops, what changed since the last time. As the
//! server stops, the rest that still lasts a while can be written down too.

use crate::local_backend::{LocalCacheBackend, TimedEntry};
use crate::own_keys::Held;
use crate::valkey_backend::ValkeyCacheBackend;
use crate::CacheError;
use futures::stream::{self, StreamExt, TryStreamExt};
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

impl CopiedKey {
    /// What the key held and how long it still does, when it does and can be read.
    fn read(self) -> Option<(String, Written, Duration)> {
        let value = self.value.filter(|value| !value.left.is_zero())?;
        match serde_json::from_str(&value.text) {
            Ok(written) => Some((self.key, written, value.left)),
            Err(error) => {
                tracing::warn!(%error, key = self.key, "A value this server kept before its restart cannot be read, so it starts anew");
                None
            }
        }
    }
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

    /// The commands that write it to a Valkey: each its name, and what comes after the key.
    fn commands(self) -> Vec<Vec<String>> {
        let (name, values): (&str, Vec<Vec<String>>) = match self {
            Self::Text(text) => ("SET", vec![vec![text]]),
            Self::Hash(hash) => {
                let fields = hash.into_iter().map(|(field, value)| vec![field, value]);
                ("HSET", fields.collect())
            }
            Self::Set(set) => ("SADD", set.into_iter().map(|member| vec![member]).collect()),
            Self::SortedSet(set) => {
                let members = set.into_iter();
                let scored = members.map(|(member, score)| vec![score.to_string(), member]);
                ("ZADD", scored.collect())
            }
            Self::List(list) => ("RPUSH", list.into_iter().map(|item| vec![item]).collect()),
            Self::Stream(stream) => {
                let entries = stream.into_iter().map(|(id, fields)| {
                    let fields = fields.into_iter().flat_map(|(field, value)| [field, value]);
                    ["XADD".to_string(), id].into_iter().chain(fields).collect()
                });
                return entries.collect();
            }
        };
        let commands = values.chunks(WRITTEN_AT_ONCE).map(|values| {
            let name = std::iter::once(name.to_string());
            name.chain(values.iter().flatten().cloned()).collect()
        });
        commands.collect()
    }
}

/// How many fields, members or items one command writes at most: Lua passes on a few thousand.
const WRITTEN_AT_ONCE: usize = 1_000;

/// How many keys are handed over to a Valkey at the same time.
const HANDED_OVER_AT_ONCE: usize = 32;

/// Runs the commands of `ARGV[2]` on `KEYS[1]`, which holds nothing yet, and lets it expire
/// `ARGV[1]` milliseconds after.
const TAKE_OVER_LUA: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then
  return 0
end
for _, command in ipairs(cjson.decode(ARGV[2])) do
  redis.call(command[1], KEYS[1], unpack(command, 2))
end
redis.call('PEXPIRE', KEYS[1], ARGV[1])
return 1";

impl ValkeyCacheBackend {
    /// Takes over what a server kept in its own process before it was given this Valkey: how
    /// many keys. What is here already is newer, and stays.
    pub async fn take_over(&self, copies: Vec<CopiedKey>) -> Result<usize, CacheError> {
        let kept = copies.into_iter().filter_map(CopiedKey::read);
        stream::iter(kept)
            .map(|(key, written, left)| async move {
                let commands = serde_json::to_string(&written.commands())
                    .map_err(|error| CacheError::Backend(error.to_string()))?;
                let args = vec![left.as_millis().max(1).to_string(), commands];
                let is_new: i64 = self.eval(TAKE_OVER_LUA, &key, args).await?;
                Ok(usize::from(is_new == 1))
            })
            .buffer_unordered(HANDED_OVER_AT_ONCE)
            .try_fold(0, |taken, is_new| async move { Ok(taken + is_new) })
            .await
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

    /// Whether a copy of `key` is kept.
    pub(crate) fn is_copied(&self, key: &str) -> bool {
        let is_one =
            |copied: &Arc<Copied>| copied.starts.iter().any(|start| key.starts_with(start));
        self.copied.as_ref().is_some_and(is_one)
    }

    /// Notes that `key` was written or deleted.
    pub(crate) fn note_change(&self, key: &str) {
        if let Some(copied) = self.copied.as_ref().filter(|_| self.is_copied(key)) {
            copied.changed.lock().insert(key.to_string());
        }
    }

    /// The keys whose copy is out of date, as they are now. Each is answered once: one whose copy
    /// could not be written is [`not_copied`](Self::not_copied).
    pub fn changed(&self) -> Vec<CopiedKey> {
        let Some(copied) = &self.copied else {
            return Vec::new();
        };
        // What changes from here on is noted once more.
        let changed = std::mem::take(&mut *copied.changed.lock());
        self.written(changed.into_iter().collect())
    }

    /// The keys no copy is kept of that last for longer than `at_least`, first those that last
    /// longest.
    pub fn without_a_copy(&self, at_least: Duration) -> Vec<String> {
        let now = Instant::now();
        let left = |entry: &TimedEntry| entry.expires_at.saturating_duration_since(now);
        let keys = self.cache.iter().map(|(key, entry)| (left(&entry), key));
        let mut keys: Vec<(Duration, Arc<String>)> = keys
            .filter(|(left, key)| *left > at_least && !self.is_copied(key))
            .collect();
        keys.sort_unstable_by(|one, other| other.cmp(one));
        let keys = keys.into_iter().map(|(_, key)| Arc::unwrap_or_clone(key));
        keys.collect()
    }

    /// What `keys` hold now.
    pub fn written(&self, keys: Vec<String>) -> Vec<CopiedKey> {
        let now = Instant::now();
        let held: Vec<(String, Option<TimedEntry>)> = {
            let _alone = self.scripts.write();
            let held = keys.into_iter().map(|key| {
                let entry = self.cache.get(&key);
                (key, entry)
            });
            held.collect()
        };
        // Written once the cache is free again.
        let written = held.into_iter().map(|(key, entry)| {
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
        for (key, written, left) in copies.into_iter().filter_map(CopiedKey::read) {
            if !self.cache.contains_key(&key) {
                let entry = TimedEntry {
                    value: written.hold(),
                    expires_at: now + left,
                };
                self.cache.insert(key, entry);
                taken += 1;
            }
        }
        taken
    }
}
