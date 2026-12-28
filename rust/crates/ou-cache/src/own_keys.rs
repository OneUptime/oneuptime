//! What a server without Valkey keeps in its own process besides texts: the hashes, sets, sorted
//! sets, lists and streams Valkey has, and the commands on them that the Rust half of a
//! [`CacheScript`](crate::CacheScript) is made of.

use crate::local_backend::TimedEntry;
use crate::CacheError;
use chrono::Utc;
use moka::sync::Cache;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a key without an expiry is kept: as good as for ever.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// What an item of a structure takes beside its texts.
const BYTES_AN_ITEM: usize = 48;

type Hash = HashMap<String, String>;
type Set = HashSet<String>;
type SortedSet = HashMap<String, f64>;
type List = VecDeque<String>;
/// Its entries by their ids, the oldest first.
type Stream = VecDeque<StreamEntry>;

/// An entry of a stream: its id, and its fields with their values.
pub type StreamEntry = (String, Vec<(String, String)>);

/// What a key holds, by Valkey's types.
#[derive(Debug, Clone)]
pub(crate) enum Held {
    Text(String),
    Hash(Arc<Mutex<Hash>>),
    Set(Arc<Mutex<Set>>),
    SortedSet(Arc<Mutex<SortedSet>>),
    List(Arc<Mutex<List>>),
    Stream(Arc<Mutex<Stream>>),
}

impl Held {
    /// The text it is, as Valkey refuses a command for texts on anything else.
    pub(crate) fn text(&self) -> Result<&str, CacheError> {
        match self {
            Self::Text(text) => Ok(text),
            _ => Err(wrong_type()),
        }
    }

    /// About how many bytes it takes.
    pub(crate) fn bytes(&self) -> usize {
        fn all(items: impl Iterator<Item = usize>) -> usize {
            items.map(|bytes| bytes + BYTES_AN_ITEM).sum()
        }
        match self {
            Self::Text(text) => text.len(),
            Self::Hash(hash) => all(hash
                .lock()
                .iter()
                .map(|(field, value)| field.len() + value.len())),
            Self::Set(set) => all(set.lock().iter().map(String::len)),
            Self::SortedSet(set) => all(set.lock().keys().map(String::len)),
            Self::List(list) => all(list.lock().iter().map(String::len)),
            Self::Stream(stream) => all(stream.lock().iter().map(|(id, fields)| {
                let fields = fields
                    .iter()
                    .map(|(field, value)| field.len() + value.len());
                id.len() + fields.sum::<usize>()
            })),
        }
    }
}

/// A structure a key can hold.
trait Structure: Default {
    fn held(held: &Held) -> Option<&Arc<Mutex<Self>>>;
    fn hold(self) -> Held;
    /// Whether nothing is in it: such a key is gone.
    fn is_empty(&self) -> bool;
}

macro_rules! structure {
    ($structure:ty, $kind:ident) => {
        impl Structure for $structure {
            fn held(held: &Held) -> Option<&Arc<Mutex<Self>>> {
                match held {
                    Held::$kind(structure) => Some(structure),
                    _ => None,
                }
            }

            fn hold(self) -> Held {
                Held::$kind(Arc::new(Mutex::new(self)))
            }

            fn is_empty(&self) -> bool {
                <$structure>::is_empty(self)
            }
        }
    };
}

structure!(Hash, Hash);
structure!(Set, Set);
structure!(SortedSet, SortedSet);
structure!(List, List);
structure!(Stream, Stream);

/// What Valkey answers to a command for another type than the key's.
fn wrong_type() -> CacheError {
    CacheError::Backend(
        "WRONGTYPE Operation against a key holding the wrong kind of value".to_string(),
    )
}

/// What Valkey answers to counting on in a value that is no whole number, or too large a one.
pub(crate) fn not_an_integer() -> CacheError {
    CacheError::Backend("ERR value is not an integer or out of range".to_string())
}

/// The keys of a server's own cache as one script sees them, which nobody else changes or reads
/// meanwhile. Each method is the command of Valkey it is named after.
#[derive(Debug)]
pub struct OwnKeys<'a> {
    store: &'a Cache<String, TimedEntry>,
    /// What the script changed, `None` for a key that is gone.
    changed: HashMap<String, Option<TimedEntry>>,
    now: Instant,
}

impl<'a> OwnKeys<'a> {
    pub(crate) fn new(store: &'a Cache<String, TimedEntry>) -> Self {
        Self {
            store,
            changed: HashMap::new(),
            now: Instant::now(),
        }
    }

    /// Keeps what the script changed, also of one that ended with an error, as Valkey does,
    /// and hands each such key to `changed`.
    pub(crate) fn keep(self, changed: impl Fn(&str)) {
        for (key, entry) in self.changed {
            changed(&key);
            match entry {
                Some(entry) => self.store.insert(key, entry),
                None => self.store.invalidate(&key),
            }
        }
    }

    fn entry(&self, key: &str) -> Option<TimedEntry> {
        match self.changed.get(key) {
            Some(changed) => changed.clone(),
            None => self.store.get(key),
        }
    }

    fn read<S: Structure, T: Default>(
        &self,
        key: &str,
        read: impl FnOnce(&S) -> T,
    ) -> Result<T, CacheError> {
        let Some(entry) = self.entry(key) else {
            return Ok(T::default());
        };
        let structure = S::held(&entry.value).ok_or_else(wrong_type)?;
        let answer = read(&structure.lock());
        Ok(answer)
    }

    fn change<S: Structure, T>(
        &mut self,
        key: &str,
        change: impl FnOnce(&mut S) -> T,
    ) -> Result<T, CacheError> {
        let entry = self.entry(key).unwrap_or_else(|| TimedEntry {
            value: S::default().hold(),
            expires_at: self.now + FOREVER,
        });
        let structure = S::held(&entry.value).ok_or_else(wrong_type)?;
        let (answer, is_gone) = {
            let mut structure = structure.lock();
            (change(&mut structure), structure.is_empty())
        };
        let entry = (!is_gone).then_some(entry);
        self.changed.insert(key.to_string(), entry);
        Ok(answer)
    }

    pub fn exists(&self, key: &str) -> bool {
        self.entry(key).is_some()
    }

    pub fn expire(&mut self, key: &str, ttl: Duration) {
        if let Some(entry) = self.entry(key) {
            let expires_at = self.now + ttl;
            let entry = TimedEntry {
                expires_at,
                ..entry
            };
            self.changed.insert(key.to_string(), Some(entry));
        }
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let entry = self.entry(key);
        entry
            .map(|entry| entry.value.text().map(str::to_string))
            .transpose()
    }

    /// `SET` with an expiry.
    pub fn set(&mut self, key: &str, value: impl Into<String>, ttl: Duration) {
        let entry = TimedEntry {
            value: Held::Text(value.into()),
            expires_at: self.now + ttl,
        };
        self.changed.insert(key.to_string(), Some(entry));
    }

    /// What the key counts after it.
    pub fn incrby(&mut self, key: &str, by: i64) -> Result<i64, CacheError> {
        let entry = self.entry(key).unwrap_or_else(|| TimedEntry {
            value: Held::Text("0".to_string()),
            expires_at: self.now + FOREVER,
        });
        let count = entry.count()?.checked_add(by).ok_or_else(not_an_integer)?;
        let entry = TimedEntry {
            value: Held::Text(count.to_string()),
            ..entry
        };
        self.changed.insert(key.to_string(), Some(entry));
        Ok(count)
    }

    pub fn hget(&self, key: &str, field: &str) -> Result<Option<String>, CacheError> {
        self.read(key, |hash: &Hash| hash.get(field).cloned())
    }

    /// The whole number in a field: 0 without one.
    pub fn hget_number(&self, key: &str, field: &str) -> Result<i64, CacheError> {
        let value = self.hget(key, field)?;
        Ok(value.and_then(|value| value.parse().ok()).unwrap_or(0))
    }

    pub fn hgetall(&self, key: &str) -> Result<HashMap<String, String>, CacheError> {
        self.read(key, Hash::clone)
    }

    pub fn hlen(&self, key: &str) -> Result<usize, CacheError> {
        self.read(key, |hash: &Hash| hash.len())
    }

    pub fn hset(
        &mut self,
        key: &str,
        field: &str,
        value: impl Into<String>,
    ) -> Result<(), CacheError> {
        self.change(key, |hash: &mut Hash| {
            hash.insert(field.to_string(), value.into());
        })
    }

    /// Whether the field is new.
    pub fn hsetnx(
        &mut self,
        key: &str,
        field: &str,
        value: impl Into<String>,
    ) -> Result<bool, CacheError> {
        let is_new = self.hget(key, field)?.is_none();
        if is_new {
            self.hset(key, field, value)?;
        }
        Ok(is_new)
    }

    /// What the field holds after it.
    pub fn hincrby(&mut self, key: &str, field: &str, by: i64) -> Result<i64, CacheError> {
        let held = self.hget(key, field)?;
        let count: i64 = held
            .map_or(Ok(0), |held| held.parse())
            .map_err(|_| not_an_integer())?;
        let count = count.checked_add(by).ok_or_else(not_an_integer)?;
        self.hset(key, field, count.to_string())?;
        Ok(count)
    }

    /// Whether the field was there.
    pub fn hdel(&mut self, key: &str, field: &str) -> Result<bool, CacheError> {
        self.change(key, |hash: &mut Hash| hash.remove(field).is_some())
    }

    /// Whether the member is new.
    pub fn sadd(&mut self, key: &str, member: &str) -> Result<bool, CacheError> {
        self.change(key, |set: &mut Set| set.insert(member.to_string()))
    }

    /// Whether the member was there.
    pub fn srem(&mut self, key: &str, member: &str) -> Result<bool, CacheError> {
        self.change(key, |set: &mut Set| set.remove(member))
    }

    pub fn sismember(&self, key: &str, member: &str) -> Result<bool, CacheError> {
        self.read(key, |set: &Set| set.contains(member))
    }

    pub fn smembers(&self, key: &str) -> Result<Vec<String>, CacheError> {
        self.read(key, |set: &Set| set.iter().cloned().collect())
    }

    pub fn zadd(&mut self, key: &str, score: f64, member: &str) -> Result<(), CacheError> {
        self.change(key, |set: &mut SortedSet| {
            set.insert(member.to_string(), score);
        })
    }

    /// `ZCOUNT` of the members with at least `from`.
    pub fn zcount_from(&self, key: &str, from: f64) -> Result<usize, CacheError> {
        self.read(key, |set: &SortedSet| {
            set.values().filter(|score| **score >= from).count()
        })
    }

    /// `ZREMRANGEBYSCORE` of the members with less than `below`.
    pub fn zrem_below(&mut self, key: &str, below: f64) -> Result<(), CacheError> {
        if self.entry(key).is_none() {
            return Ok(());
        }
        self.change(key, |set: &mut SortedSet| {
            set.retain(|_, score| *score >= below);
        })
    }

    /// `ZREMRANGEBYRANK` removing the lowest-scoring members past the `keep` highest (ties broken
    /// lexicographically by member, as Valkey orders a sorted set).
    pub fn zrem_rank_keep_highest(&mut self, key: &str, keep: usize) -> Result<(), CacheError> {
        if self.entry(key).is_none() {
            return Ok(());
        }
        self.change(key, |set: &mut SortedSet| {
            if keep == 0 {
                set.clear();
                return;
            }
            if set.len() <= keep {
                return;
            }
            let drop_count = set.len() - keep;
            let mut ordered: Vec<(f64, String)> = set
                .iter()
                .map(|(member, score)| (*score, member.clone()))
                .collect();
            ordered.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            for (_, member) in ordered.into_iter().take(drop_count) {
                set.remove(&member);
            }
        })
    }

    /// `ZRANGEBYSCORE key -inf up_to LIMIT 0 most`, then `ZREM` of every taken member. Does not
    /// create or mark `key` changed when nothing is taken.
    pub fn ztake_up_to(
        &mut self,
        key: &str,
        up_to: f64,
        most: usize,
    ) -> Result<Vec<String>, CacheError> {
        let taken = self.read(key, |set: &SortedSet| {
            if most == 0 {
                return Vec::new();
            }
            let mut due: Vec<(f64, String)> = set
                .iter()
                .filter(|(_, score)| **score <= up_to)
                .map(|(member, score)| (*score, member.clone()))
                .collect();
            due.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            due.into_iter()
                .take(most)
                .map(|(_, member)| member)
                .collect()
        })?;
        if !taken.is_empty() {
            self.change(key, |set: &mut SortedSet| {
                for member in &taken {
                    set.remove(member);
                }
            })?;
        }
        Ok(taken)
    }

    /// `LPUSH`, then `LTRIM` to the first `keep`.
    pub fn lpush_kept(&mut self, key: &str, value: &str, keep: usize) -> Result<(), CacheError> {
        self.change(key, |list: &mut List| {
            list.push_front(value.to_string());
            list.truncate(keep);
        })
    }

    pub fn lrange(&self, key: &str, start: i64, stop: i64) -> Result<Vec<String>, CacheError> {
        self.read(key, |list: &List| {
            let len = i64::try_from(list.len()).unwrap_or(i64::MAX);
            // A place before 0 is counted from the end, and the last one is kept too.
            let place = |at: i64| if at < 0 { len + at } else { at };
            let first = usize::try_from(place(start).max(0)).unwrap_or(usize::MAX);
            let last = usize::try_from(place(stop).saturating_add(1)).unwrap_or(0);
            let taken = last.saturating_sub(first);
            list.iter().skip(first).take(taken).cloned().collect()
        })
    }

    /// `XADD` with one field and an id of the time, keeping the newest `keep` entries.
    pub fn xadd_kept(
        &mut self,
        key: &str,
        field: &str,
        value: &str,
        keep: usize,
    ) -> Result<(), CacheError> {
        self.change(key, |stream: &mut Stream| {
            let last = stream
                .back()
                .and_then(|(id, _)| stream_id(id))
                .unwrap_or((0, 0));
            let now = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);
            let (at, place) = if now > last.0 {
                (now, 0)
            } else {
                (last.0, last.1 + 1)
            };
            let fields = vec![(field.to_string(), value.to_string())];
            stream.push_back((format!("{at}-{place}"), fields));
            let too_many = stream.len().saturating_sub(keep);
            stream.drain(..too_many);
        })
    }

    /// `XREVRANGE`: the newest entries first, from `end` back to `start`, at most `count`.
    pub fn xrevrange(
        &self,
        key: &str,
        end: &str,
        start: &str,
        count: usize,
    ) -> Result<Vec<StreamEntry>, CacheError> {
        // `(` leaves the id itself out; an id without a place means the first or the last of them.
        let bound = |bound: &str, whole: u64| match bound {
            "-" => (0, 0),
            "+" => (u64::MAX, u64::MAX),
            id => match id.split_once('-') {
                Some(_) => stream_id(id).unwrap_or((whole, whole)),
                None => (id.parse().unwrap_or(whole), whole),
            },
        };
        let (last, is_last_out) = match end.strip_prefix('(') {
            Some(end) => (bound(end, u64::MAX), true),
            None => (bound(end, u64::MAX), false),
        };
        let first = bound(start, 0);
        self.read(key, |stream: &Stream| {
            let is_asked = |entry: &&StreamEntry| {
                stream_id(&entry.0).is_some_and(|id| {
                    id >= first && if is_last_out { id < last } else { id <= last }
                })
            };
            stream
                .iter()
                .rev()
                .filter(is_asked)
                .take(count)
                .cloned()
                .collect()
        })
    }
}

/// A stream entry's id: its time in milliseconds, and its place among those of the same.
fn stream_id(id: &str) -> Option<(u64, u64)> {
    let (at, place) = id.split_once('-')?;
    Some((at.parse().ok()?, place.parse().ok()?))
}
