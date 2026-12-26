//! Whether the providers still take the server's own credentials, asked without sending
//! anything (#12949): Node's `ServerCredentialsCheck` (what a check found, and when the next is
//! due), `ServerCredentialsChecks` (one read-only request per provider) and
//! `ServerSendingStatus.recordCredentialsCheck` (what is written down).
//!
//! A channel's state changed only when something was sent, so on a quiet server a rotated
//! Twilio auth token, a suspended Twilio account, a revoked Telegram bot token or an expired
//! Meta access token read "Working" until the page that failed. So each of the server's own
//! channels is asked about once a day, within minutes of its settings being saved (a save
//! forgets what the channel remembered), and every hour while a check finds its credentials
//! refused or cannot tell.
//!
//! What a check finds is kept on the channel's entry in `GlobalConfig.serverSendingHealth`,
//! apart from what its sends found:
//!
//! - `credentialsCheckedAt`: when the check last ran;
//! - `credentialsProblem`: what the provider said when it refused the credentials or the
//!   account, in its words, while it does: the channel is failing;
//! - `credentialsFailingSince`: since when it has;
//! - `credentialsUnchecked`: why the last check could not tell - the provider was not reached,
//!   or failed itself. It says nothing of the channel.
//!
//! A check that passed is never a message that went out: `lastSucceededAt` is left as it was,
//! so a channel nobody has tested stays untested. A send that goes out ends a refusal
//! ([`with_sent`]): the credentials work.
//!
//! Refused is only what says the credentials or the account are refused - a 401, a suspended
//! account. A provider that fails itself or is not reached says nothing of the channel: whether
//! this server can reach a provider at all is what Admin Health's Network check answers. A
//! provider's words are scrubbed of the credentials before they are kept.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_config::EnvSource;
// What Meta's codes mean: the Delivery page's words too, kept below every sender.
use ou_delivery_ledger::reason::WHATSAPP_CODE_MEANINGS;
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::ACCEPT;
use reqwest::RequestBuilder;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::email::HttpMailApi;
use crate::email_providers::encode_uri_component;
use crate::messaging_push::{non_redirecting_client, WHATSAPP_GRAPH_API_VERSION};
use crate::sending_entry::{iso, read_date};
use crate::sending_health::{entry_for, put_entry, ServerSendingChannel};
use crate::sending_settings::mark_of_settings;
use crate::twilio_errors::describe_twilio_code;
use crate::voice_sms::server_twilio_http_client;

/// How long after a check the next one is due: a day, less the hour a check may come late by,
/// so the credentials are never more than a day from their last check
/// (`SERVER_CREDENTIALS_CHECK_INTERVAL_MS`).
pub const SERVER_CREDENTIALS_CHECK_INTERVAL_MS: i64 = 23 * 60 * 60 * 1000;

/// How long after a check that found the credentials refused, or could not tell, the next one
/// is due: an hour, so a fix made at the provider shows within one
/// (`SERVER_CREDENTIALS_RECHECK_INTERVAL_MS`).
pub const SERVER_CREDENTIALS_RECHECK_INTERVAL_MS: i64 = 60 * 60 * 1000;

/// The longest reason kept: a provider's answer can be long
/// (`MAX_SERVER_CREDENTIALS_REASON_LENGTH`).
pub const MAX_SERVER_CREDENTIALS_REASON_LENGTH: usize = 500;

/// How long one check may take (`SERVER_CREDENTIALS_CHECK_TIMEOUT_MS`).
pub const SERVER_CREDENTIALS_CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// Where each check asks, on the hosts Admin Health's Network check tries
/// (`NetworkCheckTargets`).
pub const TWILIO_API_URL: &str = "https://api.twilio.com";
/// Telegram's Bot API.
pub const TELEGRAM_API_URL: &str = "https://api.telegram.org";
/// Meta's Graph API, which WhatsApp's messages go out through.
pub const WHATSAPP_API_URL: &str = "https://graph.facebook.com";

const DEFAULT_REFUSED_REASON: &str = "The provider refused the credentials.";

const DEFAULT_UNCHECKED_REASON: &str = "The provider did not answer.";

/// What to look at when a provider was not reached.
pub(crate) const NETWORK_CHECK_HINT: &str =
    "Run the Network check on Admin Health to see whether this server can reach it.";

/// Meta's codes that refuse the token or the account itself: a token not valid or expired
/// (190, and 102 for an expired session), the account blocked (368) or locked (131031), a
/// payment problem (131042).
const WHATSAPP_REFUSAL_CODES: [&str; 5] = ["190", "102", "368", "131031", "131042"];

const CHECKED_AT: &str = "credentialsCheckedAt";
const PROBLEM: &str = "credentialsProblem";
const FAILING_SINCE: &str = "credentialsFailingSince";
const UNCHECKED: &str = "credentialsUnchecked";

/// What one check found (`ServerCredentialsCheckResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsCheckResult {
    /// The provider took the credentials, and the account may send.
    Accepted,
    /// It refused them, or the account is suspended or closed.
    Refused,
    /// The check could not tell.
    Unchecked,
}

impl CredentialsCheckResult {
    /// As Node words it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Refused => "refused",
            Self::Unchecked => "unchecked",
        }
    }
}

/// What one check found, and what the provider said (refused) or why the check could not tell
/// (unchecked) (`ServerCredentialsCheckOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialsCheckOutcome {
    /// Taken, refused, or could not tell.
    pub result: CredentialsCheckResult,
    /// The provider's words, or why the check could not tell.
    pub reason: Option<String>,
}

impl CredentialsCheckOutcome {
    /// The provider took the credentials.
    pub fn accepted() -> Self {
        Self {
            result: CredentialsCheckResult::Accepted,
            reason: None,
        }
    }

    /// The provider refused them, in its words.
    pub fn refused(reason: impl Into<String>) -> Self {
        Self {
            result: CredentialsCheckResult::Refused,
            reason: Some(reason.into()),
        }
    }

    /// The check could not tell, and why.
    pub fn unchecked(reason: impl Into<String>) -> Self {
        Self {
            result: CredentialsCheckResult::Unchecked,
            reason: Some(reason.into()),
        }
    }
}

// ============================================================================
// What a channel's entry keeps of the checks (`ServerCredentialsCheck`)
// ============================================================================

/// Words on one line, at most [`MAX_SERVER_CREDENTIALS_REASON_LENGTH`] UTF-16 units of them
/// (`readReason`); none for text with nothing in it.
fn read_reason(value: Option<&str>) -> Option<String> {
    let text = value?.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    let mut units = 0;
    Some(
        text.chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= MAX_SERVER_CREDENTIALS_REASON_LENGTH
            })
            .collect(),
    )
}

fn field_reason(entry: &Map<String, Value>, key: &str) -> Option<String> {
    read_reason(entry.get(key).and_then(Value::as_str))
}

/// Whether the provider refused the credentials when they were last checked
/// (`ServerCredentialsCheck.isRefused`).
pub fn is_refused(entry: &Map<String, Value>) -> bool {
    field_reason(entry, PROBLEM).is_some()
}

/// The entry after a check: when it ran, and what it found (`ServerCredentialsCheck.withChecked`).
/// Taken, the credentials are no longer refused; refused, since the first check that refused
/// them; and a check that could not tell leaves a refusal found before as it was, until a check
/// or a send says otherwise. Nothing else of the entry changes: a check is never a send.
pub fn with_checked(
    entry: &Map<String, Value>,
    outcome: &CredentialsCheckOutcome,
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let mut next = entry.clone();
    next.insert(CHECKED_AT.to_owned(), Value::String(iso(now)));
    match outcome.result {
        CredentialsCheckResult::Accepted => {
            for key in [PROBLEM, FAILING_SINCE, UNCHECKED] {
                next.remove(key);
            }
        }
        CredentialsCheckResult::Refused => {
            let problem = read_reason(outcome.reason.as_deref())
                .unwrap_or_else(|| DEFAULT_REFUSED_REASON.to_owned());
            let since = is_refused(entry)
                .then(|| read_date(entry.get(FAILING_SINCE)))
                .flatten()
                .unwrap_or(now);
            next.insert(PROBLEM.to_owned(), Value::String(problem));
            next.insert(FAILING_SINCE.to_owned(), Value::String(iso(since)));
            next.remove(UNCHECKED);
        }
        CredentialsCheckResult::Unchecked => {
            let why = read_reason(outcome.reason.as_deref())
                .unwrap_or_else(|| DEFAULT_UNCHECKED_REASON.to_owned());
            next.insert(UNCHECKED.to_owned(), Value::String(why));
        }
    }
    next
}

/// The entry after a send went out with the credentials it was learned with
/// (`ServerCredentialsCheck.withSent`): they work, whatever a check said before. A refusal it
/// ends takes the check's time with it - that check did not take them - so the next check is
/// due at once.
pub fn with_sent(entry: &mut Map<String, Value>) {
    if is_refused(entry) {
        for key in [PROBLEM, FAILING_SINCE, CHECKED_AT, UNCHECKED] {
            entry.remove(key);
        }
    }
}

/// Whether the credentials are due a check at `now` (`ServerCredentialsCheck.isDue`): never
/// checked with these settings, or checked longer ago than the interval - an hour while they
/// are refused or the last check could not tell, else
/// [`SERVER_CREDENTIALS_CHECK_INTERVAL_MS`]. A check dated further ahead than that is a clock
/// that went back, and is due too.
pub fn is_due(entry: Option<&Map<String, Value>>, now: DateTime<Utc>) -> bool {
    let Some(entry) = entry else {
        return true;
    };
    let Some(checked_at) = read_date(entry.get(CHECKED_AT)) else {
        return true;
    };
    let interval = if is_refused(entry) || field_reason(entry, UNCHECKED).is_some() {
        SERVER_CREDENTIALS_RECHECK_INTERVAL_MS
    } else {
        SERVER_CREDENTIALS_CHECK_INTERVAL_MS
    };
    let since_check = (now - checked_at).num_milliseconds();
    since_check >= interval || since_check <= -interval
}

/// Writes down what a check of the credentials found on each channel it speaks for - SMS and
/// calls share their Twilio account - read fresh under the row's lock and marked with the
/// settings, as a send's outcome is (`ServerSendingStatus.recordCredentialsCheck`). Not when
/// `settings_unchanged`, asked
/// once the row is locked, says the settings checked are no longer the ones the channels send
/// with: the check says nothing of the new ones, which the next check asks about. A save made
/// meanwhile waits for the lock, and then forgets what was written. Whether it wrote.
pub async fn record_credentials_check(
    pool: &PgPool,
    env: &EnvSource,
    channels: &[ServerSendingChannel],
    outcome: &CredentialsCheckOutcome,
    now: DateTime<Utc>,
    settings_unchanged: impl Future<Output = bool>,
) -> Result<bool, sqlx::Error> {
    let mut marks = Vec::new();
    for &channel in channels {
        marks.push((channel, mark_of_settings(pool, env, channel).await?));
    }
    let mut tx = pool.begin().await?;
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverSendingHealth"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(existing) = existing else {
        tx.rollback().await?;
        return Ok(false);
    };
    if channels.is_empty() || !settings_unchanged.await {
        tx.rollback().await?;
        return Ok(false);
    }
    let mut health = match existing {
        Some(Value::Object(health)) => health,
        _ => Map::new(),
    };
    for (channel, mark) in marks {
        let entry = entry_for(&health, channel, mark.as_deref());
        let entry = with_checked(&entry, outcome, now);
        put_entry(&mut health, channel, entry, mark.as_deref());
    }
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverSendingHealth" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .bind(Value::Object(health))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

// ============================================================================
// Asking each provider (`ServerCredentialsChecks`)
// ============================================================================

/// Where the checks ask: each provider's own API, or a stand-in for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialsCheckTargets {
    /// Twilio's REST API.
    pub twilio: String,
    /// Telegram's Bot API.
    pub telegram: String,
    /// Meta's Graph API.
    pub whatsapp: String,
}

impl Default for CredentialsCheckTargets {
    fn default() -> Self {
        Self {
            twilio: TWILIO_API_URL.to_owned(),
            telegram: TELEGRAM_API_URL.to_owned(),
            whatsapp: WHATSAPP_API_URL.to_owned(),
        }
    }
}

/// A provider that was not reached, or did not answer in time: the check could not tell, and
/// says why (`ProviderNotReached`).
pub(crate) struct ProviderNotReached(pub(crate) String);

/// One read-only request, answered: its status, headers and body (`MailApiAnswer`).
pub(crate) struct CheckAnswer {
    pub(crate) status: u16,
    pub(crate) headers: reqwest::header::HeaderMap,
    pub(crate) body: String,
}

/// Why a request got no answer: the innermost cause, as Node's `describeNetworkError` reads it.
pub(crate) fn describe_network_error(err: &reqwest::Error) -> String {
    let mut reason = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        reason = cause.to_string();
        source = cause.source();
    }
    reason
}

/// Runs one check, and keeps the credentials out of whatever it says (`run`): a provider not
/// reached could not tell.
pub(crate) async fn run(
    secrets: &[&str],
    check: impl Future<Output = Result<CredentialsCheckOutcome, ProviderNotReached>>,
) -> CredentialsCheckOutcome {
    let outcome = check.await.unwrap_or_else(|ProviderNotReached(words)| {
        CredentialsCheckOutcome::unchecked(format!("{words} {NETWORK_CHECK_HINT}"))
    });
    match outcome.reason {
        Some(reason) => CredentialsCheckOutcome {
            result: outcome.result,
            reason: Some(HttpMailApi::scrub_secrets(&reason, secrets)),
        },
        None => outcome,
    }
}

/// One read-only request (`read`): a request that got no answer - the network, the proxy,
/// the time it may take - is a provider not reached.
pub(crate) async fn read(
    provider: &str,
    request: RequestBuilder,
) -> Result<CheckAnswer, ProviderNotReached> {
    let not_reached = |err: reqwest::Error| {
        ProviderNotReached(if err.is_timeout() {
            format!(
                "{provider} did not answer within {} seconds.",
                SERVER_CREDENTIALS_CHECK_TIMEOUT.as_secs()
            )
        } else {
            format!(
                "{provider} could not be reached: {}.",
                describe_network_error(&err)
            )
        })
    };
    let response = request
        .header(ACCEPT, "application/json")
        .timeout(SERVER_CREDENTIALS_CHECK_TIMEOUT)
        .send()
        .outside()
        .await
        .map_err(not_reached)?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.text().await.map_err(not_reached)?;
    Ok(CheckAnswer {
        status,
        headers,
        body,
    })
}

/// A JSON object, from text or a value; empty for anything else (`readRecord`).
pub(crate) fn read_record(value: Option<&Value>) -> Map<String, Value> {
    let parsed = match value {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    match parsed {
        Value::Object(record) => record,
        _ => Map::new(),
    }
}

/// Text on one line; empty for anything else (`readWords`).
pub(crate) fn read_words(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

pub(crate) fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// `: words`, or `.` when there are none.
pub(crate) fn said_or_stop(words: &str) -> String {
    if words.is_empty() {
        ".".to_owned()
    } else {
        format!(": {words}")
    }
}

/// Twilio: the account, read with its own SID and auth token, on the client Twilio's sends go
/// out on (`checkTwilio`).
pub async fn check_twilio(
    targets: &CredentialsCheckTargets,
    account_sid: &str,
    auth_token: &str,
) -> CredentialsCheckOutcome {
    let (account_sid, auth_token) = (account_sid.trim(), auth_token.trim());
    run(&[auth_token], async {
        let not_reached = |err: reqwest::Error| {
            ProviderNotReached(format!(
                "Twilio could not be reached: {}.",
                describe_network_error(&err)
            ))
        };
        let client = server_twilio_http_client()
            .map_err(|why| ProviderNotReached(format!("Twilio could not be reached: {why}.")))?;
        let url = format!(
            "{}/2010-04-01/Accounts/{}.json",
            targets.twilio.trim_end_matches('/'),
            encode_uri_component(account_sid)
        );
        let response = client
            .get(url)
            .basic_auth(account_sid, Some(auth_token))
            .header(ACCEPT, "application/json")
            .timeout(SERVER_CREDENTIALS_CHECK_TIMEOUT)
            .send()
            .outside()
            .await
            .map_err(not_reached)?;
        let status = response.status().as_u16();
        let body = response.text().await.map_err(not_reached)?;
        Ok(read_twilio_answer(status, &body))
    })
    .await
}

/// What Twilio's answer about the account says (`readTwilioAnswer`): active; suspended or
/// closed, which sends nothing; or the credentials refused, in the words the Notification Logs
/// give its code - "Twilio error 20003: Twilio did not accept the account's credentials."
pub fn read_twilio_answer(status: u16, body: &str) -> CredentialsCheckOutcome {
    let record = read_record(Some(&Value::String(body.to_owned())));
    if is_success(status) {
        return match read_words(record.get("status")).to_lowercase().as_str() {
            "suspended" => CredentialsCheckOutcome::refused(
                "Twilio says the account is suspended: it sends no SMS and makes no calls until Twilio restores it.",
            ),
            "closed" => CredentialsCheckOutcome::refused(
                "Twilio says the account is closed: it sends no SMS and makes no calls.",
            ),
            _ => CredentialsCheckOutcome::accepted(),
        };
    }
    let code = record.get("code");
    let message = read_words(record.get("message"));
    let has_code = match code {
        Some(Value::Number(number)) => number.as_f64().is_some_and(f64::is_finite),
        Some(Value::String(text)) => !text.trim().is_empty(),
        _ => false,
    };
    if status == 401 || status == 403 {
        return CredentialsCheckOutcome::refused(if has_code {
            describe_twilio_code(code, &message)
        } else {
            format!(
                "Twilio did not accept the account's credentials (HTTP {status}){}",
                said_or_stop(&message)
            )
        });
    }
    let said = if has_code {
        format!(": {}", describe_twilio_code(code, &message))
    } else {
        said_or_stop(&message)
    };
    CredentialsCheckOutcome::unchecked(format!(
        "Twilio answered the check with HTTP {status}{said}"
    ))
}

/// Telegram: the bot, as `getMe` reads it (`checkTelegram`).
pub async fn check_telegram(
    targets: &CredentialsCheckTargets,
    bot_token: &str,
) -> CredentialsCheckOutcome {
    let bot_token = bot_token.trim();
    run(&[bot_token], async {
        let url = format!(
            "{}/bot{bot_token}/getMe",
            targets.telegram.trim_end_matches('/')
        );
        let client = non_redirecting_client(SERVER_CREDENTIALS_CHECK_TIMEOUT);
        let answer = read("Telegram", client.get(url)).await?;
        let body = read_record(Some(&Value::String(answer.body)));
        let description = read_words(body.get("description"));
        if is_success(answer.status) && body.get("ok") != Some(&Value::Bool(false)) {
            return Ok(CredentialsCheckOutcome::accepted());
        }
        // 401 for a token Telegram does not take, 404 for one it does not know. Worded so that
        // what scrubs secrets from text reads no secret in it: "token" is never followed by a
        // space.
        if answer.status == 401 || answer.status == 404 {
            let said = if description.is_empty() {
                String::new()
            } else {
                format!(" ({description})")
            };
            return Ok(CredentialsCheckOutcome::refused(format!(
                "Telegram did not accept the bot token: HTTP {}{said}.",
                answer.status
            )));
        }
        let said = if description.is_empty() {
            String::new()
        } else {
            format!(": {description}")
        };
        Ok(CredentialsCheckOutcome::unchecked(format!(
            "Telegram answered the check with HTTP {}{said}.",
            answer.status
        )))
    })
    .await
}

/// Meta's code as text (`readWhatsAppCode`): from the number its API answers, or the text a
/// webhook carries - digits only, at most seven.
fn read_whatsapp_code(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Number(number) => {
            let value = number.as_f64()?;
            (value.fract() == 0.0 && value > 0.0 && value <= 9_007_199_254_740_991.0)
                .then(|| format!("{value:.0}"))
        }
        Value::String(text) => {
            let text = text.trim();
            (!text.is_empty() && text.len() <= 7 && text.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.to_owned())
        }
        _ => None,
    }
}

/// A refusal of Meta's in words (`WhatsAppSendFailure.describe`): what its code means when it
/// is listed, else Meta's own words with the code.
fn describe_whatsapp_refusal(code: Option<&str>, message: &str) -> String {
    let words = message.trim();
    let Some(code) = code else {
        return if words.is_empty() {
            "Meta refused the WhatsApp message.".to_owned()
        } else {
            words.to_owned()
        };
    };
    match WHATSAPP_CODE_MEANINGS
        .iter()
        .find(|(known, _)| *known == code)
    {
        Some((_, meaning)) => format!("Meta error {code}: {meaning}"),
        None if words.is_empty() => format!("Meta error {code}"),
        None => format!("{words} (Meta error {code})"),
    }
}

/// WhatsApp: the phone number the messages go out from, read with the access token
/// (`checkWhatsApp`).
pub async fn check_whatsapp(
    targets: &CredentialsCheckTargets,
    access_token: &str,
    phone_number_id: &str,
) -> CredentialsCheckOutcome {
    let access_token = access_token.trim();
    run(&[access_token], async {
        let url = format!(
            "{}/{}/{}?fields=id",
            targets.whatsapp.trim_end_matches('/'),
            encode_uri_component(WHATSAPP_GRAPH_API_VERSION),
            encode_uri_component(phone_number_id.trim())
        );
        let client = non_redirecting_client(SERVER_CREDENTIALS_CHECK_TIMEOUT);
        let answer = read("WhatsApp", client.get(url).bearer_auth(access_token)).await?;
        if is_success(answer.status) {
            return Ok(CredentialsCheckOutcome::accepted());
        }
        let body = read_record(Some(&Value::String(answer.body)));
        let error = read_record(body.get("error"));
        let code = read_whatsapp_code(error.get("code"));
        let message = read_words(error.get("message"));
        let said = match code.as_deref() {
            Some(code) => describe_whatsapp_refusal(Some(code), &message),
            None if message.is_empty() => "Meta did not say why.".to_owned(),
            None => message,
        };
        if answer.status == 401
            || code
                .as_deref()
                .is_some_and(|code| WHATSAPP_REFUSAL_CODES.contains(&code))
        {
            return Ok(CredentialsCheckOutcome::refused(said));
        }
        // Anything else - a token that may send but not read the number, Meta asking to slow
        // down, Meta's own failure - says nothing of whether messages go out.
        Ok(CredentialsCheckOutcome::unchecked(format!(
            "Meta answered the check with HTTP {}: {said}",
            answer.status
        )))
    })
    .await
}

/// The SMTP replies that refuse a sign-in: 535 and 534 (RFC 4954), 530.
const SMTP_AUTH_REFUSAL_CODES: [u16; 3] = [530, 534, 535];

/// A token URL's refusal, as the OAuth token request words it: Node's
/// `OAuth provider: 401`, or this server's `token endpoint returned HTTP 401`.
fn oauth_refusal_status(message: &str) -> Option<u16> {
    ["OAuth provider: ", "returned HTTP "]
        .into_iter()
        .find_map(|mark| {
            let at = message.find(mark)? + mark.len();
            let digits: String = message[at..].chars().take(3).collect();
            (digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| digits.parse().ok())
                .flatten()
        })
}

/// A token URL that refused the client - a 4xx other than throttling, or its words for a
/// client it does not take - as the OAuth token request words it (`readOAuthRefusal`); none
/// for anything else.
pub(crate) fn read_oauth_refusal(message: &str) -> Option<CredentialsCheckOutcome> {
    let refused_status = oauth_refusal_status(message)
        .is_some_and(|status| (400..500).contains(&status) && status != 408 && status != 429);
    let refused_words = ["invalid_client", "unauthorized_client", "invalid_grant"]
        .iter()
        .any(|words| message.contains(words));
    (refused_status || refused_words).then(|| {
        CredentialsCheckOutcome::refused(format!(
            "The OAuth provider did not accept the credentials: {message}"
        ))
    })
}

/// What a failed EHLO and AUTH says (`readSmtpError`): the sign-in refused (535, 534, 530), or
/// its OAuth token refused by the token URL; anything else - the server not reached, TLS -
/// could not tell.
pub(crate) fn read_smtp_failure(
    response_code: Option<u16>,
    message: &str,
) -> CredentialsCheckOutcome {
    let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let message = if message.is_empty() {
        "the mail server did not say why".to_owned()
    } else {
        message
    };
    if response_code.is_some_and(|code| SMTP_AUTH_REFUSAL_CODES.contains(&code)) {
        return CredentialsCheckOutcome::refused(format!(
            "The mail server did not accept the credentials: {message}"
        ));
    }
    read_oauth_refusal(&message).unwrap_or_else(|| {
        CredentialsCheckOutcome::unchecked(format!(
            "The mail server could not be checked: {message} {NETWORK_CHECK_HINT}"
        ))
    })
}

#[cfg(test)]
mod credentials_checks_unit_tests {
    use super::*;
    use crate::email_store::GLOBAL_CONFIG_ID;
    use crate::sending_health::ServerSendingChannel;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn credentials_check_states_urls_whatsapp_smtp_and_live_pg_record(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(CredentialsCheckResult::Accepted.as_str(), "accepted");
        assert_eq!(CredentialsCheckResult::Refused.as_str(), "refused");
        assert_eq!(CredentialsCheckResult::Unchecked.as_str(), "unchecked");

        let urls = CredentialsCheckTargets::default();
        assert_eq!(urls.twilio, TWILIO_API_URL);
        assert_eq!(urls.telegram, TELEGRAM_API_URL);
        assert_eq!(urls.whatsapp, WHATSAPP_API_URL);

        // read_smtp_failure empty message fallback
        let empty_smtp = read_smtp_failure(None, "   ");
        assert_eq!(empty_smtp.result, CredentialsCheckResult::Unchecked);
        assert!(empty_smtp
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("did not say why"));

        // WhatsApp error body with code 190 & empty error message (no code) + Twilio unreachable
        let app = Router::new()
            .route(
                "/v23.0/12345",
                any(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        r#"{"error":{"message":"   ","code":190}}"#,
                    )
                }),
            )
            .fallback(any(|| async {
                (StatusCode::UNAUTHORIZED, r#"{"error":{"message":"   "}}"#)
            }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let targets = CredentialsCheckTargets {
            twilio: "http://127.0.0.1:1".to_owned(),
            telegram: base.clone(),
            whatsapp: base,
        };
        let wa_out = check_whatsapp(&targets, "tok", "12345").await;
        assert_eq!(wa_out.result, CredentialsCheckResult::Refused);
        assert!(wa_out.reason.as_deref().is_some_and(|r| !r.is_empty()));

        let wa_no_code = check_whatsapp(&targets, "tok", "99999").await;
        assert_eq!(wa_no_code.result, CredentialsCheckResult::Refused);
        assert_eq!(wa_no_code.reason.as_deref(), Some("Meta did not say why."));

        let tw_unreachable = check_twilio(&targets, "AC1", "tok1").await;
        assert_eq!(tw_unreachable.result, CredentialsCheckResult::Unchecked);

        srv.abort();

        // record_credentials_check in live PG: missing GlobalConfig -> false, changed settings -> false,
        // empty channels -> false, valid channels -> true and persisted in serverSendingHealth!
        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let now = Utc::now();
            let env = EnvSource::new();
            let outcome = CredentialsCheckOutcome::accepted();
            sqlx::query(r#"DELETE FROM "GlobalConfig" WHERE "_id" = $1"#)
                .bind(Uuid::nil())
                .execute(&pool)
                .await?;
            assert!(
                !record_credentials_check(
                    &pool,
                    &env,
                    &[ServerSendingChannel::Sms],
                    &outcome,
                    now,
                    async { true }
                )
                .await?
            );

            let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
            sqlx::query(
                r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
                   VALUES ($1, NOW(), NOW(), 1)"#,
            )
            .bind(gc_uuid)
            .execute(&pool)
            .await?;

            assert!(
                !record_credentials_check(&pool, &env, &[], &outcome, now, async { true }).await?
            );
            assert!(
                !record_credentials_check(
                    &pool,
                    &env,
                    &[ServerSendingChannel::Sms],
                    &outcome,
                    now,
                    async { false }
                )
                .await?
            );
            assert!(
                record_credentials_check(
                    &pool,
                    &env,
                    &[ServerSendingChannel::Sms, ServerSendingChannel::Call],
                    &outcome,
                    now,
                    async { true }
                )
                .await?
            );
            let health: Option<Value> = sqlx::query_scalar(
                r#"SELECT "serverSendingHealth" FROM "GlobalConfig" WHERE "_id" = $1"#,
            )
            .bind(gc_uuid)
            .fetch_one(&pool)
            .await?;
            assert!(health.is_some_and(|health| {
                ["sms", "call"].iter().all(|channel| {
                    let entry = &health[*channel];
                    entry["credentialsCheckedAt"].is_string()
                        && entry["settingsFingerprint"].is_string()
                })
            }));
        }
        Ok(())
    }
}
