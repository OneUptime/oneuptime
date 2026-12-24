//! What a server without Valkey keeps in its own process ends with the process. Of some of it a
//! copy is kept outside, with which the next process of the server goes on: whoever keeps it asks
//! every few seconds, and once more as the server stops, what changed since the last time. As the
//! server stops, the rest that still lasts a while can be written down too.
//!
//! What a Valkey holds can be read in the same form, and such a copy can be written to one.

use crate::local_backend::{LocalCacheBackend, TimedEntry};
use crate::own_keys::Held;
use crate::scripts::stream_entry;
use crate::valkey_backend::{valkey_reply_to_i64, valkey_reply_to_string, ValkeyCacheBackend};
use crate::CacheError;
use fred::interfaces::LuaInterface;
use fred::types::Value;
use futures::stream::{self, StreamExt, TryStreamExt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A key of the server's own cache, as its copy outside the process has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedKey {
    pub key: String,
    /// `None` for a key that is gone.
    pub value: Option<CopiedValue>,
}

/// How long a value counts as kept that never expires: as long as the marks that OneUptime sets for
/// good.
pub const FOR_GOOD: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// What a key holds, written as text, and how long it still does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedValue {
    pub text: String,
    pub left: Duration,
}

impl CopiedKey {
    /// What the key held and how long it still does, when it does and can be read.
    fn read(self) -> Option<(String, WholeValue, Duration)> {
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

/// All that a key holds, by Valkey's types. The same content is always written as the same text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WholeValue {
    Text(String),
    Hash(#[serde(serialize_with = "by_key")] HashMap<String, String>),
    Set(#[serde(serialize_with = "in_order")] HashSet<String>),
    SortedSet(#[serde(serialize_with = "by_key")] HashMap<String, f64>),
    List(VecDeque<String>),
    Stream(VecDeque<(String, Vec<(String, String)>)>),
}

fn by_key<S: Serializer, V: Serialize>(
    values: &HashMap<String, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(values.iter().collect::<BTreeMap<_, _>>())
}

fn in_order<S: Serializer>(members: &HashSet<String>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(members.iter().collect::<BTreeSet<_>>())
}

impl WholeValue {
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

    /// What a Valkey answers of a key: its `kind` there, and its `items`. `None` for what cannot be
    /// one.
    fn answered(kind: &str, items: Vec<Value>) -> Option<Self> {
        /// The items by twos.
        fn pairs(items: Vec<String>) -> impl Iterator<Item = (String, String)> {
            let mut items = items.into_iter();
            std::iter::from_fn(move || Some((items.next()?, items.next()?)))
        }
        if kind == "stream" {
            return Some(Self::Stream(
                items.into_iter().filter_map(stream_entry).collect(),
            ));
        }
        let items: Option<Vec<String>> = items.iter().map(valkey_reply_to_string).collect();
        let items = items?;
        Some(match kind {
            "string" => Self::Text(items.into_iter().next()?),
            "hash" => Self::Hash(pairs(items).collect()),
            "set" => Self::Set(items.into_iter().collect()),
            "zset" => {
                let scored =
                    pairs(items).map(|(member, score)| Some((member, score.parse().ok()?)));
                Self::SortedSet(scored.collect::<Option<_>>()?)
            }
            "list" => Self::List(items.into()),
            _ => return None,
        })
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

/// How many keys are handed over to a Valkey, or read there, at the same time.
const AT_ONCE: usize = 32;

/// Has the commands of `ARGV[2]` write `KEYS[1]` anew, and lets it expire `ARGV[1]` milliseconds
/// after.
const TAKE_OVER_LUA: &str = "redis.call('DEL', KEYS[1])
for _, command in ipairs(cjson.decode(ARGV[2])) do
  redis.call(command[1], KEYS[1], unpack(command, 2))
end
return redis.call('PEXPIRE', KEYS[1], ARGV[1])";

/// What `KEYS[1]` holds, if it holds anything: the kind, the milliseconds it is left, which are
/// `-1` for one that does not expire, and its items.
const READ_WHOLE_LUA: &str = "local kind = redis.call('TYPE', KEYS[1]).ok
local items
if kind == 'string' then
  items = {redis.call('GET', KEYS[1])}
elseif kind == 'hash' then
  items = redis.call('HGETALL', KEYS[1])
elseif kind == 'set' then
  items = redis.call('SMEMBERS', KEYS[1])
elseif kind == 'zset' then
  items = redis.call('ZRANGE', KEYS[1], 0, -1, 'WITHSCORES')
elseif kind == 'list' then
  items = redis.call('LRANGE', KEYS[1], 0, -1)
elseif kind == 'stream' then
  items = redis.call('XRANGE', KEYS[1], '-', '+')
else
  return false
end
return {kind, redis.call('PTTL', KEYS[1]), items}";

impl ValkeyCacheBackend {
    /// All that `key` holds in Valkey, and how long it still does: `None` for one that does not
    /// expire.
    pub async fn read_whole(
        &self,
        key: &str,
    ) -> Result<Option<(WholeValue, Option<Duration>)>, CacheError> {
        let asked = self
            .client
            .eval(READ_WHOLE_LUA, vec![key.to_string()], Vec::<String>::new());
        let answer: Value = self.answer("EVAL", key, asked).await?;
        if answer.is_null() {
            return Ok(None);
        }
        let mut parts = answer.into_array().into_iter();
        let mut part = || parts.next().unwrap_or(Value::Null);
        let (kind, left, items) = (part(), part(), part());
        let value = valkey_reply_to_string(&kind)
            .and_then(|kind| WholeValue::answered(&kind, items.into_array()))
            .ok_or_else(|| CacheError::Backend(format!("what {key} holds cannot be read")))?;
        let left = valkey_reply_to_i64(&left).and_then(|left| u64::try_from(left).ok());
        Ok(Some((value, left.map(Duration::from_millis))))
    }

    /// What `keys` hold now, as a copy outside has it. What is gone, or is of a kind that no copy
    /// has, is left out.
    pub async fn copied(&self, keys: Vec<String>) -> Result<Vec<CopiedKey>, CacheError> {
        let read = stream::iter(keys).map(|key| async move {
            let (value, left) = match self.read_whole(&key).await {
                Ok(Some(held)) => held,
                Ok(None) => return Ok(None),
                Err(error) if error.is_away() => return Err(error),
                Err(error) => {
                    tracing::debug!(key, %error, "no copy is made of this value");
                    return Ok(None);
                }
            };
            let text = serde_json::to_string(&value)
                .map_err(|error| CacheError::Backend(error.to_string()))?;
            let left = left.unwrap_or(FOR_GOOD);
            Ok(Some(CopiedKey {
                key,
                value: Some(CopiedValue { text, left }),
            }))
        });
        let read: Vec<Option<CopiedKey>> = read.buffer_unordered(AT_ONCE).try_collect().await?;
        Ok(read.into_iter().flatten().collect())
    }

    /// Takes over what a server counted without this Valkey, or in another one: how many keys. What
    /// is here under one of them is older, and goes.
    pub async fn take_over(&self, copies: Vec<CopiedKey>) -> Result<usize, CacheError> {
        let kept = copies.into_iter().filter_map(CopiedKey::read);
        stream::iter(kept)
            .map(|(key, written, left)| async move {
                let commands = serde_json::to_string(&written.commands())
                    .map_err(|error| CacheError::Backend(error.to_string()))?;
                let args = vec![left.as_millis().max(1).to_string(), commands];
                let is_there: i64 = self.eval(TAKE_OVER_LUA, &key, args).await?;
                Ok(usize::from(is_there == 1))
            })
            .buffer_unordered(AT_ONCE)
            .try_fold(0, |taken, is_there| async move { Ok(taken + is_there) })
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
                    text: serde_json::to_string(&WholeValue::of(&entry.value))?,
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
