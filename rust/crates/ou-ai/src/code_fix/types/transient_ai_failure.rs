//! Whether an AI failure is worth trying again by itself (Node's
//! `Types/AI/TransientAIFailure`): the one place that decides it, for every AI feature that
//! retries on its own, a code task's turn (`CodeFixAutoRetry`) first.
//!
//! A failure is transient when trying the same thing again a little later can work: the
//! provider was busy or briefly down (429, 5xx, "overloaded"), a call timed out, the network
//! dropped, or the Runner doing the work went away. Anything that will fail the same way again
//! (a refused key, no credits or quota, a request too long for the model, a budget or limit
//! reached, a content refusal) is not.
//!
//! Only the start of the text is read ([`MAX_FAILURE_TEXT_READ`] UTF-16 code units, as Node's
//! `substring` counts them), lowercased, and searched for plain words, never with a regular
//! expression, so a long message cannot make it slow.

use serde::{Deserialize, Serialize};

/// Why a failure is worth trying again (`TransientAIFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TransientAIFailureKind {
    /// 429, "rate limit", "too many requests".
    RateLimited,
    /// 5xx, "overloaded", "service unavailable", or the call failed outright.
    ProviderUnavailable,
    /// A call took too long.
    TimedOut,
    /// The connection dropped or was refused.
    NetworkError,
    /// The Runner working on it stopped reporting (it restarted or crashed).
    RunnerWentAway,
}

impl TransientAIFailureKind {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::RateLimited,
        Self::ProviderUnavailable,
        Self::TimedOut,
        Self::NetworkError,
        Self::RunnerWentAway,
    ];

    /// The kind as Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RateLimited => "RateLimited",
            Self::ProviderUnavailable => "ProviderUnavailable",
            Self::TimedOut => "TimedOut",
            Self::NetworkError => "NetworkError",
            Self::RunnerWentAway => "RunnerWentAway",
        }
    }

    /// The kind `value` names, if it names one (`TransientAIFailure.isKind`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn read(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// How much of a failure's text is read, in UTF-16 code units.
pub const MAX_FAILURE_TEXT_READ: usize = 2000;

/// Words that say the same request will fail again: they win over any sign of a transient
/// failure in the same text ("429 insufficient_quota" is billing, not a busy provider).
const LASTING_SIGNS: &[&str] = &[
    "insufficient_quota",
    "insufficient quota",
    "quota exceeded",
    "exceeded your current quota",
    "billing",
    "credit",
    "invalid api key",
    "invalid_api_key",
    "incorrect api key",
    "api key not valid",
    "authentication",
    "unauthorized",
    "permission denied",
    "forbidden",
    "context length",
    "context_length",
    "maximum context",
    "too many tokens",
    "prompt is too long",
    "content policy",
    "content_filter",
    "budget",
    "daily limit",
    "time limit",
    "per run",
    "may make no more",
    "model not found",
    "does not exist",
    "not supported",
    "was stopped",
];

/// HTTP statuses that say the same request will fail again.
const LASTING_STATUS_CODES: &[&str] = &["400", "401", "402", "403", "404", "413", "422"];

/// The signs of each transient kind, in the order they are asked.
struct TransientSign {
    kind: TransientAIFailureKind,
    words: &'static [&'static str],
    status_codes: &'static [&'static str],
}

const TRANSIENT_SIGNS: &[TransientSign] = &[
    TransientSign {
        kind: TransientAIFailureKind::RateLimited,
        words: &["rate limit", "rate_limit", "ratelimit", "too many requests"],
        status_codes: &["429"],
    },
    TransientSign {
        kind: TransientAIFailureKind::TimedOut,
        words: &[
            "timed out",
            "timeout",
            "etimedout",
            "esockettimedout",
            "deadline exceeded",
        ],
        status_codes: &["408"],
    },
    TransientSign {
        kind: TransientAIFailureKind::NetworkError,
        words: &[
            "econnreset",
            "econnrefused",
            "eai_again",
            "socket hang up",
            "network error",
            "fetch failed",
            "connection reset",
            "connection closed",
            "connection refused",
            "could not be reached",
        ],
        status_codes: &[],
    },
    TransientSign {
        kind: TransientAIFailureKind::RunnerWentAway,
        words: &["stopped reporting progress"],
        status_codes: &[],
    },
    TransientSign {
        kind: TransientAIFailureKind::ProviderUnavailable,
        words: &[
            "overloaded",
            "service unavailable",
            "bad gateway",
            "gateway timeout",
            "internal server error",
            "server_error",
            "server error",
            "server had an error",
            "upstream connect error",
            "temporarily unavailable",
            "try again later",
            // What a Runner says when the server could not reach the provider.
            "llm completion request failed",
        ],
        status_codes: &["500", "502", "503", "504", "529"],
    },
];

/// Node's `TransientAIFailure`.
#[derive(Debug, Clone, Copy, Default)]
pub struct TransientAIFailure;

impl TransientAIFailure {
    /// Why trying again can work, or `None` when it cannot (or nothing says so).
    pub fn classify(message: Option<&str>) -> Option<TransientAIFailureKind> {
        let text = read_text(message);
        if text.is_empty() {
            return None;
        }
        if LASTING_SIGNS.iter().any(|sign| text.contains(sign)) {
            return None;
        }
        if LASTING_STATUS_CODES
            .iter()
            .any(|code| has_status_code(&text, code))
        {
            return None;
        }
        TRANSIENT_SIGNS
            .iter()
            .find(|sign| {
                sign.words.iter().any(|word| text.contains(word))
                    || sign
                        .status_codes
                        .iter()
                        .any(|code| has_status_code(&text, code))
            })
            .map(|sign| sign.kind)
    }

    /// Whether trying again can work (`isTransient`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn is_transient(message: Option<&str>) -> bool {
        Self::classify(message).is_some()
    }

    /// Whether `value` is the name of a kind (`isKind`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn is_kind(value: &str) -> bool {
        TransientAIFailureKind::read(value).is_some()
    }
}

/// The start of the text, lowercased, as Node reads it.
fn read_text(message: Option<&str>) -> String {
    message
        .map(|message| ou_config::js::substring(message, MAX_FAILURE_TEXT_READ).to_lowercase())
        .unwrap_or_default()
}

/// Whether `code` stands on its own in `text`, not as part of a longer number: a sentence may
/// end on it ("status 503."), a version may not ("5.03.1").
fn has_status_code(text: &str, code: &str) -> bool {
    text.match_indices(code).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let mut rest = text[index + code.len()..].chars();
        let after = rest.next();
        let after_next = rest.next();
        let is_part_of_number = before.is_some_and(|ch| ch.is_ascii_digit() || ch == '.')
            || after.is_some_and(|ch| ch.is_ascii_digit())
            || (after == Some('.') && after_next.is_some_and(|ch| ch.is_ascii_digit()));
        !is_part_of_number
    })
}
