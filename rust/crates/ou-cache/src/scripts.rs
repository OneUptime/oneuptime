//! Several reads and changes of the cache in one step, and Valkey's hashes, sets, lists and
//! streams, which are kept with them: on Valkey, and the same in a server's own process.

use crate::own_keys::{OwnKeys, StreamEntry};
use crate::valkey_backend::valkey_reply_to_string;
use crate::{CacheBackend, CacheError};
use async_trait::async_trait;
use fred::types::Value;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

/// A script's Rust half: what it does to the keys, and its answer as Valkey gives it.
type InRust = fn(&mut OwnKeys<'_>, ScriptInput<'_>) -> Result<Value, CacheError>;

/// Several reads and changes of the cache in one step, which nothing else comes between: in Lua,
/// as Valkey runs it, and in Rust, as a server without Valkey does on what it keeps in its own
/// process. The two halves stand beside each other, and are tested as one.
#[derive(Debug)]
pub struct CacheScript {
    lua: &'static str,
    in_rust: InRust,
    sha1: OnceLock<String>,
}

impl CacheScript {
    pub const fn new(lua: &'static str, in_rust: InRust) -> Self {
        Self {
            lua,
            in_rust,
            sha1: OnceLock::new(),
        }
    }

    pub fn lua(&self) -> &'static str {
        self.lua
    }

    /// The name Valkey knows it by once it has run it.
    pub(crate) fn sha1(&self) -> &str {
        self.sha1
            .get_or_init(|| hex::encode(Sha1::digest(self.lua.as_bytes())))
    }

    pub(crate) fn run_in_rust(
        &self,
        own: &mut OwnKeys<'_>,
        keys: &[String],
        args: &[String],
    ) -> Result<Value, CacheError> {
        (self.in_rust)(own, ScriptInput { keys, args })
    }
}

/// What a script is run with, counted from 1 as its Lua half counts.
#[derive(Debug, Clone, Copy)]
pub struct ScriptInput<'a> {
    keys: &'a [String],
    args: &'a [String],
}

impl<'a> ScriptInput<'a> {
    /// `KEYS[place]`.
    pub fn key(self, place: usize) -> &'a str {
        at(self.keys, place)
    }

    /// `#KEYS`.
    pub fn keys(self) -> usize {
        self.keys.len()
    }

    /// `ARGV[place]`.
    pub fn arg(self, place: usize) -> &'a str {
        at(self.args, place)
    }

    /// `tonumber(ARGV[place]) or 0`, a whole number.
    pub fn number(self, place: usize) -> i64 {
        self.arg(place).parse().unwrap_or(0)
    }

    /// `ARGV[place]` as a score of a sorted set.
    pub fn score(self, place: usize) -> f64 {
        self.arg(place).parse().unwrap_or(0.0)
    }

    /// `ARGV[place]` as a time in seconds.
    pub fn seconds(self, place: usize) -> Duration {
        Duration::from_secs(u64::try_from(self.number(place)).unwrap_or(0))
    }

    /// `ARGV[place]` and all after it.
    pub fn args_from(self, place: usize) -> &'a [String] {
        self.args.get(place.saturating_sub(1)..).unwrap_or(&[])
    }
}

fn at(items: &[String], place: usize) -> &str {
    let place = place.checked_sub(1);
    place
        .and_then(|place| items.get(place))
        .map_or("", String::as_str)
}

/// `HGET KEYS[1] ARGV[1]`.
static HASH_GET: CacheScript = CacheScript::new(
    "return redis.call('HGET', KEYS[1], ARGV[1])",
    |own, input| {
        Ok(own
            .hget(input.key(1), input.arg(1))?
            .map_or(Value::Null, Value::from))
    },
);

/// `HGETALL KEYS[1]`, as a flat list of fields and values whatever protocol the connection
/// speaks.
static HASH_ENTRIES: CacheScript =
    CacheScript::new("return redis.call('HGETALL', KEYS[1])", |own, input| {
        let entries = own.hgetall(input.key(1))?.into_iter();
        Ok(texts(entries.flat_map(|(field, value)| [field, value])))
    });

/// Sets field `ARGV[1]` of `KEYS[1]` to `ARGV[2]`, and `KEYS[1]` to expire `ARGV[3]` seconds
/// after: how many fields it has.
static HASH_SET: CacheScript = CacheScript::new(
    "redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return redis.call('HLEN', KEYS[1])",
    |own, input| {
        let key = input.key(1);
        own.hset(key, input.arg(1), input.arg(2))?;
        own.expire(key, input.seconds(3));
        Ok(number(own.hlen(key)?))
    },
);

/// Adds `ARGV[2]` to field `ARGV[1]` of `KEYS[1]`, and `KEYS[1]` to expire `ARGV[3]` seconds
/// after: the field's count.
static HASH_INCREMENT: CacheScript = CacheScript::new(
    "local count = redis.call('HINCRBY', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return count",
    |own, input| {
        let key = input.key(1);
        let count = own.hincrby(key, input.arg(1), input.number(2))?;
        own.expire(key, input.seconds(3));
        Ok(Value::Integer(count))
    },
);

/// `HDEL KEYS[1]` of every field in `ARGV`: how many were there.
static HASH_DELETE: CacheScript = CacheScript::new(
    "return redis.call('HDEL', KEYS[1], unpack(ARGV))",
    |own, input| {
        let mut deleted = 0;
        for field in input.args_from(1) {
            deleted += usize::from(own.hdel(input.key(1), field)?);
        }
        Ok(number(deleted))
    },
);

/// Adds every value from `ARGV[4]` on to the stream `KEYS[1]` under field `ARGV[3]`, which keeps
/// about its newest `ARGV[1]` entries and expires `ARGV[2]` seconds after.
static STREAM_ADD: CacheScript = CacheScript::new(
    "for i = 4, #ARGV do
  redis.call('XADD', KEYS[1], 'MAXLEN', '~', ARGV[1], '*', ARGV[3], ARGV[i])
end
redis.call('EXPIRE', KEYS[1], ARGV[2])
return #ARGV - 3",
    |own, input| {
        let key = input.key(1);
        let keep = usize::try_from(input.number(1)).unwrap_or(0);
        let values = input.args_from(4);
        for value in values {
            own.xadd_kept(key, input.arg(3), value, keep)?;
        }
        own.expire(key, input.seconds(2));
        Ok(number(values.len()))
    },
);

/// `XREVRANGE KEYS[1] ARGV[1] ARGV[2] COUNT ARGV[3]`.
static STREAM_NEWEST: CacheScript = CacheScript::new(
    "return redis.call('XREVRANGE', KEYS[1], ARGV[1], ARGV[2], 'COUNT', ARGV[3])",
    |own, input| {
        let count = usize::try_from(input.number(3)).unwrap_or(0);
        let entries = own.xrevrange(input.key(1), input.arg(1), input.arg(2), count)?;
        let entries = entries.into_iter().map(|(id, fields)| {
            let fields = texts(fields.into_iter().flat_map(|(field, value)| [field, value]));
            Value::Array(vec![Value::from(id), fields])
        });
        Ok(Value::Array(entries.collect()))
    },
);

/// Puts `ARGV[1]` in front of the list `KEYS[1]`, which keeps its first `ARGV[2]` items and
/// expires `ARGV[3]` seconds after.
static LIST_PUSH: CacheScript = CacheScript::new(
    "redis.call('LPUSH', KEYS[1], ARGV[1])
redis.call('LTRIM', KEYS[1], 0, ARGV[2] - 1)
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1",
    |own, input| {
        let keep = usize::try_from(input.number(2)).unwrap_or(0);
        own.lpush_kept(input.key(1), input.arg(1), keep)?;
        own.expire(input.key(1), input.seconds(3));
        Ok(Value::Integer(1))
    },
);

/// `LRANGE KEYS[1] ARGV[1] ARGV[2]`.
static LIST_RANGE: CacheScript = CacheScript::new(
    "return redis.call('LRANGE', KEYS[1], ARGV[1], ARGV[2])",
    |own, input| {
        Ok(texts(own.lrange(
            input.key(1),
            input.number(1),
            input.number(2),
        )?))
    },
);

/// Adds every member from `ARGV[2]` on to the set `KEYS[1]`, which expires `ARGV[1]` seconds
/// after.
static SET_ADD: CacheScript = CacheScript::new(
    "for i = 2, #ARGV do
  redis.call('SADD', KEYS[1], ARGV[i])
end
redis.call('EXPIRE', KEYS[1], ARGV[1])
return 1",
    |own, input| {
        for member in input.args_from(2) {
            own.sadd(input.key(1), member)?;
        }
        own.expire(input.key(1), input.seconds(1));
        Ok(Value::Integer(1))
    },
);

/// `SISMEMBER KEYS[1] ARGV[1]`.
static SET_CONTAINS: CacheScript = CacheScript::new(
    "return redis.call('SISMEMBER', KEYS[1], ARGV[1])",
    |own, input| {
        let is_in = own.sismember(input.key(1), input.arg(1))?;
        Ok(Value::Integer(i64::from(is_in)))
    },
);

/// `SREM KEYS[1]` of every member in `ARGV`.
static SET_REMOVE: CacheScript = CacheScript::new(
    "return redis.call('SREM', KEYS[1], unpack(ARGV))",
    |own, input| {
        let mut removed = 0;
        for member in input.args_from(1) {
            removed += usize::from(own.srem(input.key(1), member)?);
        }
        Ok(number(removed))
    },
);

/// `SMEMBERS KEYS[1]`, as a flat list whatever protocol the connection speaks.
static SET_MEMBERS: CacheScript =
    CacheScript::new("return redis.call('SMEMBERS', KEYS[1])", |own, input| {
        Ok(texts(own.smembers(input.key(1))?))
    });

/// `ZADD KEYS[1] ARGV[i] ARGV[i + 1]` for each pair from `ARGV[4]` on. Then what scores less
/// than `ARGV[1]` goes, and the lowest past the `ARGV[2]` highest, and `EXPIRE KEYS[1] ARGV[3]`.
static SORTED_ADD_KEPT: CacheScript = CacheScript::new(
    "for i = 4, #ARGV, 2 do
  redis.call('ZADD', KEYS[1], ARGV[i], ARGV[i + 1])
end
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', '(' .. ARGV[1])
redis.call('ZREMRANGEBYRANK', KEYS[1], 0, -1 - ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1",
    |own, input| {
        let key = input.key(1);
        let from = input.score(1);
        let keep = usize::try_from(input.number(2)).unwrap_or(0);
        let ttl = input.seconds(3);
        for [score_text, member] in input.args_from(4).as_chunks::<2>().0 {
            let score = score_text.parse().unwrap_or(0.0);
            own.zadd(key, score, member)?;
        }
        own.zrem_below(key, from)?;
        own.zrem_rank_keep_highest(key, keep)?;
        own.expire(key, ttl);
        Ok(Value::Integer(1))
    },
);

/// The first `ARGV[2]` members of the sorted set at `KEYS[1]` that score `ARGV[1]` or less, taken
/// out of it.
static SORTED_TAKE: CacheScript = CacheScript::new(
    "local taken = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', ARGV[1], 'LIMIT', 0, ARGV[2])
for i = 1, #taken, 1000 do
  redis.call('ZREM', KEYS[1], unpack(taken, i, math.min(i + 999, #taken)))
end
return taken",
    |own, input| {
        let most = usize::try_from(input.number(2)).unwrap_or(0);
        let taken = own.ztake_up_to(input.key(1), input.score(1), most)?;
        Ok(texts(taken))
    },
);

/// Sets `KEYS[1]` to `ARGV[1]` unless it holds something, and to expire `ARGV[2]` seconds after.
static KEEP_FIRST: CacheScript = CacheScript::new(
    "redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2], 'NX')
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1",
    |own, input| {
        if !own.exists(input.key(1)) {
            own.set(input.key(1), input.arg(1), input.seconds(2));
        }
        own.expire(input.key(1), input.seconds(2));
        Ok(Value::Integer(1))
    },
);

/// A list of texts, as Valkey answers it.
fn texts(texts: impl IntoIterator<Item = String>) -> Value {
    Value::Array(texts.into_iter().map(Value::from).collect())
}

/// A count, as Valkey answers it.
fn number(count: usize) -> Value {
    Value::Integer(i64::try_from(count).unwrap_or(i64::MAX))
}

/// An expiry, as `EXPIRE` takes it.
fn expiry(ttl: Duration) -> String {
    ttl.as_secs().max(1).to_string()
}

/// The hashes, sets, lists and streams of the cache. Each change is one step, and sets when the
/// whole of them expires.
#[async_trait]
pub trait CacheStructures: CacheBackend {
    /// Every field of the hash at `key`, with its value; none when no hash is there.
    async fn hash_entries(&self, key: &str) -> Result<HashMap<String, String>, CacheError> {
        let answer = self.run_script(&HASH_ENTRIES, vec![key.to_string()], Vec::new());
        let mut flat = answer.await?.convert::<Vec<String>>()?.into_iter();
        let pairs = std::iter::from_fn(|| Some((flat.next()?, flat.next()?)));
        Ok(pairs.collect())
    }

    /// One `field` of the hash at `key`.
    async fn hash_get(&self, key: &str, field: &str) -> Result<Option<String>, CacheError> {
        let answer = self.run_script(&HASH_GET, vec![key.to_string()], vec![field.to_string()]);
        Ok(answer.await?.convert()?)
    }

    /// Sets `field` of the hash at `key` to `value`.
    async fn hash_set_with_expiry(
        &self,
        key: &str,
        field: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.hash_set_with_expiry_and_len(key, field, value, ttl)
            .await?;
        Ok(())
    }

    /// [`hash_set_with_expiry`](Self::hash_set_with_expiry), and how many fields the hash has.
    async fn hash_set_with_expiry_and_len(
        &self,
        key: &str,
        field: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<usize, CacheError> {
        let args = vec![field.to_string(), value.to_string(), expiry(ttl)];
        let answer = self.run_script(&HASH_SET, vec![key.to_string()], args);
        Ok(answer.await?.convert()?)
    }

    /// Takes `fields` out of the hash at `key`: how many were there.
    async fn hash_delete(&self, key: &str, fields: &[String]) -> Result<u64, CacheError> {
        if fields.is_empty() {
            return Ok(0);
        }
        let answer = self.run_script(&HASH_DELETE, vec![key.to_string()], fields.to_vec());
        Ok(answer.await?.convert()?)
    }

    /// Adds `by` to `field` of the hash at `key`: the field's count now.
    async fn hash_increment_with_expiry(
        &self,
        key: &str,
        field: &str,
        by: i64,
        ttl: Duration,
    ) -> Result<i64, CacheError> {
        let args = vec![field.to_string(), by.to_string(), expiry(ttl)];
        let answer = self.run_script(&HASH_INCREMENT, vec![key.to_string()], args);
        Ok(answer.await?.convert()?)
    }

    /// Adds `values` under `field` to the stream at `key`, which keeps about its newest
    /// `max_len` entries: how many it added.
    async fn stream_add_capped_with_expiry(
        &self,
        key: &str,
        field: &str,
        values: &[String],
        max_len: u64,
        ttl: Duration,
    ) -> Result<usize, CacheError> {
        if values.is_empty() {
            return Ok(0);
        }
        let mut args = vec![max_len.to_string(), expiry(ttl), field.to_string()];
        args.extend_from_slice(values);
        let answer = self.run_script(&STREAM_ADD, vec![key.to_string()], args);
        Ok(answer.await?.convert()?)
    }

    /// Up to `count` entries of the stream at `key`, the newest first, from `end` back to
    /// `start` (`XREVRANGE`).
    async fn xrevrange(
        &self,
        key: &str,
        end: &str,
        start: &str,
        count: usize,
    ) -> Result<Vec<StreamEntry>, CacheError> {
        let args = vec![end.to_string(), start.to_string(), count.to_string()];
        let answer = self.run_script(&STREAM_NEWEST, vec![key.to_string()], args);
        let entries = answer.await?.into_array().into_iter();
        Ok(entries.filter_map(stream_entry).collect())
    }

    /// Puts `value` in front of the list at `key`, which keeps its first `keep` items.
    async fn list_push_front_kept(
        &self,
        key: &str,
        value: &str,
        keep: usize,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let args = vec![value.to_string(), keep.max(1).to_string(), expiry(ttl)];
        self.run_script(&LIST_PUSH, vec![key.to_string()], args)
            .await?;
        Ok(())
    }

    /// The items of the list at `key` from `start` to `stop`, both kept, as `LRANGE` counts
    /// them; none when no list is there.
    async fn list_range(
        &self,
        key: &str,
        start: i64,
        stop: i64,
    ) -> Result<Vec<String>, CacheError> {
        let args = vec![start.to_string(), stop.to_string()];
        let answer = self.run_script(&LIST_RANGE, vec![key.to_string()], args);
        Ok(answer.await?.convert()?)
    }

    /// Adds `member` to the set at `key`.
    async fn set_add_with_expiry(
        &self,
        key: &str,
        member: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.set_add_all_with_expiry(key, &[member.to_string()], ttl)
            .await
    }

    /// Adds `members` to the set at `key`.
    async fn set_add_all_with_expiry(
        &self,
        key: &str,
        members: &[String],
        ttl: Duration,
    ) -> Result<(), CacheError> {
        if members.is_empty() {
            return Ok(());
        }
        if let Some(kept) = self.kept_set(key) {
            return kept.add_members(key, members, ttl).await;
        }
        let mut args = vec![expiry(ttl)];
        args.extend_from_slice(members);
        self.run_script(&SET_ADD, vec![key.to_string()], args)
            .await?;
        Ok(())
    }

    /// Whether the set at `key` holds `member`.
    async fn set_contains(&self, key: &str, member: &str) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_set(key) {
            return kept.has_member(key, member).await;
        }
        let answer = self.run_script(&SET_CONTAINS, vec![key.to_string()], vec![member.into()]);
        Ok(answer.await?.convert::<i64>()? == 1)
    }

    /// Takes `members` out of the set at `key`.
    async fn set_remove(&self, key: &str, members: &[String]) -> Result<(), CacheError> {
        if members.is_empty() {
            return Ok(());
        }
        if let Some(kept) = self.kept_set(key) {
            return kept.remove_members(key, members).await;
        }
        self.run_script(&SET_REMOVE, vec![key.to_string()], members.to_vec())
            .await?;
        Ok(())
    }

    /// Every member of the set at `key`; none when no set is there.
    async fn set_members(&self, key: &str) -> Result<Vec<String>, CacheError> {
        if let Some(kept) = self.kept_set(key) {
            return kept.members(key).await;
        }
        let answer = self.run_script(&SET_MEMBERS, vec![key.to_string()], Vec::new());
        Ok(answer.await?.convert()?)
    }

    /// Adds `members` to the sorted set at `key`, each with the score before it. Of all members,
    /// those that score less than `from` go, and the lowest while there are more than `keep`; the
    /// set expires `ttl` after (`ZADD`, `ZREMRANGEBYSCORE`, `ZREMRANGEBYRANK` and `EXPIRE`, at
    /// once).
    async fn sorted_add_kept(
        &self,
        key: &str,
        members: &[(i64, String)],
        from: i64,
        keep: usize,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let mut args = vec![from.to_string(), keep.to_string(), expiry(ttl)];
        args.reserve(members.len().saturating_mul(2));
        for (score, member) in members {
            args.push(score.to_string());
            args.push(member.clone());
        }
        self.run_script(&SORTED_ADD_KEPT, vec![key.to_string()], args)
            .await?;
        Ok(())
    }

    /// Takes the members that score `up_to` or less out of the sorted set at `key`, the lowest
    /// first and `most` at most. Each goes to one caller alone, whoever asks at the same moment.
    async fn sorted_take(
        &self,
        key: &str,
        up_to: i64,
        most: usize,
    ) -> Result<Vec<String>, CacheError> {
        let args = vec![up_to.to_string(), most.to_string()];
        let answer = self.run_script(&SORTED_TAKE, vec![key.to_string()], args);
        Ok(answer.await?.convert()?)
    }

    /// Sets `key` to `value` unless it holds one, and its expiry either way: when something
    /// began, kept while it goes on.
    async fn keep_first_with_expiry(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let args = vec![value.to_string(), expiry(ttl)];
        self.run_script(&KEEP_FIRST, vec![key.to_string()], args)
            .await?;
        Ok(())
    }
}

impl<T: CacheBackend + ?Sized> CacheStructures for T {}

/// An entry of a stream as Valkey answers it: its id, and its fields with their values.
pub(crate) fn stream_entry(entry: Value) -> Option<StreamEntry> {
    let mut parts = entry.into_array().into_iter();
    let id = valkey_reply_to_string(&parts.next()?)?;
    let mut flat = parts.next()?.into_array().into_iter();
    let pairs = std::iter::from_fn(|| Some((flat.next()?, flat.next()?)));
    let fields = pairs.filter_map(|(field, value)| {
        Some((
            valkey_reply_to_string(&field)?,
            valkey_reply_to_string(&value)?,
        ))
    });
    Some((id, fields.collect()))
}
