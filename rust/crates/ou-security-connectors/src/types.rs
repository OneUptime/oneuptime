//! The contract every connected product implements (`Connectors/Types.ts`,
//! `ConnectorDiagnostics.ts`).

use crate::catalog::Provider;
use crate::redaction;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_security::log_parsers::js::js_trim;
use ou_security::normalized_event::NormalizedEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

/// A moment as JavaScript's `toISOString` writes it.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What one connection is made of, decrypted (`SecurityConnectorSettings`). `config` holds the
/// catalog's readable settings, `secrets` its credentials: never put this in a response or a log.
#[derive(Clone, PartialEq)]
pub struct ConnectorSettings {
    /// The product.
    pub provider: Provider,
    /// Its settings.
    pub config: Map<String, Value>,
    /// Its credentials.
    pub secrets: Map<String, Value>,
    /// Whether only the product's alerting records are imported.
    pub alerting_only: bool,
    /// Blocking at the provider, when a saved connection has it on: its test then also checks the
    /// write access that takes.
    pub blocking: Option<BlockingSettings>,
}

impl fmt::Debug for ConnectorSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectorSettings")
            .field("provider", &self.provider)
            .field("alerting_only", &self.alerting_only)
            .finish_non_exhaustive()
    }
}

/// Blocking at the provider (`ConnectorBlockingSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingSettings {
    /// The project whose blocklist the connection enforces.
    pub project_id: String,
    /// The zones it blocks in; none for every zone the connection reads.
    pub zone_ids: Vec<String>,
}

/// A setting as text, trimmed; empty when there is none (`readSettingString`).
pub fn setting_text(values: &Map<String, Value>, key: &str) -> String {
    match values.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => js_trim(text).to_owned(),
        Some(other) => other.to_string(),
    }
}

/// A setting as a switch; `fallback` when it is neither on nor off (`readSettingBoolean`).
pub fn setting_switch(values: &Map<String, Value>, key: &str, fallback: bool) -> bool {
    match values.get(key) {
        Some(Value::Bool(on)) => *on,
        Some(Value::String(text)) if text == "true" => true,
        Some(Value::String(text)) if text == "false" => false,
        _ => fallback,
    }
}

/// A stretch of the source's creation time, its end not in it (`ConnectorFetchWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchWindow {
    /// Its start.
    pub start: DateTime<Utc>,
    /// Its end.
    pub end: DateTime<Utc>,
}

/// What a fetch is for (`ConnectorFetchPurpose`). A preview and a backfill read a range a person
/// picked, which a product may also read by event time, so what they see is what its own console
/// shows; a late sweep reads the stretch before a poll's window again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FetchPurpose {
    /// A scheduled or on-demand poll.
    #[default]
    Poll,
    /// A look at a range, nothing stored.
    Preview,
    /// An import of a range.
    Backfill,
    /// A poll's second read of what came before its window.
    LateSweep,
}

/// What one fetch may take (`ConnectorFetchOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchOptions {
    /// The most requests, pages included.
    pub max_requests: u64,
    /// The most records read before the connector stops.
    pub max_events: usize,
    /// How long one request may take.
    pub request_timeout: Duration,
    /// How many samples to keep for a person to look at.
    pub sample_limit: usize,
    /// What the fetch is for.
    pub purpose: FetchPurpose,
    /// How long the whole fetch may take; no limit of its own when `None`.
    pub max_duration: Option<Duration>,
    /// The connection's poll interval, for a connector that says how late the source is.
    pub poll_interval_in_minutes: u32,
}

/// A connector's own bounds in place of the poller's (`ConnectorFetchBudget`), for a product that
/// is read in several passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FetchBudget {
    /// The most requests.
    pub max_requests: Option<u64>,
    /// The most records.
    pub max_events: Option<usize>,
    /// How long it may take.
    pub max_duration: Option<Duration>,
}

/// What a fetch read (`ConnectorFetchResult`).
#[derive(Debug, Clone, Default)]
pub struct FetchResult {
    /// The records, as security events.
    pub events: Vec<NormalizedEvent>,
    /// Records the source returned.
    pub fetched_count: u64,
    /// Those that are no record of the kind the product is read for.
    pub rejected_count: u64,
    /// Those that could not be made into an event.
    pub failed_count: u64,
    /// Whether the whole window was read.
    pub complete: bool,
    /// Requests sent.
    pub request_count: u64,
    /// What a person should know of the read.
    pub warnings: Vec<String>,
    /// Some of the records, to look at.
    pub samples: Vec<ConnectorSample>,
    /// Where the next poll can go on from when this one stopped early: the creation time of the
    /// last record read. Only from a source read oldest first, where everything made before it
    /// has been read.
    pub resume_after: Option<DateTime<Utc>>,
    /// One check for each pass, from a product read in several.
    pub checks: Vec<ConnectorCheck>,
    /// The product's own diagnostics, kept on the run. Never a credential.
    pub details: Option<Map<String, Value>>,
}

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// As it should be.
    Pass,
    /// Not working.
    Fail,
    /// Working, with something to know.
    Warn,
    /// Not asked.
    Skip,
}

/// One step of a connection's test or run (`SecurityConnectorCheck`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorCheck {
    /// Its stable name.
    pub key: String,
    /// Its name for people.
    pub name: String,
    /// How it came out.
    pub status: CheckStatus,
    /// How long it took.
    pub duration_ms: u64,
    /// What was seen. Never a credential.
    pub message: String,
    /// What to do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    /// Counts and times the page shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl ConnectorCheck {
    /// The check `key`, shown as `name`, that came out as `status` since `started`
    /// (`makeCheck`).
    pub fn new(
        key: &str,
        name: impl Into<String>,
        status: CheckStatus,
        started: Instant,
        message: impl Into<String>,
    ) -> Self {
        Self {
            key: key.to_owned(),
            name: name.into(),
            status,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            message: message.into(),
            remediation: None,
            details: None,
        }
    }

    /// A check that was not made, and why.
    pub fn skipped(key: &str, name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(key, name, CheckStatus::Skip, Instant::now(), message)
    }

    /// The same, saying what to do about it.
    #[must_use]
    pub fn with_remediation(mut self, remediation: impl Into<String>) -> Self {
        self.remediation = Some(remediation.into());
        self
    }

    /// The same, with `details`.
    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

/// One record, for a person to look at (`SecurityConnectorSample`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSample {
    /// Its id.
    pub id: String,
    /// What it says.
    pub title: String,
    /// Its OCSF severity.
    pub severity: String,
    /// When its source made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_time: Option<String>,
    /// When what it is about happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_time: Option<String>,
    /// Whether it is an alert, from a product that tells alerts from the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_alert: Option<bool>,
}

/// How a connection is tested (`ConnectorTestOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestOptions {
    /// How long one request may take.
    pub request_timeout: Duration,
    /// Leaves out counting what there is to import, for a test queued to a worker that only needs
    /// to know whether access works. A connector whose count is cheap counts anyway.
    pub skip_availability: bool,
}

/// What a connection's test found (`ConnectorTestResult`).
#[derive(Debug, Clone, Default)]
pub struct TestResult {
    /// The checks, in order.
    pub checks: Vec<ConnectorCheck>,
    /// What there is to import, by stable names.
    pub counts: Option<Value>,
    /// Some of it.
    pub samples: Option<Vec<ConnectorSample>>,
}

impl From<Vec<ConnectorCheck>> for TestResult {
    fn from(checks: Vec<ConnectorCheck>) -> Self {
        Self {
            checks,
            ..Self::default()
        }
    }
}

/// One choice of a setting whose choices are the product's own (`ConnectorFieldChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldChoice {
    /// What is stored.
    pub value: String,
    /// What it is called.
    pub label: String,
    /// A short fact about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The choice of another setting it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_value: Option<String>,
}

/// What a fetch in several passes had read when one of them failed
/// (`ConnectorFetchFailureSummary`): kept on the failed run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FetchFailureSummary {
    /// What the passes that ran had to say.
    pub warnings: Vec<String>,
    /// Requests they sent.
    pub request_count: u64,
    /// Records they read.
    pub fetched_count: u64,
    /// The product's diagnostics so far.
    pub details: Option<Map<String, Value>>,
}

/// Why a product could not be read, in words a person can act on that hold no credential.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ConnectorError {
    message: String,
    status: Option<u16>,
    code: Option<String>,
    checks: Vec<ConnectorCheck>,
    summary: Option<Box<FetchFailureSummary>>,
}

impl ConnectorError {
    /// The error saying `message`, anything in it that reads as a credential taken out.
    pub fn new(message: impl AsRef<str>) -> Self {
        Self {
            message: redaction::redact_text(message.as_ref()),
            status: None,
            code: None,
            checks: Vec::new(),
            summary: None,
        }
    }

    /// The same, for an answer with `status`.
    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// The same, for an answer that names its error `code`.
    #[must_use]
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// The same, with the checks of the passes that ran, the one that failed last
    /// (`attachConnectorChecks`).
    #[must_use]
    pub fn with_checks(mut self, checks: Vec<ConnectorCheck>) -> Self {
        self.checks = checks;
        self
    }

    /// The same, with what the passes that ran had read (`attachConnectorFetchSummary`).
    #[must_use]
    pub fn with_summary(mut self, summary: FetchFailureSummary) -> Self {
        self.summary = Some(Box::new(summary));
        self
    }

    /// What it says.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The status the product answered, when it answered.
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// What the product's API calls the error, when it says.
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// The checks of the passes that ran.
    pub fn checks(&self) -> &[ConnectorCheck] {
        &self.checks
    }

    /// What the passes that ran had read.
    pub fn summary(&self) -> Option<&FetchFailureSummary> {
        self.summary.as_deref()
    }
}

/// The choices of a product's settings, by the setting's key.
pub type FieldChoices = BTreeMap<String, Vec<FieldChoice>>;

/// One connected product (`SecurityEventConnector`). It holds no connection's settings: each call
/// is given them.
#[async_trait]
pub trait SecurityEventConnector: Send + Sync + fmt::Debug {
    /// Its own bounds on a fetch, where the poller's do not suit it.
    fn fetch_budget(&self) -> FetchBudget {
        FetchBudget::default()
    }

    /// Checks what the catalog cannot say of the settings: the shape of an id, an address without
    /// a path.
    ///
    /// # Errors
    ///
    /// A message for the person filling the form.
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError>;

    /// Signs in, reads one record and counts what there is, each a check: what fails is a check
    /// that failed, with what to do about it.
    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult;

    /// Reads the records the product made in `window`, within `options`.
    ///
    /// # Errors
    ///
    /// When the product cannot be reached, refuses the credentials or refuses the read.
    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError>;

    /// The choices of the settings whose choices are the product's own, read with the credentials
    /// alone; `None` for a product with no such setting.
    ///
    /// # Errors
    ///
    /// When the product cannot be read.
    async fn list_field_choices(
        &self,
        _settings: &ConnectorSettings,
        _request_timeout: Duration,
    ) -> Result<Option<FieldChoices>, ConnectorError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Provider;
    use serde_json::json;

    #[derive(Debug)]
    struct MinimalConnector;

    #[async_trait]
    impl SecurityEventConnector for MinimalConnector {
        fn validate_settings(&self, _settings: &ConnectorSettings) -> Result<(), ConnectorError> {
            Ok(())
        }

        async fn test_connection(
            &self,
            _settings: &ConnectorSettings,
            _options: &TestOptions,
        ) -> TestResult {
            TestResult::default()
        }

        async fn fetch_events(
            &self,
            _settings: &ConnectorSettings,
            _window: FetchWindow,
            _options: &FetchOptions,
        ) -> Result<FetchResult, ConnectorError> {
            Ok(FetchResult::default())
        }
    }

    #[tokio::test]
    async fn types_helpers_debug_and_trait_defaults_behave_as_documented() {
        let mut values = Map::new();
        values.insert("nullKey".to_owned(), Value::Null);
        values.insert("numKey".to_owned(), json!(42));
        values.insert("trueStr".to_owned(), json!("true"));
        values.insert("falseStr".to_owned(), json!("false"));
        values.insert("otherStr".to_owned(), json!("maybe"));

        assert_eq!(setting_text(&values, "nullKey"), "");
        assert_eq!(setting_text(&values, "numKey"), "42");
        assert!(setting_switch(&values, "trueStr", false));
        assert!(!setting_switch(&values, "falseStr", true));
        assert!(setting_switch(&values, "otherStr", true));

        let settings = ConnectorSettings {
            provider: Provider::OktaSystemLog,
            config: values,
            secrets: Map::new(),
            alerting_only: true,
            blocking: Some(BlockingSettings {
                project_id: "p1".to_owned(),
                zone_ids: vec!["z1".to_owned()],
            }),
        };
        let debug = format!("{settings:?}");
        assert!(debug.contains("ConnectorSettings"));
        assert!(debug.contains("OktaSystemLog"));

        let err = ConnectorError::new("boom").with_summary(FetchFailureSummary {
            warnings: vec!["w".to_owned()],
            request_count: 1,
            fetched_count: 3,
            details: Some(Map::new()),
        });
        assert_eq!(err.summary().map(|s| s.fetched_count), Some(3));

        let minimal = MinimalConnector;
        assert_eq!(minimal.fetch_budget(), FetchBudget::default());
        assert_eq!(
            minimal
                .list_field_choices(&settings, Duration::from_secs(1))
                .await
                .ok(),
            Some(None)
        );
    }
}
