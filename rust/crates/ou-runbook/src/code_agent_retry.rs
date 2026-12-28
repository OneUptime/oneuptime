//! Whether a failed model call of the code agent is made again, and when (Node's
//! `CodeAgentCompletionRetry`, by the rule its `AIRunRetryPolicy` sets every durable AI run).
//!
//! A task used to fail on the first model call that failed - a provider overloaded for a minute,
//! the OneUptime server restarting under it - throwing away everything it had done. Now each
//! call is judged:
//!
//! - a provider that is down, overloaded or too slow, or a server that could not be reached: the
//!   call is made again after a minute, then after five (three attempts in all), the run kept
//!   alive meanwhile;
//! - any other failure a repeat could fix: once more, after a minute;
//! - a failure no repeat gets past - the provider refused the request, a limit of the run or the
//!   project was reached, the run is no longer running: the task fails at once and says why.
//!
//! Only the model call is made again: it changes nothing, and no tool runs twice. A conversation
//! too long for the model's context window - or for the server to take in one request - is not
//! waited out either: the agent cuts it (`code_agent_context`) and asks again at once.
//!
//! The kind of failure is the server's word: its answer names it (`failureKind`), read from its
//! words by the classifier its own queue of AI runs uses. An answer that names none, or only
//! `Other` - a proxy's page, a server from before it named them, no answer at all - is told by
//! its status, as `AIRunRetryPolicy.classifyFailure` told one whose words said nothing.

use std::time::Duration;

use crate::code_agent::CodeAgentError;

/// The wait before the second attempt, and before the third (`RETRY_DELAYS_IN_MS`).
pub const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(300)];
/// How far each wait strays either way, so the runs a provider outage failed together do not all
/// call it again in the same second (`RETRY_JITTER_RATIO`).
pub const RETRY_JITTER_RATIO: f64 = 0.2;

/// What a server or a proxy answers a request it gave up waiting for.
const HTTP_REQUEST_TIMEOUT: u16 = 408;
/// What a server or a proxy answers a request body larger than it takes.
const HTTP_PAYLOAD_TOO_LARGE: u16 = 413;
/// What a server answers a client that asks too often.
const HTTP_TOO_MANY_REQUESTS: u16 = 429;
/// How much of a failure's words the run's log keeps.
const MAX_DESCRIBED_ERROR_CHARS: usize = 300;

/// Why a model call failed, as the server names it (`AIRunFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelCallFailureKind {
    /// The provider did not answer within its response timeout.
    ProviderTimeout,
    /// The provider could not be reached, was overloaded or rate limited - or the OneUptime
    /// server could not be reached.
    ProviderUnavailable,
    /// The provider, or the server, refused the request.
    ProviderRejected,
    /// The conversation no longer fits in the model's context window.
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
    /// The server running the work shut down.
    ServerStopped,
    /// Anything else.
    Other,
}

impl ModelCallFailureKind {
    /// The kind a server names (`failureKind`); none for a name this Runner does not know.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "ProviderTimeout" => Self::ProviderTimeout,
            "ProviderUnavailable" => Self::ProviderUnavailable,
            "ProviderRejected" => Self::ProviderRejected,
            "ContextWindow" => Self::ContextWindow,
            "NotConfigured" => Self::NotConfigured,
            "LimitReached" => Self::LimitReached,
            "IncidentTokenLimitPaused" => Self::IncidentTokenLimitPaused,
            "IncidentTokenLimitUsedUp" => Self::IncidentTokenLimitUsedUp,
            "AlertTokenLimitPaused" => Self::AlertTokenLimitPaused,
            "AlertTokenLimitUsedUp" => Self::AlertTokenLimitUsedUp,
            "CreditsUsedUp" => Self::CreditsUsedUp,
            "ServerStopped" => Self::ServerStopped,
            "Other" => Self::Other,
            _ => return None,
        })
    }

    /// How many attempts a call gets in all for a failure of this kind (`getMaxAttempts`): a
    /// provider's failure three, a failure no repeat gets past one, any other two.
    pub const fn max_attempts(self) -> u32 {
        match self {
            Self::ProviderTimeout | Self::ProviderUnavailable => 3,
            Self::ServerStopped | Self::Other => 2,
            Self::ProviderRejected
            | Self::ContextWindow
            | Self::NotConfigured
            | Self::LimitReached
            | Self::IncidentTokenLimitPaused
            | Self::IncidentTokenLimitUsedUp
            | Self::AlertTokenLimitPaused
            | Self::AlertTokenLimitUsedUp
            | Self::CreditsUsedUp => 1,
        }
    }
}

/// The kind of failure a failed model call is: the one the server named, when it named one its
/// words tell; otherwise by the status it answered with - a 429 or a 5xx is a service
/// unavailable for now, a 408 one too slow, any other 4xx a refusal - and a call that got no
/// answer is a server out of reach, or too slow when its time ran out (`classifyFailure`). Any
/// other error is one a repeat may fix.
pub fn failure_kind(error: &CodeAgentError) -> ModelCallFailureKind {
    let CodeAgentError::ModelCall(failure) = error else {
        return ModelCallFailureKind::Other;
    };
    let named = failure
        .failure_kind
        .as_deref()
        .and_then(ModelCallFailureKind::parse)
        .filter(|kind| *kind != ModelCallFailureKind::Other);
    if let Some(kind) = named {
        return kind;
    }
    match failure.status {
        None if failure.timed_out => ModelCallFailureKind::ProviderTimeout,
        None => ModelCallFailureKind::ProviderUnavailable,
        Some(status) if status == HTTP_TOO_MANY_REQUESTS || status >= 500 => {
            ModelCallFailureKind::ProviderUnavailable
        }
        Some(HTTP_REQUEST_TIMEOUT) => ModelCallFailureKind::ProviderTimeout,
        Some(status) if status >= 400 => ModelCallFailureKind::ProviderRejected,
        Some(_) => ModelCallFailureKind::Other,
    }
}

/// Whether the model server said the conversation does not fit in the model's window
/// (`isContextWindowError`).
pub fn is_context_window_error(error: &CodeAgentError) -> bool {
    failure_kind(error) == ModelCallFailureKind::ContextWindow
}

/// Whether the conversation was larger than the OneUptime server takes in one request: an HTTP
/// 413, from the server or a proxy in front of it, which answers with a page of its own, not the
/// server's words (`isRequestTooLarge`). Like a full context window, it is cut and sent again at
/// once - never waited out, and never a refusal that ends the task.
pub fn is_request_too_large(error: &CodeAgentError) -> bool {
    matches!(error, CodeAgentError::ModelCall(failure) if failure.status == Some(HTTP_PAYLOAD_TOO_LARGE))
}

/// Whether a failed model call is made again, and when (`AIRunRetryDecision`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryDecision {
    /// Whether the call is made again.
    pub should_retry: bool,
    /// The kind of failure.
    pub kind: ModelCallFailureKind,
    /// The attempt that failed, counted from 1.
    pub attempt: u32,
    /// How many attempts this kind of failure gets in all - as many as were made, when there is
    /// no other.
    pub max_attempts: u32,
    /// The wait before the next attempt, when there is one.
    pub delay: Duration,
}

/// Whether the call whose attempt `attempt` failed with `error` is made again, and after how
/// long; `jitter`, from 0 to 1, moves the wait within a fifth of it either way (`decide`, a model
/// call being safe to repeat: it changes nothing outside OneUptime).
pub fn decide(error: &CodeAgentError, attempt: u32, jitter: f64) -> RetryDecision {
    let kind = failure_kind(error);
    let attempt = attempt.max(1);
    let should_retry = attempt < kind.max_attempts();
    RetryDecision {
        should_retry,
        kind,
        attempt,
        max_attempts: if should_retry {
            kind.max_attempts()
        } else {
            attempt
        },
        delay: if should_retry {
            retry_delay(attempt, jitter)
        } else {
            Duration::ZERO
        },
    }
}

/// How long to wait after attempt `attempt` failed: its step of [`RETRY_DELAYS`] (the last step
/// for any later attempt), moved by up to [`RETRY_JITTER_RATIO`] either way as `jitter` says
/// (`getRetryDelayInMs`).
pub fn retry_delay(attempt: u32, jitter: f64) -> Duration {
    let step = usize::try_from(attempt.max(1) - 1).unwrap_or(usize::MAX);
    let base = RETRY_DELAYS
        .get(step)
        .or(RETRY_DELAYS.last())
        .map_or(0.0, |delay| delay.as_millis() as f64);
    let strays = base * RETRY_JITTER_RATIO * (jitter.clamp(0.0, 1.0) * 2.0 - 1.0);
    Duration::from_millis((base + strays).round().max(0.0) as u64)
}

/// A failure's words for the run's log, kept short (`describeError`).
pub fn describe_error(error: &CodeAgentError) -> String {
    let words = error.to_string();
    if words.chars().count() > MAX_DESCRIBED_ERROR_CHARS {
        format!(
            "{}...",
            words
                .chars()
                .take(MAX_DESCRIBED_ERROR_CHARS)
                .collect::<String>()
        )
    } else {
        words
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_agent::ModelCallFailure;

    fn failed(status: Option<u16>, kind: Option<&str>) -> CodeAgentError {
        CodeAgentError::ModelCall(ModelCallFailure {
            message: "The call failed.".to_string(),
            status,
            failure_kind: kind.map(ToOwned::to_owned),
            timed_out: false,
        })
    }

    #[test]
    fn the_servers_word_comes_first_then_its_status() {
        use ModelCallFailureKind as Kind;
        for (status, named, kind) in [
            // The server named what its words tell.
            (Some(400), Some("ContextWindow"), Kind::ContextWindow),
            (
                Some(400),
                Some("ProviderUnavailable"),
                Kind::ProviderUnavailable,
            ),
            (Some(429), Some("LimitReached"), Kind::LimitReached),
            // Its words told nothing, or it named nothing: the status.
            (Some(400), Some("Other"), Kind::ProviderRejected),
            (Some(400), None, Kind::ProviderRejected),
            (Some(401), None, Kind::ProviderRejected),
            (Some(429), None, Kind::ProviderUnavailable),
            (Some(500), None, Kind::ProviderUnavailable),
            (Some(502), Some("Other"), Kind::ProviderUnavailable),
            (Some(408), None, Kind::ProviderTimeout),
            (Some(413), None, Kind::ProviderRejected),
            // A name this Runner does not know is no word.
            (Some(503), Some("SomethingNew"), Kind::ProviderUnavailable),
            // No answer at all: the server is out of reach.
            (None, None, Kind::ProviderUnavailable),
        ] {
            assert_eq!(
                failure_kind(&failed(status, named)),
                kind,
                "{status:?} {named:?}"
            );
        }
        let slow = CodeAgentError::ModelCall(ModelCallFailure {
            message: "operation timed out".to_string(),
            status: None,
            failure_kind: None,
            timed_out: true,
        });
        assert_eq!(failure_kind(&slow), Kind::ProviderTimeout);
        // Any other error is one a repeat may fix.
        let other = CodeAgentError::BackendError("invalid llm-completion response".to_string());
        assert_eq!(failure_kind(&other), Kind::Other);
    }

    #[test]
    fn a_providers_failure_gets_three_attempts_a_minute_then_five_apart() {
        let unavailable = failed(Some(503), None);
        let first = decide(&unavailable, 1, 0.5);
        assert!(first.should_retry);
        assert_eq!(
            (first.max_attempts, first.delay),
            (3, Duration::from_secs(60))
        );
        let second = decide(&unavailable, 2, 0.5);
        assert_eq!(second.delay, Duration::from_secs(300));
        // A fifth either way.
        assert_eq!(decide(&unavailable, 1, 0.0).delay, Duration::from_secs(48));
        assert_eq!(decide(&unavailable, 1, 1.0).delay, Duration::from_secs(72));
        assert_eq!(decide(&unavailable, 2, 1.0).delay, Duration::from_secs(360));
        let third = decide(&unavailable, 3, 0.5);
        assert!(!third.should_retry);
        assert_eq!((third.max_attempts, third.delay), (3, Duration::ZERO));
    }

    #[test]
    fn what_a_repeat_cannot_fix_is_not_repeated_and_anything_else_is_once() {
        for permanent in [
            failed(Some(400), None),
            failed(Some(400), Some("ContextWindow")),
            failed(Some(429), Some("LimitReached")),
            failed(Some(400), Some("NotConfigured")),
            failed(Some(402), Some("CreditsUsedUp")),
            failed(Some(400), Some("IncidentTokenLimitUsedUp")),
        ] {
            let decision = decide(&permanent, 1, 0.5);
            assert!(!decision.should_retry, "{permanent}");
            assert_eq!(decision.max_attempts, 1);
        }
        let other = CodeAgentError::BackendError("invalid llm-completion response".to_string());
        assert!(decide(&other, 1, 0.5).should_retry);
        assert_eq!(decide(&other, 1, 0.5).max_attempts, 2);
        assert!(!decide(&other, 2, 0.5).should_retry);
    }

    #[test]
    fn too_large_is_a_413_and_a_context_window_is_the_servers_word() {
        assert!(is_request_too_large(&failed(Some(413), None)));
        assert!(!is_request_too_large(&failed(
            Some(400),
            Some("ContextWindow")
        )));
        assert!(is_context_window_error(&failed(
            Some(400),
            Some("ContextWindow")
        )));
        assert!(!is_context_window_error(&failed(Some(413), None)));
    }

    #[test]
    fn a_failure_is_described_in_at_most_300_characters() {
        let long = CodeAgentError::ModelCall(ModelCallFailure {
            message: "x".repeat(400),
            status: Some(500),
            failure_kind: None,
            timed_out: false,
        });
        assert_eq!(describe_error(&long), format!("{}...", "x".repeat(300)));
        assert_eq!(describe_error(&failed(Some(500), None)), "The call failed.");
    }
}
