//! How the server's own channels do (`#14455` Finding 2, Node's `ServerSendingStatus`). The
//! projects' own senders are `crate::project_sending`, by the same rules.
//!
//! What the server learned of a channel is one entry in `GlobalConfig.serverSendingHealth`: how
//! its sends went, what was said of its messages after they were taken
//! (`crate::delivery_health`), and what a check of its credentials found, which sends nothing
//! (`crate::credentials_checks`). It is written only when it is news, so that a busy server does
//! not write for every message, and it is marked with the settings it was learned with
//! (`crate::sending_settings`).

use chrono::{DateTime, TimeDelta, Utc};
use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::credentials_checks::{is_refused, with_sent};
use crate::delivery_health::{self, ServerDeliveryReport};
use crate::sending_entry::{
    is_due_again, is_kept_as_refused, is_refusal_news, iso, keep_refusal, kept_reason, read_date,
    take_off_refusals, Entry,
};
use crate::sending_settings::{
    environment, mark_of_saved_settings, mark_of_settings, recipient_key,
};

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// For how long a provider has to ask for fewer messages, with none going out, before the channel
/// fails (`SERVER_SENDING_THROTTLE_SUSTAINED_MS`).
const SLOWED_DOWN_FOR: TimeDelta = TimeDelta::minutes(15);

/// What an entry was learned with.
const SETTINGS_MARK: &str = "settingsFingerprint";
const LONGEST_MARK: usize = 128;

/// Channel key inside `GlobalConfig.serverSendingHealth` (`ServerSendingStatus.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerSendingChannel {
    Email,
    Sms,
    Call,
    Push,
    WhatsApp,
    Telegram,
}

impl ServerSendingChannel {
    /// Exact JSON property key inside `GlobalConfig.serverSendingHealth`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Push => "push",
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
        }
    }
}

/// Whose problem a failed send is (`ServerSendingFailureScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerSendingFailureScope {
    /// Server configuration, credentials, or upstream account failure.
    #[default]
    Server,
    /// One recipient address/number/device was rejected while the server is healthy.
    Recipient,
    /// Temporary provider throttling / rate limit.
    Throttled,
}

/// A sending outcome observed by a real server-level transport or callback.
#[derive(Debug, Clone)]
pub struct ServerSendingOutcome {
    pub channel: ServerSendingChannel,
    pub succeeded: bool,
    pub scope: ServerSendingFailureScope,
    pub failure_reason: Option<String>,
    pub error_code: Option<String>,
    pub recipient: Option<String>,
    pub settings_fingerprint: Option<String>,
    pub at: DateTime<Utc>,
}

impl ServerSendingOutcome {
    /// Records a successful send on `channel`.
    pub fn success(channel: ServerSendingChannel) -> Self {
        Self {
            channel,
            succeeded: true,
            scope: ServerSendingFailureScope::Server,
            failure_reason: None,
            error_code: None,
            recipient: None,
            settings_fingerprint: None,
            at: Utc::now(),
        }
    }

    /// Records a server-level failure on `channel`.
    pub fn failure(
        channel: ServerSendingChannel,
        reason: impl Into<String>,
        error_code: Option<String>,
    ) -> Self {
        Self {
            channel,
            succeeded: false,
            scope: ServerSendingFailureScope::Server,
            failure_reason: Some(reason.into()),
            error_code,
            recipient: None,
            settings_fingerprint: None,
            at: Utc::now(),
        }
    }

    /// Records a single-recipient refusal (e.g., bounce or invalid number) that
    /// does not mark the whole server channel as failing.
    pub fn recipient_refusal(
        channel: ServerSendingChannel,
        recipient: impl Into<String>,
        reason: impl Into<String>,
        error_code: Option<String>,
    ) -> Self {
        Self {
            channel,
            succeeded: false,
            scope: ServerSendingFailureScope::Recipient,
            failure_reason: Some(reason.into()),
            error_code,
            recipient: Some(recipient.into()),
            settings_fingerprint: None,
            at: Utc::now(),
        }
    }
}

// ============================================================================
// How a send went (`ServerSendingStatusUtil`)
// ============================================================================

fn say(entry: &mut Entry, key: &str, text: impl Into<String>) {
    entry.insert(key.to_owned(), Value::String(text.into()));
}

pub(crate) fn is_set(entry: &Entry, key: &str) -> bool {
    read_date(entry.get(key)).is_some()
}

/// The provider's code for a failure, when it gave one.
fn code_of(outcome: &ServerSendingOutcome) -> Option<&str> {
    let code = outcome.error_code.as_deref();
    code.filter(|code| !code.is_empty())
}

/// Whether how a send went changes what the entry says: the first that goes out or fails, a new
/// reason, and the same again an hour later.
pub(crate) fn is_news(entry: &Entry, outcome: &ServerSendingOutcome) -> bool {
    let recipient = outcome.recipient.as_deref();
    if outcome.succeeded {
        return is_due_again(entry, "lastSucceededAt", outcome.at)
            || is_set(entry, "failingSince")
            || is_set(entry, "throttledSince")
            || is_refused(entry)
            || is_kept_as_refused(entry, recipient);
    }
    let reason = kept_reason(outcome.failure_reason.as_deref().unwrap_or_default());
    match outcome.scope {
        ServerSendingFailureScope::Server => {
            !is_set(entry, "failingSince")
                || is_due_again(entry, "lastFailedAt", outcome.at)
                || entry.get("lastFailure").and_then(Value::as_str) != Some(reason.as_str())
                || entry.get("errorCode").and_then(Value::as_str) != code_of(outcome)
        }
        ServerSendingFailureScope::Recipient => {
            recipient.is_some_and(|who| is_refusal_news(entry, who, &reason, outcome.at))
        }
        ServerSendingFailureScope::Throttled => match read_date(entry.get("throttledSince")) {
            None => true,
            Some(_) if is_set(entry, "failingSince") => {
                is_due_again(entry, "lastFailedAt", outcome.at)
            }
            Some(since) => outcome.at - since >= SLOWED_DOWN_FOR,
        },
    }
}

/// The entry after a send. One that goes out ends what is said of the sends before it, and nothing
/// of what was said of messages after they were taken: that ends with one that is delivered. A
/// recipient who was refused does not make the channel fail, and a provider that asks for fewer
/// messages only once that has lasted.
pub(crate) fn with_outcome(entry: &Entry, outcome: &ServerSendingOutcome) -> Entry {
    let mut next = entry.clone();
    let now = iso(outcome.at);
    let recipient = outcome.recipient.as_deref();
    if outcome.succeeded {
        // The credentials work: a send went out with them (#12949).
        with_sent(&mut next);
        say(&mut next, "status", "working");
        say(&mut next, "lastWorkedAt", now.as_str());
        say(&mut next, "lastSucceededAt", now);
        for key in [
            "failingSince",
            "failureScope",
            "throttledSince",
            "lastFailure",
            "errorCode",
        ] {
            next.remove(key);
        }
        if is_kept_as_refused(entry, recipient) {
            take_off_refusals(&mut next, recipient);
        }
        return next;
    }
    let reason = kept_reason(outcome.failure_reason.as_deref().unwrap_or_default());
    let failing_since = read_date(entry.get("failingSince"));
    let (scope, since) = match outcome.scope {
        ServerSendingFailureScope::Server => ("server", failing_since.unwrap_or(outcome.at)),
        ServerSendingFailureScope::Recipient => {
            if let Some(recipient) = recipient {
                keep_refusal(&mut next, recipient, &reason, outcome.at);
            }
            return next;
        }
        ServerSendingFailureScope::Throttled => {
            let since = read_date(entry.get("throttledSince")).unwrap_or(outcome.at);
            say(&mut next, "throttledSince", iso(since));
            match failing_since {
                // It failed before that already.
                Some(failing_since) => {
                    let scope = entry.get("failureScope").and_then(Value::as_str);
                    (scope.unwrap_or("server"), failing_since)
                }
                None if outcome.at - since >= SLOWED_DOWN_FOR => ("throttled", since),
                None => return next,
            }
        }
    };
    say(&mut next, "status", "failing");
    say(&mut next, "failingSince", iso(since));
    say(&mut next, "failureScope", scope);
    say(&mut next, "lastFailure", reason);
    say(&mut next, "lastFailedAt", now);
    match code_of(outcome) {
        Some(code) => say(&mut next, "errorCode", code),
        None => {
            next.remove("errorCode");
        }
    }
    next
}

// ============================================================================
// Writing it down
// ============================================================================

/// What the server learned of one of its channels.
#[derive(Clone, Copy)]
enum Learned<'a> {
    /// How a send went.
    Sent(&'a ServerSendingOutcome),
    /// What was said of a message after it was taken.
    Reported(&'a ServerDeliveryReport),
}

impl Learned<'_> {
    fn channel(self) -> ServerSendingChannel {
        match self {
            Self::Sent(outcome) => outcome.channel,
            Self::Reported(report) => report.channel,
        }
    }

    /// The mark of the settings it was learned with, when the one who learned it says so.
    fn mark(self) -> Option<String> {
        match self {
            Self::Sent(outcome) => outcome.settings_fingerprint.clone(),
            Self::Reported(_) => None,
        }
    }

    fn is_news(self, entry: &Entry) -> bool {
        match self {
            Self::Sent(outcome) => is_news(entry, outcome),
            Self::Reported(report) => delivery_health::is_news(entry, report),
        }
    }

    fn added_to(self, entry: &Entry, env: &EnvSource) -> Entry {
        match self {
            Self::Sent(outcome) => with_outcome(entry, outcome),
            Self::Reported(report) => {
                let recipient = report.recipient.as_deref();
                let key = recipient.map(|recipient| recipient_key(recipient, env));
                delivery_health::with_report(entry, report, key.as_deref())
            }
        }
    }
}

/// The mark of the settings the entry was learned with.
fn mark_of(entry: &Entry) -> Option<&str> {
    let mark = entry.get(SETTINGS_MARK).and_then(Value::as_str)?.trim();
    (!mark.is_empty() && mark.len() <= LONGEST_MARK).then_some(mark)
}

/// What is known of a channel that sends with the settings of `mark`: nothing, when its entry was
/// learned with others.
pub(crate) fn entry_for(
    health: &Map<String, Value>,
    channel: ServerSendingChannel,
    mark: Option<&str>,
) -> Entry {
    let Some(Value::Object(entry)) = health.get(channel.key()) else {
        return Entry::new();
    };
    match (mark_of(entry), mark) {
        (Some(learned_with), Some(mark)) if learned_with != mark => Entry::new(),
        _ => entry.clone(),
    }
}

/// Puts `entry` in the place of the channel's, marked with the settings it was learned with.
pub(crate) fn put_entry(
    health: &mut Map<String, Value>,
    channel: ServerSendingChannel,
    mut entry: Entry,
    mark: Option<&str>,
) {
    if let Some(mark) = mark {
        say(&mut entry, SETTINGS_MARK, mark);
    }
    health.insert(channel.key().to_owned(), Value::Object(entry));
}

fn as_health(stored: Option<Value>) -> Map<String, Value> {
    match stored {
        Some(Value::Object(health)) => health,
        _ => Map::new(),
    }
}

/// What is known of the server's channels. None before the server has a row for its settings.
async fn read_health(pool: &PgPool) -> Result<Option<Map<String, Value>>, sqlx::Error> {
    let stored: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverSendingHealth" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    Ok(stored.map(as_health))
}

/// Changes what is known of the server's channels, with the row locked: of two changes at once
/// neither takes the other back. Nothing is written when `change` says that there is nothing to.
async fn change_health(
    pool: &PgPool,
    change: impl FnOnce(&mut Map<String, Value>) -> bool,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let stored: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverSendingHealth" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(mut health) = stored.map(as_health) else {
        return tx.rollback().await;
    };
    if !change(&mut health) {
        return tx.rollback().await;
    }
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverSendingHealth" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(Value::Object(health))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Writes down what was learned when it is news, which is asked again once the row is locked:
/// another process may have written the same meanwhile.
async fn write_down(
    pool: &PgPool,
    env: &EnvSource,
    learned: Learned<'_>,
) -> Result<(), sqlx::Error> {
    let channel = learned.channel();
    let Some(health) = read_health(pool).await? else {
        return Ok(());
    };
    if !learned.is_news(&entry_for(&health, channel, None)) {
        return Ok(());
    }
    let mark = match learned.mark() {
        Some(mark) => Some(mark),
        None => mark_of_settings(pool, env, channel).await?,
    };
    change_health(pool, |health| {
        let entry = entry_for(health, channel, mark.as_deref());
        let is_news = learned.is_news(&entry);
        if is_news {
            let next = learned.added_to(&entry, env);
            put_entry(health, channel, next, mark.as_deref());
        }
        is_news
    })
    .await
}

/// Writes down how a send of the server's own went, when that is news.
pub async fn record_server_sending_outcome(
    pool: &PgPool,
    outcome: &ServerSendingOutcome,
) -> Result<(), sqlx::Error> {
    write_down(pool, environment()?.as_ref(), Learned::Sent(outcome)).await
}

/// Writes down what was said of a message of the server's own after its provider took it, when
/// that is news.
pub async fn record_server_delivery(
    pool: &PgPool,
    report: &ServerDeliveryReport,
) -> Result<(), sqlx::Error> {
    write_down(pool, environment()?.as_ref(), Learned::Reported(report)).await
}

/// Forgets what was learned of the channels with other settings than those they send with now.
/// A save in the Admin Dashboard does so at once. Settings of the environment change while the
/// server is down, so this is done as it starts, and again with the credentials checks: servers
/// that are replaced one after the other write with the old settings until the last one is gone.
pub async fn forget_what_other_settings_showed(
    pool: &PgPool,
    env: &EnvSource,
) -> Result<(), sqlx::Error> {
    let Some(seen) = read_health(pool).await? else {
        return Ok(());
    };
    let mut to_change = Vec::new();
    for channel in [
        ServerSendingChannel::Email,
        ServerSendingChannel::Sms,
        ServerSendingChannel::Call,
        ServerSendingChannel::Push,
    ] {
        let Some(entry) = seen.get(channel.key()).and_then(Value::as_object) else {
            continue;
        };
        let Some(now) = mark_of_settings(pool, env, channel).await? else {
            continue;
        };
        let is_of_now = match mark_of(entry) {
            Some(mark) if mark == now => continue,
            Some(_) => false,
            None => mark_of_saved_settings(pool, env, channel).await?.as_ref() == Some(&now),
        };
        to_change.push((channel, is_of_now.then_some(now)));
    }
    if to_change.is_empty() {
        return Ok(());
    }
    change_health(pool, |health| {
        let mut is_changed = false;
        for (channel, mark) in to_change {
            // What was written since is of the settings of now.
            let entry = health.get(channel.key());
            let Some(entry) = entry.filter(|entry| Some(*entry) == seen.get(channel.key())) else {
                continue;
            };
            match (mark, entry.as_object().cloned()) {
                (Some(mark), Some(entry)) => put_entry(health, channel, entry, Some(&mark)),
                _ => {
                    health.remove(channel.key());
                }
            }
            is_changed = true;
        }
        is_changed
    })
    .await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::delivery_health::DeliveryFailureKind;
    use crate::sending_entry::recipient_refusals;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const REFUSED: &str = "535 Authentication failed";
    const SLOWER: &str = "454 Throttling failure: Maximum sending rate exceeded.";

    fn at(minutes: i64) -> DateTime<Utc> {
        // 4 December 2026, 9:00 UTC.
        DateTime::from_timestamp(1_796_374_800 + minutes * 60, 0).unwrap_or_default()
    }

    fn went_out(minutes: i64) -> ServerSendingOutcome {
        ServerSendingOutcome {
            at: at(minutes),
            ..ServerSendingOutcome::success(ServerSendingChannel::Email)
        }
    }

    fn failed(reason: &str, minutes: i64) -> ServerSendingOutcome {
        ServerSendingOutcome {
            at: at(minutes),
            ..ServerSendingOutcome::failure(ServerSendingChannel::Email, reason, None)
        }
    }

    fn slowed_down(minutes: i64) -> ServerSendingOutcome {
        ServerSendingOutcome {
            scope: ServerSendingFailureScope::Throttled,
            ..failed(SLOWER, minutes)
        }
    }

    fn refused(recipient: &str, minutes: i64) -> ServerSendingOutcome {
        let email = ServerSendingChannel::Email;
        let why = "550 5.1.1 User unknown";
        ServerSendingOutcome {
            at: at(minutes),
            ..ServerSendingOutcome::recipient_refusal(email, recipient, why, None)
        }
    }

    /// The entry of a channel after `outcomes`, each written only when it is news, and how many
    /// were.
    fn after(outcomes: impl IntoIterator<Item = ServerSendingOutcome>) -> (Entry, usize) {
        let mut entry = Entry::new();
        let mut written = 0;
        for outcome in outcomes {
            if is_news(&entry, &outcome) {
                entry = with_outcome(&entry, &outcome);
                written += 1;
            }
        }
        (entry, written)
    }

    #[test]
    fn a_channel_fails_since_its_first_refused_send_until_one_goes_out() {
        let coded = ServerSendingOutcome {
            error_code: Some("535".to_owned()),
            ..failed(REFUSED, 1)
        };
        let (entry, _) = after([went_out(0), coded]);
        assert_eq!(entry["status"], "failing");
        assert_eq!(entry["failingSince"], "2026-12-04T09:01:00.000Z");
        assert_eq!(entry["lastFailure"], REFUSED);
        assert_eq!(entry["errorCode"], "535");
        assert_eq!(entry["failureScope"], "server");
        assert_eq!(entry["lastWorkedAt"], "2026-12-04T09:00:00.000Z");

        // Another reason: still since the first, and without the code of the other.
        let entry = with_outcome(&entry, &failed("Mail server gone", 5));
        assert_eq!(entry["failingSince"], "2026-12-04T09:01:00.000Z");
        assert_eq!(entry["lastFailedAt"], "2026-12-04T09:05:00.000Z");
        assert_eq!(entry["lastFailure"], "Mail server gone");
        assert!(entry.get("errorCode").is_none());

        assert!(is_news(&entry, &went_out(6)));
        let entry = with_outcome(&entry, &went_out(6));
        assert_eq!(entry["status"], "working");
        assert_eq!(entry["lastSucceededAt"], "2026-12-04T09:06:00.000Z");
        for key in ["failingSince", "failureScope", "lastFailure", "errorCode"] {
            assert!(entry.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn a_busy_server_writes_a_handful_of_times_and_not_for_every_send() {
        assert_eq!(after((0..=180).map(went_out)).1, 4);
        assert_eq!(
            after((0..=180).map(|minutes| failed(REFUSED, minutes))).1,
            4
        );
        let (entry, _) = after([failed(REFUSED, 0)]);
        assert!(!is_news(&entry, &failed(REFUSED, 59)));
        assert!(is_news(&entry, &failed("Mail server gone", 1)));
    }

    #[test]
    fn a_provider_that_asks_for_fewer_messages_fails_once_that_has_lasted() {
        let (entry, written) = after((0..15).map(slowed_down));
        assert_eq!(written, 1);
        assert_eq!(entry["throttledSince"], "2026-12-04T09:00:00.000Z");
        assert!(entry.get("failingSince").is_none());

        assert!(is_news(&entry, &slowed_down(15)));
        let lasted = with_outcome(&entry, &slowed_down(15));
        assert_eq!(lasted["failingSince"], "2026-12-04T09:00:00.000Z");
        assert_eq!(lasted["lastFailure"], SLOWER);
        assert_eq!(lasted["failureScope"], "throttled");
        assert!(!is_news(&lasted, &slowed_down(16)));
        assert!(is_news(&lasted, &slowed_down(75)));

        // One that goes out in time ends it, also inside the hour.
        let (entry, written) = after([went_out(0), slowed_down(1), went_out(2)]);
        assert_eq!(written, 3);
        assert!(entry.get("throttledSince").is_none());
        // What fails already fails for the reason it did, and since then.
        let (entry, _) = after([failed(REFUSED, 0), slowed_down(1), slowed_down(70)]);
        assert_eq!(entry["failingSince"], "2026-12-04T09:00:00.000Z");
        assert_eq!(entry["failureScope"], "server");
    }

    #[test]
    fn a_refused_recipient_is_kept_and_the_channel_stays_as_it_was() {
        let (entry, _) = after([went_out(0), refused("gone@example.com", 1)]);
        assert_eq!(entry["status"], "working");
        assert!(entry.get("failingSince").is_none());
        let kept = recipient_refusals(&entry);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].recipient, "gone@example.com");
        assert_eq!(kept[0].at, "2026-12-04T09:01:00.000Z");
        // Nobody named: nothing is known.
        assert!(!is_news(&entry, &refused(" ", 2)));

        let to = |recipient: &str| ServerSendingOutcome {
            recipient: Some(recipient.to_owned()),
            ..went_out(3)
        };
        assert!(!is_news(&entry, &to("ada@example.com")));
        assert!(is_news(&entry, &to("Gone@Example.com")));
        let entry = with_outcome(&entry, &to("Gone@Example.com"));
        assert!(recipient_refusals(&entry).is_empty());

        let (entry, _) = after([failed(REFUSED, 0), refused("gone@example.com", 1)]);
        assert_eq!(entry["failingSince"], "2026-12-04T09:00:00.000Z");
        assert_eq!(entry["lastFailure"], REFUSED);
    }

    #[test]
    fn a_send_that_goes_out_ends_refused_credentials_and_nothing_else_of_a_check() {
        let checked = |entry: Value| entry.as_object().cloned().unwrap_or_default();
        let refused = checked(json!({
            "credentialsCheckedAt": "2026-12-04T08:00:00.000Z",
            "credentialsProblem": "Twilio error 20003: Twilio did not accept the account's credentials.",
            "credentialsFailingSince": "2026-12-03T09:00:00.000Z",
            "credentialsUnchecked": "Twilio could not be reached.",
        }));
        // One that fails leaves the refusal as it was.
        let failed = with_outcome(&refused, &failed("Twilio error 20003", 0));
        assert_eq!(
            failed["credentialsFailingSince"],
            "2026-12-03T09:00:00.000Z"
        );
        // One that goes out: the credentials work, and the next check is due at once.
        let sent = with_outcome(&failed, &went_out(1));
        assert_eq!(sent["status"], "working");
        for key in [
            "credentialsCheckedAt",
            "credentialsProblem",
            "credentialsFailingSince",
            "credentialsUnchecked",
        ] {
            assert!(sent.get(key).is_none(), "{key}");
        }
        // Without a refusal, a send leaves what the last check said.
        let unanswered = checked(json!({
            "credentialsCheckedAt": "2026-12-04T08:00:00.000Z",
            "credentialsUnchecked": "Twilio could not be reached.",
        }));
        let sent = with_outcome(&unanswered, &went_out(1));
        assert_eq!(sent["credentialsCheckedAt"], "2026-12-04T08:00:00.000Z");
        assert_eq!(sent["credentialsUnchecked"], "Twilio could not be reached.");
    }

    #[test]
    fn a_message_that_was_only_taken_ends_nothing_of_those_that_did_not_arrive() {
        let sms = ServerSendingChannel::Sms;
        let kind = DeliveryFailureKind::Sender;
        let (mut entry, _) = after([went_out(0)]);
        for minutes in 1..=5 {
            let report = ServerDeliveryReport {
                at: at(minutes),
                ..ServerDeliveryReport::not_delivered(sms, kind, "Twilio error 30034")
            };
            entry = delivery_health::with_report(&entry, &report, None);
        }
        assert!(!is_news(&entry, &went_out(30)));
        let taken = with_outcome(&entry, &went_out(61));
        for key in [
            "deliveryFailures",
            "deliveryFailingSince",
            "lastDeliveryFailure",
            "lastDeliveryFailedAt",
        ] {
            assert!(entry.get(key).is_some(), "{key}");
            assert_eq!(taken.get(key), entry.get(key), "{key}");
        }
    }

    /// The health of the server's channels, and what changes with every write of the row.
    async fn stored(pool: &PgPool) -> Result<(Value, String), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT COALESCE("serverSendingHealth", '{}'), xmin::text FROM "GlobalConfig"
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_one(pool)
        .await
    }

    /// A server with an account of its own at Twilio.
    async fn server_with_twilio(pool: &PgPool, account: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "twilioAccountSID", "twilioAuthToken",
                   "twilioPrimaryPhoneNumber")
               VALUES ($1, 1, $2, 'token', '+14155550100')
               ON CONFLICT ("_id") DO UPDATE SET "twilioAccountSID" = $2,
                   "twilioAuthToken" = 'token', "twilioPrimaryPhoneNumber" = '+14155550100'"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(account)
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn what_is_learned_is_kept_by_channel_with_its_settings_and_only_when_it_is_news(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", "a-secret-of-this-server")]);
        let on = |channel, outcome| ServerSendingOutcome { channel, ..outcome };
        let (sms, call) = (ServerSendingChannel::Sms, ServerSendingChannel::Call);
        let went = on(sms, went_out(0));
        // Without a row for the settings there is nowhere to write.
        sqlx::query(r#"DELETE FROM "GlobalConfig""#)
            .execute(&pool)
            .await?;
        write_down(&pool, &env, Learned::Sent(&went)).await?;

        server_with_twilio(&pool, "AC-first").await?;
        write_down(&pool, &env, Learned::Sent(&went)).await?;
        let refused = on(call, failed("Twilio error 21216", 1));
        write_down(&pool, &env, Learned::Sent(&refused)).await?;
        let (health, written) = stored(&pool).await?;
        assert_eq!(health["sms"]["status"], "working");
        assert_eq!(health["call"]["lastFailure"], "Twilio error 21216");
        let first = mark_of_settings(&pool, &env, sms).await?;
        assert!(first.is_some());
        assert_eq!(health["sms"][SETTINGS_MARK].as_str(), first.as_deref());

        for same in [on(sms, went_out(59)), refused.clone()] {
            write_down(&pool, &env, Learned::Sent(&same)).await?;
        }
        assert_eq!(stored(&pool).await?.1, written);

        // With another account, what the first one showed says nothing.
        server_with_twilio(&pool, "AC-second").await?;
        let off = ServerDeliveryReport {
            recipient: Some("+14155550123".to_owned()),
            at: at(2),
            ..ServerDeliveryReport::not_delivered(
                call,
                DeliveryFailureKind::Unclear,
                "The call could not be connected, and Twilio gave no error code.",
            )
        };
        write_down(&pool, &env, Learned::Reported(&off)).await?;
        let (health, _) = stored(&pool).await?;
        assert!(health["call"].get("failingSince").is_none());
        let failures = health["call"]["deliveryFailures"].as_array();
        assert_eq!(failures.map(Vec::len), Some(1));
        let key = health["call"]["deliveryFailures"][0]["recipientKey"].as_str();
        assert_eq!(key, Some(recipient_key("+14155550123", &env).as_str()));
        assert!(!health.to_string().contains("+14155550123"));
        assert_ne!(health["call"][SETTINGS_MARK], health["sms"][SETTINGS_MARK]);
        Ok(())
    }

    #[tokio::test]
    async fn what_was_learned_with_other_settings_is_forgotten_when_the_server_starts() -> TestResult
    {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        server_with_twilio(&pool, "AC-saved").await?;
        let secret = ("ENCRYPTION_SECRET", "a-secret-of-this-server");
        let saved = EnvSource::from_pairs([secret]);
        let set = EnvSource::from_pairs([
            secret,
            ("GLOBAL_TWILIO_ACCOUNT_SID", "AC-variables"),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "token"),
            ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+14155550111"),
        ]);
        let failing = |mark: Option<String>| {
            let mut entry = json!({ "deliveryFailingSince": "2026-12-04T09:00:00.000Z" });
            if let Some(mark) = mark {
                entry[SETTINGS_MARK] = json!(mark);
            }
            entry
        };
        let of = |env: EnvSource, channel| {
            let pool = pool.clone();
            async move { mark_of_settings(&pool, &env, channel).await }
        };
        let put = |health: Value| {
            let pool = pool.clone();
            async move {
                sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $1"#)
                    .bind(health)
                    .execute(&pool)
                    .await
            }
        };
        let sms = ServerSendingChannel::Sms;
        let health = json!({
            // Learned with the saved account, from before there were marks.
            "sms": failing(None),
            "call": failing(of(saved.clone(), sms).await?),
            "email": failing(None),
            "push": failing(None),
            "whatsapp": failing(None),
        });

        // The server starts with the settings it had: nothing is forgotten, and all is marked.
        put(health.clone()).await?;
        forget_what_other_settings_showed(&pool, &saved).await?;
        let (kept, written) = stored(&pool).await?;
        assert_eq!(kept["sms"], failing(of(saved.clone(), sms).await?));
        assert_eq!(kept["call"], health["call"]);
        assert_eq!(kept["whatsapp"], health["whatsapp"]);
        for channel in ["email", "push"] {
            assert_eq!(
                kept[channel]["deliveryFailingSince"], health[channel]["deliveryFailingSince"],
                "{channel}"
            );
            assert!(kept[channel][SETTINGS_MARK].is_string(), "{channel}");
        }
        forget_what_other_settings_showed(&pool, &saved).await?;
        assert_eq!(stored(&pool).await?.1, written);

        // It starts with another account: SMS and calls are untested again, and nothing else is.
        for before in [health, kept.clone()] {
            put(before).await?;
            forget_what_other_settings_showed(&pool, &set).await?;
            let (left, _) = stored(&pool).await?;
            assert!(left.get("sms").is_none() && left.get("call").is_none());
            assert_eq!(left["email"], kept["email"]);
            assert_eq!(left["push"], kept["push"]);
        }
        Ok(())
    }
}
