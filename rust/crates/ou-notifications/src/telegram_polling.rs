//! Fetches the messages people send the OneUptime Telegram bot, for a server
//! Telegram cannot reach - one behind a VPN, or a firewall that lets nothing
//! in (`GlobalConfig.telegramPollForUpdates`: "Poll Telegram for Messages" in
//! the Admin Dashboard). Node's `TelegramUpdatePolling`.
//!
//! The worker job `Telegram:PollUpdates` runs it every ten seconds. A run asks
//! Telegram for new messages with one long-poll `getUpdates` request, over
//! outbound HTTPS only, and hands each message to
//! [`crate::telegram_updates::handle_telegram_update`], as the webhook does.
//! Telegram keeps a message until a `getUpdates` request asks only for the
//! ones after it (its offset), so nothing is stored here: a run confirms the
//! messages it handled before it ends, and a message it could not handle is
//! fetched again by the next run.

use chrono::{DateTime, Utc};
use http::StatusCode;
use ou_cache::generations::{
    changes_here, register_listener, shared_read_ttl, GenerationBumpListener,
    DEFAULT_SHARED_READ_TTL,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_db_pg::DbError;
use ou_model_hooks::cache_generations::format_cache_key;
use ou_model_hooks::global_config::{
    NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY, NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
};
use ou_security::VerificationCodeRateLimit;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::time::Instant as TokioInstant;

use crate::messaging_push::TelegramClient;
use crate::router::stores::{GlobalTelegramConfig, NotificationDataStore};
use crate::telegram_updates::{handle_telegram_update, TelegramUpdateContext};

/// The job's name (`TELEGRAM_POLL_JOB_NAME`).
pub const TELEGRAM_POLL_JOB_NAME: &str = "Telegram:PollUpdates";

/// How long one `getUpdates` request waits for a message before answering
/// with none (`TELEGRAM_LONG_POLL_SECONDS`).
pub const TELEGRAM_LONG_POLL_SECONDS: u64 = 20;

/// The request itself waits that long, so it is given longer than that.
const GET_UPDATES_REQUEST_TIMEOUT: Duration = Duration::from_secs(TELEGRAM_LONG_POLL_SECONDS + 10);

/// How long a confirmation or a webhook removal may take.
const CONFIRM_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Messages one run takes from Telegram, at most (`TELEGRAM_UPDATES_PER_RUN`).
pub const TELEGRAM_UPDATES_PER_RUN: u64 = 20;

/// A message whose handling failed is fetched again by the next run while it
/// is this young; an older one is dropped, with an error in the log
/// (`TELEGRAM_UPDATE_RETRY_WINDOW_SECONDS`): a message that always fails
/// would otherwise hold back every message after it.
pub const TELEGRAM_UPDATE_RETRY_WINDOW_SECONDS: i64 = 5 * 60;

/// The polling lock's namespace and key: one run at a time, on every server.
pub const POLL_LOCK_NAMESPACE: &str = "Workers.Cron";

/// The lock outlasts the longest run, so a run that dies holding it frees it.
pub const POLL_LOCK_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// How long a server goes by the Telegram polling settings it read
/// (`GlobalConfig.telegramPollForUpdates` and `telegramBotToken`) before
/// reading them again (Node's `TELEGRAM_POLLING_SETTINGS_TTL_MS`).
///
/// `Telegram:PollUpdates` runs every ten seconds on every install, and most
/// never turn polling on. A save in the Admin Dashboard is seen sooner:
/// `GlobalConfigHooks` bumps `notification-global-config-generation`, which
/// this server sees immediately (locally or via Pub/Sub) and every other
/// server sees within the shared generation read TTL.
pub const TELEGRAM_POLLING_SETTINGS_TTL: Duration = Duration::from_secs(60);

/// What the shared generation reads as before any change has bumped it.
const DEFAULT_SHARED_GENERATION: &str = "0";

/// Prefix used when the shared cache cannot be read so a Valkey outage never
/// keeps an unverified shared generation longer than [`DEFAULT_SHARED_READ_TTL`].
const UNREACHABLE_GENERATION_PREFIX: &str = "unreachable";

/// A failure that repeats every run is logged once in this long.
const REPEATED_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
struct PollingGeneration {
    shared: String,
    own: u64,
}

#[derive(Clone)]
struct CachedPollingSettings {
    bot_token: Option<String>,
    generation: PollingGeneration,
    expires_at: TokioInstant,
}

#[derive(Clone)]
struct RememberedShared {
    token: String,
    expires_at: TokioInstant,
}

#[derive(Default)]
struct PollingSettingsState {
    entry: Option<CachedPollingSettings>,
    remembered_shared: Option<RememberedShared>,
    last_seen_shared: Option<String>,
}

struct TelegramPollingSettingsInner {
    state: Mutex<PollingSettingsState>,
    remote_changes: AtomicU64,
}

impl GenerationBumpListener for TelegramPollingSettingsInner {
    fn namespace(&self) -> &str {
        NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE
    }

    fn apply_remote_bump(&self, key: &str, token: &str) {
        if key != NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY {
            return;
        }
        self.remote_changes.fetch_add(1, Ordering::SeqCst);
        let mut state = self.state.lock();
        state.remembered_shared = Some(RememberedShared {
            token: token.to_owned(),
            expires_at: TokioInstant::now() + shared_read_ttl(),
        });
        state.last_seen_shared = Some(token.to_owned());
    }

    fn clear_shared(&self) {
        self.remote_changes.fetch_add(1, Ordering::SeqCst);
        self.state.lock().remembered_shared = None;
    }
}

/// Per-server in-process cache of `GlobalConfig` Telegram polling settings
/// (`telegramPollForUpdates` and trimmed `telegramBotToken`), keyed on
/// `notification-global-config-generation` with a [`TELEGRAM_POLLING_SETTINGS_TTL`]
/// (60-second) TTL so `Telegram:PollUpdates` does not query PostgreSQL on
/// every 10-second tick while Admin Dashboard saves take effect immediately.
#[derive(Clone)]
pub struct TelegramPollingSettingsCache {
    inner: Arc<TelegramPollingSettingsInner>,
}

impl fmt::Debug for TelegramPollingSettingsCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.inner.state.lock();
        f.debug_struct("TelegramPollingSettingsCache")
            .field("has_cached_entry", &state.entry.is_some())
            .field(
                "has_polling_bot_token",
                &state
                    .entry
                    .as_ref()
                    .is_some_and(|entry| entry.bot_token.is_some()),
            )
            .finish_non_exhaustive()
    }
}

impl Default for TelegramPollingSettingsCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TelegramPollingSettingsCache {
    /// Creates an empty cache and registers it as a weak
    /// [`GenerationBumpListener`] for
    /// [`NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE`].
    pub fn new() -> Self {
        let inner = Arc::new(TelegramPollingSettingsInner {
            state: Mutex::new(PollingSettingsState::default()),
            remote_changes: AtomicU64::new(0),
        });
        register_listener(Arc::downgrade(&inner) as Weak<dyn GenerationBumpListener>);
        Self { inner }
    }

    /// Drops this server's cached copy so the next run reads from the store
    /// (Node's `TelegramUpdatePolling.forgetPollingSettings`).
    #[cfg(test)]
    pub fn forget(&self) {
        let mut state = self.inner.state.lock();
        state.entry = None;
        state.remembered_shared = None;
    }

    /// Returns the trimmed bot token when Telegram polling is enabled and a
    /// non-empty token is configured, reusing this server's cached copy while
    /// it is younger than [`TELEGRAM_POLLING_SETTINGS_TTL`] and belongs to the
    /// current notification global-config generation.
    pub async fn get_polling_bot_token(
        &self,
        store: &dyn NotificationDataStore,
        shared_cache: Option<&dyn CacheBackend>,
    ) -> Result<Option<String>, DbError> {
        let generation = self.current_generation(shared_cache).await;
        let now = TokioInstant::now();
        if let Some(cached) = self.inner.state.lock().entry.as_ref() {
            if cached.generation == generation && now < cached.expires_at {
                return Ok(cached.bot_token.clone());
            }
        }

        let settings = store.load_global_telegram_config().await?;
        let bot_token = extract_polling_bot_token(&settings);

        // Kept under the generation read before the row: a save that lands
        // while the row is read starts a newer generation, so what was read is
        // not reused by the next run.
        self.inner.state.lock().entry = Some(CachedPollingSettings {
            bot_token: bot_token.clone(),
            generation,
            expires_at: TokioInstant::now() + TELEGRAM_POLLING_SETTINGS_TTL,
        });
        Ok(bot_token)
    }

    async fn current_generation(
        &self,
        shared_cache: Option<&dyn CacheBackend>,
    ) -> PollingGeneration {
        let shared = self.current_shared_generation(shared_cache).await;
        let own = changes_here(NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE);
        PollingGeneration { shared, own }
    }

    async fn current_shared_generation(&self, shared_cache: Option<&dyn CacheBackend>) -> String {
        let now = TokioInstant::now();
        if let Some(remembered) = self
            .inner
            .state
            .lock()
            .remembered_shared
            .as_ref()
            .filter(|remembered| now < remembered.expires_at)
        {
            return remembered.token.clone();
        }

        let Some(cache) = shared_cache else {
            return self
                .inner
                .state
                .lock()
                .last_seen_shared
                .clone()
                .unwrap_or_else(|| DEFAULT_SHARED_GENERATION.to_owned());
        };

        let before = self.inner.remote_changes.load(Ordering::SeqCst);
        let full_key = format_cache_key(
            NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
            NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY,
        );
        match cache.get(&full_key).await {
            Ok(found) => {
                let token = found.unwrap_or_else(|| DEFAULT_SHARED_GENERATION.to_owned());
                let fetched_at = TokioInstant::now();
                let mut state = self.inner.state.lock();
                if self.inner.remote_changes.load(Ordering::SeqCst) == before {
                    state.remembered_shared = Some(RememberedShared {
                        token: token.clone(),
                        expires_at: fetched_at + shared_read_ttl(),
                    });
                    state.last_seen_shared = Some(token.clone());
                    token
                } else if let Some(remembered) = state
                    .remembered_shared
                    .as_ref()
                    .filter(|remembered| fetched_at < remembered.expires_at)
                {
                    remembered.token.clone()
                } else {
                    token
                }
            }
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "Failed to read notification global config generation from shared cache"
                );
                let failed_at = TokioInstant::now();
                let mut state = self.inner.state.lock();
                let marker = match state.last_seen_shared.as_deref() {
                    Some(last) => format!("{UNREACHABLE_GENERATION_PREFIX}:{last}"),
                    None => UNREACHABLE_GENERATION_PREFIX.to_owned(),
                };
                if self.inner.remote_changes.load(Ordering::SeqCst) == before {
                    state.remembered_shared = Some(RememberedShared {
                        token: marker.clone(),
                        expires_at: failed_at + DEFAULT_SHARED_READ_TTL,
                    });
                }
                marker
            }
        }
    }
}

fn extract_polling_bot_token(settings: &GlobalTelegramConfig) -> Option<String> {
    if !settings.poll_for_updates {
        return None;
    }
    settings
        .bot_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
}

/// How a run went (`TelegramPollOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelegramPollOutcome {
    /// Polling is off, or no bot is configured.
    Off,
    /// Another run is fetching messages.
    Busy,
    /// Messages were fetched (maybe none).
    Polled,
    /// Telegram had a webhook set, which stops `getUpdates`; it was removed.
    WebhookRemoved,
    /// Telegram could not be reached or refused.
    Failed,
}

/// A run's outcome and the messages it handled and confirmed (`TelegramPollResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelegramPollResult {
    pub outcome: TelegramPollOutcome,
    pub handled_updates: u64,
}

impl TelegramPollResult {
    const fn of(outcome: TelegramPollOutcome) -> Self {
        Self {
            outcome,
            handled_updates: 0,
        }
    }
}

/// Logs `message` unless a failure of the same kind was logged lately
/// (`logRepeatedFailure`): an unreachable Telegram or a revoked token comes
/// back every run.
fn log_repeated_failure(kind: &'static str, message: &str) {
    static LOGGED: OnceLock<Mutex<HashMap<&'static str, Instant>>> = OnceLock::new();
    let now = Instant::now();
    let mut logged = LOGGED.get_or_init(Mutex::default).lock();
    if logged
        .get(kind)
        .is_some_and(|at| now.duration_since(*at) < REPEATED_FAILURE_LOG_INTERVAL)
    {
        return;
    }
    logged.insert(kind, now);
    tracing::error!("{message}");
}

/// The updates of a `getUpdates` answer, oldest first (`readUpdates`). One
/// without a numeric id cannot be confirmed on its own, and is never handled.
pub fn read_updates(answer: &Value) -> Vec<Value> {
    let Some(result) = answer.get("result").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut updates: Vec<Value> = result
        .iter()
        .filter(|update| {
            update.is_object() && update.get("update_id").and_then(Value::as_i64).is_some()
        })
        .cloned()
        .collect();
    updates.sort_by_key(|update| update.get("update_id").and_then(Value::as_i64).unwrap_or(0));
    updates
}

/// Whether a message that could not be handled is young enough to try
/// again (`isWorthFetchingAgain`).
pub fn is_worth_fetching_again(update: &Value, now: DateTime<Utc>) -> bool {
    let Some(sent_at) = update
        .get("message")
        .and_then(|m| m.get("date"))
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite())
    else {
        return false;
    };
    let age_seconds = now.timestamp_millis() as f64 / 1000.0 - sent_at;
    age_seconds < TELEGRAM_UPDATE_RETRY_WINDOW_SECONDS as f64
}

/// Telegram's own reason for a refusal, never the request's address: it
/// holds the token.
fn describe_refusal(answer: &Value) -> String {
    answer
        .get("description")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())
        .unwrap_or("no reason given")
        .to_string()
}

/// One run of the job (`TelegramUpdatePolling.run`): when polling is on and a
/// bot is configured, takes the polling lock - Telegram answers a second
/// `getUpdates` for the same bot with a conflict, and two runs could handle
/// one message twice - then fetches and handles new messages. When
/// `settings_cache` is provided, reuses the cached polling settings for up to
/// [`TELEGRAM_POLLING_SETTINGS_TTL`] while the notification global-config
/// generation (tracked locally and via `shared_cache` / Pub/Sub) is unchanged.
pub async fn run_telegram_polling(
    semaphore: &Semaphore,
    client: &TelegramClient,
    store: &dyn NotificationDataStore,
    rate_limit: Option<&VerificationCodeRateLimit>,
    code_expiry_minutes: i64,
    settings_cache: Option<&TelegramPollingSettingsCache>,
    shared_cache: Option<&dyn CacheBackend>,
) -> Result<TelegramPollResult, DbError> {
    let bot_token = match settings_cache {
        Some(cache) => cache.get_polling_bot_token(store, shared_cache).await?,
        None => extract_polling_bot_token(&store.load_global_telegram_config().await?),
    };
    let Some(bot_token) = bot_token else {
        return Ok(TelegramPollResult::of(TelegramPollOutcome::Off));
    };

    let lock = match semaphore
        .lock(LockRequest {
            lock_timeout: Some(POLL_LOCK_TIMEOUT),
            acquire_attempts_limit: Some(1),
            ..LockRequest::new(POLL_LOCK_NAMESPACE, TELEGRAM_POLL_JOB_NAME)
        })
        .await
    {
        Ok(lock) => lock,
        Err(err) => {
            tracing::debug!(
                "{TELEGRAM_POLL_JOB_NAME} - Could not take the polling lock; another run is fetching messages (or Valkey is unavailable). Skipping this run: {err}"
            );
            return Ok(TelegramPollResult::of(TelegramPollOutcome::Busy));
        }
    };

    let ctx = TelegramUpdateContext {
        store,
        rate_limit,
        client,
        bot_token: Some(&bot_token),
        code_expiry_minutes,
    };
    let result = poll_once(client, &bot_token, ctx).await;
    if let Err(err) = semaphore.release(&lock).await {
        // A release that fails only means the lock expires on its own timeout.
        tracing::error!("{TELEGRAM_POLL_JOB_NAME} - Error releasing the polling lock: {err}");
    }
    Ok(result)
}

/// One `getUpdates` request, and the messages it brings (`pollOnce`).
/// `update` is how each message is handled: the store, rate limit and
/// replies of [`TelegramUpdateContext`], whose `bot_token` must be `bot_token`.
pub async fn poll_once(
    client: &TelegramClient,
    bot_token: &str,
    update_ctx: TelegramUpdateContext<'_>,
) -> TelegramPollResult {
    let asked = client
        .call_bot_api(
            bot_token,
            "getUpdates",
            &json!({
                "timeout": TELEGRAM_LONG_POLL_SECONDS,
                "limit": TELEGRAM_UPDATES_PER_RUN,
                "allowed_updates": ["message"],
            }),
            GET_UPDATES_REQUEST_TIMEOUT,
        )
        .await;
    let answer = match asked {
        Ok((status, answer)) if status.is_success() => answer,
        Ok((status, answer)) => {
            return on_get_updates_refused(client, bot_token, status, &answer).await;
        }
        Err(err) => {
            log_repeated_failure(
                "fetch",
                &format!(
                    "{TELEGRAM_POLL_JOB_NAME} - Could not reach Telegram to fetch the bot's messages: {err}"
                ),
            );
            return TelegramPollResult::of(TelegramPollOutcome::Failed);
        }
    };

    let mut handled_updates = 0u64;
    let mut next_offset: Option<i64> = None;
    for update in read_updates(&answer) {
        let update_id = update
            .get("update_id")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        match handle_telegram_update(update_ctx, &update).await {
            Ok(_) => handled_updates += 1,
            Err(err) => {
                if is_worth_fetching_again(&update, Utc::now()) {
                    tracing::error!(
                        "{TELEGRAM_POLL_JOB_NAME} - Could not handle Telegram message {update_id}; the next run fetches it again: {err}"
                    );
                    break;
                }
                tracing::error!(
                    "{TELEGRAM_POLL_JOB_NAME} - Could not handle Telegram message {update_id}, sent more than {} minutes ago; dropping it: {err}",
                    TELEGRAM_UPDATE_RETRY_WINDOW_SECONDS / 60
                );
            }
        }
        next_offset = Some(update_id.saturating_add(1));
    }

    if let Some(offset) = next_offset {
        confirm_updates(client, bot_token, offset).await;
    }
    TelegramPollResult {
        outcome: TelegramPollOutcome::Polled,
        handled_updates,
    }
}

/// Tells Telegram the messages before `offset` are handled, so it stops
/// sending them (`confirmUpdates`). The request returns at once; a message
/// it brings along is not confirmed, and the next run fetches it.
async fn confirm_updates(client: &TelegramClient, bot_token: &str, offset: i64) {
    match client
        .call_bot_api(
            bot_token,
            "getUpdates",
            &json!({
                "offset": offset,
                "limit": 1,
                "timeout": 0,
                "allowed_updates": ["message"],
            }),
            CONFIRM_REQUEST_TIMEOUT,
        )
        .await
    {
        Ok((status, _)) if status.is_success() => {}
        Ok((status, answer)) => tracing::error!(
            "{TELEGRAM_POLL_JOB_NAME} - Telegram refused to confirm the handled messages ({}): {}. The next run may handle them again.",
            status.as_u16(),
            describe_refusal(&answer)
        ),
        Err(err) => tracing::error!(
            "{TELEGRAM_POLL_JOB_NAME} - Could not confirm the handled messages with Telegram; the next run may handle them again: {err}"
        ),
    }
}

/// What a refused `getUpdates` means (`onGetUpdatesRefused`): a webhook set
/// for the bot (409) is removed, since the administrator chose polling; any
/// other refusal is logged.
async fn on_get_updates_refused(
    client: &TelegramClient,
    bot_token: &str,
    status: StatusCode,
    answer: &Value,
) -> TelegramPollResult {
    let description = describe_refusal(answer);
    let code = status.as_u16();
    if code == 409 {
        if description.to_lowercase().contains("webhook") {
            return remove_webhook(client, bot_token).await;
        }
        log_repeated_failure(
            "conflict",
            &format!(
                "{TELEGRAM_POLL_JOB_NAME} - Something else is fetching this bot's messages from Telegram ({description}). Only one program may: stop any other server or tool that polls the bot, or turn off \"Poll Telegram for Messages\" in the Admin Dashboard."
            ),
        );
        return TelegramPollResult::of(TelegramPollOutcome::Failed);
    }
    if code == 401 || code == 404 {
        log_repeated_failure(
            "token",
            &format!(
                "{TELEGRAM_POLL_JOB_NAME} - Telegram did not accept the bot token ({code}: {description}). Check the token in Admin Dashboard > Settings > Telegram."
            ),
        );
        return TelegramPollResult::of(TelegramPollOutcome::Failed);
    }
    log_repeated_failure(
        "refused",
        &format!(
            "{TELEGRAM_POLL_JOB_NAME} - Telegram refused to send the bot's messages ({code}): {description}"
        ),
    );
    TelegramPollResult::of(TelegramPollOutcome::Failed)
}

/// Removes the bot's webhook, keeping the messages waiting for it
/// (`removeWebhook`): the next run fetches them.
async fn remove_webhook(client: &TelegramClient, bot_token: &str) -> TelegramPollResult {
    match client
        .call_bot_api(
            bot_token,
            "deleteWebhook",
            &json!({ "drop_pending_updates": false }),
            CONFIRM_REQUEST_TIMEOUT,
        )
        .await
    {
        Ok((status, _)) if status.is_success() => {
            tracing::warn!(
                "{TELEGRAM_POLL_JOB_NAME} - Removed the bot's Telegram webhook: \"Poll Telegram for Messages\" is on, so OneUptime fetches the bot's messages from Telegram instead. To use the webhook again, turn polling off and register the webhook (Admin Dashboard > Settings > Telegram)."
            );
            TelegramPollResult::of(TelegramPollOutcome::WebhookRemoved)
        }
        Ok((status, answer)) => {
            log_repeated_failure(
                "webhook",
                &format!(
                    "{TELEGRAM_POLL_JOB_NAME} - Telegram has a webhook set for the bot, which stops polling, and refused to remove it ({}): {}",
                    status.as_u16(),
                    describe_refusal(&answer)
                ),
            );
            TelegramPollResult::of(TelegramPollOutcome::Failed)
        }
        Err(err) => {
            log_repeated_failure(
                "webhook",
                &format!(
                    "{TELEGRAM_POLL_JOB_NAME} - Telegram has a webhook set for the bot, which stops polling, and it could not be removed: {err}"
                ),
            );
            TelegramPollResult::of(TelegramPollOutcome::Failed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::stores::{
        CallLogCallbackRecord, NewCallLog, NewSmsLog, ProjectCallSmsConfigRecord,
        SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord,
    };
    use async_trait::async_trait;
    use ou_cache::generations::{dispatch_bump_message, note_change_here};
    use ou_cache::LocalCacheBackend;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::{oneshot, Notify};
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const TEST_BOT_TOKEN: &str = "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321";
    const OTHER_BOT_TOKEN: &str = "8099999999:ZYXwvuTSRqpoNMLkjiHGFedcba-1234567890";

    struct FakeTelegramConfigStore {
        row: Mutex<GlobalTelegramConfig>,
        reads: AtomicUsize,
        next_errors: Mutex<VecDeque<DbError>>,
        in_flight_gate: Mutex<Option<(Arc<Notify>, oneshot::Receiver<GlobalTelegramConfig>)>>,
    }

    impl fmt::Debug for FakeTelegramConfigStore {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("FakeTelegramConfigStore")
                .field("reads", &self.read_count())
                .finish_non_exhaustive()
        }
    }

    impl FakeTelegramConfigStore {
        fn new(poll_for_updates: bool, bot_token: Option<&str>) -> Self {
            Self {
                row: Mutex::new(GlobalTelegramConfig {
                    bot_token: bot_token.map(str::to_owned),
                    poll_for_updates,
                    ..GlobalTelegramConfig::default()
                }),
                reads: AtomicUsize::new(0),
                next_errors: Mutex::new(VecDeque::new()),
                in_flight_gate: Mutex::new(None),
            }
        }

        fn read_count(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }

        fn set_row(&self, poll_for_updates: bool, bot_token: Option<&str>) {
            let mut row = self.row.lock();
            row.poll_for_updates = poll_for_updates;
            row.bot_token = bot_token.map(str::to_owned);
        }

        fn fail_next_read(&self, message: &str) {
            self.next_errors
                .lock()
                .push_back(DbError::Database(message.to_owned()));
        }

        fn pause_next_read(&self) -> (Arc<Notify>, oneshot::Sender<GlobalTelegramConfig>) {
            let started = Arc::new(Notify::new());
            let (tx, rx) = oneshot::channel();
            *self.in_flight_gate.lock() = Some((Arc::clone(&started), rx));
            (started, tx)
        }
    }

    #[async_trait]
    impl NotificationDataStore for FakeTelegramConfigStore {
        async fn load_global_telegram_config(&self) -> Result<GlobalTelegramConfig, DbError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if let Some(err) = self.next_errors.lock().pop_front() {
                return Err(err);
            }
            let gate = self.in_flight_gate.lock().take();
            if let Some((started, rx)) = gate {
                started.notify_one();
                return rx
                    .await
                    .map_err(|_| DbError::Database("in-flight test read canceled".to_owned()));
            }
            Ok(self.row.lock().clone())
        }

        async fn find_call_sms_config(
            &self,
            _: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            Ok(None)
        }

        async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
            Ok(String::new())
        }

        async fn find_sms_log_for_callback(
            &self,
            _: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            Ok(None)
        }

        async fn update_sms_log_status(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            Ok(())
        }

        async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
            Ok(String::new())
        }

        async fn find_call_log_for_callback(
            &self,
            _: &str,
        ) -> Result<Option<CallLogCallbackRecord>, DbError> {
            Ok(None)
        }

        async fn update_call_log_status(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            Ok(())
        }

        async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
            Ok(None)
        }

        async fn list_user_push_devices(
            &self,
            _: &str,
        ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn updates_are_read_oldest_first_and_only_with_an_id() {
        let answer = json!({ "ok": true, "result": [
            { "update_id": 7 },
            { "message": {} },
            { "update_id": "8" },
            { "update_id": 3 },
        ]});
        let ids: Vec<i64> = read_updates(&answer)
            .iter()
            .filter_map(|u| u.get("update_id").and_then(Value::as_i64))
            .collect();
        assert_eq!(ids, vec![3, 7]);
        assert!(read_updates(&json!({ "ok": true })).is_empty());
    }

    #[test]
    fn a_failed_message_is_fetched_again_while_young() {
        let now = Utc::now();
        let young = json!({ "message": { "date": now.timestamp() - 60 } });
        let old = json!({ "message": { "date": now.timestamp() - 600 } });
        assert!(is_worth_fetching_again(&young, now));
        assert!(!is_worth_fetching_again(&old, now));
        assert!(!is_worth_fetching_again(&json!({}), now));
    }

    #[tokio::test]
    async fn confirm_and_remove_webhook_handle_closed_port_transport_errors() {
        log_repeated_failure("unit-test-kind", "first message");
        log_repeated_failure("unit-test-kind", "suppressed second message");
        let busy_client = TelegramClient::new("http://127.0.0.1:1");
        confirm_updates(&busy_client, "123:ABC", 55).await;
        assert_eq!(
            remove_webhook(&busy_client, "123:ABC").await.outcome,
            TelegramPollOutcome::Failed
        );
    }

    #[tokio::test(start_paused = true)]
    async fn polling_off_reads_global_config_once_a_minute_over_an_hour() -> TestResult {
        let store = FakeTelegramConfigStore::new(false, Some(TEST_BOT_TOKEN));
        let shared = LocalCacheBackend::new(64);
        let settings_cache = TelegramPollingSettingsCache::new();

        for _ in 0..360 {
            assert_eq!(
                settings_cache
                    .get_polling_bot_token(&store, Some(&shared))
                    .await?,
                None
            );
            tokio::time::advance(Duration::from_secs(10)).await;
        }

        assert_eq!(TELEGRAM_POLLING_SETTINGS_TTL, Duration::from_secs(60));
        assert_eq!(store.read_count(), 60);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn polling_on_caches_trimmed_token_and_redacts_debug_output() -> TestResult {
        let store = FakeTelegramConfigStore::new(true, Some(&format!("  {TEST_BOT_TOKEN}  ")));
        let shared = LocalCacheBackend::new(64);
        let settings_cache = TelegramPollingSettingsCache::new();

        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            Some(TEST_BOT_TOKEN.to_owned())
        );
        tokio::time::advance(Duration::from_secs(10)).await;
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            Some(TEST_BOT_TOKEN.to_owned())
        );
        assert_eq!(store.read_count(), 1);

        let debug = format!("{settings_cache:?}");
        assert!(
            !debug.contains(TEST_BOT_TOKEN),
            "Debug formatting must never leak the Telegram bot token"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn local_and_pubsub_generation_bumps_invalidate_cached_settings_immediately() -> TestResult
    {
        let store = FakeTelegramConfigStore::new(false, Some(TEST_BOT_TOKEN));
        let shared = LocalCacheBackend::new(64);
        let settings_cache = TelegramPollingSettingsCache::new();

        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            None
        );

        // Local save turns polling on.
        store.set_row(true, Some(TEST_BOT_TOKEN));
        note_change_here(NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE);
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            Some(TEST_BOT_TOKEN.to_owned())
        );
        assert_eq!(store.read_count(), 2);

        // Remote Pub/Sub bump rotates the bot token immediately with zero clock advance.
        store.set_row(true, Some(OTHER_BOT_TOKEN));
        let remote_token = format!("pubsub-{}", Uuid::new_v4());
        let payload = json!([
            NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
            NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY,
            remote_token,
        ])
        .to_string();
        assert!(dispatch_bump_message(&payload));
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            Some(OTHER_BOT_TOKEN.to_owned())
        );
        assert_eq!(store.read_count(), 3);

        // Turning polling off takes effect on the next run.
        store.set_row(false, Some(OTHER_BOT_TOKEN));
        note_change_here(NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE);
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            None
        );
        assert_eq!(store.read_count(), 4);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn remote_shared_cache_bump_without_pubsub_is_seen_after_shared_read_ttl() -> TestResult {
        let store = FakeTelegramConfigStore::new(false, Some(TEST_BOT_TOKEN));
        let shared = LocalCacheBackend::new(64);
        let settings_cache = TelegramPollingSettingsCache::new();

        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            None
        );

        // Another server updates the row and writes a new generation to Valkey.
        store.set_row(true, Some(TEST_BOT_TOKEN));
        let full_key = format_cache_key(
            NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
            NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY,
        );
        shared
            .set(
                &full_key,
                format!("remote-{}", Uuid::new_v4()),
                Duration::from_secs(3600),
            )
            .await?;

        tokio::time::advance(shared_read_ttl() + Duration::from_millis(1)).await;
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            Some(TEST_BOT_TOKEN.to_owned())
        );
        assert_eq!(store.read_count(), 2);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn direct_database_change_is_seen_once_cached_copy_reaches_ttl() -> TestResult {
        let store = FakeTelegramConfigStore::new(false, Some(TEST_BOT_TOKEN));
        let shared = LocalCacheBackend::new(64);
        let settings_cache = TelegramPollingSettingsCache::new();

        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            None
        );

        store.set_row(true, Some(TEST_BOT_TOKEN));

        tokio::time::advance(TELEGRAM_POLLING_SETTINGS_TTL - Duration::from_millis(1)).await;
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            None
        );

        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(
            settings_cache
                .get_polling_bot_token(&store, Some(&shared))
                .await?,
            Some(TEST_BOT_TOKEN.to_owned())
        );
        assert_eq!(store.read_count(), 2);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn failed_read_is_not_cached_and_in_flight_read_does_not_overwrite_newer_save(
    ) -> TestResult {
        let store = Arc::new(FakeTelegramConfigStore::new(false, Some(TEST_BOT_TOKEN)));
        let shared = Arc::new(LocalCacheBackend::new(64));
        let settings_cache = TelegramPollingSettingsCache::new();

        // A database failure must not cache `None`.
        store.fail_next_read("database is down");
        assert!(settings_cache
            .get_polling_bot_token(store.as_ref(), Some(shared.as_ref()))
            .await
            .is_err());
        assert_eq!(
            settings_cache
                .get_polling_bot_token(store.as_ref(), Some(shared.as_ref()))
                .await?,
            None
        );
        assert_eq!(store.read_count(), 2);

        // Forget cache and start an in-flight read that races with a save.
        settings_cache.forget();
        let (read_started, answer_read) = store.pause_next_read();
        let cache_for_task = settings_cache.clone();
        let store_for_task = Arc::clone(&store);
        let shared_for_task = Arc::clone(&shared);
        let read_before_save = tokio::spawn(async move {
            cache_for_task
                .get_polling_bot_token(store_for_task.as_ref(), Some(shared_for_task.as_ref()))
                .await
        });
        read_started.notified().await;

        // While the DB read is in flight, an admin turns polling on and bumps the generation.
        store.set_row(true, Some(TEST_BOT_TOKEN));
        note_change_here(NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE);

        // The older read finishes with stale `poll_for_updates = false`.
        let send_result = answer_read.send(GlobalTelegramConfig {
            bot_token: Some(TEST_BOT_TOKEN.to_owned()),
            poll_for_updates: false,
            ..GlobalTelegramConfig::default()
        });
        assert!(send_result.is_ok());
        assert_eq!(read_before_save.await??, None);

        // The next run must NOT reuse the stale read because the generation moved on.
        assert_eq!(
            settings_cache
                .get_polling_bot_token(store.as_ref(), Some(shared.as_ref()))
                .await?,
            Some(TEST_BOT_TOKEN.to_owned())
        );
        assert_eq!(store.read_count(), 4);
        Ok(())
    }
}
