//! The code task types of Node's `Types/AI`: whether a failure is worth trying again
//! (`TransientAIFailure`) and how a turn is tried again by itself (`CodeTaskRetry`), with the
//! cases of Node's `Tests/Types/AI/CodeTaskRetryAndStage.test.ts`.

use chrono::{DateTime, Utc};
use ou_ai::code_fix::types::{
    CodeTaskRetry, CodeTaskRetryFacts, CodeTaskRetryJson, TransientAIFailure,
    TransientAIFailureKind, CODE_TASK_MAX_ATTEMPTS, CODE_TASK_RETRY_DELAYS_IN_MINUTES,
    MAX_FAILURE_TEXT_READ,
};
use serde_json::json;
use std::time::{Duration, Instant};

use super::common::TestResult;

#[test]
fn transient_failures_are_read_by_their_kind() {
    let cases = [
        (
            r#"Anthropic API error: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            TransientAIFailureKind::ProviderUnavailable,
        ),
        (
            "The AI could not finish: LLM completion request failed",
            TransientAIFailureKind::ProviderUnavailable,
        ),
        (
            "Request failed with status code 503.",
            TransientAIFailureKind::ProviderUnavailable,
        ),
        ("502 Bad Gateway", TransientAIFailureKind::ProviderUnavailable),
        (
            r#"OpenAI API error: {"error":{"message":"Rate limit reached for gpt-4o on tokens per min"}}"#,
            TransientAIFailureKind::RateLimited,
        ),
        ("HTTP 429 Too Many Requests", TransientAIFailureKind::RateLimited),
        ("timeout of 120000ms exceeded", TransientAIFailureKind::TimedOut),
        ("connect ETIMEDOUT 10.0.0.4:443", TransientAIFailureKind::TimedOut),
        ("read ECONNRESET", TransientAIFailureKind::NetworkError),
        ("socket hang up", TransientAIFailureKind::NetworkError),
        (
            "The OneUptime server could not be reached for the model call: getaddrinfo ENOTFOUND oneuptime.example",
            TransientAIFailureKind::NetworkError,
        ),
        (
            "LLM completion request failed (HTTP 502)",
            TransientAIFailureKind::ProviderUnavailable,
        ),
        (
            "The Runner working on it stopped reporting progress (it may have restarted).",
            TransientAIFailureKind::RunnerWentAway,
        ),
        // A status code alone says the kind.
        ("upstream answered 408", TransientAIFailureKind::TimedOut),
    ];
    for (message, kind) in cases {
        assert_eq!(
            TransientAIFailure::classify(Some(message)),
            Some(kind),
            "{message}"
        );
        assert!(TransientAIFailure::is_transient(Some(message)), "{message}");
    }
}

#[test]
fn lasting_failures_and_other_texts_are_not_transient() {
    for message in [
        // Will fail the same way again: a key, money, a limit, a request.
        r#"OpenAI API error: {"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}} 429"#,
        "Invalid API key provided",
        "401 Unauthorized",
        "403 Forbidden",
        "LLM completion request failed (HTTP 400)",
        "This fix run has reached its LLM call budget (40 of 40 completion calls). The run must finish with the work done so far.",
        "The project reached its daily limit of AI runs.",
        "prompt is too long: 210000 tokens > 200000 maximum",
        "The model claude-x does not exist",
        // A lasting status code wins over a transient word.
        "HTTP 422: the upstream is overloaded",
        // Nothing transient in it.
        "git push failed: ! [rejected] main -> main (non-fast-forward)",
        "Tests failed: 3 of 120",
        "Task was stopped",
        "",
    ] {
        assert_eq!(TransientAIFailure::classify(Some(message)), None, "{message}");
        assert!(!TransientAIFailure::is_transient(Some(message)), "{message}");
    }
}

/// A count as `toLocaleString("en-US")` writes it: "500,000".
fn en_us(count: u64) -> String {
    let digits = count.to_string();
    let mut written = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

/// `AIAgentRunLimitsHelper.getRefusal`'s words for each reason a run stops, for a project
/// whose every limit is `count` (its time limit `count` minutes).
fn node_refusals(count: u64) -> [String; 5] {
    const LOCATION: &str =
        " Change it in Project Settings → AI → AI Features → More settings → Limits per run.";
    let plural = |one: &str, other: &str| {
        format!("{} {}", en_us(count), if count == 1 { one } else { other })
    };
    [
        format!(
            "This run has reached its time limit of {}, so it may make no more calls.{LOCATION}",
            plural("minute", "minutes")
        ),
        format!(
            "This run has made {}, this project's limit per run, so it may make no more.{LOCATION}",
            plural("model call", "model calls")
        ),
        format!(
            "This run has made {}, this project's limit per run, so it may make no more.{LOCATION}",
            plural("tool call", "tool calls")
        ),
        format!(
            "This run has used this project's limit of {} per run, so it may make no more calls.{LOCATION}",
            plural("token", "tokens")
        ),
        "This run kept repeating calls that showed it nothing new, so it was stopped.".to_string(),
    ]
}

#[test]
fn a_run_that_reached_one_of_its_own_limits_fails_at_once() {
    // As Node prints them.
    assert_eq!(
        node_refusals(500_000)[3],
        "This run has used this project's limit of 500,000 tokens per run, so it may make no more calls. Change it in Project Settings → AI → AI Features → More settings → Limits per run."
    );
    assert_eq!(
        node_refusals(1)[0],
        "This run has reached its time limit of 1 minute, so it may make no more calls. Change it in Project Settings → AI → AI Features → More settings → Limits per run."
    );
    // Whatever the limit's number (#6440): a project's limit of 500 model calls is no 500
    // from the provider.
    for count in [408, 429, 500, 502, 503, 504, 529, 500_000] {
        for refusal in node_refusals(count) {
            assert_eq!(
                TransientAIFailure::classify(Some(&refusal)),
                None,
                "{refusal}"
            );
        }
    }
}

#[test]
fn a_status_code_is_read_only_where_it_stands_on_its_own() {
    assert_eq!(
        TransientAIFailure::classify(Some("used 15030 tokens")),
        None
    );
    assert_eq!(TransientAIFailure::classify(Some("version 5.503.2")), None);
    assert_eq!(TransientAIFailure::classify(Some("build 503.1")), None);
    assert_eq!(
        TransientAIFailure::classify(Some("status (503)")),
        Some(TransientAIFailureKind::ProviderUnavailable)
    );
    // A sentence may end on it.
    assert_eq!(
        TransientAIFailure::classify(Some("gave up at 503.")),
        Some(TransientAIFailureKind::ProviderUnavailable)
    );
    // Found again further on, standing alone there.
    assert_eq!(
        TransientAIFailure::classify(Some("v1.503 then 503")),
        Some(TransientAIFailureKind::ProviderUnavailable)
    );
}

#[test]
fn reads_only_the_start_of_a_long_text() {
    let filler = "x".repeat(MAX_FAILURE_TEXT_READ);
    assert_eq!(
        TransientAIFailure::classify(Some(&format!("{filler} overloaded"))),
        None
    );
    assert_eq!(
        TransientAIFailure::classify(Some(&format!("overloaded {filler}"))),
        Some(TransientAIFailureKind::ProviderUnavailable)
    );
    // The start is counted in UTF-16 code units, as Node's substring counts it.
    let wide = "😀".repeat(MAX_FAILURE_TEXT_READ / 2);
    assert_eq!(
        TransientAIFailure::classify(Some(&format!("{wide}overloaded"))),
        None
    );
    assert_eq!(
        TransientAIFailure::classify(Some(&format!(
            "{}overloaded",
            "😀".repeat(MAX_FAILURE_TEXT_READ / 2 - 5)
        ))),
        Some(TransientAIFailureKind::ProviderUnavailable)
    );

    // A text of millions of characters reads in the time of its first 2,000.
    let long = "5".repeat(5_000_000);
    let started = Instant::now();
    assert_eq!(TransientAIFailure::classify(Some(&long)), None);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_value_that_is_not_text_says_nothing() {
    assert_eq!(TransientAIFailure::classify(None), None);
    assert!(TransientAIFailure::is_kind("RateLimited"));
    assert!(!TransientAIFailure::is_kind("Nope"));
    for kind in TransientAIFailureKind::ALL {
        assert_eq!(TransientAIFailureKind::read(kind.as_str()), Some(kind));
        assert_eq!(json!(kind), json!(kind.as_str()));
    }
}

#[test]
fn three_attempts_in_all() {
    assert_eq!(CODE_TASK_MAX_ATTEMPTS, 3);
    assert!(CodeTaskRetry::may_try_again(0));
    assert!(CodeTaskRetry::may_try_again(1));
    assert!(!CodeTaskRetry::may_try_again(2));
    assert!(!CodeTaskRetry::may_try_again(7));
    assert!(CodeTaskRetry::may_try_again(-3));
    assert!(!CodeTaskRetry::may_try_again(i64::MAX));
}

#[test]
fn waits_longer_before_each_retry() {
    assert_eq!(CODE_TASK_RETRY_DELAYS_IN_MINUTES, [1, 4]);
    assert_eq!(CodeTaskRetry::get_delay_in_minutes(0), 1);
    assert_eq!(CodeTaskRetry::get_delay_in_minutes(1), 4);
    assert_eq!(CodeTaskRetry::get_delay_in_minutes(9), 4);
    assert_eq!(CodeTaskRetry::get_delay_in_minutes(-1), 1);
}

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

#[test]
fn a_turn_never_tried_again_says_nothing_of_attempts() {
    assert_eq!(
        CodeTaskRetry::describe(&CodeTaskRetryFacts {
            retries_done: Some(0),
            is_queued: true,
            ..CodeTaskRetryFacts::default()
        }),
        None
    );
    assert_eq!(
        CodeTaskRetry::describe(&CodeTaskRetryFacts::default()),
        None
    );
    assert_eq!(
        CodeTaskRetry::describe(&CodeTaskRetryFacts {
            retries_done: Some(-2),
            ..CodeTaskRetryFacts::default()
        }),
        None
    );
}

#[test]
fn a_turn_waiting_for_its_second_attempt_says_when_and_why() -> TestResult {
    let described = CodeTaskRetry::describe(&CodeTaskRetryFacts {
        retries_done: Some(1),
        is_queued: true,
        next_attempt_at: Some(at("2026-11-09T10:04:00.000Z")?),
        reason: Some("read ECONNRESET"),
        kind: Some(TransientAIFailureKind::NetworkError),
    });
    assert_eq!(
        described,
        Some(CodeTaskRetryJson {
            attempt: 2,
            max_attempts: 3,
            next_attempt_at: Some("2026-11-09T10:04:00.000Z".to_string()),
            kind: Some(TransientAIFailureKind::NetworkError),
            reason: Some("read ECONNRESET".to_string()),
        })
    );
    assert_eq!(
        serde_json::to_value(&described)?,
        json!({
            "attempt": 2,
            "maxAttempts": 3,
            "nextAttemptAt": "2026-11-09T10:04:00.000Z",
            "kind": "NetworkError",
            "reason": "read ECONNRESET",
        })
    );
    Ok(())
}

#[test]
fn a_running_attempt_or_one_that_failed_has_no_next_attempt() -> TestResult {
    let described = CodeTaskRetry::describe(&CodeTaskRetryFacts {
        retries_done: Some(2),
        is_queued: false,
        next_attempt_at: Some(at("2026-11-09T10:04:00.000Z")?),
        reason: Some(""),
        kind: None,
    });
    assert_eq!(
        serde_json::to_value(&described)?,
        json!({ "attempt": 3, "maxAttempts": 3 })
    );
    // Never past the last attempt.
    assert_eq!(
        CodeTaskRetry::describe(&CodeTaskRetryFacts {
            retries_done: Some(9),
            ..CodeTaskRetryFacts::default()
        })
        .map(|json| json.attempt),
        Some(3)
    );
    Ok(())
}
