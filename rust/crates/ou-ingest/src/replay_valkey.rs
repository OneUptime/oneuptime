//! The Valkey keys session replay reads and writes, under the names and with
//! the commands Node's App uses, so the two releases share them: the
//! applications' liveness gates, the byte counters a config is paused by, and
//! the targets a config consumes.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::prelude::{Client, ClientLike, Expiration, KeysInterface, LuaInterface, SetOptions};
use fred::types::{ClusterHash, CustomCommand};
use hmac::{Hmac, Mac};
use ou_cache::{CacheBackend, CacheStructures};
use sha2::Sha256;
#[cfg(any(test, feature = "testkit"))]
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

/// The daily byte counter's prefix: project and UTC day follow (`DAILY_PROJECT_BYTE_KEY_PREFIX`).
pub const DAILY_PROJECT_BYTE_KEY_PREFIX: &str = "replay:rate:bytes:";
/// The monthly byte counter's prefix: project, application and UTC month
/// follow (`MONTHLY_APP_BYTE_KEY_PREFIX`).
pub const MONTHLY_APP_BYTE_KEY_PREFIX: &str = "replay:rate:bytes-month:";
/// Per-application refusal counter hash prefix (`REFUSAL_KEY_PREFIX`).
pub const REFUSAL_COUNTER_KEY_PREFIX: &str = "replay:refusals:";
/// Per-application worker-drop counter hash prefix (`DROP_KEY_PREFIX`).
pub const DROP_COUNTER_KEY_PREFIX: &str = "replay:drops:";
/// Retention TTL (48 hours) for daily session replay health counter hashes
/// (`SESSION_REPLAY_HEALTH_COUNTER_TTL_SECONDS`).
pub const HEALTH_COUNTER_TTL_SECONDS: u64 = 48 * 60 * 60;
/// Shared refusal bucket for requests whose application could not be proven
/// (`UNRESOLVED_APPLICATION_COUNTER_SCOPE`).
pub const UNRESOLVED_APPLICATION_COUNTER_SCOPE: &str = "(unresolved-application)";
/// Maximum reason length written into a health counter hash field (`MAX_REASON_LENGTH`).
const MAX_HEALTH_COUNTER_REASON_LEN: usize = 64;
/// A target's prefix: project and digest follow (`TARGET_KEY_PREFIX`).
pub const TARGET_KEY_PREFIX: &str = "session-replay:target:";
/// The set of a project's erased sessions: the project follows
/// (`getErasedSessionsKey`). `Rum:ProcessSessionErasureRequests` writes it
/// before it deletes anything.
pub const ERASED_SESSIONS_KEY_PREFIX: &str = "replay:erased:";
/// The longest user reference a target is kept for (`SESSION_REPLAY_MAX_USER_REF_LENGTH`).
pub const SESSION_REPLAY_MAX_USER_REF_LENGTH: usize = 512;

/// A Valkey command that failed, or Valkey not being there.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct ValkeyError(pub String);

impl From<fred::error::Error> for ValkeyError {
    fn from(err: fred::error::Error) -> Self {
        Self(err.to_string())
    }
}

/// A counter a chunk request is charged to (`SessionReplayCounter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayCounter {
    /// Its key.
    pub key: String,
    /// What the request counts.
    pub amount: i64,
    /// How long it is kept, from its first count.
    pub seconds: u64,
    /// The most it may hold.
    pub most: i64,
    /// Whether it is a budget of bytes: what is refused once it is spent is
    /// given back. A rate counts every request.
    pub is_budget: bool,
}

/// A counter that could not be charged.
#[derive(Debug, Error)]
#[error("{error}")]
pub struct ChargeError {
    /// Its place among the request's.
    pub place: usize,
    /// Why.
    pub error: String,
}

/// The commands session replay runs on Valkey.
#[async_trait]
pub trait ReplayValkey: Send + Sync + fmt::Debug {
    /// `GET key`.
    async fn get(&self, key: &str) -> Result<Option<String>, ValkeyError>;
    /// `SET key value EX seconds NX`: whether it was set.
    async fn set_if_absent(
        &self,
        key: &str,
        value: &str,
        seconds: u64,
    ) -> Result<bool, ValkeyError>;
    /// `DEL key`: how many keys went.
    async fn delete(&self, key: &str) -> Result<u64, ValkeyError>;
    /// `SISMEMBER key member`: whether the set holds it.
    async fn is_member(&self, key: &str, member: &str) -> Result<bool, ValkeyError>;
    /// Charges a request to its counters in order, in one step
    /// (`SessionReplayRateLimiter.charge`): the place of the one that refused
    /// it, if one did. The request that crosses a budget stays counted, so the
    /// budget reads as spent; one refused after it is given back, as is what
    /// the budgets before it took for a request a later counter refuses.
    async fn charge(&self, counters: &[ReplayCounter]) -> Result<Option<usize>, ChargeError>;
    /// `INCRBY key by`, the counter expiring `seconds` after its first count:
    /// what it counts now.
    async fn increment(&self, key: &str, by: i64, seconds: u64) -> Result<i64, ValkeyError>;
    /// `SADD key member`, the set expiring `seconds` from now: which of the
    /// members it did not hold yet.
    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        seconds: u64,
    ) -> Result<Vec<bool>, ValkeyError>;
    /// `HINCRBY key field by` with `EXPIRE key seconds` (`SessionReplayHealthCounters`).
    /// Default implementation falls back to `increment("{key}:{field}", by, seconds)` so
    /// non-Valkey single-node implementations (like `CacheReplayValkey`) work out of the box.
    async fn increment_hash_field(
        &self,
        key: &str,
        field: &str,
        by: i64,
        seconds: u64,
    ) -> Result<i64, ValkeyError> {
        self.increment(&format!("{key}:{field}"), by, seconds).await
    }
}

/// Increments a hash field and refreshes the hash's TTL in one round trip
/// (matching Node's pipelined `HINCRBY` + `EXPIRE` in `SessionReplayHealthCounters`).
const HASH_INCREMENT_SCRIPT: &str = "local total = redis.call('HINCRBY', KEYS[1], ARGV[1], ARGV[2]); redis.call('EXPIRE', KEYS[1], ARGV[3]); return total";

/// Counts and sets the expiry in one step, as Node does
/// (`ATOMIC_INCRBY_WITH_EXPIRE_SCRIPT`), so a server that dies in between
/// leaves no counter that never ends.
const INCREMENT_SCRIPT: &str = "local total = redis.call('INCRBY', KEYS[1], ARGV[1]); if total == tonumber(ARGV[1]) then redis.call('EXPIRE', KEYS[1], ARGV[2]); end; return total";

/// Charges counters in order: five arguments each, its amount, its seconds,
/// its most, and twice whether it is a budget. Answers `{ place, code,
/// failure, own refund's failure, earlier refunds' failure }`, the place from
/// 1 and the code 0 when all took the request, 1 when that one is past its
/// most and 2 when it failed. Node's own text (`COUNTERS_SCRIPT`), so both
/// releases run one script.
const COUNTERS_SCRIPT: &str = "
local function failed(reply)
  return type(reply) == 'table' and reply.err ~= nil
end

local function refundEarlier(upTo)
  local failure = ''
  for j = 1, upTo - 1 do
    if ARGV[5 * j] == '1' and tonumber(ARGV[5 * j - 4]) > 0 then
      local reply = redis.pcall('DECRBY', KEYS[j], ARGV[5 * j - 4])
      if failed(reply) and failure == '' then
        failure = reply.err
      end
    end
  end
  return failure
end

for i = 1, #KEYS do
  local amount = tonumber(ARGV[5 * i - 4])
  local most = tonumber(ARGV[5 * i - 2])

  local total = redis.pcall('INCRBY', KEYS[i], ARGV[5 * i - 4])
  if failed(total) then
    return {i, 2, total.err, '', refundEarlier(i)}
  end

  if total == amount then
    local reply = redis.pcall('EXPIRE', KEYS[i], ARGV[5 * i - 3])
    if failed(reply) then
      return {i, 2, reply.err, '', refundEarlier(i)}
    end
  end

  if total > most then
    local ownRefundFailure = ''
    if ARGV[5 * i - 1] == '1' and total - amount >= most then
      local reply = redis.pcall('DECRBY', KEYS[i], ARGV[5 * i - 4])
      if failed(reply) then
        ownRefundFailure = reply.err
      end
    end
    return {i, 1, '', ownRefundFailure, refundEarlier(i)}
  end
end

return {0, 0, '', '', ''}
";

/// Adds the members and answers which were new, in one step.
const ADD_MEMBERS_SCRIPT: &str = "local added = {}; for i = 2, #ARGV do added[i - 1] = redis.call('SADD', KEYS[1], ARGV[i]); end; redis.call('EXPIRE', KEYS[1], ARGV[1]); return added";

/// The commands, run on the App's Valkey client.
#[derive(Clone)]
pub struct ValkeyReplay {
    client: Client,
    /// Where a set is asked for a member, when that is not Valkey itself.
    sets: Option<Arc<dyn CacheBackend>>,
}

impl fmt::Debug for ValkeyReplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyReplay").finish_non_exhaustive()
    }
}

impl ValkeyReplay {
    /// The commands on `client` (`ValkeyCacheBackend::client`).
    pub fn new(client: Client) -> Self {
        Self { client, sets: None }
    }

    /// The same, but whether a set holds a member is asked of `cache`, the server's own, which
    /// keeps the erased sessions where a Valkey that is emptied does not lose them (#18722).
    #[must_use]
    pub fn with_sets_in(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.sets = Some(cache);
        self
    }

    /// Node answers as it does without a client while its client is not
    /// connected; so does this, rather than wait for one.
    fn connected(&self) -> Result<&Client, ValkeyError> {
        if self.client.is_connected() {
            Ok(&self.client)
        } else {
            Err(ValkeyError("Valkey is not connected".to_string()))
        }
    }
}

#[async_trait]
impl ReplayValkey for ValkeyReplay {
    async fn get(&self, key: &str) -> Result<Option<String>, ValkeyError> {
        Ok(self.connected()?.get(key).await?)
    }

    async fn set_if_absent(
        &self,
        key: &str,
        value: &str,
        seconds: u64,
    ) -> Result<bool, ValkeyError> {
        let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
        let set: Option<String> = self
            .connected()?
            .set(
                key,
                value,
                Some(Expiration::EX(seconds)),
                Some(SetOptions::NX),
                false,
            )
            .await?;
        Ok(set.is_some())
    }

    async fn delete(&self, key: &str) -> Result<u64, ValkeyError> {
        let deleted: u64 = self.connected()?.del(key).await?;
        Ok(deleted)
    }

    async fn is_member(&self, key: &str, member: &str) -> Result<bool, ValkeyError> {
        if let Some(sets) = &self.sets {
            let held = sets.set_contains(key, member).await;
            return held.map_err(|error| ValkeyError(error.to_string()));
        }
        let held: i64 = self
            .connected()?
            .custom(
                CustomCommand::new_static("SISMEMBER", ClusterHash::FirstKey, false),
                vec![key.to_string(), member.to_string()],
            )
            .await?;
        Ok(held == 1)
    }

    async fn charge(&self, counters: &[ReplayCounter]) -> Result<Option<usize>, ChargeError> {
        let uncounted = |error: String| ChargeError { place: 0, error };
        let keys: Vec<String> = counters.iter().map(|c| c.key.clone()).collect();
        let arguments: Vec<String> = counters
            .iter()
            .flat_map(|counter| {
                let is_budget = i64::from(counter.is_budget);
                [
                    counter.amount.to_string(),
                    counter.seconds.to_string(),
                    counter.most.to_string(),
                    is_budget.to_string(),
                    is_budget.to_string(),
                ]
            })
            .collect();
        let (place, code, failure, own_refund, earlier_refunds): (
            usize,
            i64,
            String,
            String,
            String,
        ) = self
            .connected()
            .map_err(|err| uncounted(err.0))?
            .eval(COUNTERS_SCRIPT, keys, arguments)
            .await
            .map_err(|err| uncounted(err.to_string()))?;
        for failure in [own_refund, earlier_refunds] {
            if !failure.is_empty() {
                tracing::warn!("could not give a refused replay chunk's bytes back: {failure}");
            }
        }
        match (code, place.checked_sub(1)) {
            (0, _) => Ok(None),
            (1, Some(place)) => Ok(Some(place)),
            (_, place) => Err(ChargeError {
                place: place.unwrap_or(0),
                error: failure,
            }),
        }
    }

    async fn increment(&self, key: &str, by: i64, seconds: u64) -> Result<i64, ValkeyError> {
        let total: i64 = self
            .connected()?
            .eval(
                INCREMENT_SCRIPT,
                key,
                vec![by.to_string(), seconds.to_string()],
            )
            .await?;
        Ok(total)
    }

    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        seconds: u64,
    ) -> Result<Vec<bool>, ValkeyError> {
        let mut arguments = vec![seconds.to_string()];
        arguments.extend(members.iter().cloned());
        let added: Vec<i64> = self
            .connected()?
            .eval(ADD_MEMBERS_SCRIPT, key, arguments)
            .await?;
        Ok(added.into_iter().map(|count| count == 1).collect())
    }

    async fn increment_hash_field(
        &self,
        key: &str,
        field: &str,
        by: i64,
        seconds: u64,
    ) -> Result<i64, ValkeyError> {
        let total: i64 = self
            .connected()?
            .eval(
                HASH_INCREMENT_SCRIPT,
                key,
                vec![field.to_string(), by.to_string(), seconds.to_string()],
            )
            .await?;
        Ok(total)
    }
}

/// The rules of [`ReplayValkey::charge`]'s script on a store this process
/// alone writes; its caller lets one request in at a time.
pub async fn charge_in_process(
    store: &dyn ReplayValkey,
    counters: &[ReplayCounter],
) -> Result<Option<usize>, ChargeError> {
    async fn read(store: &dyn ReplayValkey, counter: &ReplayCounter) -> Result<i64, ValkeyError> {
        Ok(parse_counter_value(
            store.get(&counter.key).await?.as_deref(),
        ))
    }
    async fn put(
        store: &dyn ReplayValkey,
        counter: &ReplayCounter,
        total: i64,
    ) -> Result<(), ValkeyError> {
        store.delete(&counter.key).await?;
        store
            .set_if_absent(&counter.key, &total.to_string(), counter.seconds)
            .await?;
        Ok(())
    }
    for (place, counter) in counters.iter().enumerate() {
        let failed = |err: ValkeyError| ChargeError {
            place,
            error: err.0,
        };
        let before = read(store, counter).await.map_err(failed)?;
        let total = before.saturating_add(counter.amount);
        let is_over = total > counter.most;
        let was_spent = counter.is_budget && before >= counter.most;
        if !(is_over && was_spent) {
            put(store, counter, total).await.map_err(failed)?;
        }
        if is_over {
            for earlier in counters.iter().take(place).filter(|c| c.is_budget) {
                let charged = read(store, earlier).await.map_err(failed)?;
                let given_back = charged.saturating_sub(earlier.amount);
                put(store, earlier, given_back).await.map_err(failed)?;
            }
            return Ok(Some(place));
        }
    }
    Ok(None)
}

/// The commands on values this process keeps for as long as it lives: for
/// tests, and for a state without a Valkey.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryReplayValkey {
    values: parking_lot::Mutex<HashMap<String, String>>,
    sets: parking_lot::Mutex<HashMap<String, HashSet<String>>>,
    hashes: parking_lot::Mutex<HashMap<String, HashMap<String, i64>>>,
    charging: tokio::sync::Mutex<()>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryReplayValkey {
    /// Returns a snapshot of all hash fields stored under `key` (for tests).
    pub fn hash_entries(&self, key: &str) -> HashMap<String, i64> {
        self.hashes.lock().get(key).cloned().unwrap_or_default()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ReplayValkey for InMemoryReplayValkey {
    async fn get(&self, key: &str) -> Result<Option<String>, ValkeyError> {
        Ok(self.values.lock().get(key).cloned())
    }

    async fn set_if_absent(&self, key: &str, value: &str, _: u64) -> Result<bool, ValkeyError> {
        let mut values = self.values.lock();
        let is_absent = !values.contains_key(key);
        if is_absent {
            values.insert(key.to_string(), value.to_string());
        }
        Ok(is_absent)
    }

    async fn delete(&self, key: &str) -> Result<u64, ValkeyError> {
        let value = self.values.lock().remove(key);
        let set = self.sets.lock().remove(key);
        let hash = self.hashes.lock().remove(key);
        Ok(u64::from(
            value.is_some() || set.is_some() || hash.is_some(),
        ))
    }

    async fn is_member(&self, key: &str, member: &str) -> Result<bool, ValkeyError> {
        Ok(self
            .sets
            .lock()
            .get(key)
            .is_some_and(|members| members.contains(member)))
    }

    async fn charge(&self, counters: &[ReplayCounter]) -> Result<Option<usize>, ChargeError> {
        let _turn = self.charging.lock().await;
        charge_in_process(self, counters).await
    }

    async fn increment(&self, key: &str, by: i64, _: u64) -> Result<i64, ValkeyError> {
        let mut values = self.values.lock();
        let total = parse_counter_value(values.get(key).map(String::as_str)).saturating_add(by);
        values.insert(key.to_string(), total.to_string());
        Ok(total)
    }

    async fn add_members(
        &self,
        key: &str,
        members: &[String],
        _: u64,
    ) -> Result<Vec<bool>, ValkeyError> {
        let mut sets = self.sets.lock();
        let set = sets.entry(key.to_string()).or_default();
        Ok(members.iter().map(|m| set.insert(m.clone())).collect())
    }

    async fn increment_hash_field(
        &self,
        key: &str,
        field: &str,
        by: i64,
        _: u64,
    ) -> Result<i64, ValkeyError> {
        let mut hashes = self.hashes.lock();
        let entry = hashes
            .entry(key.to_string())
            .or_default()
            .entry(field.to_string())
            .or_insert(0);
        *entry = entry.saturating_add(by);
        Ok(*entry)
    }
}

/// Per-application refusal counter hash key (`SessionReplayHealthCounters.getRefusalCounterKey`).
pub fn refusal_counter_key(project_id: &str, app_identifier: &str, now: DateTime<Utc>) -> String {
    format!(
        "{REFUSAL_COUNTER_KEY_PREFIX}{project_id}:{}:{}",
        app_identifier.trim().to_ascii_lowercase(),
        now.format("%Y-%m-%d")
    )
}

/// Per-application worker-drop counter hash key (`SessionReplayHealthCounters.getDropCounterKey`).
pub fn drop_counter_key(project_id: &str, app_identifier: &str, now: DateTime<Utc>) -> String {
    format!(
        "{DROP_COUNTER_KEY_PREFIX}{project_id}:{}:{}",
        app_identifier.trim().to_ascii_lowercase(),
        now.format("%Y-%m-%d")
    )
}

/// Best-effort increment of a session replay refusal counter in Valkey/cache
/// (`SessionReplayHealthCounters.recordRefusal`). Never fails the request.
pub async fn record_health_refusal(
    valkey: &dyn ReplayValkey,
    project_id: &str,
    app_identifier: &str,
    reason: &str,
    now: DateTime<Utc>,
) {
    let trimmed: String = reason
        .trim()
        .chars()
        .take(MAX_HEALTH_COUNTER_REASON_LEN)
        .collect();
    if trimmed.is_empty() {
        return;
    }
    let key = refusal_counter_key(project_id, app_identifier, now);
    if let Err(err) = valkey
        .increment_hash_field(&key, &trimmed, 1, HEALTH_COUNTER_TTL_SECONDS)
        .await
    {
        tracing::debug!("SessionReplayHealthCounters: refusal counter write failed: {err}");
    }
}

/// Best-effort increment of a session replay drop counter in Valkey/cache
/// (`SessionReplayHealthCounters.recordDrop`). Never fails the request.
pub async fn record_health_drop(
    valkey: &dyn ReplayValkey,
    project_id: &str,
    app_identifier: &str,
    reason: &str,
    now: DateTime<Utc>,
) {
    let trimmed: String = reason
        .trim()
        .chars()
        .take(MAX_HEALTH_COUNTER_REASON_LEN)
        .collect();
    if trimmed.is_empty() {
        return;
    }
    let key = drop_counter_key(project_id, app_identifier, now);
    if let Err(err) = valkey
        .increment_hash_field(&key, &trimmed, 1, HEALTH_COUNTER_TTL_SECONDS)
        .await
    {
        tracing::debug!("SessionReplayHealthCounters: drop counter write failed: {err}");
    }
}

/// Whether erasure took the session (`isSessionErased`): an error when Valkey
/// cannot answer, so a chunk is never written unchecked.
pub async fn is_session_erased(
    valkey: &dyn ReplayValkey,
    project_id: &str,
    session_id: &str,
) -> Result<bool, ValkeyError> {
    if session_id.is_empty() {
        return Ok(false);
    }
    valkey
        .is_member(
            &format!("{ERASED_SESSIONS_KEY_PREFIX}{project_id}"),
            session_id,
        )
        .await
}

/// A byte counter as Node reads it (`parseCounterValue`): its leading
/// integer, and 0 for none.
pub fn parse_counter_value(value: Option<&str>) -> i64 {
    let Some(text) = value else {
        return 0;
    };
    // `parseInt(value, 10)`: white space, a sign, then digits.
    let trimmed = ou_config::js::trim(text);
    let (negative, unsigned) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits: String = unsigned.chars().take_while(char::is_ascii_digit).collect();
    let magnitude = digits
        .parse::<i64>()
        .unwrap_or(if digits.is_empty() { 0 } else { i64::MAX });
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

/// The daily byte counter of a project on `now`'s UTC day (`getDailyProjectByteKey`).
pub fn daily_project_byte_key(project_id: &str, now: DateTime<Utc>) -> String {
    format!(
        "{DAILY_PROJECT_BYTE_KEY_PREFIX}{project_id}:{}",
        now.format("%Y-%m-%d")
    )
}

/// The monthly byte counter of an application in `now`'s UTC month
/// (`getMonthlyApplicationByteKey`).
pub fn monthly_application_byte_key(
    project_id: &str,
    rum_application_id: &str,
    now: DateTime<Utc>,
) -> String {
    format!(
        "{MONTHLY_APP_BYTE_KEY_PREFIX}{project_id}:{rum_application_id}:{}",
        now.format("%Y-%m")
    )
}

/// A byte counter's value (`SessionReplayUsage.readCounter`): none when it
/// cannot be read.
pub async fn read_byte_counter(valkey: Option<&dyn ReplayValkey>, key: &str) -> Option<i64> {
    match valkey?.get(key).await {
        Ok(value) => Some(parse_counter_value(value.as_deref())),
        Err(err) => {
            tracing::warn!("SessionReplayUsage: could not read the byte counter at {key}: {err}");
            None
        }
    }
}

/// Whether a user reference can name a target (`isUsableUserRef`).
pub fn is_usable_user_ref(user_ref: &str) -> bool {
    !ou_config::js::trim(user_ref).is_empty()
        && ou_config::js::utf16_len(user_ref) <= SESSION_REPLAY_MAX_USER_REF_LENGTH
}

/// The key a target of a user of an application is kept under
/// (`SessionReplayTargeting.buildTargetKey`): an HMAC of who, so the key
/// does not say.
pub fn target_key(
    encryption_secret: &str,
    project_id: &str,
    app_identifier: &str,
    user_ref: &str,
) -> String {
    let message = format!(
        "{project_id}:{}:{}",
        ou_config::js::trim(app_identifier).to_lowercase(),
        ou_config::js::trim(user_ref)
    );
    let digest = Hmac::<Sha256>::new_from_slice(encryption_secret.as_bytes())
        .map(|mut mac| {
            mac.update(message.as_bytes());
            hex::encode(mac.finalize().into_bytes())
        })
        // HMAC takes a key of any length.
        .unwrap_or_default();
    format!("{TARGET_KEY_PREFIX}{project_id}:{digest}")
}

/// JavaScript's `decodeURIComponent`, or none where it throws: escapes
/// must be two hexadecimal digits that spell UTF-8.
pub fn decode_uri_component(text: &str) -> Option<String> {
    let mut bytes: Vec<u8> = Vec::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let high = chars.next().and_then(|d| d.to_digit(16))?;
        let low = chars.next().and_then(|d| d.to_digit(16))?;
        bytes.push((high * 16 + low) as u8);
    }
    String::from_utf8(bytes).ok()
}

/// Whether a target was waiting for this user, taking it
/// (`SessionReplayTargeting.consumeTarget`): a target records one session.
pub async fn consume_target(
    valkey: Option<&dyn ReplayValkey>,
    encryption_secret: &str,
    project_id: &str,
    app_identifier: &str,
    user_ref: &str,
) -> bool {
    if !is_usable_user_ref(user_ref) {
        return false;
    }
    let Some(valkey) = valkey else {
        return false;
    };
    let key = target_key(encryption_secret, project_id, app_identifier, user_ref);
    match valkey.delete(&key).await {
        Ok(deleted) => deleted == 1,
        Err(err) => {
            tracing::error!("SessionReplayTargeting: consumeTarget failed: {err}");
            false
        }
    }
}
