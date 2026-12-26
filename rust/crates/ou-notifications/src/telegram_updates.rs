//! What the OneUptime Telegram bot does with a message someone sends it
//! (Node's `TelegramBotUpdates`): the `/start <code>` that links their
//! Telegram account to a notification method, and nothing else.
//!
//! A message reaches OneUptime one of two ways
//! (`GlobalConfig.telegramPollForUpdates`): Telegram posts it to the webhook
//! (`/api/notification/telegram/webhook`), or OneUptime fetches it from
//! Telegram (`Telegram:PollUpdates`, [`crate::telegram_polling`]). Both hand
//! it to [`handle_telegram_update`], so linking an account works the same
//! either way: the chat is rate limited, the code checked for its shape and
//! age, claimed once - only for a member of the project, and burnt as it is
//! claimed - the method's default notification rules added, and the person
//! told how it went.

use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_security::{RateLimitDecision, VerificationCodeRateLimitBucket};
// What a caller builds the `/start` rate limit with.
pub use ou_security::{
    CacheRateLimitStore, VerificationCodeRateLimit, VerificationCodeRateLimitConfig,
};
use rand::RngCore;
use serde_json::Value;

use crate::messaging_push::TelegramClient;
use crate::router::stores::{ClaimedTelegramRow, NotificationDataStore};

/// The rate limit's item key for `/start` (`TELEGRAM_START_RATE_LIMIT_ITEM_KEY`):
/// one per chat, never one per guess.
pub const TELEGRAM_START_RATE_LIMIT_ITEM_KEY: &str = "telegram-start";

/// How long a verification link lasts unless the server says otherwise
/// (`VERIFICATION_CODE_EXPIRY_MINUTES`).
pub const DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES: i64 = 15;

/// What the bot says to a chat that tried too often.
pub const TOO_MANY_ATTEMPTS_REPLY: &str =
    "❌ Too many verification attempts. Please wait and open OneUptime to request a new link.";

/// What the bot says to `/start` with no code.
pub const NO_CODE_REPLY: &str = "ℹ️ Please include your verification code like this:\n\n/start <code>\n\nOpen OneUptime → User Settings → Notification Methods → Telegram to grab your link.";

/// What the bot says to a code it cannot link.
pub const INVALID_LINK_REPLY: &str = "❌ That verification link is invalid, expired, or has already been used. Please open OneUptime and request a new one.";

/// What the bot says once the chat is linked.
pub const VERIFIED_REPLY: &str = "🎉 Verified! You'll now receive OneUptime alerts here.\n\n🔔 Head back to OneUptime to pick which events you want delivered.";

/// The base36 issue time's length in a verification token.
const TOKEN_TIMESTAMP_LENGTH: usize = 8;

/// The base64url random part's length in a verification token.
const TOKEN_RANDOM_LENGTH: usize = 43;

/// How a claim of a `/start` code went (`TelegramVerificationOutcome`).
#[derive(Debug, Clone)]
pub enum TelegramVerificationOutcome {
    /// The chat is linked to the row.
    Verified(ClaimedTelegramRow),
    /// No pending row of a member of its project has the code, or it is not
    /// one.
    Invalid,
    /// The code is older than a verification link lasts.
    Expired,
    /// Another claim of the code won.
    AlreadyClaimed,
}

/// Whether `token` is a verification token as OneUptime mints one
/// (`TelegramVerificationToken.isValidShape`): eight base36 characters of
/// its issue time, `_`, and 43 base64url characters.
pub fn is_valid_verification_token_shape(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == TOKEN_TIMESTAMP_LENGTH + 1 + TOKEN_RANDOM_LENGTH
        && bytes[..TOKEN_TIMESTAMP_LENGTH]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
        && bytes[TOKEN_TIMESTAMP_LENGTH] == b'_'
        && bytes[TOKEN_TIMESTAMP_LENGTH + 1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// When a verification token was minted (`TelegramVerificationToken.getIssuedAt`).
pub fn verification_token_issued_at(token: &str) -> Option<DateTime<Utc>> {
    if !is_valid_verification_token_shape(token) {
        return None;
    }
    let seconds = i64::from_str_radix(&token[..TOKEN_TIMESTAMP_LENGTH], 36).ok()?;
    if seconds <= 0 {
        return None;
    }
    DateTime::from_timestamp(seconds, 0)
}

/// Whether a verification token is past its life, or from the future
/// (`TelegramVerificationToken.isExpired`).
pub fn is_verification_token_expired(token: &str, now: DateTime<Utc>, expiry_minutes: i64) -> bool {
    let Some(issued_at) = verification_token_issued_at(token) else {
        return true;
    };
    if issued_at > now {
        return true;
    }
    (now - issued_at).num_milliseconds() >= expiry_minutes.saturating_mul(60_000)
}

/// What a used token is replaced with (`mintUnusableValue`): 32 random bytes
/// as hex, which no token's shape matches.
pub fn mint_unusable_verification_value() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// What [`handle_telegram_update`] works with.
#[derive(Clone, Copy)]
pub struct TelegramUpdateContext<'a> {
    /// Where verification codes are claimed and rules added.
    pub store: &'a dyn NotificationDataStore,
    /// The verification codes' rate limit; none counts as the counter not
    /// being reachable, which lets the code be tried (fail open).
    pub rate_limit: Option<&'a VerificationCodeRateLimit>,
    /// Where the bot's replies go.
    pub client: &'a TelegramClient,
    /// The bot's token, for its replies; none sends none.
    pub bot_token: Option<&'a str>,
    /// How long a verification link lasts.
    pub code_expiry_minutes: i64,
}

impl std::fmt::Debug for TelegramUpdateContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramUpdateContext")
            .field("has_rate_limit", &self.rate_limit.is_some())
            .field("has_bot_token", &self.bot_token.is_some())
            .field("code_expiry_minutes", &self.code_expiry_minutes)
            .finish_non_exhaustive()
    }
}

/// How one update was handled, for the caller and the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramUpdateHandling {
    /// Not a `/start` message: nothing to do.
    Ignored,
    /// The chat tried too often in this window.
    RateLimited,
    /// `/start` with no code.
    NoCode,
    /// A code that links nothing.
    NotLinked,
    /// The chat is linked to `UserTelegram` row `id`.
    Linked { id: String },
}

/// The chat a message came from, as Telegram's number or a string.
fn chat_id_of(message: &Value) -> Option<String> {
    match message.get("chat")?.get("id")? {
        Value::Number(id) => Some(id.to_string()),
        Value::String(id) => Some(id.clone()),
        _ => None,
    }
}

/// Handles one Telegram update (`TelegramBotUpdates.handleUpdate`). Anything
/// but a `/start` message is ignored. A failure to read or write the
/// verification is an error, so the caller can have the update delivered
/// again: the webhook answers with an error, and polling leaves it
/// unconfirmed. A reply that cannot be sent is logged, never an error.
pub async fn handle_telegram_update(
    ctx: TelegramUpdateContext<'_>,
    update: &Value,
) -> Result<TelegramUpdateHandling, DbError> {
    let Some(message) = update.get("message").filter(|m| m.is_object()) else {
        return Ok(TelegramUpdateHandling::Ignored);
    };
    let text = message
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(chat_id) = chat_id_of(message) else {
        return Ok(TelegramUpdateHandling::Ignored);
    };
    if text.is_empty() || !text.starts_with("/start") {
        return Ok(TelegramUpdateHandling::Ignored);
    }
    let code = text.split_whitespace().nth(1);

    if let Some(rate_limit) = ctx.rate_limit {
        // Telegram forwards every update from its own servers, and a polled
        // one has no address: the chat is who sends it.
        let sender = format!("telegram-chat:{chat_id}");
        match rate_limit
            .consume(
                VerificationCodeRateLimitBucket::Verify,
                TELEGRAM_START_RATE_LIMIT_ITEM_KEY,
                &sender,
                &sender,
            )
            .await
        {
            RateLimitDecision::Allowed => {}
            RateLimitDecision::RateLimited {
                is_first_rejection_in_window,
                ..
            } => {
                if is_first_rejection_in_window {
                    send_bot_reply(ctx, &chat_id, TOO_MANY_ATTEMPTS_REPLY).await;
                }
                return Ok(TelegramUpdateHandling::RateLimited);
            }
            // Node's limiter answers nothing while its counter is down.
            RateLimitDecision::CounterUnavailable => {
                return Ok(TelegramUpdateHandling::RateLimited)
            }
        }
    }

    let Some(code) = code else {
        send_bot_reply(ctx, &chat_id, NO_CODE_REPLY).await;
        return Ok(TelegramUpdateHandling::NoCode);
    };

    let claimed = match ctx
        .store
        .claim_telegram_verification_code(code, &chat_id, ctx.code_expiry_minutes)
        .await?
    {
        TelegramVerificationOutcome::Verified(claimed) => claimed,
        _ => {
            send_bot_reply(ctx, &chat_id, INVALID_LINK_REPLY).await;
            return Ok(TelegramUpdateHandling::NotLinked);
        }
    };

    if !ctx
        .store
        .has_active_project_membership(&claimed.project_id, &claimed.user_id)
        .await?
    {
        send_bot_reply(ctx, &chat_id, INVALID_LINK_REPLY).await;
        return Ok(TelegramUpdateHandling::NotLinked);
    }

    if let Err(err) = ctx
        .store
        .add_default_telegram_notification_rules(&claimed)
        .await
    {
        tracing::error!(error = %err, "The default rules of a linked Telegram chat could not be written; a job does it.");
    }

    send_bot_reply(ctx, &chat_id, VERIFIED_REPLY).await;
    Ok(TelegramUpdateHandling::Linked { id: claimed.id })
}

/// A reply from the bot (`TelegramBotUpdates.sendBotReply`): `{ chat_id,
/// text }` to `sendMessage`. One that cannot be sent is logged.
async fn send_bot_reply(ctx: TelegramUpdateContext<'_>, chat_id: &str, text: &str) {
    let Some(bot_token) = ctx.bot_token.map(str::trim).filter(|t| !t.is_empty()) else {
        tracing::error!("Failed to send Telegram bot reply: no bot token is configured.");
        return;
    };
    if let Err(err) = ctx
        .client
        .send_message(bot_token, chat_id, text, None)
        .await
    {
        tracing::error!(error = %err, "Failed to send Telegram bot reply.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_at(seconds: i64) -> String {
        let mut digits = Vec::new();
        let mut value = seconds;
        while value > 0 {
            let digit = u32::try_from(value % 36).unwrap_or_default();
            digits.push(std::char::from_digit(digit, 36).unwrap_or('0'));
            value /= 36;
        }
        let issued: String = digits.iter().rev().collect();
        format!("{issued:0>8}_{}", "A".repeat(43))
    }

    #[test]
    fn a_token_is_read_as_node_mints_it() {
        let now = Utc::now();
        let fresh = token_at(now.timestamp() - 60);
        assert!(is_valid_verification_token_shape(&fresh));
        assert!(!is_verification_token_expired(&fresh, now, 15));
        let old = token_at(now.timestamp() - 16 * 60);
        assert!(is_verification_token_expired(&old, now, 15));
        let future = token_at(now.timestamp() + 600);
        assert!(is_verification_token_expired(&future, now, 15));
        assert!(!is_valid_verification_token_shape("TG987654"));
        assert!(is_verification_token_expired("TG987654", now, 15));
        let burnt = mint_unusable_verification_value();
        assert_eq!(burnt.len(), 64);
        assert!(!is_valid_verification_token_shape(&burnt));
    }
}
