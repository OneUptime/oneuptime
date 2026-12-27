//! Valkey/Redis cache, atomic operations, Lua scripts, TLS, lock, and pub/sub backend.

use super::local_backend::*;
use super::outage::{follow_connection, LostConnections, OutOfDate, Outage};
use super::*;
use async_trait::async_trait;
use failed_sign_ins::COUNT_FAILED_SIGN_IN_LUA;
use fred::clients::SubscriberClient;
use fred::prelude::*;
use fred::socket2::TcpKeepalive;
use fred::types::config::{Server, TlsConnector};
use fred::types::scan::Scanner;
use futures::TryStreamExt;
use kept_outside::KeptOutside;
use ou_runtime::app_metrics::cache::{
    count_shared_cache_lookups, count_valkey_reconnect, observe_valkey_connection, CacheOutcome,
};
use ou_runtime::faults::essential;
use ou_tls::{Check, Connector, Identity, Options, Roots, TlsError};
use paced_attempts::{millis, read_answer, START_PACED_ATTEMPT_LUA};
use percent_encoding::percent_decode_str;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use uuid::Uuid;

// ============================================================================
// Multi-Replica HA Backend: Valkey / Redis via `fred`
// ============================================================================

pub(crate) const RELEASE_LOCK_LUA: &str =
    "if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('del', KEYS[1]) else return 0 end";

/// Compare-and-set lease extension on Valkey (`GET == token -> PEXPIRE`):
/// extends `KEYS[1]` by `ARGV[2]` milliseconds only if it still holds owner
/// token `ARGV[1]`, returning `1` when extended and `0` when lost or expired.
pub const EXTEND_LOCK_LUA: &str =
    "if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('pexpire', KEYS[1], ARGV[2]) else return 0 end";

/// Node's take of a single-use value (`GlobalCache.getAndDeleteString`): `GET`
/// then `DEL` in one script, which works on servers older than `GETDEL` too.
pub(crate) const TAKE_LUA: &str =
    "local value = redis.call('GET', KEYS[1]); if value then redis.call('DEL', KEYS[1]); end; return value";

/// Atomically adds `ARGV[1]` to `KEYS[1]` (`INCRBY`) and sets its millisecond
/// expiry (`PEXPIRE`) only when the key has no expiry yet (`PTTL < 0`, i.e.,
/// just created or missing a TTL), so subsequent increments never extend the
/// window.
pub const INCREMENT_WITH_EXPIRY_LUA: &str =
    "local count = redis.call('INCRBY', KEYS[1], ARGV[1]); if redis.call('PTTL', KEYS[1]) < 0 then redis.call('PEXPIRE', KEYS[1], ARGV[2]); end; return count";

/// Node's `GlobalCache.incrementIfBelow` script for several at once, byte for
/// byte: `-1` when `ARGV[3]` more would take `KEYS[1]` past `ARGV[1]`, otherwise
/// the count after an `INCRBY`, the key's expiry set to `ARGV[2]` seconds by the
/// first one.
pub const INCREMENT_IF_BELOW_LUA: &str = "local current = tonumber(redis.call('GET', KEYS[1]) or '0') local by = tonumber(ARGV[3]) if current + by > tonumber(ARGV[1]) then return -1 end local count = redis.call('INCRBY', KEYS[1], by) if count == by then redis.call('EXPIRE', KEYS[1], ARGV[2]) end return count";

/// Node's `QueueWorkflow.INCREMENT_IF_EXISTS_LUA`: increments `KEYS[1]` by 1
/// only if it already exists, returning `-1` otherwise.
pub const INCREMENT_IF_EXISTS_LUA: &str =
    "if redis.call('EXISTS', KEYS[1]) == 1 then return redis.call('INCR', KEYS[1]) end return -1";

/// Node's `GlobalCache.setStringIfChanged` atomic compare-and-set with millisecond TTL:
/// returns `0` when `KEYS[1]` already equals `ARGV[1]`, otherwise sets `ARGV[1]` with
/// `PX ARGV[2]` and returns `1`.
pub const SET_STRING_IF_CHANGED_LUA: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then return 0 else redis.call('SET', KEYS[1], ARGV[1], 'PX', ARGV[2]) return 1 end";

/// How often a server that starts looks whether Valkey is there.
const LOOK_FOR_IT_EVERY: Duration = Duration::from_millis(50);

pub(crate) struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Multi-replica Valkey/Redis implementation using `fred`.
#[derive(Clone)]
pub struct ValkeyCacheBackend {
    /// The values that are not in Valkey ([`Self::keeping_in`]).
    kept_outside: Option<KeptOutside>,
    pub(crate) client: Client,
    /// Subscribes its channels again after each reconnection (`ValkeySubscriptions`).
    pub(crate) subscriber: SubscriberClient,
    /// Signals active subscribers after each subscriber reconnect + resubscribe cycle
    /// so caches clear entries that may have missed invalidations while disconnected.
    pub(crate) subscriber_resync: broadcast::Sender<()>,
    /// Stops the background reconnect/resubscribe task when the last clone is dropped.
    pub(crate) _resubscribe_task: Arc<AbortOnDrop>,
    /// What to delete once Valkey is back, because it could not be changed while it was away.
    pub(crate) out_of_date: Arc<OutOfDate>,
    /// Whether Valkey is away, as the task that follows the connection finds it.
    pub(crate) outage: Arc<Outage>,
    /// Stops following the command client's connection when the last clone is dropped.
    pub(crate) _connection_task: Arc<AbortOnDrop>,
}

impl std::fmt::Debug for ValkeyCacheBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValkeyCacheBackend")
            .field("id", &self.client.id())
            .finish()
    }
}

impl ValkeyCacheBackend {
    /// Connects to Valkey/Redis at `url` (e.g. `redis://127.0.0.1:6379`, or
    /// `rediss://...` for TLS, trusting the web PKI roots).
    pub async fn connect(url: &str) -> Result<Self, CacheError> {
        Self::connect_with_tls(url, &ValkeyTls::default()).await
    }

    /// Connects as [`connect`](Self::connect) does, a TLS `url` using `tls` as Node's
    /// `tls.connect` uses the options `Redis.ts` passes it: trusting the CA alone when one
    /// is set, else the web PKI roots (Mozilla's, as Node's bundled roots are), and
    /// presenting the client certificate when its key is set too, with or without a CA.
    /// A plaintext `url` leaves `tls` unused.
    ///
    /// # Errors
    ///
    /// Besides a URL `fred` does not read or a server it cannot reach, a TLS `url` fails
    /// when a CA or client certificate holds no PEM certificate, or a key no PEM private
    /// key.
    pub async fn connect_with_tls(url: &str, tls: &ValkeyTls) -> Result<Self, CacheError> {
        Self::connect_with(url, tls, ValkeyTimeouts::default()).await
    }

    /// Connects as [`connect_with_tls`](Self::connect_with_tls) does, each
    /// connection taking at most `timeouts.connect`, and each command of the
    /// command client `timeouts.command`; the subscriber's wait for messages
    /// is never cut short. While the connection is down, or Valkey has left a
    /// command unanswered for as long, a command is refused at once, on every
    /// clone of [`client`](Self::client) too.
    ///
    /// # Errors
    ///
    /// As [`connect_with_tls`](Self::connect_with_tls).
    pub async fn connect_with(
        url: &str,
        tls: &ValkeyTls,
        timeouts: ValkeyTimeouts,
    ) -> Result<Self, CacheError> {
        let config = valkey_config(url, tls)?;
        let client = client_builder(config.clone(), timeouts.connect, timeouts.command).build()?;
        let lost_connections = client.error_rx();
        client.init().await?;
        let subscriber =
            client_builder(config, timeouts.connect, None).build_subscriber_client()?;
        subscriber.init().await?;
        Ok(Self::following(client, subscriber, lost_connections, true))
    }

    /// As [`connect_with`](Self::connect_with), for a server that starts without Valkey too
    /// (#17777): when Valkey has not answered after `at_most`, it is away as it is when a
    /// connection is lost, and is used as soon as it is there.
    ///
    /// # Errors
    ///
    /// As [`connect_with_tls`](Self::connect_with_tls), but for a server it cannot reach.
    pub async fn connect_or_go_on(
        url: &str,
        tls: &ValkeyTls,
        timeouts: ValkeyTimeouts,
        at_most: Duration,
    ) -> Result<Self, CacheError> {
        let mut config = valkey_config(url, tls)?;
        // It is asked again for as long as it takes.
        config.fail_fast = false;
        let client = client_builder(config.clone(), timeouts.connect, timeouts.command).build()?;
        let lost_connections = client.error_rx();
        let connecting = client.connect();
        let subscriber =
            client_builder(config, timeouts.connect, None).build_subscriber_client()?;
        drop(subscriber.connect());
        let started = Instant::now();
        while !(client.is_connected() && subscriber.is_connected()) && started.elapsed() < at_most {
            if connecting.is_finished() {
                // With an error that no other try would change.
                connecting
                    .await
                    .map_err(|error| CacheError::Backend(error.to_string()))??;
                break;
            }
            tokio::time::sleep(LOOK_FOR_IT_EVERY).await;
        }
        let is_there = client.is_connected();
        Ok(Self::following(
            client,
            subscriber,
            lost_connections,
            is_there,
        ))
    }

    /// The backend of `client` and `subscriber`, with the tasks that follow their connections.
    fn following(
        client: Client,
        subscriber: SubscriberClient,
        lost_connections: LostConnections,
        is_there: bool,
    ) -> Self {
        let out_of_date = Arc::new(OutOfDate::default());
        let outage = Arc::new(Outage::starting(is_there));
        let connection_task = tokio::spawn(essential(
            "Valkey's connection",
            follow_connection(
                client.clone(),
                Arc::clone(&out_of_date),
                Arc::clone(&outage),
                lost_connections,
            ),
        ));
        let (subscriber_resync, _) = broadcast::channel(16);
        let resub_client = subscriber.clone();
        let resub_notify = subscriber_resync.clone();
        let mut reconnect_rx = subscriber.reconnect_rx();
        let resub_outage = Arc::clone(&outage);
        let resubscribe_handle = tokio::spawn(essential("Valkey's subscriptions", async move {
            loop {
                tokio::select! {
                    reconnected = reconnect_rx.recv() => {
                        if matches!(reconnected, Err(broadcast::error::RecvError::Closed)) {
                            break;
                        }
                    }
                    // It only listens, and would never learn that nobody is there.
                    () = resub_outage.is_a_hang() => {
                        if let Err(error) = resub_client.force_reconnection().await {
                            tracing::debug!(%error, "The connection to Valkey's subscriptions could not be made anew.");
                        }
                        continue;
                    }
                }
                if let Err(error) = resub_client.resubscribe_all().await {
                    tracing::warn!(
                        %error,
                        "Valkey subscriber resubscribe_all failed after reconnect"
                    );
                }
                let _ = resub_notify.send(());
            }
        }));
        Self {
            kept_outside: None,
            client,
            subscriber,
            subscriber_resync,
            _resubscribe_task: Arc::new(AbortOnDrop(resubscribe_handle)),
            out_of_date,
            outage,
            _connection_task: Arc::new(AbortOnDrop(connection_task)),
        }
    }

    /// The same cache, but for the texts and the sets of `namespaces`: they are read and written
    /// in `store` alone, so that a Valkey that is emptied, evicts them or is away takes none of
    /// them along. The key of such a value is its namespace, `-` or `:`, and its name. What runs
    /// commands of its own on [`client`](Self::client) finds none of them there.
    pub fn keeping_in(
        self,
        store: Arc<dyn KeptStore>,
        namespaces: &'static [&'static str],
    ) -> Self {
        Self {
            kept_outside: Some(KeptOutside::new(store, namespaces)),
            ..self
        }
    }

    /// Where the value of `key` is, when it is not in Valkey.
    fn kept_outside(&self, key: &str) -> Option<&dyn KeptStore> {
        self.kept_outside.as_ref()?.of(key)
    }

    /// Whether Valkey is away: every command is refused.
    pub fn is_away(&self) -> bool {
        self.outage.is_now() || !self.client.is_connected()
    }

    /// Listens on `channel`: from the moment Valkey is there, when it is away.
    async fn listen(&self, channel: &str) -> Result<(), CacheError> {
        if self.subscriber.is_connected() {
            return Ok(self.subscriber.subscribe(channel).await?);
        }
        let (subscriber, channel) = (self.subscriber.clone(), channel.to_string());
        let resync = self.subscriber_resync.clone();
        tokio::spawn(async move {
            match subscriber.subscribe(channel.as_str()).await {
                // What was published until now was not heard.
                Ok(()) => drop(resync.send(())),
                Err(error) => {
                    tracing::warn!(%error, channel, "Could not listen to a channel of Valkey's");
                }
            }
        });
        Ok(())
    }

    /// An error while nothing may be asked about `key`: Valkey is not connected or does not
    /// answer, or what it holds there is out of date and about to be deleted.
    fn may_ask(&self, key: &str) -> Result<(), CacheError> {
        if self.is_away() {
            return Err(CacheError::Away(
                "it is not connected, or does not answer".to_string(),
            ));
        }
        if self.out_of_date.holds(key) {
            return Err(CacheError::Away(
                "what it holds is out of date since it was away".to_string(),
            ));
        }
        Ok(())
    }

    /// Valkey's answer to `asked`, an `operation` of the metrics about `key`.
    pub(crate) async fn answer<T>(
        &self,
        operation: &str,
        key: &str,
        asked: impl Future<Output = Result<T, fred::error::Error>>,
    ) -> Result<T, CacheError> {
        self.may_ask(key)?;
        let started = Instant::now();
        let answer = asked.await;
        record_redis_op(&self.client, operation, started, &answer);
        Ok(answer?)
    }

    /// Runs `lua` on `key`.
    pub(crate) async fn eval(
        &self,
        lua: &'static str,
        key: &str,
        args: Vec<String>,
    ) -> Result<i64, CacheError> {
        let asked = self.client.eval(lua, vec![key.to_string()], args);
        self.answer("EVAL", key, asked).await
    }

    /// `changed`, a change to `key`: remembers, when it did not reach Valkey, that what `key`
    /// holds there is out of date. With `only_if`, it is while it holds that value alone.
    fn or_delete_later<T>(
        &self,
        key: &str,
        only_if: Option<&str>,
        changed: Result<T, CacheError>,
    ) -> Result<T, CacheError> {
        if changed.as_ref().is_err_and(CacheError::is_away) {
            self.out_of_date.remember(key, only_if);
        }
        changed
    }

    /// Records the connection of the client the cache's commands go through as the Valkey
    /// client `client` (`redis.client`, Node's `primary`): each reconnection it makes from now
    /// on, and whether it is connected each time the metrics are sent (`recordReconnect`,
    /// `registerRedisConnectionGauge`). The server calls it for the one connection it keeps;
    /// its subscriber's, as Node's `ValkeySubscriptions`', is not counted.
    pub fn record_connection_metrics(&self, client: &'static str) {
        let _reconnects = self.client.on_reconnect(move |_server| async move {
            count_valkey_reconnect(client);
            Ok(())
        });
        let connection = self.client.clone();
        observe_valkey_connection(client, move || connection.is_connected());
    }

    /// The client the cache's commands go through, connected as it was:
    /// for what keeps keys of its own on the same Valkey (the workers' run
    /// history, say) without a connection, or TLS settings, of its own.
    /// Clones of it share its connection.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Every field of the hash at `key`, with its value (`HGETALL`); none
    /// when no hash is there. Read with a script, which answers a flat list
    /// whatever protocol the connection speaks.
    pub async fn hash_entries(&self, key: &str) -> Result<HashMap<String, String>, CacheError> {
        self.may_ask(key)?;
        valkey_hash_entries(&self.client, key).await
    }

    /// Reads one `field` of the hash at `key` (`HGET`), returning `None` if absent.
    pub async fn hash_get(&self, key: &str, field: &str) -> Result<Option<String>, CacheError> {
        self.may_ask(key)?;
        valkey_hash_get(&self.client, key, field).await
    }

    /// Sets `field` of the hash at `key` to `value`, and the hash to expire
    /// `ttl` after (`HSET` then `EXPIRE`, at once).
    pub async fn hash_set_with_expiry(
        &self,
        key: &str,
        field: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.may_ask(key)?;
        valkey_hash_set_with_expiry(&self.client, key, field, value, ttl).await
    }

    /// Sets `field` of the hash at `key` to `value`, sets the hash's expiry to
    /// `ttl`, and returns the resulting `HLEN` atomically.
    pub async fn hash_set_with_expiry_and_len(
        &self,
        key: &str,
        field: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<usize, CacheError> {
        self.may_ask(key)?;
        valkey_hash_set_with_expiry_and_len(&self.client, key, field, value, ttl).await
    }

    /// Takes `fields` out of the hash at `key` (`HDEL`): how many were there.
    pub async fn hash_delete(&self, key: &str, fields: &[String]) -> Result<u64, CacheError> {
        self.may_ask(key)?;
        valkey_hash_delete(&self.client, key, fields).await
    }

    /// Appends `values` under `field` to the stream at `stream_key` with
    /// approximate `MAXLEN ~ max_len` and refreshes `EXPIRE` to `ttl` atomically.
    pub async fn stream_add_capped_with_expiry(
        &self,
        stream_key: &str,
        field: &str,
        values: &[String],
        max_len: u64,
        ttl: Duration,
    ) -> Result<usize, CacheError> {
        self.may_ask(stream_key)?;
        valkey_stream_add_capped_with_expiry(&self.client, stream_key, field, values, max_len, ttl)
            .await
    }

    /// Adds `by` to `field` of the hash at `key`, and the hash to expire
    /// `ttl` after (`HINCRBY` then `EXPIRE`, at once): the field's count now.
    pub async fn hash_increment_with_expiry(
        &self,
        key: &str,
        field: &str,
        by: i64,
        ttl: Duration,
    ) -> Result<i64, CacheError> {
        self.may_ask(key)?;
        Ok(self
            .client
            .eval(
                HINCRBY_EXPIRE_LUA,
                vec![key.to_string()],
                vec![
                    field.to_string(),
                    by.to_string(),
                    ttl.as_secs().max(1).to_string(),
                ],
            )
            .await?)
    }

    /// Pushes `value` to the front of the list at `key`, keeps its first
    /// `keep` items, and the list to expire `ttl` after (`LPUSH`, `LTRIM`
    /// and `EXPIRE`, at once).
    pub async fn list_push_front_kept(
        &self,
        key: &str,
        value: &str,
        keep: usize,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.may_ask(key)?;
        let _: i64 = self
            .client
            .eval(
                LPUSH_TRIM_EXPIRE_LUA,
                vec![key.to_string()],
                vec![
                    value.to_string(),
                    keep.saturating_sub(1).to_string(),
                    ttl.as_secs().max(1).to_string(),
                ],
            )
            .await?;
        Ok(())
    }

    /// The items of the list at `key` from `start` to `stop`, both kept, as
    /// `LRANGE` counts them; none when no list is there.
    pub async fn list_range(
        &self,
        key: &str,
        start: i64,
        stop: i64,
    ) -> Result<Vec<String>, CacheError> {
        self.may_ask(key)?;
        Ok(self
            .client
            .eval(
                LRANGE_LUA,
                vec![key.to_string()],
                vec![start.to_string(), stop.to_string()],
            )
            .await?)
    }

    /// Adds `member` to the set at `key`, and the set to expire `ttl` after
    /// (`SADD` then `EXPIRE`, at once).
    pub async fn set_add_with_expiry(
        &self,
        key: &str,
        member: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.add_members(key, &[member.to_string()], ttl).await;
        }
        self.may_ask(key)?;
        let _: i64 = self
            .client
            .eval(
                SADD_EXPIRE_LUA,
                vec![key.to_string()],
                vec![member.to_string(), ttl.as_secs().max(1).to_string()],
            )
            .await?;
        Ok(())
    }

    /// Adds `members` to the sorted set at `key`, each with the score before it. Of all members,
    /// those that score less than `from` go, and the lowest while there are more than `keep`; the
    /// set expires `ttl` after (`ZADD`, `ZREMRANGEBYSCORE`, `ZREMRANGEBYRANK` and `EXPIRE`, at
    /// once).
    pub async fn sorted_add_kept(
        &self,
        key: &str,
        members: &[(i64, String)],
        from: i64,
        keep: usize,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.may_ask(key)?;
        let ttl = ttl.as_secs().max(1);
        let mut arguments = vec![from.to_string(), keep.to_string(), ttl.to_string()];
        for (score, member) in members {
            arguments.extend([score.to_string(), member.clone()]);
        }
        let _: i64 = self
            .client
            .eval(ZADD_KEPT_EXPIRE_LUA, vec![key.to_string()], arguments)
            .await?;
        Ok(())
    }

    /// Takes the members that score `up_to` or less out of the sorted set at `key`, the lowest
    /// first and `most` at most. Each goes to one caller alone, whoever asks at the same moment.
    pub async fn sorted_take(
        &self,
        key: &str,
        up_to: i64,
        most: usize,
    ) -> Result<Vec<String>, CacheError> {
        self.may_ask(key)?;
        Ok(self
            .client
            .eval(
                ZTAKE_LUA,
                vec![key.to_string()],
                vec![up_to.to_string(), most.to_string()],
            )
            .await?)
    }

    /// Sets `key` to `value` unless it holds one, and its expiry to `ttl`
    /// either way (`SET NX EX`, then `EXPIRE`, at once): when something
    /// began, kept while it goes on.
    pub async fn keep_first_with_expiry(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        self.may_ask(key)?;
        let _: i64 = self
            .client
            .eval(
                SET_NX_EXPIRE_LUA,
                vec![key.to_string()],
                vec![value.to_string(), ttl.as_secs().max(1).to_string()],
            )
            .await?;
        Ok(())
    }

    /// Takes `members` out of the set at `key` (`SREM`); nothing to take is
    /// no command.
    pub async fn set_remove(&self, key: &str, members: &[String]) -> Result<(), CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.remove_members(key, members).await;
        }
        self.may_ask(key)?;
        if members.is_empty() {
            return Ok(());
        }
        let _: i64 = self
            .client
            .eval(SREM_LUA, vec![key.to_string()], members.to_vec())
            .await?;
        Ok(())
    }

    /// Every member of the set at `key` (`SMEMBERS`); none when no set is
    /// there. Read with a script, which answers a flat list whatever
    /// protocol the connection speaks.
    pub async fn set_members(&self, key: &str) -> Result<Vec<String>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.members(key).await;
        }
        self.may_ask(key)?;
        Ok(self
            .client
            .eval(SMEMBERS_LUA, vec![key.to_string()], Vec::<String>::new())
            .await?)
    }

    /// Notes that something happened to each of `members` at `at_ms`, in the sorted set at `key`:
    /// a member's score is the latest moment noted, whatever order the notes come in. The set
    /// also holds when it began, the earliest moment noted, and expires `ttl` after the last note.
    pub async fn note_latest(
        &self,
        key: &str,
        members: &[String],
        at_ms: i64,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        for members in members.chunks(MEMBERS_AT_ONCE) {
            let args = latest_args(members, at_ms, ttl);
            let noted = self
                .client
                .eval(NOTE_LATEST_LUA, vec![key.to_string()], args);
            let _: i64 = self.answer("EVAL", key, noted).await?;
        }
        Ok(())
    }

    /// When something last happened to each of `members`, in their order, as
    /// [`Self::note_latest`] noted it: for one that was not noted, when the set began, since
    /// nothing is known of the time before. A set that is not there begins at `now_ms`.
    pub async fn latest_of(
        &self,
        key: &str,
        members: &[String],
        now_ms: i64,
        ttl: Duration,
    ) -> Result<Vec<i64>, CacheError> {
        let mut latest = Vec::with_capacity(members.len());
        for members in members.chunks(MEMBERS_AT_ONCE) {
            let args = latest_args(members, now_ms, ttl);
            let read = self.client.eval(LATEST_OF_LUA, vec![key.to_string()], args);
            let of_these: Vec<i64> = self.answer("EVAL", key, read).await?;
            latest.extend(of_these);
        }
        Ok(latest)
    }

    /// The value at each of `keys`, in their order (`MGET`): none where no
    /// value is.
    pub async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
        let Some((first, others)) = keys.split_first() else {
            return Ok(Vec::new());
        };
        if keys.iter().any(|key| self.kept_outside(key).is_some()) {
            let mut found = Vec::with_capacity(keys.len());
            for key in keys {
                found.push(self.get(key).await?);
            }
            return Ok(found);
        }
        for key in others {
            self.may_ask(key)?;
        }
        self.answer("MGET", first, self.client.mget(keys.to_vec()))
            .await
    }

    /// The keys for which `is_one` holds, of all that Valkey has. It goes through every one of
    /// them, a page at a time, and Valkey answers others in between.
    pub async fn keys_where(&self, is_one: fn(&str) -> bool) -> Result<Vec<String>, CacheError> {
        self.may_ask("")?;
        self.scan("*".to_string(), is_one).await
    }

    async fn scan(
        &self,
        pattern: String,
        is_one: fn(&str) -> bool,
    ) -> Result<Vec<String>, CacheError> {
        // `SCAN` may name a key more than once.
        let mut found: HashSet<String> = HashSet::new();
        let mut pages = pin!(self.client.scan(pattern, Some(500), None));
        while let Some(mut page) = pages.try_next().await? {
            let keys = page.take_results().unwrap_or_default();
            page.next();
            let keys = keys.into_iter().filter_map(fred::types::Key::into_string);
            found.extend(keys.filter(|key| is_one(key)));
        }
        Ok(found.into_iter().collect())
    }

    /// The `server` section of the server's `INFO`, as it answers it: which
    /// server it is, and its release.
    pub async fn server_info(&self) -> Result<String, CacheError> {
        self.info_section("server").await
    }

    /// One named section of the server's `INFO` (`stats`, `errorstats`, `server`, ...).
    pub async fn info_section(&self, section: &str) -> Result<String, CacheError> {
        self.info_of(vec![section.to_string()]).await
    }

    /// The server's `INFO`, its default sections, as it answers it.
    pub async fn info(&self) -> Result<String, CacheError> {
        self.info_of(Vec::new()).await
    }

    /// Reads one parameter via `CONFIG GET <param>`, returning `None` if absent.
    pub async fn config_get(&self, param: &str) -> Result<Option<String>, CacheError> {
        let reply: fred::types::Value = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "CONFIG",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                vec!["GET", param],
            )
            .await?;
        let values = reply.into_array();
        Ok(values.get(1).and_then(valkey_reply_to_string))
    }

    /// Reads up to `count` recent slow commands via `SLOWLOG GET <count>`.
    pub async fn slowlog_get(&self, count: usize) -> Result<Vec<ValkeySlowlogEntry>, CacheError> {
        let reply: fred::types::Value = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "SLOWLOG",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                vec!["GET".to_string(), count.to_string()],
            )
            .await?;
        let entries = reply
            .into_array()
            .into_iter()
            .filter_map(parse_slowlog_entry)
            .collect();
        Ok(entries)
    }

    /// Reads up to `count` entries in reverse order from a stream (`XREVRANGE key end start COUNT count`).
    pub async fn xrevrange(
        &self,
        key: &str,
        end: &str,
        start: &str,
        count: usize,
    ) -> Result<Vec<(String, Vec<(String, String)>)>, CacheError> {
        self.may_ask(key)?;
        let reply: fred::types::Value = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "XREVRANGE",
                    fred::types::ClusterHash::FirstKey,
                    false,
                ),
                vec![
                    key.to_string(),
                    end.to_string(),
                    start.to_string(),
                    "COUNT".to_string(),
                    count.to_string(),
                ],
            )
            .await?;
        let mut out = Vec::new();
        for item in reply.into_array() {
            let mut parts = item.into_array().into_iter();
            let Some(id) = parts.next().as_ref().and_then(valkey_reply_to_string) else {
                continue;
            };
            let Some(fields_val) = parts.next() else {
                continue;
            };
            let raw_fields = fields_val.into_array();
            let mut pairs = Vec::with_capacity(raw_fields.len() / 2);
            let mut iter = raw_fields.into_iter();
            while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                if let (Some(k), Some(v)) = (valkey_reply_to_string(&k), valkey_reply_to_string(&v))
                {
                    pairs.push((k, v));
                }
            }
            out.push((id, pairs));
        }
        Ok(out)
    }

    pub(crate) async fn info_of(&self, sections: Vec<String>) -> Result<String, CacheError> {
        Ok(self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "INFO",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                sections,
            )
            .await?)
    }

    /// The server's clock, in milliseconds since the epoch (`TIME`).
    pub async fn server_time_ms(&self) -> Result<i64, CacheError> {
        let (seconds, microseconds): (i64, i64) = self
            .client
            .custom(
                fred::types::CustomCommand::new_static(
                    "TIME",
                    fred::types::ClusterHash::Random,
                    false,
                ),
                Vec::<String>::new(),
            )
            .await?;
        Ok(seconds * 1000 + microseconds / 1000)
    }
}

/// One entry returned by Valkey's `SLOWLOG GET`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValkeySlowlogEntry {
    /// Entry identifier.
    pub id: i64,
    /// Unix timestamp in seconds when the command was processed.
    pub timestamp_secs: i64,
    /// Execution time in microseconds.
    pub duration_us: i64,
    /// Command and arguments as strings.
    pub args: Vec<String>,
    /// Client address (`host:port`), if reported by the server.
    pub client: Option<String>,
}

pub(crate) fn valkey_reply_to_string(value: &fred::types::Value) -> Option<String> {
    match value {
        fred::types::Value::String(text) => Some(text.to_string()),
        fred::types::Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        fred::types::Value::Integer(n) => Some(n.to_string()),
        fred::types::Value::Double(f) => Some(f.to_string()),
        fred::types::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(crate) fn valkey_reply_to_i64(value: &fred::types::Value) -> Option<i64> {
    match value {
        fred::types::Value::Integer(n) => Some(*n),
        fred::types::Value::String(text) => text.trim().parse().ok(),
        fred::types::Value::Bytes(bytes) => std::str::from_utf8(bytes).ok()?.trim().parse().ok(),
        _ => None,
    }
}

pub(crate) fn parse_slowlog_entry(entry: fred::types::Value) -> Option<ValkeySlowlogEntry> {
    let fields = entry.into_array();
    let id = fields.first().and_then(valkey_reply_to_i64)?;
    let timestamp_secs = fields.get(1).and_then(valkey_reply_to_i64)?;
    let duration_us = fields.get(2).and_then(valkey_reply_to_i64)?;
    let args = fields
        .get(3)
        .map(|val| {
            val.clone()
                .into_array()
                .into_iter()
                .filter_map(|arg| valkey_reply_to_string(&arg))
                .collect()
        })
        .unwrap_or_default();
    let client = fields
        .get(4)
        .and_then(valkey_reply_to_string)
        .filter(|c| !c.is_empty());
    Some(ValkeySlowlogEntry {
        id,
        timestamp_secs,
        duration_us,
        args,
        client,
    })
}

/// `HGET KEYS[1] ARGV[1]`.
pub(crate) const HGET_LUA: &str = "return redis.call('HGET', KEYS[1], ARGV[1])";

/// `HGETALL KEYS[1]`, as a flat list of fields and values.
pub(crate) const HGETALL_LUA: &str = "return redis.call('HGETALL', KEYS[1])";

/// `HSET KEYS[1] ARGV[1] ARGV[2]`, then `EXPIRE KEYS[1] ARGV[3]`.
pub(crate) const HSET_EXPIRE_LUA: &str = "redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1";

/// `HSET KEYS[1] ARGV[1] ARGV[2]`, `EXPIRE KEYS[1] ARGV[3]`, then `HLEN KEYS[1]`.
pub(crate) const HSET_EXPIRE_HLEN_LUA: &str = "redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return redis.call('HLEN', KEYS[1])";

/// `XADD KEYS[1] MAXLEN ~ ARGV[1] * ARGV[3] ARGV[i]` for `i >= 4`, then `EXPIRE KEYS[1] ARGV[2]`.
pub(crate) const XADD_CAPPED_EXPIRE_LUA: &str = "local max_len = ARGV[1]
local ttl = ARGV[2]
local field = ARGV[3]
for i = 4, #ARGV do
  redis.call('XADD', KEYS[1], 'MAXLEN', '~', max_len, '*', field, ARGV[i])
end
redis.call('EXPIRE', KEYS[1], ttl)
return #ARGV - 3";

/// Every field of the hash at `key`, with its value (`HGETALL`), using a raw `fred::prelude::Client`.
pub async fn valkey_hash_entries(
    client: &Client,
    key: &str,
) -> Result<HashMap<String, String>, CacheError> {
    let flat: Vec<String> = client
        .eval(HGETALL_LUA, vec![key.to_string()], Vec::<String>::new())
        .await?;
    let mut entries = HashMap::with_capacity(flat.len() / 2);
    let mut flat = flat.into_iter();
    while let (Some(field), Some(value)) = (flat.next(), flat.next()) {
        entries.insert(field, value);
    }
    Ok(entries)
}

/// Reads `field` from the hash at `key` (`HGET`) using a raw `fred::prelude::Client`.
pub async fn valkey_hash_get(
    client: &Client,
    key: &str,
    field: &str,
) -> Result<Option<String>, CacheError> {
    Ok(client
        .eval(HGET_LUA, vec![key.to_string()], vec![field.to_string()])
        .await?)
}

/// Sets `field` of the hash at `key` to `value` and expires the hash after `ttl` (`HSET` + `EXPIRE`).
pub async fn valkey_hash_set_with_expiry(
    client: &Client,
    key: &str,
    field: &str,
    value: &str,
    ttl: Duration,
) -> Result<(), CacheError> {
    let _: i64 = client
        .eval(
            HSET_EXPIRE_LUA,
            vec![key.to_string()],
            vec![
                field.to_string(),
                value.to_string(),
                ttl.as_secs().max(1).to_string(),
            ],
        )
        .await?;
    Ok(())
}

/// Atomically runs `HSET`, `EXPIRE`, and `HLEN` on `key`, returning the updated field count.
pub async fn valkey_hash_set_with_expiry_and_len(
    client: &Client,
    key: &str,
    field: &str,
    value: &str,
    ttl: Duration,
) -> Result<usize, CacheError> {
    let len: i64 = client
        .eval(
            HSET_EXPIRE_HLEN_LUA,
            vec![key.to_string()],
            vec![
                field.to_string(),
                value.to_string(),
                ttl.as_secs().max(1).to_string(),
            ],
        )
        .await?;
    Ok(usize::try_from(len).unwrap_or(0))
}

/// Deletes `fields` from the hash at `key` (`HDEL`), returning the number of removed fields.
pub async fn valkey_hash_delete(
    client: &Client,
    key: &str,
    fields: &[String],
) -> Result<u64, CacheError> {
    if fields.is_empty() {
        return Ok(0);
    }
    let removed: i64 = client
        .eval(HDEL_LUA, vec![key.to_string()], fields.to_vec())
        .await?;
    Ok(u64::try_from(removed).unwrap_or(0))
}

/// Atomically appends `values` under `field` to `stream_key` (`XADD MAXLEN ~ max_len`)
/// and sets `EXPIRE` to `ttl`, returning the number of entries added.
pub async fn valkey_stream_add_capped_with_expiry(
    client: &Client,
    stream_key: &str,
    field: &str,
    values: &[String],
    max_len: u64,
    ttl: Duration,
) -> Result<usize, CacheError> {
    if values.is_empty() {
        return Ok(0);
    }
    let mut args = Vec::with_capacity(values.len() + 3);
    args.push(max_len.to_string());
    args.push(ttl.as_secs().max(1).to_string());
    args.push(field.to_string());
    args.extend(values.iter().cloned());
    let added: i64 = client
        .eval(XADD_CAPPED_EXPIRE_LUA, vec![stream_key.to_string()], args)
        .await?;
    Ok(usize::try_from(added).unwrap_or(0))
}

/// `HINCRBY KEYS[1] ARGV[1] ARGV[2]`, then `EXPIRE KEYS[1] ARGV[3]`.
pub(crate) const HINCRBY_EXPIRE_LUA: &str =
    "local count = redis.call('HINCRBY', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return count";

/// `LPUSH KEYS[1] ARGV[1]`, `LTRIM KEYS[1] 0 ARGV[2]`, then `EXPIRE KEYS[1] ARGV[3]`.
pub(crate) const LPUSH_TRIM_EXPIRE_LUA: &str = "redis.call('LPUSH', KEYS[1], ARGV[1])
redis.call('LTRIM', KEYS[1], 0, ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1";

/// `ZADD KEYS[1] ARGV[i] ARGV[i + 1]` for each second `i >= 4`. Then what scores less than
/// `ARGV[1]` goes, and the lowest past the `ARGV[2]` highest, and `EXPIRE KEYS[1] ARGV[3]`.
pub(crate) const ZADD_KEPT_EXPIRE_LUA: &str = "for i = 4, #ARGV, 2 do
  redis.call('ZADD', KEYS[1], ARGV[i], ARGV[i + 1])
end
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', '(' .. ARGV[1])
redis.call('ZREMRANGEBYRANK', KEYS[1], 0, -1 - ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1";

/// The first `ARGV[2]` members of the sorted set at `KEYS[1]` that score `ARGV[1]` or less, taken
/// out of it.
pub(crate) const ZTAKE_LUA: &str =
    "local taken = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', ARGV[1], 'LIMIT', 0, ARGV[2])
if #taken > 0 then redis.call('ZREM', KEYS[1], unpack(taken)) end
return taken";

/// `LRANGE KEYS[1] ARGV[1] ARGV[2]`.
pub(crate) const LRANGE_LUA: &str = "return redis.call('LRANGE', KEYS[1], ARGV[1], ARGV[2])";

/// `HDEL KEYS[1]` of every field in `ARGV`.
pub(crate) const HDEL_LUA: &str = "return redis.call('HDEL', KEYS[1], unpack(ARGV))";

/// `SADD KEYS[1] ARGV[1]`, then `EXPIRE KEYS[1] ARGV[2]`.
pub(crate) const SADD_EXPIRE_LUA: &str = "redis.call('SADD', KEYS[1], ARGV[1])
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1";

/// `SREM KEYS[1]` of every member in `ARGV`.
pub(crate) const SREM_LUA: &str = "return redis.call('SREM', KEYS[1], unpack(ARGV))";

/// `SMEMBERS KEYS[1]`.
pub(crate) const SMEMBERS_LUA: &str = "return redis.call('SMEMBERS', KEYS[1])";

/// The members of a sorted set one script goes through.
const MEMBERS_AT_ONCE: usize = 1000;

/// What [`NOTE_LATEST_LUA`] and [`LATEST_OF_LUA`] take: a moment, how long the set is kept, and
/// the members.
fn latest_args(members: &[String], at_ms: i64, ttl: Duration) -> Vec<String> {
    let mut args = vec![at_ms.to_string(), ttl.as_secs().max(1).to_string()];
    args.extend_from_slice(members);
    args
}

/// Raises the score of each member from `ARGV[3]` on to `ARGV[1]`, never lowering one. The
/// member `began` keeps the earliest moment.
const NOTE_LATEST_LUA: &str = "redis.call('ZADD', KEYS[1], 'LT', ARGV[1], 'began')
for i = 3, #ARGV do
  redis.call('ZADD', KEYS[1], 'GT', ARGV[1], ARGV[i])
end
redis.call('EXPIRE', KEYS[1], ARGV[2])
return #ARGV - 2";

/// The score of each member from `ARGV[3]` on, and that of `began` for one without.
const LATEST_OF_LUA: &str = "redis.call('ZADD', KEYS[1], 'NX', ARGV[1], 'began')
redis.call('EXPIRE', KEYS[1], ARGV[2])
local began = tonumber(redis.call('ZSCORE', KEYS[1], 'began'))
local latest = {}
for i = 3, #ARGV do
  latest[i - 2] = math.max(began, tonumber(redis.call('ZSCORE', KEYS[1], ARGV[i]) or began))
end
return latest";

/// `SET KEYS[1] ARGV[1] EX ARGV[2] NX`, then `EXPIRE KEYS[1] ARGV[2]`.
pub(crate) const SET_NX_EXPIRE_LUA: &str =
    "redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2], 'NX')
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1";

/// How a client reconnects after its connection drops (`Redis.computeRetryDelay`'s
/// `retryStrategy`): for as long as it takes, the wait doubling from 50 ms up to 5 s, with
/// fred's jitter. Without a policy fred never reconnects, and every command after a dropped
/// connection fails until the process restarts (#15571).
pub(crate) fn reconnect_policy() -> ReconnectPolicy {
    ReconnectPolicy::new_exponential(0, 50, 5_000, 2)
}

/// How many commands may wait for the connection at most: those that waited too long stay in
/// line until it is up again, so an outage of any length holds no more than this.
const MOST_IN_LINE: usize = 100_000;

/// When a connection has been idle for thirty seconds, whether its other end is still there is
/// asked every second, as often as the system asks before it gives a connection up (Linux: nine
/// times): the subscriber, which only listens, would otherwise never learn that a firewall
/// forgot its connection. Node's `keepAlive`, at libuv's pace.
fn keepalive() -> TcpKeepalive {
    TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(1))
}

/// How much longer than a command may take the system waits for the other end of a connection
/// to take what it is sent, before it gives the connection up: [`follow_connection`] notices
/// first that Valkey does not answer.
#[cfg(target_os = "linux")]
const TAKEN_AFTER: Duration = Duration::from_secs(2);

/// A builder of a client of `config` whose connections take at most
/// `connect`, and its commands `command` (none: no limit). What is sent to a
/// Valkey that hangs is not waited for either: once the connection is full,
/// fred would stand still in the middle of a command, and could not even
/// make another connection.
pub(crate) fn client_builder(
    config: Config,
    connect: Duration,
    command: Option<Duration>,
) -> Builder {
    let mut builder = Builder::from_config(config);
    builder
        .with_connection_config(|connection| {
            connection.connection_timeout = connect;
            connection.internal_command_timeout = connect;
            connection.tcp.keepalive = Some(keepalive());
            #[cfg(target_os = "linux")]
            {
                connection.tcp.user_timeout = command.map(|limit| limit + TAKEN_AFTER);
            }
            connection.max_command_buffer_len = MOST_IN_LINE;
        })
        .with_performance_config(|performance| {
            performance.default_command_timeout = command.unwrap_or(Duration::ZERO);
        })
        .set_policy(reconnect_policy());
    builder
}

/// The client configuration for `url`. fred would give a TLS URL a connector that knows
/// nothing of `tls`: such a URL is read with its plaintext scheme instead, and connects
/// with one made from `tls`.
pub(crate) fn valkey_config(url: &str, tls: &ValkeyTls) -> Result<Config, CacheError> {
    let Some(plaintext_url) = without_tls_scheme(url) else {
        return parse_plaintext_valkey_config(url);
    };
    let mut config = parse_plaintext_valkey_config(&plaintext_url)?;
    name_ipv6_servers_by_address(&mut config.server);
    config.tls = Some(tls_connector(tls)?.into());
    Ok(config)
}

/// Parses a plaintext Valkey/Redis URL into `fred::Config`, handling Sentinel
/// `node=` query parameters including IPv6 literals (`node=[fd00::2]:26379`)
/// and preserving configured Sentinel node order.
pub(crate) fn parse_plaintext_valkey_config(url: &str) -> Result<Config, CacheError> {
    let is_sentinel = url
        .split_once("://")
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
        .is_some_and(|scheme| scheme == "redis-sentinel" || scheme == "valkey-sentinel");
    if !is_sentinel {
        return Ok(Config::from_url(url)?);
    }

    let url_no_fragment = url.split('#').next().unwrap_or(url);
    let Some((base, query)) = url_no_fragment.split_once('?') else {
        return Ok(Config::from_url(url_no_fragment)?);
    };

    let mut extra_nodes = Vec::new();
    let mut kept_params = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "node" {
            let decoded = percent_decode_str(value)
                .decode_utf8()
                .map_err(|err| CacheError::Backend(format!("invalid sentinel node: {err}")))?;
            extra_nodes.push(parse_sentinel_node_param(&decoded)?);
        } else {
            kept_params.push(pair);
        }
    }

    let rebuilt = if kept_params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept_params.join("&"))
    };
    let mut config = Config::from_url(&rebuilt)?;
    if let ServerConfig::Sentinel { ref mut hosts, .. } = config.server {
        hosts.extend(extra_nodes);
    }
    Ok(config)
}

/// Parses a `node=<host>:<port>` Sentinel query parameter, accepting both
/// `host:port` and bracketed IPv6 `[fd00::2]:26379`.
pub(crate) fn parse_sentinel_node_param(value: &str) -> Result<Server, CacheError> {
    let trimmed = value.trim();
    if let Some(after_open) = trimmed.strip_prefix('[') {
        let Some(closing) = after_open.find(']') else {
            return Err(CacheError::Backend(format!(
                "Invalid host:port for sentinel node: {value}"
            )));
        };
        let host = &after_open[..closing];
        let rest = &after_open[closing + 1..];
        let port_str = rest.strip_prefix(':').ok_or_else(|| {
            CacheError::Backend(format!("Invalid host:port for sentinel node: {value}"))
        })?;
        let port = port_str.parse::<u16>().map_err(|_| {
            CacheError::Backend(format!("Invalid host:port for sentinel node: {value}"))
        })?;
        if host.is_empty() || port == 0 {
            return Err(CacheError::Backend(format!(
                "Invalid host:port for sentinel node: {value}"
            )));
        }
        return Ok(Server::new(format!("[{host}]"), port));
    }
    let Some((host, port_str)) = trimmed.rsplit_once(':') else {
        return Err(CacheError::Backend(format!(
            "Invalid host:port for sentinel node: {value}"
        )));
    };
    if host.is_empty() || host.contains(':') {
        return Err(CacheError::Backend(format!(
            "Invalid host:port for sentinel node: {value}"
        )));
    }
    let port = port_str.parse::<u16>().map_err(|_| {
        CacheError::Backend(format!("Invalid host:port for sentinel node: {value}"))
    })?;
    if port == 0 {
        return Err(CacheError::Backend(format!(
            "Invalid host:port for sentinel node: {value}"
        )));
    }
    Ok(Server::new(host.to_string(), port))
}

/// fred names a TLS server by its host, which keeps an IPv6 literal's brackets
/// (`[fd00::5]`): such a server is named by its address alone (`fd00::5`), the name Node
/// checks its certificate against.
pub(crate) fn name_ipv6_servers_by_address(servers: &mut ServerConfig) {
    let servers = match servers {
        ServerConfig::Centralized { server } => std::slice::from_mut(server),
        ServerConfig::Clustered { hosts, .. } | ServerConfig::Sentinel { hosts, .. } => {
            hosts.as_mut_slice()
        }
    };
    for server in servers {
        if let Some(address) = server
            .host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
        {
            server.tls_server_name = Some(address.to_string().into());
        }
    }
}

/// `url` with its TLS scheme (`rediss`, `valkeys`, or their `-cluster` and `-sentinel`
/// forms, in any case) swapped for the plaintext one; `None` when it asks for no TLS.
pub(crate) fn without_tls_scheme(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let plaintext = match scheme.strip_prefix("rediss") {
        Some(form) => format!("redis{form}"),
        None => format!("valkey{}", scheme.strip_prefix("valkeys")?),
    };
    Some(format!("{plaintext}://{rest}"))
}

/// The connector of a TLS connection that trusts and presents what `tls` holds, and checks as
/// the installation says, as Node's client did (#17957).
fn tls_connector(tls: &ValkeyTls) -> Result<TlsConnector, fred::error::Error> {
    let options = Options {
        check: Check::of_process(),
        identity: client_identity(tls)?,
        ..Options::default()
    };
    let connector = Connector::new(&trusted_roots(tls.ca.as_deref())?, options)
        .map_err(unusable_client_certificate)?;
    Ok(native_tls::TlsConnector::from(connector).into())
}

/// The certificates `ca` holds when it is set, else this process's roots (the web
/// PKI's and those of the file `NODE_EXTRA_CA_CERTS` names), as Node's `tls.connect`
/// trusts them without a `ca`.
pub(crate) fn trusted_roots(ca: Option<&str>) -> Result<Roots, fred::error::Error> {
    let Some(pem) = ca else {
        return Ok(Roots::of_process());
    };
    let roots = Roots::of_pem(pem.as_bytes());
    if roots.is_empty() {
        return Err(tls_setting_error("VALKEY_TLS_CA holds no PEM certificate"));
    }
    Ok(roots)
}

/// The client certificate chain and its key. Without both, OpenSSL, under Node, presents
/// neither.
pub(crate) fn client_identity(tls: &ValkeyTls) -> Result<Option<Identity>, fred::error::Error> {
    let (Some(cert), Some(key)) = (&tls.cert, &tls.key) else {
        return Ok(None);
    };
    if Roots::of_pem(cert.as_bytes()).is_empty() {
        return Err(tls_setting_error(
            "VALKEY_TLS_CERT holds no PEM certificate",
        ));
    }
    if !key.contains("PRIVATE KEY-----") {
        return Err(tls_setting_error("VALKEY_TLS_KEY holds no PEM private key"));
    }
    Identity::from_pem(cert.as_bytes(), key.as_bytes(), None)
        .map(Some)
        .map_err(unusable_client_certificate)
}

fn unusable_client_certificate(error: TlsError) -> fred::error::Error {
    let reason = match error {
        TlsError::Setup(reason) => reason,
        other => other.to_string(),
    };
    tls_setting_error(format!(
        "VALKEY_TLS_CERT and VALKEY_TLS_KEY cannot be used: {reason}"
    ))
}

/// An error naming a TLS setting that cannot be used, by its VALKEY_ name (which stands
/// for its deprecated REDIS_ one too).
fn tls_setting_error(details: impl Into<String>) -> fred::error::Error {
    fred::error::Error::new(ErrorKind::Tls, details.into())
}

#[async_trait]
impl CacheBackend for ValkeyCacheBackend {
    /// Each lookup counted as a hit, a miss or an error (`GlobalCache.getString`).
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.get(key).await;
        }
        let found: Result<Option<String>, CacheError> =
            self.answer("GET", key, self.client.get(key)).await;
        let outcome = match &found {
            Ok(Some(_)) => CacheOutcome::Hit,
            Ok(None) => CacheOutcome::Miss,
            Err(_) => CacheOutcome::Error,
        };
        count_shared_cache_lookups(outcome, 1);
        found
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.set(key, value, ttl).await;
        }
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let set = self
            .client
            .set(key, value, Some(Expiration::PX(px)), None, false);
        let set: Result<(), CacheError> = self.answer("SET", key, set).await;
        self.or_delete_later(key, None, set)
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.delete(key).await;
        }
        let deleted: Result<i64, CacheError> = self.answer("DEL", key, self.client.del(key)).await;
        self.or_delete_later(key, None, deleted).map(|_| ())
    }

    async fn keys_starting_with(&self, prefix: &str) -> Result<Vec<String>, CacheError> {
        if let Some(kept) = self.kept_outside(prefix) {
            return kept.keys_starting_with(prefix).await;
        }
        self.may_ask(prefix)?;
        let mut pattern = String::new();
        for letter in prefix.chars() {
            if matches!(letter, '*' | '?' | '[' | ']' | '\\') {
                pattern.push('\\');
            }
            pattern.push(letter);
        }
        pattern.push('*');
        self.scan(pattern, |_| true).await
    }

    async fn get_many(&self, keys: &[String]) -> Result<Vec<Option<String>>, CacheError> {
        Self::get_many(self, keys).await
    }

    async fn run_script(
        &self,
        script: &CacheScript,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<Value, CacheError> {
        if let Some(kept) = &self.kept_outside {
            kept.refuse_script(&keys)?;
        }
        for key in &keys {
            self.may_ask(key)?;
        }
        let started = Instant::now();
        // By its name first: it is sent whole only where Valkey has not run it yet.
        let mut answer: Result<Value, _> = self
            .client
            .evalsha(script.sha1(), keys.clone(), args.clone())
            .await;
        if answer
            .as_ref()
            .is_err_and(|error| error.details().contains("NOSCRIPT"))
        {
            answer = self.client.eval(script.lua(), keys, args).await;
        }
        record_redis_op(&self.client, "EVALSHA", started, &answer);
        Ok(answer?)
    }

    fn as_valkey(&self) -> Option<&ValkeyCacheBackend> {
        Some(self)
    }

    fn kept_set(&self, key: &str) -> Option<&dyn KeptSets> {
        self.kept_outside(key).map(|kept| kept as &dyn KeptSets)
    }
}

#[async_trait]
impl AtomicCacheBackend for ValkeyCacheBackend {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.set_if_absent(key, value, ttl).await;
        }
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let set = self.client.set(
            key,
            value,
            Some(Expiration::PX(px)),
            Some(SetOptions::NX),
            false,
        );
        let stored: Option<String> = self.answer("SET", key, set).await?;
        Ok(stored.is_some())
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.take(key).await;
        }
        let no_args: Vec<&str> = Vec::new();
        self.answer("EVAL", key, self.client.eval(TAKE_LUA, vec![key], no_args))
            .await
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.delete_if_value(key, expected).await;
        }
        let delete = self
            .client
            .eval(RELEASE_LOCK_LUA, vec![key], vec![expected]);
        let deleted: Result<i64, CacheError> = self.answer("EVAL", key, delete).await;
        self.or_delete_later(key, Some(expected), deleted)
            .map(|deleted| deleted == 1)
    }

    async fn increment_by_with_expiry(
        &self,
        key: &str,
        delta: u64,
        ttl: Duration,
    ) -> Result<u64, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.increment_by_with_expiry(key, delta, ttl).await;
        }
        let delta_i64 = i64::try_from(delta).map_err(|_| {
            CacheError::Backend("ERR value is not an integer or out of range".to_string())
        })?;
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let increment = self
            .client
            .eval(INCREMENT_WITH_EXPIRY_LUA, vec![key], vec![delta_i64, px]);
        let count: i64 = self.answer("EVAL", key, increment).await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn increment_if_below(
        &self,
        key: &str,
        by: u64,
        limit: u64,
        ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.increment_if_below(key, by, limit, ttl).await;
        }
        let by = i64::try_from(by).unwrap_or(i64::MAX);
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        // `EXPIRE` takes whole seconds, as Node's `expiresInSeconds` gives them.
        let seconds = i64::try_from(ttl.as_secs().max(1)).unwrap_or(i64::MAX);
        let increment =
            self.client
                .eval(INCREMENT_IF_BELOW_LUA, vec![key], vec![limit, seconds, by]);
        let count: i64 = self.answer("EVAL", key, increment).await?;
        Ok(u64::try_from(count).ok())
    }

    async fn increment_if_exists(&self, key: &str) -> Result<Option<u64>, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.increment_if_exists(key).await;
        }
        let no_args: Vec<&str> = Vec::new();
        let increment = self
            .client
            .eval(INCREMENT_IF_EXISTS_LUA, vec![key], no_args);
        let count: i64 = self.answer("EVAL", key, increment).await?;
        Ok(u64::try_from(count).ok())
    }

    async fn set_if_changed(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.set_if_changed(key, value, ttl).await;
        }
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let set = self.client.eval(
            SET_STRING_IF_CHANGED_LUA,
            vec![key],
            vec![value, px.to_string()],
        );
        let changed: Result<i64, CacheError> = self.answer("EVAL", key, set).await;
        self.or_delete_later(key, None, changed)
            .map(|changed| changed == 1)
    }

    async fn start_paced_attempt(
        &self,
        key: &str,
        now_ms: i64,
        pace: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.start_paced_attempt(key, now_ms, pace).await;
        }
        let seconds = pace.forgotten_after.as_secs().max(1);
        let args = vec![
            now_ms,
            i64::from(pace.before_waiting),
            millis(pace.first_wait),
            millis(pace.longest_wait),
            i64::try_from(seconds).unwrap_or(i64::MAX),
        ];
        let start = self.client.eval(START_PACED_ATTEMPT_LUA, vec![key], args);
        let answer: Vec<i64> = self.answer("EVAL", key, start).await?;
        read_answer(&answer)
            .ok_or_else(|| CacheError::Backend("the attempts in a row cannot be read".to_string()))
    }

    async fn count_failed_sign_in(
        &self,
        key: &str,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> Result<FailedSignInCount, CacheError> {
        if let Some(kept) = self.kept_outside(key) {
            return kept.count_failed_sign_in(key, now_ms, bound).await;
        }
        let seconds = bound.kept_for.as_secs().max(1);
        let args = vec![
            now_ms,
            millis(bound.window),
            i64::try_from(bound.recorded_per_window).unwrap_or(i64::MAX),
            i64::try_from(seconds).unwrap_or(i64::MAX),
        ];
        let count = self.client.eval(COUNT_FAILED_SIGN_IN_LUA, vec![key], args);
        let answer: Vec<i64> = self.answer("EVAL", key, count).await?;
        failed_sign_ins::read_answer(&answer)
            .ok_or_else(|| CacheError::Backend("the failed sign-ins cannot be read".to_string()))
    }
}

#[async_trait]
impl DistributedLock for ValkeyCacheBackend {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        let token = Uuid::new_v4().to_string();
        let px = i64::try_from(ttl.as_millis().max(1)).unwrap_or(i64::MAX);
        let set = self.client.set(
            key,
            token.as_str(),
            Some(Expiration::PX(px)),
            Some(SetOptions::NX),
            false,
        );
        let acquired: Result<Option<String>, CacheError> = self.answer("SET", key, set).await;
        // One taken without the answer having come would hold everybody up until it runs out.
        let acquired = self.or_delete_later(key, Some(&token), acquired)?;
        Ok(acquired.map(|_| LockLease {
            key: key.to_string(),
            token,
        }))
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        self.delete_if_value(&lease.key, &lease.token).await
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        let px = i64::try_from(ttl.as_millis().max(1))
            .unwrap_or(i64::MAX)
            .to_string();
        let extend = self.client.eval(
            EXTEND_LOCK_LUA,
            vec![lease.key.as_str()],
            vec![lease.token.as_str(), px.as_str()],
        );
        let extended: i64 = self.answer("EVAL", &lease.key, extend).await?;
        Ok(extended == 1)
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[async_trait]
impl PubSubBackend for ValkeyCacheBackend {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        self.publish_counted(channel, payload).await.map(|_| ())
    }

    async fn publish_counted(
        &self,
        channel: &str,
        payload: String,
    ) -> Result<Option<u64>, CacheError> {
        self.may_ask(channel)?;
        // The clients subscribed to the channel that it reached.
        let reached: i64 = self.client.publish(channel, payload).await?;
        Ok(Some(u64::try_from(reached).unwrap_or(0)))
    }

    async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        let mut msg_rx = self.subscriber.message_rx();
        let target = channel.to_string();
        self.listen(channel).await?;
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    received = msg_rx.recv() => {
                        match received {
                            Ok(message) => {
                                if message.channel != target.as_str() {
                                    continue;
                                }
                                // Another client may publish bytes that are not text: skip them.
                                let Some(text) = message.value.as_string() else {
                                    continue;
                                };
                                if tx.send(text).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
        Ok(mpsc_rx)
    }

    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<PubSubEvent>, CacheError> {
        let mut msg_rx = self.subscriber.message_rx();
        let mut resync_rx = self.subscriber_resync.subscribe();
        let target = channel.to_string();
        self.listen(channel).await?;
        let (tx, mpsc_rx) = tokio::sync::mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    resync = resync_rx.recv() => {
                        match resync {
                            Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                                if tx.send(PubSubEvent::ResyncRequired).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                    received = msg_rx.recv() => {
                        match received {
                            Ok(message) => {
                                if message.channel != target.as_str() {
                                    continue;
                                }
                                // Another client may publish bytes that are not text: skip them.
                                let Some(text) = message.value.as_string() else {
                                    continue;
                                };
                                if tx.send(PubSubEvent::Message(text)).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                if tx.send(PubSubEvent::ResyncRequired).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
        Ok(mpsc_rx)
    }
}
