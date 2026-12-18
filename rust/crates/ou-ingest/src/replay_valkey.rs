//! The Valkey keys session replay reads and writes, under the names and with
//! the commands Node's App uses, so the two releases share them: the
//! projects' kill keys, the applications' liveness gates, the byte counters
//! a config is paused by, and the targets a config consumes.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::prelude::{Client, ClientLike, Expiration, KeysInterface, LuaInterface, SetOptions};
use fred::types::{ClusterHash, CustomCommand};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::fmt;
use thiserror::Error;

/// The daily byte counter's prefix: project and UTC day follow (`DAILY_PROJECT_BYTE_KEY_PREFIX`).
pub const DAILY_PROJECT_BYTE_KEY_PREFIX: &str = "replay:rate:bytes:";
/// The monthly byte counter's prefix: project, application and UTC month
/// follow (`MONTHLY_APP_BYTE_KEY_PREFIX`).
pub const MONTHLY_APP_BYTE_KEY_PREFIX: &str = "replay:rate:bytes-month:";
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
}

/// Counts and sets the expiry in one step, as Node does
/// (`ATOMIC_INCRBY_WITH_EXPIRE_SCRIPT`), so a server that dies in between
/// leaves no counter that never ends.
const INCREMENT_SCRIPT: &str = "local total = redis.call('INCRBY', KEYS[1], ARGV[1]); if total == tonumber(ARGV[1]) then redis.call('EXPIRE', KEYS[1], ARGV[2]); end; return total";

/// Adds the members and answers which were new, in one step.
const ADD_MEMBERS_SCRIPT: &str = "local added = {}; for i = 2, #ARGV do added[i - 1] = redis.call('SADD', KEYS[1], ARGV[i]); end; redis.call('EXPIRE', KEYS[1], ARGV[1]); return added";

/// The commands, run on the App's Valkey client.
#[derive(Clone)]
pub struct ValkeyReplay {
    client: Client,
}

impl fmt::Debug for ValkeyReplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyReplay").finish_non_exhaustive()
    }
}

impl ValkeyReplay {
    /// The commands on `client` (`ValkeyCacheBackend::client`).
    pub fn new(client: Client) -> Self {
        Self { client }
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
        let held: i64 = self
            .connected()?
            .custom(
                CustomCommand::new_static("SISMEMBER", ClusterHash::FirstKey, false),
                vec![key.to_string(), member.to_string()],
            )
            .await?;
        Ok(held == 1)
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
