//! Trying a code task's turn again by itself (Node's `Types/AI/CodeTaskRetry`).
//!
//! A turn that fails for a reason trying again can fix ([`TransientAIFailure`]) is queued
//! again in place, the same turn and the same branch, after a short wait, up to
//! [`CODE_TASK_MAX_ATTEMPTS`] attempts in all. Only when the last attempt fails too does the
//! turn fail. A turn that may already have pushed or opened something is never tried again by
//! itself (`CodeFixAutoRetry`).
//!
//! [`TransientAIFailure`]: super::transient_ai_failure::TransientAIFailure

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

use super::transient_ai_failure::TransientAIFailureKind;

/// Attempts in all: the first, and two more by itself.
pub const CODE_TASK_MAX_ATTEMPTS: i64 = 3;

/// How long to wait before each attempt after the first, in minutes.
pub const CODE_TASK_RETRY_DELAYS_IN_MINUTES: [i64; 2] = [1, 4];

/// How a turn stands with its attempts, for a turn that was tried again by itself or waits
/// to be (`CodeTaskRetryJSON`): what "Retrying (attempt 2 of 3) in 4 min" says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeTaskRetryJson {
    /// The attempt running or waiting to run: 2 is the first retry.
    pub attempt: i64,
    /// Attempts in all.
    pub max_attempts: i64,
    /// When the next attempt starts, while it waits for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<String>,
    /// Why the attempt before failed, when it was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<TransientAIFailureKind>,
    /// What the attempt before failed with, as it was reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What [`CodeTaskRetry::describe`] reads off a turn.
#[derive(Debug, Clone, Default)]
pub struct CodeTaskRetryFacts<'a> {
    /// How many times the turn was tried again by itself (`autoRetryCount`).
    pub retries_done: Option<i64>,
    /// When its next attempt starts (`nextAttemptAt`).
    pub next_attempt_at: Option<DateTime<Utc>>,
    /// Whether it waits in the queue now.
    pub is_queued: bool,
    /// What the attempt before failed with (`retryReason`).
    pub reason: Option<&'a str>,
    /// Why it failed, when that was read.
    pub kind: Option<TransientAIFailureKind>,
}

/// Node's `CodeTaskRetry`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CodeTaskRetry;

impl CodeTaskRetry {
    /// How long to wait before the next attempt, given how many times the turn was tried
    /// again already: 1 minute, then 4.
    pub fn get_delay_in_minutes(retries_done: i64) -> i64 {
        let last = CODE_TASK_RETRY_DELAYS_IN_MINUTES.len() - 1;
        let index = usize::try_from(retries_done.max(0))
            .unwrap_or(usize::MAX)
            .min(last);
        CODE_TASK_RETRY_DELAYS_IN_MINUTES[index]
    }

    /// Whether a turn tried again this many times may be tried once more.
    pub fn may_try_again(retries_done: i64) -> bool {
        retries_done.max(0).saturating_add(1) < CODE_TASK_MAX_ATTEMPTS
    }

    /// How a turn stands with its attempts, or `None` for a turn never tried again.
    pub fn describe(facts: &CodeTaskRetryFacts<'_>) -> Option<CodeTaskRetryJson> {
        let retries_done = facts.retries_done.unwrap_or(0).max(0);
        if retries_done == 0 {
            return None;
        }
        Some(CodeTaskRetryJson {
            attempt: retries_done.saturating_add(1).min(CODE_TASK_MAX_ATTEMPTS),
            max_attempts: CODE_TASK_MAX_ATTEMPTS,
            next_attempt_at: facts
                .next_attempt_at
                .filter(|_| facts.is_queued)
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            kind: facts.kind,
            reason: facts
                .reason
                .filter(|reason| !reason.is_empty())
                .map(str::to_string),
        })
    }
}
