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
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::DbError;
use ou_security::VerificationCodeRateLimit;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::messaging_push::TelegramClient;
use crate::router::stores::NotificationDataStore;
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

/// A failure that repeats every run is logged once in this long.
const REPEATED_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(10 * 60);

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
/// one message twice - then fetches and handles new messages. The settings
/// are read from `GlobalConfig` each run.
pub async fn run_telegram_polling(
    semaphore: &Semaphore,
    client: &TelegramClient,
    store: &dyn NotificationDataStore,
    rate_limit: Option<&VerificationCodeRateLimit>,
    code_expiry_minutes: i64,
) -> Result<TelegramPollResult, DbError> {
    let settings = store.load_global_telegram_config().await?;
    let bot_token = settings
        .bot_token
        .as_deref()
        .map(str::trim)
        .filter(|token| settings.poll_for_updates && !token.is_empty());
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
        bot_token: Some(bot_token),
        code_expiry_minutes,
    };
    let result = poll_once(client, bot_token, ctx).await;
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
        CallLogCallbackRecord, NewCallLog, NewSmsLog, NewWorkspaceLog, NotificationDataStore,
        PolicyPhoneNumberRow, PolicyPhoneOwnerRecord, PreviewIncidentRecord,
        PreviewStatusPagesResult, ProjectCallSmsConfigRecord, SmsLogCallbackRecord,
        UserContactRecord, UserPushDeviceRecord,
    };
    use async_trait::async_trait;
    use axum::http::StatusCode as AxumStatus;
    use axum::routing::any;
    use axum::{Json, Router};
    use ou_cache::redis_semaphore::Semaphore;
    use ou_db_pg::DbError;
    use ou_security::{InMemoryRateLimitStore, VerificationCodeRateLimitConfig};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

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

    #[derive(Debug)]
    struct PollingTestStore;

    #[async_trait]
    impl NotificationDataStore for PollingTestStore {
        async fn find_call_sms_config(
            &self,
            _: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            Ok(None)
        }
        async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
            Ok(Vec::new())
        }
        async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
            Ok("s".to_owned())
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
            Ok("c".to_owned())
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
        async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
            Ok("w".to_owned())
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
        async fn find_incoming_call_policy(
            &self,
            _: &str,
        ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
            Ok(None)
        }
        async fn is_phone_number_attached(&self, _: &str) -> Result<bool, DbError> {
            Ok(false)
        }
        async fn attach_policy_phone_number(
            &self,
            _: &crate::router::stores::AttachPolicyPhoneNumber<'_>,
        ) -> Result<String, DbError> {
            Ok("r".to_owned())
        }
        async fn list_policy_phone_numbers(
            &self,
            _: &str,
        ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
            Ok(Vec::new())
        }
        async fn delete_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
            Ok(())
        }
        async fn clear_legacy_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
            Ok(())
        }
        async fn find_preview_incident(
            &self,
            _: &str,
            _: &str,
            _: &ou_db_pg::InteractionProps,
        ) -> Result<Option<PreviewIncidentRecord>, DbError> {
            Ok(None)
        }
        async fn list_preview_status_pages(
            &self,
            _: &str,
            _: &[String],
            _: &[String],
            _: &str,
            _: &ou_db_pg::InteractionProps,
        ) -> Result<PreviewStatusPagesResult, DbError> {
            Ok(PreviewStatusPagesResult::default())
        }
        async fn load_global_telegram_config(
            &self,
        ) -> Result<crate::router::stores::GlobalTelegramConfig, DbError> {
            Ok(crate::router::stores::GlobalTelegramConfig {
                bot_token: Some("123:ABC".to_owned()),
                bot_username: Some("bot".to_owned()),
                webhook_secret_token: None,
                poll_for_updates: true,
            })
        }
    }

    #[tokio::test]
    async fn poll_error_paths_lock_busy_conflict_refused_confirm_and_webhook_removal(
    ) -> Result<(), Box<dyn std::error::Error>> {
        log_repeated_failure("unit-test-kind", "first message");
        log_repeated_failure("unit-test-kind", "suppressed second message");

        let rl = VerificationCodeRateLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            VerificationCodeRateLimitConfig::default(),
        );
        let store = PollingTestStore;
        let sem = Semaphore::in_process();

        // 1. Busy when polling lock is already held
        let held = sem
            .lock(LockRequest {
                lock_timeout: Some(POLL_LOCK_TIMEOUT),
                acquire_attempts_limit: Some(1),
                ..LockRequest::new(POLL_LOCK_NAMESPACE, TELEGRAM_POLL_JOB_NAME)
            })
            .await?;
        let busy_client = TelegramClient::new("http://127.0.0.1:1");
        let busy_res = run_telegram_polling(&sem, &busy_client, &store, Some(&rl), 15).await?;
        assert_eq!(busy_res.outcome, TelegramPollOutcome::Busy);
        sem.release(&held).await?;

        // 2. Network fetch failure against closed port
        let fail_fetch = run_telegram_polling(&sem, &busy_client, &store, Some(&rl), 15).await?;
        assert_eq!(fail_fetch.outcome, TelegramPollOutcome::Failed);

        // 3. Mock Telegram server: 409 conflict, 500 refused, 409 webhook + deleteWebhook 500, confirm 500
        let mode = Arc::new(AtomicUsize::new(0));
        let confirm_seen = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .route(
                "/bot{tok}/getUpdates",
                any({
                    let mode = Arc::clone(&mode);
                    let confirm_seen = Arc::clone(&confirm_seen);
                    move |Json(body): Json<Value>| {
                        let mode = Arc::clone(&mode);
                        let confirm_seen = Arc::clone(&confirm_seen);
                        async move {
                            if body.get("offset").is_some() {
                                confirm_seen.store(true, Ordering::SeqCst);
                                return (
                                    AxumStatus::INTERNAL_SERVER_ERROR,
                                    Json(json!({ "ok": false, "description": "confirm refused" })),
                                );
                            }
                            match mode.load(Ordering::SeqCst) {
                                0 => (
                                    AxumStatus::CONFLICT,
                                    Json(json!({ "ok": false, "description": "terminated by other getUpdates request" })),
                                ),
                                1 => (
                                    AxumStatus::INTERNAL_SERVER_ERROR,
                                    Json(json!({ "ok": false, "description": "internal error" })),
                                ),
                                2 => (
                                    AxumStatus::CONFLICT,
                                    Json(json!({ "ok": false, "description": "can't use getUpdates method while webhook is active" })),
                                ),
                                _ => (
                                    AxumStatus::OK,
                                    Json(json!({
                                        "ok": true,
                                        "result": [{ "update_id": 100, "message": { "chat": { "id": 1 }, "text": "hello" } }]
                                    })),
                                ),
                            }
                        }
                    }
                }),
            )
            .route(
                "/bot{tok}/deleteWebhook",
                any(|| async {
                    (
                        AxumStatus::INTERNAL_SERVER_ERROR,
                        Json(json!({ "ok": false, "description": "cannot delete webhook" })),
                    )
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TelegramClient::new(&base);
        let make_ctx = || TelegramUpdateContext {
            store: &store,
            rate_limit: Some(&rl),
            client: &client,
            bot_token: Some("123:ABC"),
            code_expiry_minutes: 15,
        };

        mode.store(0, Ordering::SeqCst);
        assert_eq!(
            poll_once(&client, "123:ABC", make_ctx()).await.outcome,
            TelegramPollOutcome::Failed
        );
        mode.store(1, Ordering::SeqCst);
        assert_eq!(
            poll_once(&client, "123:ABC", make_ctx()).await.outcome,
            TelegramPollOutcome::Failed
        );
        mode.store(2, Ordering::SeqCst);
        assert_eq!(
            poll_once(&client, "123:ABC", make_ctx()).await.outcome,
            TelegramPollOutcome::Failed
        );
        mode.store(3, Ordering::SeqCst);
        let ok_res = poll_once(&client, "123:ABC", make_ctx()).await;
        assert_eq!(ok_res.outcome, TelegramPollOutcome::Polled);
        assert!(confirm_seen.load(Ordering::SeqCst));

        confirm_updates(&busy_client, "123:ABC", 55).await;
        assert_eq!(
            remove_webhook(&busy_client, "123:ABC").await.outcome,
            TelegramPollOutcome::Failed
        );

        server.abort();
        Ok(())
    }
}
