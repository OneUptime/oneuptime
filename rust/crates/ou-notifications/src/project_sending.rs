//! How a project's own senders do: the account with a phone provider (`ProjectCallSMSConfig`) and
//! the mail server (`ProjectSMTPConfig`) that its messages go out through (Node's
//! `ProjectSendingHealth` and `ProjectSendingStatus`).
//!
//! What its messages taught is kept on the sender in parts: its SMS, its calls, and the account,
//! which stops both when the provider refuses it; or its email. A part is kept by the rules of
//! the server's own channels (`crate::sending_health`): written when it is news, and the same
//! again after an hour. One recipient who is refused says nothing of the sender. What passes by
//! itself, a provider that is busy, fails or does not answer, makes the sender fail only once it
//! has lasted: one that sends a page a week would otherwise count as failing for that week. The
//! project's owners are told once each time it starts to fail: that they are owed it is written
//! down with it (`crate::project_notices`).

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::another_try::AnotherTry;
use crate::email_service::EmailSendError;
use crate::project_notices::FailingSenderNotice;
use crate::project_sender_notice::FailingNotice;
use crate::router::alt_callbacks::{parse_telephony_provider_kind, provider_kind_db_name};
use crate::sending_entry::{read_date, Entry};
use crate::sending_health::{
    is_news, is_set, with_outcome, ServerSendingChannel,
    ServerSendingFailureScope::{self, Recipient, Server, Throttled},
    ServerSendingOutcome,
};
use crate::voice_sms::{TelephonyError, TelephonyProviderKind};
use crate::whose_failure::FailedSend;

/// The part of a phone provider's account itself.
const ACCOUNT: &str = "account";

/// The longest code read: Twilio's have five digits.
const LONGEST_CODE: usize = 32;

/// The providers that SMS and calls have the same credentials with, as their errors name them.
const ONE_ACCOUNT_FOR_BOTH: [&str; 5] = ["Twilio", "Telnyx", "Plivo", "AzureAcs", "Gateway"];

/// What a project sends through a sender of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectMessage {
    Email,
    Sms,
    Call,
}

impl ProjectMessage {
    /// The server's channel of such messages, which its part has the name and the rules of.
    const fn channel(self) -> ServerSendingChannel {
        match self {
            Self::Email => ServerSendingChannel::Email,
            Self::Sms => ServerSendingChannel::Sms,
            Self::Call => ServerSendingChannel::Call,
        }
    }

    /// The table of the senders of such messages.
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Email => "ProjectSMTPConfig",
            Self::Sms | Self::Call => "ProjectCallSMSConfig",
        }
    }
}

/// Why a message through a project's own sender was not taken, and whose that is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFailure {
    scope: ServerSendingFailureScope,
    /// The provider's words.
    said: String,
    /// Twilio's code, which says more than its words do.
    code: Option<String>,
    /// The provider refused the account itself, so SMS and calls fail alike.
    is_of_account: bool,
}

impl ProjectFailure {
    /// An SMS or a call.
    pub fn of_telephony(error: &TelephonyError) -> Self {
        let FailedSend { scope, code, .. } = FailedSend::of_telephony(error);
        let is_signed_out = matches!(error, TelephonyError::Provider { provider, status_code: 401, .. }
            if ONE_ACCOUNT_FOR_BOTH.contains(&provider.as_str()));
        let said = error.to_string();
        Self {
            scope: once_it_lasts(scope, error.another_try(), &said),
            said,
            is_of_account: is_signed_out || matches!(code.as_deref(), Some("20003" | "20005")),
            code,
        }
    }

    /// An email `from` this address, for the reason its log gives.
    pub(crate) fn of_email(error: &EmailSendError, from: &str, why: &str) -> Self {
        let FailedSend { scope, why, code } = FailedSend::of_email(error, from, why);
        Self {
            scope: once_it_lasts(scope, error.another_try(), &why),
            said: why,
            code,
            is_of_account: false,
        }
    }
}

/// Whose a failure is: of a sender's own that pass by themselves, only the ones that last count
/// against it. A certificate that is not accepted does not pass.
fn once_it_lasts(
    scope: ServerSendingFailureScope,
    another_try: AnotherTry,
    said: &str,
) -> ServerSendingFailureScope {
    let passes = another_try.is_due() && !said.contains("certificate");
    if scope == Server && passes {
        Throttled
    } else {
        scope
    }
}

/// How one message through a project's own sender went.
#[derive(Debug, Clone)]
pub struct ProjectSendingOutcome {
    pub project_id: Uuid,
    /// The configuration it went through.
    pub sender_id: Uuid,
    pub message: ProjectMessage,
    /// Why it was not taken. None for one that went out.
    pub failed: Option<ProjectFailure>,
    pub at: DateTime<Utc>,
}

impl ProjectSendingOutcome {
    /// As the server's own channels are told of a message.
    fn as_servers(&self) -> ServerSendingOutcome {
        let channel = self.message.channel();
        let outcome = match &self.failed {
            None => ServerSendingOutcome::success(channel),
            Some(failed) => ServerSendingOutcome {
                scope: failed.scope,
                ..ServerSendingOutcome::failure(channel, failed.said.as_str(), failed.code.clone())
            },
        };
        ServerSendingOutcome {
            at: self.at,
            ..outcome
        }
    }

    /// The parts it says something of. One that goes out does so of the account too, when that
    /// was refused or too busy.
    fn parts(&self, health: &Map<String, Value>) -> Vec<&'static str> {
        let own = self.message.channel().key();
        match &self.failed {
            Some(failed) if failed.is_of_account => vec![ACCOUNT],
            Some(_) => vec![own],
            None => {
                let account = entry_of(health, ACCOUNT);
                let ends = is_set(&account, "failingSince") || is_set(&account, "throttledSince");
                [Some(own), ends.then_some(ACCOUNT)]
                    .into_iter()
                    .flatten()
                    .collect()
            }
        }
    }

    /// What is kept of the sender after it. None when it is no news.
    fn added_to(&self, health: &Map<String, Value>) -> Option<Map<String, Value>> {
        let outcome = self.as_servers();
        let parts = self.parts(health);
        let is_news = parts
            .iter()
            .any(|part| is_news(&entry_of(health, part), &outcome));
        if !is_news || outcome.scope == Recipient {
            return None;
        }
        let mut next = Map::new();
        for part in [ACCOUNT, "sms", "call", "email"] {
            if parts.contains(&part) {
                let entry = with_outcome(&entry_of(health, part), &outcome);
                next.insert(part.to_owned(), Value::Object(entry));
            } else if let Some(entry) = health.get(part) {
                next.insert(part.to_owned(), entry.clone());
            }
        }
        Some(next)
    }
}

fn entry_of(health: &Map<String, Value>, part: &str) -> Entry {
    let entry = health.get(part).and_then(Value::as_object);
    entry.cloned().unwrap_or_default()
}

// ============================================================================
// What a sender fails to send
// ============================================================================

/// What a failing sender of a project's does not send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    SmsAndCalls,
    Sms,
    Calls,
    Email,
}

impl Stopped {
    /// As the findings of Setup Health name it (`ProjectTwilioFailing`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SmsAndCalls => "sms_and_calls",
            Self::Sms => "sms",
            Self::Calls => "calls",
            Self::Email => "email",
        }
    }
}

/// How a project's sender fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingSender {
    pub stopped: Stopped,
    /// Since when: the longest of what stopped.
    pub since: DateTime<Utc>,
    /// Why the latest message was not taken, as the provider said it.
    pub said: Option<String>,
    /// The provider's code for it, when it gave one.
    pub code: Option<String>,
}

impl FailingSender {
    /// An account with a phone provider that is `used_for` SMS, calls or both, by its
    /// `sendingHealth`. None while it does not fail.
    pub fn of_account(health: Option<&Value>, used_for: Option<&str>) -> Option<Self> {
        let failing = failing_parts(health, &[ACCOUNT, "sms", "call"]);
        let fails = |part| failing.iter().any(|(name, _)| *name == part);
        let stopped = match used_for {
            Some("SMS only") if fails(ACCOUNT) => Stopped::Sms,
            Some("Calls only") if fails(ACCOUNT) => Stopped::Calls,
            _ if fails(ACCOUNT) || (fails("sms") && fails("call")) => Stopped::SmsAndCalls,
            _ if fails("sms") => Stopped::Sms,
            _ => Stopped::Calls,
        };
        Self::of(stopped, &failing)
    }

    /// A mail server.
    pub fn of_mail_server(health: Option<&Value>) -> Option<Self> {
        Self::of(Stopped::Email, &failing_parts(health, &["email"]))
    }

    fn of(stopped: Stopped, failing: &[(&str, &Entry)]) -> Option<Self> {
        let date = |entry: &Entry, key| read_date(entry.get(key));
        let since = failing
            .iter()
            .filter_map(|(_, it)| date(it, "failingSince"));
        let since = since.min()?;
        // Of parts that failed at the same moment the last one named says why.
        let latest = failing
            .iter()
            .max_by_key(|(_, entry)| date(entry, "lastFailedAt"));
        let text = |key| latest.and_then(|(_, entry)| text_of(entry.get(key)?));
        Some(Self {
            stopped,
            since,
            said: text("lastFailure"),
            code: text("errorCode").filter(|code| code.len() <= LONGEST_CODE),
        })
    }
}

/// Those of `parts` that fail.
fn failing_parts<'a>(
    health: Option<&'a Value>,
    parts: &[&'static str],
) -> Vec<(&'static str, &'a Entry)> {
    let entries = parts
        .iter()
        .filter_map(|part| Some((*part, health?.get(part)?.as_object()?)));
    entries
        .filter(|(_, entry)| is_set(entry, "failingSince"))
        .collect()
}

/// A kept text, or a kept number as one.
fn text_of(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// Whether a sender with this `sendingHealth` fails to send such messages.
pub(crate) fn cannot_send(health: Option<&Value>, message: ProjectMessage) -> bool {
    !failing_parts(health, &[ACCOUNT, message.channel().key()]).is_empty()
}

// ============================================================================
// Writing it down
// ============================================================================

fn as_health(stored: Option<Value>) -> Map<String, Value> {
    match stored {
        Some(Value::Object(health)) => health,
        _ => Map::new(),
    }
}

/// Writes down how a message through a project's own sender went, when that is news, and that the
/// project's owners are owed it when the sender starts to fail.
pub async fn record_project_sending_outcome(
    pool: &PgPool,
    outcome: &ProjectSendingOutcome,
) -> Result<(), sqlx::Error> {
    // A refused recipient is on the log of their message, and most others are no news: nothing
    // is locked for them.
    let failed = outcome.failed.as_ref();
    if failed.is_some_and(|failed| failed.scope == Recipient) || !is_news_to(pool, outcome).await? {
        return Ok(());
    }
    write_down(pool, outcome).await
}

/// Whether `outcome` changes what its sender is known by. It does not for one that is gone, or
/// another project's.
async fn is_news_to(pool: &PgPool, outcome: &ProjectSendingOutcome) -> Result<bool, sqlx::Error> {
    let table = outcome.message.table();
    let sql = format!(
        r#"SELECT "sendingHealth" FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let known: Option<Option<Value>> = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(outcome.sender_id)
        .bind(outcome.project_id)
        .fetch_optional(pool)
        .await?;
    Ok(known.is_some_and(|known| outcome.added_to(&as_health(known)).is_some()))
}

/// A project's own sender, as its row has it.
pub(crate) struct SenderRow {
    project_id: Uuid,
    name: String,
    /// The phone provider it is of, or "SMTP".
    kind: &'static str,
    /// What an account with a phone provider is used for. None for a mail server.
    used_for: Option<String>,
    is_mail_server: bool,
    health: Map<String, Value>,
    /// Whether the project's owners were told that it fails.
    is_told: bool,
}

impl SenderRow {
    /// The sender of `notice`, with its row locked until the transaction that `connection` is in
    /// is over. None for one that is gone.
    pub(crate) async fn lock(
        connection: &mut PgConnection,
        notice: FailingSenderNotice,
    ) -> Result<Option<Self>, sqlx::Error> {
        let (table, is_mail_server) = (notice.table(), notice.is_mail_server);
        let columns = if is_mail_server {
            ""
        } else {
            r#", "usedFor", "providerType""#
        };
        let sql = format!(
            r#"SELECT "projectId", COALESCE("name", '') AS "name", "sendingHealth",
                      COALESCE("failingNoticeSentToOwners", FALSE) AS "isTold"{columns}
               FROM "{table}"
               WHERE "_id" = $1 AND "projectId" IS NOT NULL AND "deletedAt" IS NULL
               FOR UPDATE"#
        );
        let sender = sqlx::query(AssertSqlSafe(sql))
            .bind(notice.sender_id)
            .fetch_optional(connection)
            .await?;
        let Some(sender) = sender else {
            return Ok(None);
        };
        let (kind, used_for) = if is_mail_server {
            ("SMTP", None)
        } else {
            let provider: Option<String> = sender.try_get("providerType")?;
            let provider = provider.as_deref().and_then(parse_telephony_provider_kind);
            let kind = provider_kind_db_name(provider.unwrap_or(TelephonyProviderKind::Twilio));
            (kind, sender.try_get("usedFor")?)
        };
        Ok(Some(Self {
            project_id: sender.try_get("projectId")?,
            name: sender.try_get("name")?,
            kind,
            used_for,
            is_mail_server,
            health: as_health(sender.try_get("sendingHealth")?),
            is_told: sender.try_get("isTold")?,
        }))
    }

    /// What its owners are told of it, while it fails.
    pub(crate) fn failing_notice(self) -> Option<FailingNotice> {
        let health = Value::Object(self.health);
        let failing = if self.is_mail_server {
            FailingSender::of_mail_server(Some(&health))
        } else {
            FailingSender::of_account(Some(&health), self.used_for.as_deref())
        };
        Some(FailingNotice {
            project_id: self.project_id,
            config: self.name,
            kind: self.kind,
            failing: failing?,
        })
    }
}

/// Writes `outcome` down, with the sender's row locked: another message may have written the same
/// meanwhile. With it is written that the project's owners are owed the news of a sender that
/// fails, unless they were told since it started to.
async fn write_down(pool: &PgPool, outcome: &ProjectSendingOutcome) -> Result<(), sqlx::Error> {
    let notice = FailingSenderNotice {
        sender_id: outcome.sender_id,
        is_mail_server: outcome.message == ProjectMessage::Email,
    };
    let mut tx = pool.begin().await?;
    let sender = SenderRow::lock(&mut tx, notice).await?;
    let Some(mut sender) = sender.filter(|sender| sender.project_id == outcome.project_id) else {
        return Ok(());
    };
    let Some(health) = outcome.added_to(&sender.health) else {
        return Ok(());
    };
    sender.health = health.clone();
    let was_told = sender.is_told;
    let fails_since = sender.failing_notice().map(|news| news.failing.since);
    // One that works again is told of anew when it fails the next time.
    let is_told = was_told && fails_since.is_some();
    let table = notice.table();
    let sql = format!(
        r#"UPDATE "{table}"
           SET "sendingHealth" = $2, "failingNoticeSentToOwners" = $3
           WHERE "_id" = $1"#
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(outcome.sender_id)
        .bind(Value::Object(health))
        .bind(is_told)
        .execute(&mut *tx)
        .await?;
    if let Some(since) = fails_since.filter(|_| !is_told) {
        notice.owed_since(since).write_on(&mut tx).await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ProjectMessage::{Call, Email, Sms},
        *,
    };
    use crate::email::{EmailError, NO_RECIPIENT_TAKEN};

    fn at(minutes: i64) -> DateTime<Utc> {
        // 4 December 2026, 9:00 UTC.
        DateTime::from_timestamp(1_796_374_800 + minutes * 60, 0).unwrap_or_default()
    }

    fn phone(provider: &str, status_code: u16, message: &str) -> ProjectFailure {
        ProjectFailure::of_telephony(&TelephonyError::Provider {
            provider: provider.to_owned(),
            status_code,
            message: message.to_owned(),
        })
    }

    fn twilio(status_code: u16, code: u32, said: &str) -> ProjectFailure {
        let answer = json!({ "code": code, "message": said });
        phone("Twilio", status_code, &answer.to_string())
    }

    fn mail(error: EmailError) -> ProjectFailure {
        let error = EmailSendError::Mail(error);
        ProjectFailure::of_email(&error, "alerts@example.com", &error.to_string())
    }

    fn mail_server(step: &str, answer: &str) -> ProjectFailure {
        mail(EmailError::Smtp {
            response_code: answer.get(..3).and_then(|code| code.parse().ok()),
            response: answer.to_owned(),
            message: format!("{step}: {answer}"),
            refused_inline_images: false,
        })
    }

    /// What is kept of a sender after the messages of these minutes, and how often it was written.
    fn after<'a>(
        messages: impl IntoIterator<Item = (i64, ProjectMessage, Option<&'a ProjectFailure>)>,
    ) -> (Value, usize) {
        let mut health = Map::new();
        let mut written = 0;
        for (minutes, message, failed) in messages {
            let outcome = ProjectSendingOutcome {
                project_id: Uuid::nil(),
                sender_id: Uuid::nil(),
                message,
                failed: failed.cloned(),
                at: at(minutes),
            };
            if let Some(next) = outcome.added_to(&health) {
                health = next;
                written += 1;
            }
        }
        (Value::Object(health), written)
    }

    /// Since when the sender fails to send such messages.
    fn failing_since(health: &Value, message: ProjectMessage) -> Option<DateTime<Utc>> {
        let failing = match message {
            Email => FailingSender::of_mail_server(Some(health)),
            Sms | Call => FailingSender::of_account(Some(health), None),
        };
        assert_eq!(failing.is_some(), cannot_send(Some(health), message));
        Some(failing?.since)
    }

    #[test]
    fn a_refused_account_stops_sms_and_calls_until_one_of_them_goes_out() {
        for refused in [
            twilio(401, 20003, "Authenticate"),
            twilio(403, 20005, "Account is not active"),
            phone("Twilio", 401, "Unauthorized"),
            phone(
                "Telnyx",
                401,
                "Telnyx returned HTTP 401: 10009 - Authentication failed.",
            ),
        ] {
            let (health, _) = after([(0, Sms, Some(&refused))]);
            for (used_for, stopped) in [
                (None, Stopped::SmsAndCalls),
                (Some("Calls and SMS"), Stopped::SmsAndCalls),
                (Some("SMS only"), Stopped::Sms),
                (Some("Calls only"), Stopped::Calls),
            ] {
                let expected = FailingSender {
                    stopped,
                    since: at(0),
                    said: Some(refused.said.clone()),
                    code: refused.code.clone(),
                };
                let failing = FailingSender::of_account(Some(&health), used_for);
                assert_eq!(failing, Some(expected));
            }
            assert_eq!(failing_since(&health, Call), Some(at(0)));
            for message in [Sms, Call] {
                let (health, _) = after([(0, Sms, Some(&refused)), (1, message, None)]);
                assert_eq!(failing_since(&health, Sms), None, "{health}");
                assert_eq!(failing_since(&health, Call), None, "{health}");
            }
        }
    }

    #[test]
    fn a_refused_number_or_address_is_no_news() {
        let password = mail_server(
            "Invalid login",
            "535 5.7.8 Authentication credentials invalid",
        );
        let account = twilio(401, 20003, "Authenticate");
        for (message, refused, fails) in [
            (
                Sms,
                twilio(400, 21211, "The 'To' number is not a valid phone number."),
                &account,
            ),
            (
                Call,
                twilio(400, 21214, "'To' phone number cannot be reached"),
                &account,
            ),
            (
                Sms,
                twilio(400, 21610, "Attempt to send to unsubscribed recipient"),
                &account,
            ),
            (
                Email,
                mail_server(NO_RECIPIENT_TAKEN, "550 5.1.1 No such user"),
                &password,
            ),
        ] {
            for before in [
                None,
                Some((0, message, None)),
                Some((0, message, Some(fails))),
            ] {
                let as_before = after(before);
                let refused = (90, message, Some(&refused));
                assert_eq!(after(before.into_iter().chain([refused])), as_before);
            }
        }
    }

    #[test]
    fn what_passes_by_itself_counts_once_it_has_lasted() {
        let no_answer = "The provider did not answer.".to_owned();
        for (message, failed) in [
            (Sms, twilio(429, 20429, "Too Many Requests")),
            (Sms, twilio(500, 20500, "Internal Server Error")),
            (Call, phone("Twilio", 503, "down")),
            (Call, phone("Telnyx", 502, "Telnyx returned HTTP 502.")),
            (
                Sms,
                ProjectFailure::of_telephony(&TelephonyError::NotReached(no_answer.clone())),
            ),
            (
                Call,
                ProjectFailure::of_telephony(&TelephonyError::Transport(no_answer.clone())),
            ),
            (
                Email,
                mail_server(
                    NO_RECIPIENT_TAKEN,
                    "421 4.7.0 Try again later, closing connection.",
                ),
            ),
            (
                Email,
                mail(EmailError::Transport(
                    "connect ECONNREFUSED 192.0.2.5:587".to_owned(),
                )),
            ),
            (Email, mail(EmailError::Unanswered(no_answer))),
        ] {
            let failed = Some(&failed);
            let since = |minutes: &[i64]| {
                let messages = minutes.iter().map(|minutes| (*minutes, message, failed));
                failing_since(&after(messages).0, message)
            };
            assert_eq!(since(&[0]), None, "{failed:?}");
            assert_eq!(since(&[0, 14]), None, "{failed:?}");
            assert_eq!(since(&[0, 14, 15]), Some(at(0)), "{failed:?}");

            // One that goes out ends it.
            let one_went_out = [
                (0, message, failed),
                (10, message, None),
                (20, message, failed),
            ];
            assert_eq!(
                failing_since(&after(one_went_out).0, message),
                None,
                "{failed:?}"
            );
        }
    }

    #[test]
    fn what_does_not_pass_counts_at_once_for_what_it_stops() {
        let number = twilio(400, 21606, "The From phone number is not SMS-capable.");
        let (health, _) = after([(0, Sms, Some(&number)), (1, Call, None)]);
        let failing = FailingSender::of_account(Some(&health), None);
        assert_eq!(failing.map(|failing| failing.stopped), Some(Stopped::Sms));
        assert!(!cannot_send(Some(&health), Call));

        let calls = twilio(400, 21210, "The source phone number is not verified.");
        let (health, _) = after([(0, Sms, Some(&number)), (5, Call, Some(&calls))]);
        let failing = FailingSender::of_account(Some(&health), Some("Calls and SMS"));
        // Since the first of them, and with the words of the last.
        assert_eq!(
            failing,
            Some(FailingSender {
                stopped: Stopped::SmsAndCalls,
                since: at(0),
                said: Some(calls.said),
                code: Some("21210".to_owned()),
            })
        );

        for failed in [
            mail_server(
                "Invalid login",
                "535 5.7.8 Authentication credentials invalid",
            ),
            mail(EmailError::Transport(
                "invalid peer certificate: Expired".to_owned(),
            )),
        ] {
            let (health, _) = after([(0, Email, Some(&failed))]);
            assert_eq!(
                FailingSender::of_mail_server(Some(&health)),
                Some(FailingSender {
                    stopped: Stopped::Email,
                    since: at(0),
                    said: Some(failed.said),
                    code: None,
                })
            );
        }
    }

    #[test]
    fn the_same_news_is_written_once_an_hour() {
        let refused = twilio(401, 20003, "Authenticate");
        for failed in [None, Some(&refused)] {
            let in_an_hour = (0..60).map(|minutes| (minutes, Sms, failed));
            assert_eq!(after(in_an_hour).1, 1);
            let in_three = (0..=180).map(|minutes| (minutes, Sms, failed));
            assert_eq!(after(in_three).1, 4);
        }
        // Other words or another code are news at once, and so is the first that goes out.
        for other in [
            twilio(401, 20003, "Test credentials cannot be used"),
            twilio(401, 20005, "Authenticate"),
        ] {
            let messages = [
                (0, Sms, Some(&refused)),
                (1, Sms, Some(&other)),
                (2, Call, None),
            ];
            assert_eq!(after(messages).1, 3);
        }
    }

    #[test]
    fn what_node_kept_is_read() {
        let kept = json!({
            "account": {
                "lastSucceededAt": null, "lastFailedAt": "2026-12-04T09:00:00.000Z",
                "failingSince": "2026-12-04T09:00:00.000Z", "lastFailure": " Authenticate ",
                "errorCode": 20003,
            },
            "sms": "not an entry",
            "somethingElse": { "failingSince": "2026-12-04T09:00:00.000Z" },
        });
        assert_eq!(
            FailingSender::of_account(Some(&kept), None),
            Some(FailingSender {
                stopped: Stopped::SmsAndCalls,
                since: at(0),
                said: Some("Authenticate".to_owned()),
                code: Some("20003".to_owned()),
            })
        );
        let went_out = ProjectSendingOutcome {
            project_id: Uuid::nil(),
            sender_id: Uuid::nil(),
            message: Sms,
            failed: None,
            at: at(1),
        };
        let kept = went_out.added_to(&as_health(Some(kept)));
        let parts: Vec<_> = kept
            .iter()
            .flatten()
            .map(|(part, _)| part.as_str())
            .collect();
        assert_eq!(parts, ["account", "sms"]);
        assert!(!cannot_send(kept.map(Value::Object).as_ref(), Call));

        for nothing in [json!(null), json!("text"), json!([]), json!(3), json!({})] {
            assert_eq!(FailingSender::of_account(Some(&nothing), None), None);
            assert_eq!(FailingSender::of_mail_server(Some(&nothing)), None);
        }
    }
}
