//! What becomes of a run of OneUptime AI whose attempt failed (Node's `AIRunRetryPolicy`,
//! `AIRunAttempt` and the failure half of `InvestigationQueue`, #14466).
//!
//! - A provider that was down, overloaded or slow is asked again a minute later, then five, so
//!   its failures get three attempts in all. Any other failure a repeat could fix gets one
//!   more, and one no repeat can fix - a rejected key, a used-up limit - none.
//! - An attempt whose server went silent is queued again while it has attempts left.
//! - Each end is written to the run's activity as the Dashboard reads it
//!   (`resultSummary.attemptEnd`): the kind of failure, attempt N of M, and when the next one
//!   starts.

use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::investigation_report::iso_date;

/// How many attempts a provider's failure gets in all (`PROVIDER_FAILURE_MAX_ATTEMPTS`).
pub const PROVIDER_FAILURE_MAX_ATTEMPTS: i32 = 3;
/// How many any other failure gets, and a run whose server went silent
/// (`OTHER_FAILURE_MAX_ATTEMPTS`, `MAX_INVESTIGATION_ATTEMPTS`).
pub const MAX_ATTEMPTS: i32 = 2;
/// The wait before the second attempt, and before the third (`RETRY_DELAYS_IN_MS`).
const RETRY_DELAYS_MS: [i64; 2] = [60_000, 300_000];
/// How far a wait strays either way, so a burst of failures is not one of retries
/// (`RETRY_JITTER_RATIO`).
const RETRY_JITTER_RATIO: f64 = 0.2;
/// How much of an error a run keeps (`MAX_ATTEMPT_ERROR_LENGTH`).
const MAX_ERROR_LENGTH: usize = 400;
/// How much of an error is read for its kind: what decides it is at its start.
const READ_ERROR_LENGTH: usize = 2_000;

/// Why an attempt failed, as the thing a person can act on (`AIRunFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The provider did not answer within its response timeout.
    ProviderTimeout,
    /// The provider could not be reached, was overloaded or rate limited.
    ProviderUnavailable,
    /// The provider refused the request: its key, its model or its quota.
    ProviderRejected,
    /// The request no longer fitted in the model's context window.
    ContextWindow,
    /// There is no LLM provider to use, or it is not set up.
    NotConfigured,
    /// One of the project's own daily AI limits was reached.
    LimitReached,
    /// The Daily Incident AI Token Limit is 0.
    IncidentTokenLimitPaused,
    /// Today's work used up the Daily Incident AI Token Limit.
    IncidentTokenLimitUsedUp,
    /// The Daily Alert AI Token Limit is 0.
    AlertTokenLimitPaused,
    /// Today's work used up the Daily Alert AI Token Limit.
    AlertTokenLimitUsedUp,
    /// The project's AI credits are used up.
    CreditsUsedUp,
    /// The server running it shut down, or the attempt stopped reporting.
    ServerStopped,
    /// Anything else.
    Other,
}

impl FailureKind {
    /// Its name, as the Dashboard reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderTimeout => "ProviderTimeout",
            Self::ProviderUnavailable => "ProviderUnavailable",
            Self::ProviderRejected => "ProviderRejected",
            Self::ContextWindow => "ContextWindow",
            Self::NotConfigured => "NotConfigured",
            Self::LimitReached => "LimitReached",
            Self::IncidentTokenLimitPaused => "IncidentTokenLimitPaused",
            Self::IncidentTokenLimitUsedUp => "IncidentTokenLimitUsedUp",
            Self::AlertTokenLimitPaused => "AlertTokenLimitPaused",
            Self::AlertTokenLimitUsedUp => "AlertTokenLimitUsedUp",
            Self::CreditsUsedUp => "CreditsUsedUp",
            Self::ServerStopped => "ServerStopped",
            Self::Other => "Other",
        }
    }

    /// How many attempts a run gets in all for a failure of this kind (`getMaxAttempts`).
    const fn max_attempts(self) -> i32 {
        match self {
            Self::ProviderTimeout | Self::ProviderUnavailable => PROVIDER_FAILURE_MAX_ATTEMPTS,
            Self::ServerStopped | Self::Other => MAX_ATTEMPTS,
            _ => 1,
        }
    }

    /// Whether whose provider it was is part of the failure (`PROVIDER_FIXED_FAILURE_KINDS`).
    const fn is_the_providers(self) -> bool {
        matches!(
            self,
            Self::ProviderTimeout | Self::ProviderUnavailable | Self::ProviderRejected
        )
    }
}

/// The kinds told by words an error holds, in the order they are tried
/// (`classifyAIRunFailureMessage`).
static FAILURE_WORDS: LazyLock<Vec<(FailureKind, Regex)>> = LazyLock::new(|| {
    [
        (
            FailureKind::NotConfigured,
            r"(?i)no llm provider configured|llm provider type is not configured|no ai provider",
        ),
        (
            FailureKind::IncidentTokenLimitPaused,
            r"(?i)\bDaily Incident AI Token Limit is set to 0\b",
        ),
        (
            FailureKind::AlertTokenLimitPaused,
            r"(?i)\bDaily Alert AI Token Limit is set to 0\b",
        ),
        (
            FailureKind::IncidentTokenLimitUsedUp,
            r"(?i)\bused (?:up today's|[\d,]{1,20} of its) Daily Incident AI Token Limit\b",
        ),
        (
            FailureKind::AlertTokenLimitUsedUp,
            r"(?i)\bused (?:up today's|[\d,]{1,20} of its) Daily Alert AI Token Limit\b",
        ),
        (
            FailureKind::LimitReached,
            r"(?i)token budget exhausted|reached its daily AI (?:token|spend) limit",
        ),
        (
            FailureKind::CreditsUsedUp,
            r"(?i)AI credits are used up|AI credit balance is used up|out of AI credits|insufficient AI balance",
        ),
        (
            FailureKind::ContextWindow,
            r"(?i)larger than the model's context window|context length|context window|context_length_exceeded|prompt is too long|input is too long|exceeds? (?:the )?context limit|exceeds the maximum number of tokens",
        ),
        (
            FailureKind::ServerStopped,
            r"(?i)stopped reporting progress|handed back to the queue|server running it shut down",
        ),
        (
            FailureKind::ProviderTimeout,
            r"(?i)did not respond in time|did not respond within|timed out|timeout of \d+ ?ms exceeded|gateway timeout|ETIMEDOUT",
        ),
        (
            FailureKind::ProviderRejected,
            r"(?i)invalid[ _]api[ _]key|incorrect api key|invalid x-api-key|unauthori[sz]ed|authentication_error|permission_denied|model_not_found|model not found|does not exist or you do not have access|insufficient_quota|exceeded your current quota|insufficient balance|not enough balance",
        ),
        (
            FailureKind::ProviderUnavailable,
            r"(?i)rate[ _]limit|too many requests|overloaded|service unavailable|bad gateway|internal server error|server_error|the server had an error|could not be reached|refused the connection|closed the connection|could not be resolved|secure connection to the LLM provider|ECONNREFUSED|ECONNRESET|socket hang up",
        ),
    ]
    .into_iter()
    .filter_map(|(kind, pattern)| Regex::new(pattern).ok().map(|regex| (kind, regex)))
    .collect()
});

/// The status a provider answered with, where an error names it: `HTTP 503`.
static ANSWERED_STATUS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\bHTTP ([1-5]\d\d)\b").ok());

/// The kind of failure an error's words tell, or, where they tell none, the status it says the
/// provider answered with (`AIRunRetryPolicy.classifyFailure`): a 429 or a 5xx is a provider that
/// is down or overloaded, any other 4xx a refusal of the request.
pub fn classify_failure(message: &str) -> FailureKind {
    let start: String = message.chars().take(READ_ERROR_LENGTH).collect();
    FAILURE_WORDS
        .iter()
        .find(|(_, words)| words.is_match(&start))
        .map_or_else(|| kind_of_status(&start), |(kind, _)| *kind)
}

/// The kind of failure the status in `message` tells, [`FailureKind::Other`] without one.
fn kind_of_status(message: &str) -> FailureKind {
    let status = ANSWERED_STATUS.as_ref().and_then(|pattern| {
        let mut found = pattern.create_captures();
        pattern.captures(message, &mut found);
        message
            .get(found.get_group(1)?.range())?
            .parse::<u16>()
            .ok()
    });
    match status {
        Some(408) => FailureKind::ProviderTimeout,
        Some(429 | 500..) => FailureKind::ProviderUnavailable,
        Some(400..) => FailureKind::ProviderRejected,
        _ => FailureKind::Other,
    }
}

/// The response timeout a provider missed, as its error says it ("did not respond within 60
/// seconds").
fn missed_timeout_seconds(message: &str) -> Option<u32> {
    const WORDS: &str = "did not respond within ";
    let start: String = message.chars().take(READ_ERROR_LENGTH).collect();
    let after = start
        .to_ascii_lowercase()
        .split_once(WORDS)
        .map(|(_, after)| after.to_string())?;
    let (digits, rest) = after.split_once(' ')?;
    (digits.len() <= 6 && rest.starts_with("second"))
        .then(|| digits.parse().ok())
        .flatten()
}

/// Whether a failed run is tried again, and when (`AIRunRetryDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decision {
    kind: FailureKind,
    /// The attempt that failed, from 1; hand-backs do not count.
    attempt: i32,
    max_attempts: i32,
    /// The wait before the next attempt; `None` when there is none.
    retry_in: Option<Duration>,
    timeout_seconds: Option<u32>,
}

/// `AIRunRetryPolicy.decide`; `jitter` is from 0 to 1.
fn decide(message: &str, attempt: i32, may_be_repeated: bool, jitter: f64) -> Decision {
    let kind = classify_failure(message);
    let attempt = attempt.max(1);
    let retry_in = (may_be_repeated && attempt < kind.max_attempts()).then(|| {
        let index = usize::try_from(attempt - 1).unwrap_or(0);
        let base = RETRY_DELAYS_MS[index.min(RETRY_DELAYS_MS.len() - 1)];
        let strays = base as f64 * RETRY_JITTER_RATIO * (jitter.clamp(0.0, 1.0) * 2.0 - 1.0);
        Duration::milliseconds(base + strays.round() as i64)
    });
    Decision {
        kind,
        attempt,
        max_attempts: if retry_in.is_some() {
            kind.max_attempts()
        } else {
            attempt
        },
        retry_in,
        timeout_seconds: (kind == FailureKind::ProviderTimeout)
            .then(|| missed_timeout_seconds(message))
            .flatten(),
    }
}

/// How a failed attempt left its run (`FailedAttemptResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct FailedAttempt {
    /// What became of the run.
    pub outcome: FailedAttemptOutcome,
    /// How the attempt ended, for the run's activity (`AIRunAttemptEnd`).
    pub attempt_end: Value,
}

/// What became of a run whose attempt failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedAttemptOutcome {
    /// It is queued again, for a later attempt.
    Requeued,
    /// It is over, as an error.
    Finalized,
    /// Another attempt, or a person, had moved it on already.
    Noop,
}

impl FailedAttemptOutcome {
    /// The activity that says so, if any.
    pub const fn event_type(self) -> Option<&'static str> {
        match self {
            Self::Requeued => Some("AttemptEnded"),
            Self::Finalized => Some("RunFailed"),
            Self::Noop => None,
        }
    }
}

fn clipped(message: &str) -> String {
    message.chars().take(MAX_ERROR_LENGTH).collect()
}

/// Ends the attempt `attempt_count` of a running run that failed with `message`: queued again
/// for later when a repeat could fix it, else over (`failOrRequeueWithDetails`). A run that
/// `may_not_be_repeated`, because its subject is gone or it may have changed something outside
/// OneUptime, is over.
pub async fn fail_or_requeue(
    pool: &PgPool,
    run_id: Uuid,
    attempt_count: i32,
    handed_back_count: i32,
    message: &str,
    may_not_be_repeated: bool,
) -> Result<FailedAttempt, sqlx::Error> {
    let now = Utc::now();
    let decision = decide(
        message,
        attempt_count.saturating_sub(handed_back_count),
        !may_not_be_repeated,
        rand::random::<f64>(),
    );
    let message = clipped(message);
    let retry_at = decision.retry_in.map(|wait| now + wait);
    let moved = match retry_at {
        Some(retry_at) => {
            sqlx::query(
                r#"UPDATE "AIRun"
                      SET "status" = 'Queued', "codeFixRecommendation" = 'NotRecommended',
                          "errorMessage" = $3, "retryAt" = $4, "updatedAt" = now(),
                          "version" = "version" + 1
                    WHERE "_id" = $1 AND "status" = 'Running'
                      AND COALESCE("attemptCount", 0) = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(attempt_count)
            .bind(format!(
                "Attempt {attempt_count} failed and the run was requeued: {message}"
            ))
            .bind(retry_at)
            .execute(pool)
            .await?
        }
        None => {
            sqlx::query(
                r#"UPDATE "AIRun"
                      SET "status" = 'Error', "codeFixRecommendation" = 'NotRecommended',
                          "errorMessage" = $3, "completedAt" = now(), "updatedAt" = now(),
                          "version" = "version" + 1
                    WHERE "_id" = $1 AND "status" = 'Running'
                      AND COALESCE("attemptCount", 0) = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(attempt_count)
            .bind(&message)
            .execute(pool)
            .await?
        }
    };
    let provider_is_global =
        decision.kind.is_the_providers() && last_call_used_global_provider(pool, run_id).await;
    Ok(FailedAttempt {
        outcome: match (moved.rows_affected(), retry_at) {
            (0, _) => FailedAttemptOutcome::Noop,
            (_, Some(_)) => FailedAttemptOutcome::Requeued,
            (_, None) => FailedAttemptOutcome::Finalized,
        },
        attempt_end: attempt_end(&decision, retry_at, provider_is_global),
    })
}

/// `AIRunRetryPolicy.toAttemptEnd`.
fn attempt_end(
    decision: &Decision,
    next_attempt_at: Option<DateTime<Utc>>,
    provider_is_global: bool,
) -> Value {
    let mut end = Map::new();
    let outcome = if decision.retry_in.is_some() {
        "WillRetry"
    } else {
        "GaveUp"
    };
    end.insert("outcome".to_string(), json!(outcome));
    end.insert("failureKind".to_string(), json!(decision.kind.as_str()));
    end.insert("attempt".to_string(), json!(decision.attempt));
    end.insert("maxAttempts".to_string(), json!(decision.max_attempts));
    if let Some(at) = next_attempt_at {
        end.insert("nextAttemptAt".to_string(), json!(iso_date(at)));
    }
    if let Some(seconds) = decision.timeout_seconds {
        end.insert("timeoutInSeconds".to_string(), json!(seconds));
    }
    if provider_is_global {
        end.insert("providerIsGlobal".to_string(), json!(true));
    }
    Value::Object(end)
}

/// Whether the run's last model call went to the provider the server's admin set up, which a
/// project's members cannot change (`didLastModelCallUseGlobalProvider`).
async fn last_call_used_global_provider(pool: &PgPool, run_id: Uuid) -> bool {
    sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "isGlobalProvider" FROM "LlmLog"
            WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%run_id, "AI: could not read which LLM provider a run used last: {error}");
        None
    })
    .flatten()
    .unwrap_or(false)
}

/// Says on a run's activity how an attempt ended that cannot say so itself - its server is
/// gone, or going - after everything it wrote (`recordAttemptEnd`). The run has moved on
/// already, so a failure is only logged.
pub async fn record_attempt_end(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    event_type: &str,
    attempt_end: Value,
) {
    let written = sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "version", "projectId", "aiRunId", "sequence", "eventType", "resultSummary",
               "createdByActorType"
           )
           SELECT $1, 1, $2, $3, COALESCE(MAX("sequence"), -1) + 1, $4, $5, 'System'
             FROM "AIRunEvent" WHERE "aiRunId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(run_id)
    .bind(event_type)
    .bind(json!({ "attemptEnd": attempt_end }))
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::error!(%run_id, "AI: could not record how an attempt of a run ended: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_told_by_its_words() {
        for (message, kind) in [
            (
                "No LLM provider configured for this project.",
                FailureKind::NotConfigured,
            ),
            (
                "The LLM provider did not respond within 60 seconds.",
                FailureKind::ProviderTimeout,
            ),
            (
                "OpenAI API error: 429 Too Many Requests",
                FailureKind::ProviderUnavailable,
            ),
            ("Incorrect API key provided.", FailureKind::ProviderRejected),
            // What a run keeps of a refusal: the provider's first line, or its status.
            (
                "OpenAI API error: The server had an error while processing your request. Sorry about that!",
                FailureKind::ProviderUnavailable,
            ),
            (
                "OpenAI API error: The model gpt-9 does not exist or you do not have access to it.",
                FailureKind::ProviderRejected,
            ),
            (
                "The LLM provider answered HTTP 502 Bad Gateway. Review the provider under Project Settings → AI → LLM Providers, then try again.",
                FailureKind::ProviderUnavailable,
            ),
            (
                "The LLM provider answered HTTP 504 Gateway Timeout. Review the provider under Project Settings → AI → LLM Providers, then try again.",
                FailureKind::ProviderTimeout,
            ),
            (
                "The prompt is too long for this model.",
                FailureKind::ContextWindow,
            ),
            (
                "The Daily Incident AI Token Limit is set to 0, which pauses automatic AI work for incidents.",
                FailureKind::IncidentTokenLimitPaused,
            ),
            (
                "Automatic AI work for alerts used 1,204 of its Daily Alert AI Token Limit of 1,000 tokens today.",
                FailureKind::AlertTokenLimitUsedUp,
            ),
            (
                "This project reached its daily AI spend limit.",
                FailureKind::LimitReached,
            ),
            ("Something else broke.", FailureKind::Other),
            // The provider's own words tell nothing: the status it answered with does.
            (
                "Investigation failed: OpenAICompatible API error: The model is on fire (HTTP 500 Internal Server Error)",
                FailureKind::ProviderUnavailable,
            ),
            (
                "Anthropic API error: Come back later (HTTP 529)",
                FailureKind::ProviderUnavailable,
            ),
            (
                "OpenAI API error: slow down (HTTP 429 Too Many Requests)",
                FailureKind::ProviderUnavailable,
            ),
            (
                "OpenAICompatible API error: Too late (HTTP 408 Request Timeout)",
                FailureKind::ProviderTimeout,
            ),
            (
                "OpenAICompatible API error: Your team may not use this (HTTP 403 Forbidden)",
                FailureKind::ProviderRejected,
            ),
            // The words come first, and a number that is no such status tells nothing.
            (
                "OpenAI API error: This model's maximum context length is 8192 tokens (HTTP 400 Bad Request)",
                FailureKind::ContextWindow,
            ),
            ("HTTP 5000 and HTTP 302.", FailureKind::Other),
        ] {
            assert_eq!(classify_failure(message), kind, "{message}");
        }
        assert_eq!(FAILURE_WORDS.len(), 12, "every pattern is read");
        assert!(ANSWERED_STATUS.is_some());
    }

    #[test]
    fn a_provider_s_failure_waits_longer_each_time_and_gets_three_attempts() {
        let slow = "The LLM provider did not respond within 45 seconds.";
        let first = decide(slow, 1, true, 0.5);
        assert_eq!(first.retry_in, Some(Duration::seconds(60)));
        assert_eq!((first.max_attempts, first.timeout_seconds), (3, Some(45)));
        assert_eq!(
            decide(slow, 2, true, 0.0).retry_in,
            Some(Duration::seconds(240))
        );
        assert_eq!(
            decide(slow, 2, true, 1.0).retry_in,
            Some(Duration::seconds(360))
        );
        let last = decide(slow, 3, true, 0.5);
        assert_eq!((last.retry_in, last.max_attempts), (None, 3));
        // An outage the provider describes in words of its own, too.
        let down =
            "OpenAICompatible API error: The model is on fire (HTTP 500 Internal Server Error)";
        assert_eq!(
            decide(down, 2, true, 0.5).retry_in,
            Some(Duration::seconds(300))
        );
    }

    #[test]
    fn what_a_repeat_cannot_fix_is_not_repeated() {
        for (message, attempt, may_be_repeated) in [
            ("Incorrect API key provided.", 1, true),
            ("OpenAI API error: No (HTTP 403 Forbidden)", 1, true),
            ("Something else broke.", 2, true),
            ("Something else broke.", 1, false),
        ] {
            let decision = decide(message, attempt, may_be_repeated, 0.5);
            assert_eq!(decision.retry_in, None, "{message}");
            assert_eq!(decision.max_attempts, attempt);
        }
        assert!(decide("Something else broke.", 1, true, 0.5)
            .retry_in
            .is_some());
    }

    #[test]
    fn an_attempt_s_end_is_written_as_the_dashboard_reads_it() {
        let decision = decide("The LLM provider timed out.", 1, true, 0.5);
        let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .map(|at| at.with_timezone(&Utc))
            .ok();
        assert_eq!(
            attempt_end(&decision, at, true),
            json!({
                "outcome": "WillRetry", "failureKind": "ProviderTimeout", "attempt": 1,
                "maxAttempts": 3, "nextAttemptAt": "2026-01-02T03:04:05.000Z",
                "providerIsGlobal": true,
            })
        );
        let over = decide("Incorrect API key provided.", 1, true, 0.5);
        assert_eq!(
            attempt_end(&over, None, false),
            json!({
                "outcome": "GaveUp", "failureKind": "ProviderRejected", "attempt": 1,
                "maxAttempts": 1,
            })
        );
    }
}

#[cfg(test)]
#[path = "run_attempts_tests.rs"]
mod coverage_tests;
