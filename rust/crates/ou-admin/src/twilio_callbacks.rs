//! Twilio's callbacks, refused or not arriving (#14998, the Node release's
//! `twilioCallbackFindings`, #12940): the check `twilio-callbacks`.
//!
//! Twilio calls OneUptime back to say how an SMS or a call went, whether
//! voicemail answered, and which key a responder pressed. Two things go
//! wrong, and OneUptime Health says both:
//!
//! - **Refused:** OneUptime turned callbacks down - a signature that did not
//!   check out behind a proxy that rewrote the request, a token that did not
//!   match. Every App server counts them in Valkey by the hour, with the last
//!   refusal and its reason and the last acceptance of each kind
//!   (`TwilioCallbackHealth` in `ou_notifications::twilio_requests`, under its keys
//!   `twilio-callbacks-refusals-<kind>-<hour>`, `twilio-callbacks-last-refusal-<kind>`
//!   and `twilio-callbacks-last-accepted-<kind>`). Each kind refused in the
//!   last day is a finding: a keypad press is always to fix - it was a
//!   responder's acknowledgement - and a call's while on-call calls go out
//!   through Twilio.
//! - **Not arriving:** an SMS that asked for a status callback is written
//!   `Sending`, and a call `Calling`, until Twilio's callback says how it
//!   went. Those of the last day still there 30 minutes on never got theirs:
//!   ten or more of them, with nothing arriving since the newest was sent,
//!   is Twilio not reaching this server.
//!
//! Both parts are read, or the check is not: one half read is not checked.

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use serde_json::Value;
use sqlx::PgPool;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.TwilioCallbacks`).
pub const TWILIO_CALLBACKS_CHECK: &str = "twilio-callbacks";
/// A kind of callback refused, said with `-<kind>` after it
/// (`InstallationHealthFindingId.TwilioCallbacksRefused`).
pub const TWILIO_CALLBACKS_REFUSED: &str = "twilio-callbacks-refused";
/// Callbacks not reaching this server (`InstallationHealthFindingId.TwilioCallbacksNotReaching`).
pub const TWILIO_CALLBACKS_NOT_REACHING: &str = "twilio-callbacks-not-reaching";

/// How far back refusals are counted (`TWILIO_CALLBACKS_WINDOW_MS`).
const WINDOW: Duration = Duration::hours(24);
/// The writer's buckets: an hour each (`TWILIO_CALLBACK_BUCKET_SECS`).
const BUCKET_SECS: i64 = 60 * 60;
/// How long an SMS or a call waits for its status before it counts as never
/// getting one (`NO_CALLBACK_AFTER_MS`).
const NO_CALLBACK_AFTER: Duration = Duration::minutes(30);
/// How many SMS and calls with no status say callbacks do not arrive
/// (`NOT_REACHING_MIN_UNANSWERED`).
const NOT_REACHING_MIN_UNANSWERED: u64 = 10;
/// The longest refusal reason shown (`MAX_TWILIO_CALLBACK_REASON_LENGTH`).
const MAX_REASON_LENGTH: usize = 500;
/// The Valkey keys' prefix (`TWILIO_CALLBACK_HEALTH_KEY_PREFIX`).
const KEY_PREFIX: &str = "twilio-callbacks";

/// The kinds, keypad presses first (`TWILIO_CALLBACK_KEYS`): as Node names
/// each (the finding's id), as this release's writer keys it in Valkey, and
/// the plural of its count in the catalogue.
const KINDS: [(&str, &str, &str); 4] = [
    ("keypad", "keypad", "twilioRefusedKeypad"),
    ("call-status", "callStatus", "twilioRefusedCallStatus"),
    (
        "call-answering-machine",
        "callAnsweringMachine",
        "twilioRefusedCallAnsweringMachine",
    ),
    ("sms-status", "smsStatus", "twilioRefusedSmsStatus"),
];

/// The statuses only a status callback writes over `Sending` (`SMS_STATUSES_A_CALLBACK_WRITES`).
const SMS_STATUSES_A_CALLBACK_WRITES: [&str; 4] = ["Sent", "Delivered", "Undelivered", "Failed"];
/// The statuses only a callback writes over `Calling` (`CALL_STATUSES_A_CALLBACK_WRITES`).
const CALL_STATUSES_A_CALLBACK_WRITES: [&str; 4] = ["Success", "Missed Call", "Busy", "Voicemail"];

/// One kind of callback: what was refused of it in the last day, and when
/// (`TwilioCallbackKindReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwilioCallbackKind {
    /// As Node names it: `keypad`, `call-status`, `call-answering-machine`, `sms-status`.
    pub kind: &'static str,
    /// Refused in the last day, by every App server.
    pub refused: u64,
    pub last_refused_at: Option<DateTime<Utc>>,
    /// Why, never with a token.
    pub last_refusal_reason: Option<String>,
    pub last_accepted_at: Option<DateTime<Utc>>,
}

/// The SMS and calls of the last day that asked for a status callback
/// (`TwilioCallbacksUnanswered`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TwilioCallbacksUnanswered {
    /// Sent between a day and 30 minutes ago and still at `Sending`.
    pub sms: u64,
    /// Placed between a day and 30 minutes ago and still at `Calling`.
    pub calls: u64,
    /// When the newest of those was sent.
    pub newest_unanswered_at: Option<DateTime<Utc>>,
    /// When the newest SMS or call of the last day that got its status was sent.
    pub newest_answered_at: Option<DateTime<Utc>>,
}

/// What OneUptime Health reads of Twilio's callbacks (`InstallationHealthTwilioCallbacks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwilioCallbacks {
    pub kinds: Vec<TwilioCallbackKind>,
    pub unanswered: TwilioCallbacksUnanswered,
    /// A call was placed for an on-call page in the last day.
    pub is_on_call_calls_in_use: bool,
    /// What "the last day" counts back from.
    pub read_at: DateTime<Utc>,
}

/// `readTwilioCallbackReason`: a reason on one line, cut to its longest.
fn reason_of(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= MAX_REASON_LENGTH {
        return Some(text);
    }
    let cut: String = text.chars().take(MAX_REASON_LENGTH - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// A last event the writer kept: `{"at": <ms>, "reason": ...}`.
fn last_event(raw: Option<String>) -> (Option<DateTime<Utc>>, Option<String>) {
    let Some(event) = raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) else {
        return (None, None);
    };
    let at = event
        .get("at")
        .and_then(Value::as_i64)
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single());
    let reason = event
        .get("reason")
        .and_then(Value::as_str)
        .and_then(reason_of);
    (at, reason)
}

/// Each kind's refusals of the last day, as every App server counted them
/// in Valkey (`TwilioCallbackHealth.read`).
pub async fn read_callback_kinds(
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
) -> Result<Vec<TwilioCallbackKind>, String> {
    let current = now.timestamp().div_euclid(BUCKET_SECS);
    let first = current - WINDOW.num_seconds() / BUCKET_SECS + 1;
    let mut kinds = Vec::with_capacity(KINDS.len());
    for (kind, written_as, _) in KINDS {
        let mut refused = 0u64;
        for bucket in first..=current {
            let count = cache
                .get(&format!("{KEY_PREFIX}-refusals-{written_as}-{bucket}"))
                .await
                .map_err(|err| err.to_string())?;
            refused = refused.saturating_add(
                count
                    .and_then(|count| count.trim().parse::<u64>().ok())
                    .unwrap_or(0),
            );
        }
        let (last_refused_at, last_refusal_reason) = last_event(
            cache
                .get(&format!("{KEY_PREFIX}-last-refusal-{written_as}"))
                .await
                .map_err(|err| err.to_string())?,
        );
        let (last_accepted_at, _) = last_event(
            cache
                .get(&format!("{KEY_PREFIX}-last-accepted-{written_as}"))
                .await
                .map_err(|err| err.to_string())?,
        );
        kinds.push(TwilioCallbackKind {
            kind,
            refused,
            last_refused_at,
            last_refusal_reason,
            last_accepted_at,
        });
    }
    Ok(kinds)
}

/// Picks the SMS and calls that asked Twilio for a status callback: another
/// provider's logs have a token too, and name their provider. One that names
/// none is from before there were others.
const ASKED_TWILIO: &str =
    r#""statusCallbackToken" IS NOT NULL AND COALESCE("providerType", 'Twilio') = 'Twilio'"#;

/// The SMS and calls of the last day still waiting for their status, and
/// whether on-call calls go out through Twilio (`readTwilioCallbackLogs`).
pub async fn read_callback_logs(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<(TwilioCallbacksUnanswered, bool), String> {
    let day_ago = now - WINDOW;
    let waited_from = now - NO_CALLBACK_AFTER;
    let waiting = |table: &str, status: &str| {
        format!(
            r#"SELECT COUNT(*), MAX("createdAt") FROM "{table}"
               WHERE "status" = '{status}' AND {ASKED_TWILIO}
                 AND "createdAt" BETWEEN $1 AND $2 AND "deletedAt" IS NULL"#
        )
    };
    let (sms, newest_sms_waiting): (i64, Option<DateTime<Utc>>) =
        sqlx::query_as(sqlx::AssertSqlSafe(waiting("SmsLog", "Sending")))
            .bind(day_ago)
            .bind(waited_from)
            .fetch_one(pool)
            .await
            .map_err(|err| err.to_string())?;
    let (calls, newest_call_waiting): (i64, Option<DateTime<Utc>>) =
        sqlx::query_as(sqlx::AssertSqlSafe(waiting("CallLog", "Calling")))
            .bind(day_ago)
            .bind(waited_from)
            .fetch_one(pool)
            .await
            .map_err(|err| err.to_string())?;
    let answered = |table: &str| {
        format!(
            r#"SELECT MAX("createdAt") FROM "{table}"
               WHERE "status" = ANY($3) AND {ASKED_TWILIO}
                 AND "createdAt" BETWEEN $1 AND $2 AND "deletedAt" IS NULL"#
        )
    };
    let newest_sms_answered: Option<DateTime<Utc>> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(answered("SmsLog")))
            .bind(day_ago)
            .bind(now)
            .bind(SMS_STATUSES_A_CALLBACK_WRITES.map(str::to_string).to_vec())
            .fetch_one(pool)
            .await
            .map_err(|err| err.to_string())?;
    let newest_call_answered: Option<DateTime<Utc>> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(answered("CallLog")))
            .bind(day_ago)
            .bind(now)
            .bind(CALL_STATUSES_A_CALLBACK_WRITES.map(str::to_string).to_vec())
            .fetch_one(pool)
            .await
            .map_err(|err| err.to_string())?;
    // An on-call call placed through Twilio in the last day.
    let is_on_call_calls_in_use: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (SELECT 1 FROM "CallLog"
             WHERE "userOnCallLogTimelineId" IS NOT NULL AND {ASKED_TWILIO}
               AND "createdAt" BETWEEN $1 AND $2 AND "deletedAt" IS NULL)"#
    )))
    .bind(day_ago)
    .bind(now)
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok((
        TwilioCallbacksUnanswered {
            sms: u64::try_from(sms).unwrap_or(0),
            calls: u64::try_from(calls).unwrap_or(0),
            newest_unanswered_at: newest_sms_waiting.max(newest_call_waiting),
            newest_answered_at: newest_sms_answered.max(newest_call_answered),
        },
        is_on_call_calls_in_use,
    ))
}

/// Everything OneUptime Health reads of Twilio's callbacks (`readTwilioCallbacks`):
/// both parts, or an error, since a check half read is not checked.
pub async fn read_twilio_callbacks(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
) -> Result<TwilioCallbacks, String> {
    let (kinds, logs) = tokio::join!(
        read_callback_kinds(cache, now),
        read_callback_logs(pool, now)
    );
    let (unanswered, is_on_call_calls_in_use) = logs?;
    Ok(TwilioCallbacks {
        kinds: kinds?,
        unanswered,
        is_on_call_calls_in_use,
        read_at: now,
    })
}

/// `getRefusedKinds`: the kinds refused in the last day, keypad presses
/// first. A kind whose last refusal was a day or more before the read is over.
pub fn refused_kinds(callbacks: &TwilioCallbacks) -> Vec<&TwilioCallbackKind> {
    KINDS
        .iter()
        .filter_map(|(kind, _, _)| callbacks.kinds.iter().find(|read| read.kind == *kind))
        .filter(|kind| {
            kind.refused > 0
                && kind
                    .last_refused_at
                    .is_some_and(|at| callbacks.read_at - at < WINDOW)
        })
        .collect()
}

/// `isRefusalToFix`: a keypad press always - it was an acknowledgement - and
/// a call's while on-call calls are in use.
fn is_refusal_to_fix(kind: &str, is_on_call_calls_in_use: bool) -> bool {
    kind == "keypad"
        || (is_on_call_calls_in_use && matches!(kind, "call-status" | "call-answering-machine"))
}

/// `getLastArrivedAt`: when the last callback of any kind arrived, accepted or refused.
fn last_arrived_at(kinds: &[TwilioCallbackKind]) -> Option<DateTime<Utc>> {
    kinds
        .iter()
        .flat_map(|kind| [kind.last_accepted_at, kind.last_refused_at])
        .flatten()
        .max()
}

/// `isNotReaching`: enough SMS and calls waited for theirs, and nothing
/// arrived since the newest of them was sent - no SMS or call sent after it
/// got its status, and no callback was accepted or refused after it.
pub fn is_not_reaching(callbacks: &TwilioCallbacks) -> bool {
    let unanswered = &callbacks.unanswered;
    if unanswered.sms + unanswered.calls < NOT_REACHING_MIN_UNANSWERED {
        return false;
    }
    let Some(newest_unanswered) = unanswered.newest_unanswered_at else {
        return false;
    };
    if unanswered
        .newest_answered_at
        .is_some_and(|answered| answered > newest_unanswered)
    {
        return false;
    }
    last_arrived_at(&callbacks.kinds).is_none_or(|arrived| arrived <= newest_unanswered)
}

/// What Twilio's callbacks say is wrong (`twilioCallbackFindings`).
pub fn twilio_callback_findings(
    callbacks: &TwilioCallbacks,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut findings: Vec<HealthFinding> = refused_kinds(callbacks)
        .into_iter()
        .map(|kind| {
            let plural = KINDS
                .iter()
                .find(|(known, _, _)| *known == kind.kind)
                .map_or("", |(_, _, plural)| *plural);
            let mut built = finding(
                TWILIO_CALLBACKS_REFUSED,
                if is_refusal_to_fix(kind.kind, callbacks.is_on_call_calls_in_use) {
                    InstallationHealthLevel::Fix
                } else {
                    InstallationHealthLevel::Warn
                },
                install_kind,
            )
            .words(catalogue.word(&format!("twilioCallbacksRefused.{}", kind.kind)))
            .value(
                "reason",
                kind.last_refusal_reason
                    .clone()
                    .unwrap_or_else(|| "Unknown reason.".to_string()),
            )
            .plural("refused", catalogue.plural(plural, kind.refused));
            if let Some(at) = kind.last_refused_at {
                built = built.time("time", at);
            }
            let mut found = built.build();
            found.id = format!("{TWILIO_CALLBACKS_REFUSED}-{}", kind.kind);
            found
        })
        .collect();
    if is_not_reaching(callbacks) {
        let unanswered = &callbacks.unanswered;
        let words = match (unanswered.sms > 0, unanswered.calls > 0) {
            (true, true) => "twilioCallbacksNotReaching.both",
            (true, false) => "twilioCallbacksNotReaching.sms",
            _ => "twilioCallbacksNotReaching.calls",
        };
        let mut built = finding(
            TWILIO_CALLBACKS_NOT_REACHING,
            if callbacks.is_on_call_calls_in_use {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            },
            install_kind,
        )
        .words(catalogue.word(words))
        .plural(
            "sms",
            catalogue.plural("twilioUnansweredSms", unanswered.sms),
        )
        .plural(
            "calls",
            catalogue.plural("twilioUnansweredCalls", unanswered.calls),
        );
        if let Some(at) = unanswered.newest_unanswered_at {
            built = built.time("time", at);
        }
        findings.push(built.build());
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> Option<DateTime<Utc>> {
        Utc.with_ymd_and_hms(2026, 12, 17, hour, minute, 0).single()
    }

    fn kind(
        name: &'static str,
        refused: u64,
        last_refused_at: Option<DateTime<Utc>>,
    ) -> TwilioCallbackKind {
        TwilioCallbackKind {
            kind: name,
            refused,
            last_refused_at,
            last_refusal_reason: Some("The X-Twilio-Signature header did not match.".to_string()),
            last_accepted_at: None,
        }
    }

    fn callbacks(
        kinds: Vec<TwilioCallbackKind>,
        unanswered: TwilioCallbacksUnanswered,
        on_call: bool,
    ) -> TwilioCallbacks {
        TwilioCallbacks {
            kinds,
            unanswered,
            is_on_call_calls_in_use: on_call,
            read_at: at(12, 0).unwrap_or_default(),
        }
    }

    #[test]
    fn each_kind_refused_in_the_last_day_is_a_finding_keypad_presses_first() {
        let read = callbacks(
            vec![
                kind("sms-status", 3, at(11, 0)),
                kind("call-status", 2, at(10, 0)),
                kind("keypad", 1, at(9, 30)),
                // Its last refusal a day before the read: over.
                kind(
                    "call-answering-machine",
                    5,
                    Utc.with_ymd_and_hms(2026, 12, 16, 11, 0, 0).single(),
                ),
            ],
            TwilioCallbacksUnanswered::default(),
            false,
        );
        let found = twilio_callback_findings(&read, InstallKind::DockerCompose);
        assert_eq!(
            found
                .iter()
                .map(|found| (found.id.as_str(), found.level))
                .collect::<Vec<_>>(),
            [
                (
                    "twilio-callbacks-refused-keypad",
                    InstallationHealthLevel::Fix
                ),
                (
                    "twilio-callbacks-refused-call-status",
                    InstallationHealthLevel::Warn
                ),
                (
                    "twilio-callbacks-refused-sms-status",
                    InstallationHealthLevel::Warn
                ),
            ]
        );
        assert_eq!(
            found[0].sentence,
            "OneUptime refused 1 keypad press from Twilio in the last day, the last on 2026-12-17 09:30 UTC, so responders who pressed 1 were not recorded as acknowledging and their pages went on escalating. It said: The X-Twilio-Signature header did not match."
        );
        assert_eq!(
            found[2].sentence,
            "OneUptime refused 3 SMS delivery statuses from Twilio in the last day, the last on 2026-12-17 11:00 UTC, so those SMS stay at Sending. It said: The X-Twilio-Signature header did not match."
        );
        // With on-call calls going out through Twilio, a call's refusals are to fix too.
        let on_call = TwilioCallbacks {
            is_on_call_calls_in_use: true,
            ..read
        };
        let found = twilio_callback_findings(&on_call, InstallKind::Kubernetes);
        assert_eq!(found[1].level, InstallationHealthLevel::Fix);
    }

    #[test]
    fn callbacks_not_reaching_are_said_when_ten_waited_and_nothing_arrived_since() {
        let waiting = TwilioCallbacksUnanswered {
            sms: 7,
            calls: 3,
            newest_unanswered_at: at(11, 0),
            newest_answered_at: at(8, 0),
        };
        let read = callbacks(Vec::new(), waiting.clone(), true);
        assert!(is_not_reaching(&read));
        let found = twilio_callback_findings(&read, InstallKind::DockerCompose);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "twilio-callbacks-not-reaching");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "7 SMS and 3 calls sent in the last day got no status from Twilio, the newest sent on 2026-12-17 11:00 UTC. SMS stay at Sending, OneUptime cannot tell whether calls were answered, and pressing 1 to acknowledge an on-call call does not work."
        );
        // Nine: too few to say.
        let few = TwilioCallbacksUnanswered {
            sms: 6,
            ..waiting.clone()
        };
        assert!(!is_not_reaching(&callbacks(Vec::new(), few, true)));
        // One sent after them got its status: they arrive.
        let answered = TwilioCallbacksUnanswered {
            newest_answered_at: at(11, 30),
            ..waiting.clone()
        };
        assert!(!is_not_reaching(&callbacks(Vec::new(), answered, true)));
        // A callback was accepted after them: they arrive.
        let mut accepted = kind("call-status", 0, None);
        accepted.last_accepted_at = at(11, 45);
        assert!(!is_not_reaching(&callbacks(
            vec![accepted],
            waiting.clone(),
            true
        )));
        // Calls alone, and no on-call calls: worth a look.
        let calls = TwilioCallbacksUnanswered {
            sms: 0,
            calls: 12,
            ..waiting
        };
        let found = twilio_callback_findings(
            &callbacks(Vec::new(), calls, false),
            InstallKind::Kubernetes,
        );
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert!(found[0]
            .sentence
            .starts_with("12 calls placed in the last day got no status from Twilio"));
    }

    #[test]
    fn a_reason_is_kept_on_one_line_and_cut_to_its_longest() {
        assert_eq!(reason_of("  a \n b  ").as_deref(), Some("a b"));
        assert_eq!(reason_of("   "), None);
        let long = "x".repeat(600);
        let cut = reason_of(&long).unwrap_or_default();
        assert_eq!(cut.chars().count(), MAX_REASON_LENGTH);
        assert!(cut.ends_with('…'));
        assert_eq!(
            last_event(Some(
                r#"{"at":1797512400000,"reason":"bad\nsignature"}"#.to_string()
            )),
            (
                Utc.timestamp_millis_opt(1_797_512_400_000).single(),
                Some("bad signature".to_string())
            )
        );
        assert_eq!(last_event(Some("not json".to_string())), (None, None));
    }
}
