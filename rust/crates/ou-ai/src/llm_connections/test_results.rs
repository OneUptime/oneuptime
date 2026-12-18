//! What "Test connection" answers (Node's `LlmConnectionTestResult` and
//! `LlmConnectorTestResults`): whether the connection works and what a read would bring in, in
//! one shape the dashboard words its own sentence from. Never a credential.

use std::collections::HashSet;

use serde::Serialize;

use super::error::{redact, FailureKind, LlmProviderError};
use super::usage::UsageRecord;

/// How far back a test reads (`LLM_CONNECTION_TEST_DAYS`).
pub const LLM_CONNECTION_TEST_DAYS: i64 = 7;

/// Whether a test passed (`LlmConnectionTestStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TestStatus {
    /// It works and found something.
    Pass,
    /// It works and found nothing.
    Warn,
    /// It does not work.
    Fail,
}

/// What a test found over the days it read (`LlmConnectionTestCounts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCounts {
    /// The days read.
    pub days: i64,
    /// Models used.
    pub models: usize,
    /// People who used them.
    pub people: usize,
    /// Keys used.
    pub api_keys: usize,
    /// Projects or workspaces.
    pub projects: usize,
    /// Input tokens.
    pub input_tokens: f64,
    /// Output tokens.
    pub output_tokens: f64,
    /// Requests.
    pub requests: f64,
    /// What it cost, in US dollars, to the cent.
    pub cost_usd: f64,
    /// The resources read, used or not, for a provider whose account holds several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<usize>,
}

/// A test's answer (`LlmConnectionTestResult`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    /// The provider tested.
    pub provider: String,
    /// Whether it passed.
    pub status: TestStatus,
    /// One or two sentences, never a credential.
    pub message: String,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<FailureKind>,
    /// What it found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<TestCounts>,
    /// How long it took.
    pub duration_ms: u64,
}

/// What `records` add up to over `days` (`countUsage`): a model is one that was used, not a
/// cost line kept whole.
pub fn count_usage(records: &[UsageRecord], days: i64) -> TestCounts {
    let mut models = HashSet::new();
    let mut people = HashSet::new();
    let mut api_keys = HashSet::new();
    let mut projects = HashSet::new();
    let mut counts = TestCounts {
        days,
        ..TestCounts::default()
    };
    let mut cost = 0.0;
    for record in records {
        let used = record.input_tokens + record.output_tokens > 0.0
            || record.requests.unwrap_or(0.0) > 0.0;
        if !record.model.is_empty() && used {
            models.insert(record.model.as_str());
        }
        if !record.person.is_empty() {
            people.insert(record.person.as_str());
        }
        if !record.api_key.is_empty() {
            api_keys.insert(record.api_key.as_str());
        }
        if !record.project.is_empty() {
            projects.insert(record.project.as_str());
        }
        counts.input_tokens += record.input_tokens;
        counts.output_tokens += record.output_tokens;
        counts.requests += record.requests.unwrap_or(0.0);
        cost += record.cost_usd.unwrap_or(0.0);
    }
    counts.models = models.len();
    counts.people = people.len();
    counts.api_keys = api_keys.len();
    counts.projects = projects.len();
    counts.cost_usd = (cost * 100.0).round() / 100.0;
    counts
}

/// A usage read that worked (`fromUsage`). With no usage at all it is a warning: the key works,
/// but the account was idle or the key sees another organization than the one meant.
pub fn from_usage(
    provider: &str,
    records: &[UsageRecord],
    days: i64,
    duration_ms: u64,
) -> TestResult {
    let counts = count_usage(records, days);
    let has_usage = counts.input_tokens + counts.output_tokens > 0.0
        || counts.requests > 0.0
        || counts.cost_usd > 0.0;
    TestResult {
        provider: provider.to_string(),
        status: if has_usage {
            TestStatus::Pass
        } else {
            TestStatus::Warn
        },
        message: if has_usage {
            format!("Connected. Found usage in the last {days} days.")
        } else {
            format!("Connected, but there is no usage in the last {days} days. Usage will show up as soon as there is some.")
        },
        failure_kind: None,
        counts: Some(counts),
        duration_ms,
    }
}

/// What a test failed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestFailure {
    /// A setting refused before anyone was called (`BadDataException`): said as it is.
    Settings(String),
    /// A provider call that failed.
    Provider(LlmProviderError),
}

/// A test that failed (`fromError`): a setting as it is, a provider's failure in its words,
/// secrets removed either way.
pub fn from_error(
    provider: &str,
    failure: &TestFailure,
    secret_values: &[String],
    duration_ms: u64,
) -> TestResult {
    let (message, kind) = match failure {
        TestFailure::Settings(message) => (redact(message, secret_values), FailureKind::Settings),
        TestFailure::Provider(error) => (redact(&error.message, secret_values), error.kind),
    };
    TestResult {
        provider: provider.to_string(),
        status: TestStatus::Fail,
        message,
        failure_kind: Some(kind),
        counts: None,
        duration_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    fn record(model: &str, person: &str, input: f64, cost: Option<f64>) -> UsageRecord {
        UsageRecord {
            day: Utc::now(),
            model: model.to_string(),
            person: person.to_string(),
            project: "Shop".to_string(),
            api_key: "ci".to_string(),
            input_tokens: input,
            output_tokens: 0.0,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            requests: Some(1.0),
            cost_usd: cost,
        }
    }

    #[test]
    fn usage_passes_and_none_is_a_warning() {
        let found = from_usage(
            "openai",
            &[
                record("gpt-4o", "ada@example.com", 100.0, Some(0.123)),
                record("gpt-4o", "grace@example.com", 50.0, Some(0.2)),
            ],
            7,
            12,
        );
        assert_eq!(
            serde_json::to_value(&found).unwrap_or_default(),
            json!({
                "provider": "openai",
                "status": "pass",
                "message": "Connected. Found usage in the last 7 days.",
                "counts": {
                    "days": 7, "models": 1, "people": 2, "apiKeys": 1, "projects": 1,
                    "inputTokens": 150.0, "outputTokens": 0.0, "requests": 2.0, "costUsd": 0.32
                },
                "durationMs": 12
            })
        );
        let idle = from_usage("anthropic", &[], 7, 3);
        assert_eq!(idle.status, TestStatus::Warn);
    }

    #[test]
    fn a_failure_says_why_without_the_key() {
        let key = "sk-admin-abcdefghijklmnopqrstuvwxyz".to_string();
        let failed = from_error(
            "openai",
            &TestFailure::Provider(LlmProviderError::from_http(
                "OpenAI",
                "costs request",
                401,
                "bad key",
                &[],
            )),
            std::slice::from_ref(&key),
            5,
        );
        assert_eq!(failed.status, TestStatus::Fail);
        assert_eq!(failed.failure_kind, Some(FailureKind::Authentication));
        let settings = from_error(
            "openai",
            &TestFailure::Settings(format!("{key} is not an admin key")),
            std::slice::from_ref(&key),
            0,
        );
        assert_eq!(settings.failure_kind, Some(FailureKind::Settings));
        assert!(!settings.message.contains(&key));
    }
}
