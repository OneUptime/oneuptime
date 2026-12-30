//! How long a process goes by a key's shared generation it read from Valkey
//! before it reads it again (Node's `CacheGenerations.getSharedReadTtlMs`, #14065):
//!
//! 1. Explicit `CACHE_GENERATIONS_SHARED_READ_TTL_MS` override (when set and >= 100 ms).
//! 2. `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS` (default **30 s**, >= 100 ms) while this
//!    process is subscribed to [`CACHE_GENERATIONS_CHANNEL`] (`oneuptime:cache-generations:bump`),
//!    cutting steady-state Valkey GET polling by 30x while delivering cross-pod bumps immediately.
//! 3. [`DEFAULT_SHARED_READ_TTL`] (**1 s**) polling fallback whenever Pub/Sub is disabled
//!    (`CACHE_GENERATIONS_PUBSUB_ENABLED=false`) or disconnected.
//!
//! A single process-wide subscriber ([`connect_pubsub_subscriber`]) listens on
//! [`CACHE_GENERATIONS_CHANNEL`] and dispatches `[namespace, key, token]` bumps to every
//! registered weak [`GenerationBumpListener`]. On subscribe and on disconnect, all registered
//! listeners clear their local shared caches so entries read while bumps could have been missed
//! are never kept for the longer Pub/Sub TTL (Node's `heardAgain` / `onDown`).

use crate::{CacheError, PubSubBackend, PubSubEvent};
use ou_config::{ConfigWarning, EnvSource};
use ou_runtime::faults::caught;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;
use tokio::task::JoinHandle;

/// Node's `SHARED_READ_TTL_MS`: polling TTL when Pub/Sub push invalidation is inactive.
pub const DEFAULT_SHARED_READ_TTL: Duration = Duration::from_millis(1_000);

/// Node's `PUBSUB_SHARED_READ_TTL_MS`: TTL when subscribed to `oneuptime:cache-generations:bump`.
pub const DEFAULT_PUBSUB_SHARED_READ_TTL: Duration = Duration::from_millis(30_000);

/// Node's `MIN_CONFIGURED_TTL_MS`: the shortest any configured TTL may make it.
pub const MIN_SHARED_READ_TTL: Duration = Duration::from_millis(100);

/// Node's `PUBSUB_SUBSCRIBE_RETRY_MS`: backoff before retrying a failed/dropped Pub/Sub subscribe.
pub const PUBSUB_SUBSCRIBE_RETRY_DELAY: Duration = Duration::from_secs(30);

/// Node's `CacheGenerations.PUBSUB_CHANNEL`.
pub const CACHE_GENERATIONS_CHANNEL: &str = "oneuptime:cache-generations:bump";

/// Explicit `CACHE_GENERATIONS_SHARED_READ_TTL_MS` override in ms (`0` = unset).
static EXPLICIT_SHARED_READ_TTL_MS: AtomicU64 = AtomicU64::new(0);

/// Configured `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS` in ms (`0` = default 30 s).
static PUBSUB_SHARED_READ_TTL_MS: AtomicU64 = AtomicU64::new(0);

/// Whether Pub/Sub push invalidation is enabled (`CACHE_GENERATIONS_PUBSUB_ENABLED`, default `true`).
static PUBSUB_ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether the process-wide subscriber is currently subscribed and listening on
/// [`CACHE_GENERATIONS_CHANNEL`].
static PUBSUB_SUBSCRIBED: AtomicBool = AtomicBool::new(false);

/// A cache-generation reader that receives cross-pod push invalidations from
/// [`CACHE_GENERATIONS_CHANNEL`].
pub trait GenerationBumpListener: Send + Sync {
    /// The generation namespace this listener tracks (e.g. `"telemetry-ingestion-keys"`).
    fn namespace(&self) -> &str;

    /// Applies a remote `[namespace, key, token]` bump if this listener tracks `key`.
    fn apply_remote_bump(&self, key: &str, token: &str);

    /// Forgets all remembered shared parts so nothing read while bumps could have been
    /// missed is kept for the longer Pub/Sub TTL (Node's `clearSharedOnAllInstances`).
    fn clear_shared(&self);
}

type GenerationListenerMap = HashMap<String, Vec<Weak<dyn GenerationBumpListener>>>;

static LISTENERS: LazyLock<Mutex<GenerationListenerMap>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// How often this process changed what caches keep, by namespace.
static CHANGES_HERE: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Notes that this process changed something caches keep under `namespace`. Nothing it kept there
/// before counts here again, whether Valkey takes the change or is away (Node's own part of a
/// generation).
pub fn note_change_here(namespace: &str) {
    *CHANGES_HERE
        .lock()
        .entry(namespace.to_string())
        .or_default() += 1;
}

/// How often this process changed what caches keep under `namespace`: part of what an entry is
/// kept under, beside the generation Valkey holds.
pub fn changes_here(namespace: &str) -> u64 {
    CHANGES_HERE.lock().get(namespace).copied().unwrap_or(0)
}

/// Registers a weak generation-bump listener for its namespace. Dead references are pruned
/// lazily on dispatch and clear.
pub fn register_listener(listener: Weak<dyn GenerationBumpListener>) {
    let Some(upgraded) = listener.upgrade() else {
        return;
    };
    let namespace = upgraded.namespace().to_string();
    drop(upgraded);
    let mut map = LISTENERS.lock();
    let entries = map.entry(namespace).or_default();
    entries.retain(|w| w.strong_count() > 0);
    entries.push(listener);
}

/// Clears remembered shared generations on all live registered listeners.
pub fn clear_shared_on_all_listeners() {
    let live: Vec<Arc<dyn GenerationBumpListener>> = {
        let mut map = LISTENERS.lock();
        let mut collected = Vec::new();
        map.retain(|_, entries| {
            entries.retain(|weak| {
                if let Some(strong) = weak.upgrade() {
                    collected.push(strong);
                    true
                } else {
                    false
                }
            });
            !entries.is_empty()
        });
        collected
    };
    for listener in live {
        listener.clear_shared();
    }
}

/// Dispatches a raw Pub/Sub message from [`CACHE_GENERATIONS_CHANNEL`] to all live listeners
/// for its namespace. Returns `true` if the payload was a valid `[namespace, key, token]` array.
pub fn dispatch_bump_message(payload: &str) -> bool {
    let Some((namespace, key, token)) = parse_bump_message(payload) else {
        return false;
    };
    let live: Vec<Arc<dyn GenerationBumpListener>> = {
        let mut map = LISTENERS.lock();
        let Some(entries) = map.get_mut(&namespace) else {
            return true;
        };
        let mut collected = Vec::new();
        entries.retain(|weak| {
            if let Some(strong) = weak.upgrade() {
                collected.push(strong);
                true
            } else {
                false
            }
        });
        if entries.is_empty() {
            map.remove(&namespace);
        }
        collected
    };
    for listener in live {
        listener.apply_remote_bump(&key, &token);
    }
    true
}

/// `CACHE_GENERATIONS_SHARED_READ_TTL_MS`: a whole number of milliseconds of
/// at least 100, else [`DEFAULT_SHARED_READ_TTL`]; a value that is no such
/// number is a warning.
pub fn shared_read_ttl_from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Duration {
    let default = duration_ms(DEFAULT_SHARED_READ_TTL);
    let ms = env.parse_int(
        "CACHE_GENERATIONS_SHARED_READ_TTL_MS",
        i64::try_from(default).unwrap_or(i64::MAX),
        Some(i64::try_from(duration_ms(MIN_SHARED_READ_TTL)).unwrap_or(i64::MAX)),
        None,
        warnings,
    );
    Duration::from_millis(u64::try_from(ms).unwrap_or(default))
}

/// `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS`: how long a process keeps a shared
/// generation while subscribed to [`CACHE_GENERATIONS_CHANNEL`] (default 30 s, >= 100 ms).
pub fn pubsub_shared_read_ttl_from_env(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> Duration {
    let default = duration_ms(DEFAULT_PUBSUB_SHARED_READ_TTL);
    let ms = env.parse_int(
        "CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS",
        i64::try_from(default).unwrap_or(i64::MAX),
        Some(i64::try_from(duration_ms(MIN_SHARED_READ_TTL)).unwrap_or(i64::MAX)),
        None,
        warnings,
    );
    Duration::from_millis(u64::try_from(ms).unwrap_or(default))
}

/// `CACHE_GENERATIONS_PUBSUB_ENABLED`: whether cache-generation bumps are published and
/// subscribed to over Pub/Sub (default `true`).
pub fn pubsub_enabled_from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> bool {
    env.parse_switch("CACHE_GENERATIONS_PUBSUB_ENABLED", true, false, warnings)
}

/// Applies all cache-generation settings from `env` once at process start:
/// - `CACHE_GENERATIONS_SHARED_READ_TTL_MS` (explicit override when non-empty & valid)
/// - `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS` (30 s default when subscribed)
/// - `CACHE_GENERATIONS_PUBSUB_ENABLED` (`true` default)
pub fn apply_env_settings(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) {
    if env
        .get_non_empty("CACHE_GENERATIONS_SHARED_READ_TTL_MS")
        .is_some()
    {
        let before = warnings.len();
        let ttl = shared_read_ttl_from_env(env, warnings);
        if warnings.len() == before {
            set_shared_read_ttl(ttl);
        } else {
            clear_explicit_shared_read_ttl();
        }
    } else {
        clear_explicit_shared_read_ttl();
    }

    let pubsub_ttl = pubsub_shared_read_ttl_from_env(env, warnings);
    set_pubsub_shared_read_ttl(pubsub_ttl);
    let enabled = pubsub_enabled_from_env(env, warnings);
    set_pubsub_enabled(enabled);
}

/// Has every reader of generations in this process go by `ttl` explicitly (mirroring
/// `CACHE_GENERATIONS_SHARED_READ_TTL_MS`), overriding both the 1 s polling TTL and the
/// 30 s Pub/Sub TTL.
pub fn set_shared_read_ttl(ttl: Duration) {
    let ms = duration_ms(ttl.max(MIN_SHARED_READ_TTL));
    EXPLICIT_SHARED_READ_TTL_MS.store(ms, Ordering::Relaxed);
}

/// Clears any explicit `CACHE_GENERATIONS_SHARED_READ_TTL_MS` override so readers follow
/// Pub/Sub subscription state (30 s when subscribed, 1 s otherwise).
pub fn clear_explicit_shared_read_ttl() {
    EXPLICIT_SHARED_READ_TTL_MS.store(0, Ordering::Relaxed);
}

/// Sets the TTL used while subscribed to [`CACHE_GENERATIONS_CHANNEL`] (`>= 100 ms`).
pub fn set_pubsub_shared_read_ttl(ttl: Duration) {
    let ms = duration_ms(ttl.max(MIN_SHARED_READ_TTL));
    PUBSUB_SHARED_READ_TTL_MS.store(ms, Ordering::Relaxed);
}

/// Returns the configured Pub/Sub shared-read TTL (default 30 s).
pub fn pubsub_shared_read_ttl() -> Duration {
    match PUBSUB_SHARED_READ_TTL_MS.load(Ordering::Relaxed) {
        0 => DEFAULT_PUBSUB_SHARED_READ_TTL,
        ms => Duration::from_millis(ms),
    }
}

/// Sets whether Pub/Sub push invalidation is enabled.
pub fn set_pubsub_enabled(enabled: bool) {
    PUBSUB_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Whether Pub/Sub push invalidation is enabled (`CACHE_GENERATIONS_PUBSUB_ENABLED`).
pub fn pubsub_enabled() -> bool {
    PUBSUB_ENABLED.load(Ordering::Relaxed)
}

/// Whether the process-wide subscriber is currently listening on [`CACHE_GENERATIONS_CHANNEL`].
pub fn is_pubsub_subscribed() -> bool {
    PUBSUB_SUBSCRIBED.load(Ordering::Acquire)
}

/// Marks the process-wide subscription state directly (used by [`connect_pubsub_subscriber`]
/// and tests). When transitioning to subscribed or unsubscribed, clears shared caches on all
/// registered listeners (matching Node's `heardAgain` / `onDown`).
#[cfg(test)]
pub fn set_pubsub_subscribed(subscribed: bool) {
    let previous = PUBSUB_SUBSCRIBED.swap(subscribed, Ordering::AcqRel);
    if previous != subscribed {
        clear_shared_on_all_listeners();
    }
}

/// Effective TTL for a remembered shared generation, matching Node's
/// `CacheGenerations.getSharedReadTtlMs`:
/// 1. Explicit `CACHE_GENERATIONS_SHARED_READ_TTL_MS` override, if set.
/// 2. `CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS` (default 30 s) when `subscribed` is true.
/// 3. [`DEFAULT_SHARED_READ_TTL`] (1 s) otherwise.
pub fn effective_shared_read_ttl(subscribed: bool) -> Duration {
    match EXPLICIT_SHARED_READ_TTL_MS.load(Ordering::Relaxed) {
        ms if ms > 0 => Duration::from_millis(ms),
        _ if subscribed => pubsub_shared_read_ttl(),
        _ => DEFAULT_SHARED_READ_TTL,
    }
}

/// How long a shared generation read from Valkey is gone by now, consulting the
/// process-wide subscription state.
pub fn shared_read_ttl() -> Duration {
    effective_shared_read_ttl(is_pubsub_subscribed())
}

/// Connects the process-wide cache-generation Pub/Sub subscriber on `pubsub` when
/// `CACHE_GENERATIONS_PUBSUB_ENABLED` is `true`. Subscribes before returning so callers see
/// [`is_pubsub_subscribed`] immediately; if the subscription drops, falls back to 1 s polling
/// (clearing shared caches) and retries every [`PUBSUB_SUBSCRIBE_RETRY_DELAY`] (30 s).
pub async fn connect_pubsub_subscriber(
    pubsub: Arc<dyn PubSubBackend>,
) -> Result<Option<JoinHandle<()>>, CacheError> {
    connect_pubsub_subscriber_with_retry(pubsub, PUBSUB_SUBSCRIBE_RETRY_DELAY).await
}

/// Same as [`connect_pubsub_subscriber`] with a configurable reconnect retry delay (for tests).
pub async fn connect_pubsub_subscriber_with_retry(
    pubsub: Arc<dyn PubSubBackend>,
    retry_delay: Duration,
) -> Result<Option<JoinHandle<()>>, CacheError> {
    if !pubsub_enabled() {
        return Ok(None);
    }
    let rx = pubsub.subscribe_events(CACHE_GENERATIONS_CHANNEL).await?;
    // Node's `heardAgain()`: forget anything read before subscription so it is never kept 30 s.
    clear_shared_on_all_listeners();
    PUBSUB_SUBSCRIBED.store(true, Ordering::Release);

    let handle = tokio::spawn(async move {
        let mut current = Some(rx);
        loop {
            if let Some(mut rx) = current.take() {
                while let Some(event) = rx.recv().await {
                    match event {
                        PubSubEvent::Message(payload) => {
                            let _ = caught(async { dispatch_bump_message(&payload) }).await;
                        }
                        PubSubEvent::ResyncRequired => {
                            // Bumps may have been missed during a reconnect or burst lag:
                            // clear all shared in-process caches immediately.
                            clear_shared_on_all_listeners();
                        }
                    }
                }
                // Channel closed: bumps may be missed, drop back to 1 s polling immediately.
                PUBSUB_SUBSCRIBED.store(false, Ordering::Release);
                clear_shared_on_all_listeners();
            }

            tokio::time::sleep(retry_delay).await;
            if !pubsub_enabled() {
                continue;
            }
            match pubsub.subscribe_events(CACHE_GENERATIONS_CHANNEL).await {
                Ok(rx) => {
                    clear_shared_on_all_listeners();
                    PUBSUB_SUBSCRIBED.store(true, Ordering::Release);
                    current = Some(rx);
                }
                Err(error) => {
                    tracing::debug!(
                        %error,
                        "CacheGenerations: Pub/Sub resubscribe failed, staying on 1 s polling"
                    );
                }
            }
        }
    });

    Ok(Some(handle))
}

/// Parses Node's `[namespace, key, token]` JSON 3-string array without adding a `serde_json`
/// dependency to `ou-cache`.
pub fn parse_bump_message(payload: &str) -> Option<(String, String, String)> {
    let mut cursor = JsonCursor::new(payload);
    cursor.skip_ws();
    cursor.expect_byte(b'[')?;
    let mut items = Vec::with_capacity(3);
    for idx in 0..3 {
        if idx > 0 {
            cursor.skip_ws();
            cursor.expect_byte(b',')?;
        }
        cursor.skip_ws();
        items.push(cursor.parse_string()?);
    }
    cursor.skip_ws();
    cursor.expect_byte(b']')?;
    cursor.skip_ws();
    if !cursor.is_eof() {
        return None;
    }
    let mut iter = items.into_iter();
    Some((iter.next()?, iter.next()?, iter.next()?))
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Option<()> {
        if self.bytes.get(self.pos).copied() == Some(expected) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self.bytes.get(self.pos..self.pos + 4)?;
                            let hex_str = std::str::from_utf8(hex).ok()?;
                            let code = u16::from_str_radix(hex_str, 16).ok()?;
                            self.pos += 4;
                            let ch = char::from_u32(u32::from(code))?;
                            out.push(ch);
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                _ => {
                    // Preserve UTF-8 multi-byte sequences cleanly.
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..]).ok()?;
                    let ch = rest.chars().next()?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        None
    }
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalCacheBackend;

    fn read(value: Option<&str>) -> (Duration, usize) {
        let env = EnvSource::from_pairs(
            value.map(|value| ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", value)),
        );
        let mut warnings = Vec::new();
        let ttl = shared_read_ttl_from_env(&env, &mut warnings);
        (ttl, warnings.len())
    }

    #[test]
    fn the_setting_is_read_from_100_milliseconds() {
        assert_eq!(read(None), (Duration::from_secs(1), 0));
        assert_eq!(read(Some("")), (Duration::from_secs(1), 0));
        assert_eq!(read(Some("250")), (Duration::from_millis(250), 0));
        assert_eq!(read(Some("100")), (Duration::from_millis(100), 0));
        assert_eq!(read(Some("30000")), (Duration::from_secs(30), 0));
        // Below 100 ms, or not a whole number: a warning, and a second.
        assert_eq!(read(Some("99")), (Duration::from_secs(1), 1));
        assert_eq!(read(Some("1.5s")), (Duration::from_secs(1), 1));
    }

    static PROCESS_SETTINGS_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    fn reset_process_settings() {
        set_pubsub_subscribed(false);
        let mut warnings = Vec::new();
        apply_env_settings(&EnvSource::new(), &mut warnings);
    }

    #[test]
    fn what_the_server_sets_is_what_every_reader_goes_by() {
        let _guard = PROCESS_SETTINGS_LOCK.blocking_lock();
        reset_process_settings();
        assert_eq!(shared_read_ttl(), DEFAULT_SHARED_READ_TTL);
        set_shared_read_ttl(Duration::from_millis(250));
        assert_eq!(shared_read_ttl(), Duration::from_millis(250));
        set_shared_read_ttl(Duration::from_millis(5));
        assert_eq!(shared_read_ttl(), MIN_SHARED_READ_TTL);
        reset_process_settings();
    }

    #[test]
    fn pubsub_ttl_precedence_matches_node() {
        let _guard = PROCESS_SETTINGS_LOCK.blocking_lock();
        reset_process_settings();
        // Unset explicit override: 1 s when unsubscribed, 30 s when subscribed.
        let mut warnings = Vec::new();
        apply_env_settings(&EnvSource::new(), &mut warnings);
        assert!(warnings.is_empty());
        assert_eq!(effective_shared_read_ttl(false), Duration::from_secs(1));
        assert_eq!(effective_shared_read_ttl(true), Duration::from_secs(30));

        // Custom CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS applies only while subscribed.
        let env = EnvSource::from_pairs([("CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS", "45000")]);
        apply_env_settings(&env, &mut warnings);
        assert!(warnings.is_empty());
        assert_eq!(effective_shared_read_ttl(false), Duration::from_secs(1));
        assert_eq!(effective_shared_read_ttl(true), Duration::from_secs(45));

        // Explicit CACHE_GENERATIONS_SHARED_READ_TTL_MS overrides both subscribed and unsubscribed.
        let env = EnvSource::from_pairs([
            ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", "2500"),
            ("CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS", "45000"),
        ]);
        apply_env_settings(&env, &mut warnings);
        assert!(warnings.is_empty());
        assert_eq!(
            effective_shared_read_ttl(false),
            Duration::from_millis(2500)
        );
        assert_eq!(effective_shared_read_ttl(true), Duration::from_millis(2500));

        // Invalid values warn and fall back to defaults.
        let bad = EnvSource::from_pairs([
            ("CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS", "50"),
            ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", "99"),
        ]);
        apply_env_settings(&bad, &mut warnings);
        assert_eq!(warnings.len(), 2);
        assert_eq!(effective_shared_read_ttl(false), Duration::from_secs(1));
        assert_eq!(effective_shared_read_ttl(true), Duration::from_secs(30));
        reset_process_settings();
    }

    #[test]
    fn parses_node_bump_messages_and_rejects_malformed() {
        assert_eq!(
            parse_bump_message(r#"["api-key-permissions","proj-1","abc-123"]"#),
            Some((
                "api-key-permissions".to_string(),
                "proj-1".to_string(),
                "abc-123".to_string()
            ))
        );
        assert_eq!(
            parse_bump_message(r#" [ "ns\"x" , "k\\y" , "t\u0031" ] "#),
            Some(("ns\"x".to_string(), "k\\y".to_string(), "t1".to_string()))
        );
        assert_eq!(parse_bump_message(r#"["only","two"]"#), None);
        assert_eq!(parse_bump_message(r#"["a","b","c","d"]"#), None);
        assert_eq!(parse_bump_message(r#"["a",123,"c"]"#), None);
        assert_eq!(parse_bump_message(r#"{"ns":"a"}"#), None);
        assert_eq!(parse_bump_message(r#"not json"#), None);
    }

    struct RecordingListener {
        ns: String,
        bumps: Mutex<Vec<(String, String)>>,
        clears: AtomicU64,
    }

    impl GenerationBumpListener for RecordingListener {
        fn namespace(&self) -> &str {
            &self.ns
        }

        fn apply_remote_bump(&self, key: &str, token: &str) {
            self.bumps.lock().push((key.to_string(), token.to_string()));
        }

        fn clear_shared(&self) {
            self.clears.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn pubsub_subscriber_stretches_ttl_and_dispatches_bumps() -> Result<(), CacheError> {
        let _guard = PROCESS_SETTINGS_LOCK.lock().await;
        reset_process_settings();
        let local = Arc::new(LocalCacheBackend::new(64));
        let listener = Arc::new(RecordingListener {
            ns: "test-ns".to_string(),
            bumps: Mutex::new(Vec::new()),
            clears: AtomicU64::new(0),
        });
        register_listener(Arc::downgrade(&listener) as Weak<dyn GenerationBumpListener>);

        assert!(!is_pubsub_subscribed());
        assert_eq!(shared_read_ttl(), Duration::from_secs(1));

        let handle = connect_pubsub_subscriber(Arc::clone(&local) as Arc<dyn PubSubBackend>)
            .await?
            .ok_or_else(|| CacheError::Backend("subscriber disabled".to_string()))?;
        assert!(is_pubsub_subscribed());
        assert_eq!(shared_read_ttl(), Duration::from_secs(30));
        assert_eq!(listener.clears.load(Ordering::SeqCst), 1);

        local
            .publish(
                CACHE_GENERATIONS_CHANNEL,
                r#"["test-ns","proj-1","tok-9"]"#.to_string(),
            )
            .await?;
        for _ in 0..50 {
            if !listener.bumps.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            listener.bumps.lock().clone(),
            vec![("proj-1".to_string(), "tok-9".to_string())]
        );

        handle.abort();
        set_pubsub_subscribed(false);
        assert_eq!(shared_read_ttl(), Duration::from_secs(1));
        Ok(())
    }

    struct ResyncInjectingPubSub {
        tx: Mutex<Option<tokio::sync::mpsc::Sender<PubSubEvent>>>,
    }

    #[async_trait::async_trait]
    impl PubSubBackend for ResyncInjectingPubSub {
        async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
            Ok(())
        }

        async fn subscribe(
            &self,
            _channel: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(rx)
        }

        async fn subscribe_events(
            &self,
            _channel: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<PubSubEvent>, CacheError> {
            let (tx, rx) = tokio::sync::mpsc::channel(16);
            *self.tx.lock() = Some(tx);
            Ok(rx)
        }
    }

    #[tokio::test]
    async fn pubsub_subscriber_clears_shared_caches_on_resync_required_event(
    ) -> Result<(), CacheError> {
        let _guard = PROCESS_SETTINGS_LOCK.lock().await;
        reset_process_settings();
        let pubsub = Arc::new(ResyncInjectingPubSub {
            tx: Mutex::new(None),
        });
        let listener = Arc::new(RecordingListener {
            ns: "resync-ns".to_string(),
            bumps: Mutex::new(Vec::new()),
            clears: AtomicU64::new(0),
        });
        register_listener(Arc::downgrade(&listener) as Weak<dyn GenerationBumpListener>);

        let handle = connect_pubsub_subscriber(Arc::clone(&pubsub) as Arc<dyn PubSubBackend>)
            .await?
            .ok_or_else(|| CacheError::Backend("subscriber disabled".to_string()))?;
        assert!(is_pubsub_subscribed());
        assert_eq!(listener.clears.load(Ordering::SeqCst), 1);

        let sender = pubsub
            .tx
            .lock()
            .clone()
            .ok_or_else(|| CacheError::Backend("missing sender".to_string()))?;
        let _ = sender.send(PubSubEvent::ResyncRequired).await;
        for _ in 0..50 {
            if listener.clears.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(listener.clears.load(Ordering::SeqCst), 2);
        assert!(is_pubsub_subscribed());

        let _ = sender
            .send(PubSubEvent::Message(
                r#"["resync-ns","k1","t2"]"#.to_string(),
            ))
            .await;
        for _ in 0..50 {
            if !listener.bumps.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            listener.bumps.lock().clone(),
            vec![("k1".to_string(), "t2".to_string())]
        );

        handle.abort();
        set_pubsub_subscribed(false);
        Ok(())
    }

    struct ReconnectingPubSub {
        attempt: AtomicU64,
        tx: Mutex<Option<tokio::sync::mpsc::Sender<PubSubEvent>>>,
    }

    #[async_trait::async_trait]
    impl PubSubBackend for ReconnectingPubSub {
        async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
            Ok(())
        }
        async fn subscribe(
            &self,
            _channel: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(rx)
        }
        async fn subscribe_events(
            &self,
            _channel: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<PubSubEvent>, CacheError> {
            match self.attempt.fetch_add(1, Ordering::SeqCst) {
                0 | 2 => {
                    let (tx, rx) = tokio::sync::mpsc::channel(8);
                    *self.tx.lock() = Some(tx);
                    Ok(rx)
                }
                _ => Err(CacheError::Backend("transient resubscribe err".to_string())),
            }
        }
    }

    #[tokio::test]
    async fn parse_bump_message_escapes_and_pubsub_resubscribe_recovery() -> Result<(), CacheError>
    {
        let parsed = parse_bump_message(r#"["a\/b\b\f\n\r\t","k\"\\","t\u0041"]"#)
            .ok_or_else(|| CacheError::Backend("expected valid escapes".to_string()))?;
        assert_eq!(
            parsed,
            (
                "a/b\u{0008}\u{000C}\n\r\t".to_string(),
                "k\"\\".to_string(),
                "tA".to_string()
            )
        );
        assert!(parse_bump_message(r#"["a","b","c"] trailing"#).is_none());
        assert!(parse_bump_message(r#"["\x","b","c"]"#).is_none());
        assert!(parse_bump_message("[\"\x01\",\"b\",\"c\"]").is_none());
        assert!(parse_bump_message(r#"["unterminated"#).is_none());

        // Dead Weak registration, unknown namespace dispatch, dead listener pruning, and default pubsub TTL.
        let dead_weak: Weak<dyn GenerationBumpListener> = Weak::<RecordingListener>::new();
        register_listener(dead_weak);
        assert!(!dispatch_bump_message("not-json"));
        assert!(dispatch_bump_message(r#"["never-registered-ns","k","t"]"#));
        {
            let temp = Arc::new(RecordingListener {
                ns: "ephemeral-ns".to_string(),
                bumps: Mutex::new(Vec::new()),
                clears: AtomicU64::new(0),
            });
            register_listener(Arc::downgrade(&temp) as Weak<dyn GenerationBumpListener>);
        }
        assert!(dispatch_bump_message(r#"["ephemeral-ns","k","t"]"#));
        {
            let temp2 = Arc::new(RecordingListener {
                ns: "ephemeral-ns-2".to_string(),
                bumps: Mutex::new(Vec::new()),
                clears: AtomicU64::new(0),
            });
            register_listener(Arc::downgrade(&temp2) as Weak<dyn GenerationBumpListener>);
        }
        clear_shared_on_all_listeners();
        PUBSUB_SHARED_READ_TTL_MS.store(0, Ordering::Relaxed);
        assert_eq!(pubsub_shared_read_ttl(), DEFAULT_PUBSUB_SHARED_READ_TTL);

        let _guard = PROCESS_SETTINGS_LOCK.lock().await;
        reset_process_settings();
        let pubsub = Arc::new(ReconnectingPubSub {
            attempt: AtomicU64::new(0),
            tx: Mutex::new(None),
        });
        let listener = Arc::new(RecordingListener {
            ns: "reconn-ns".to_string(),
            bumps: Mutex::new(Vec::new()),
            clears: AtomicU64::new(0),
        });
        register_listener(Arc::downgrade(&listener) as Weak<dyn GenerationBumpListener>);

        // Disabled pubsub returns Ok(None).
        set_pubsub_enabled(false);
        assert!(connect_pubsub_subscriber_with_retry(
            Arc::clone(&pubsub) as Arc<dyn PubSubBackend>,
            Duration::from_millis(10),
        )
        .await?
        .is_none());
        set_pubsub_enabled(true);

        let handle = connect_pubsub_subscriber_with_retry(
            Arc::clone(&pubsub) as Arc<dyn PubSubBackend>,
            Duration::from_millis(15),
        )
        .await?
        .ok_or_else(|| CacheError::Backend("expected handle".to_string()))?;
        assert!(is_pubsub_subscribed());
        assert_eq!(listener.clears.load(Ordering::SeqCst), 1);

        // Drop sender -> triggers disconnect clear, failed retry (attempt 1), then success (attempt 2).
        drop(pubsub.tx.lock().take());
        for _ in 0..80 {
            if pubsub.attempt.load(Ordering::SeqCst) >= 3 && is_pubsub_subscribed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(pubsub.attempt.load(Ordering::SeqCst) >= 3);
        assert!(is_pubsub_subscribed());
        assert!(listener.clears.load(Ordering::SeqCst) >= 3);

        handle.abort();
        set_pubsub_subscribed(false);
        Ok(())
    }
}
