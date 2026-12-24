//! What a probe reports of the checks it runs on an OpenStack cloud, in the words that the cloud's
//! Checks page reads: what is kept of a report is written with the same types.
//!
//! A probe can be newer than this server. An entry with a word that is not known here is left out,
//! and the rest is kept. Texts and lists are cut, so that a check's record stays small.

use super::clip_chars;
use chrono::{DateTime, TimeDelta, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_TEXT: usize = 1_000;
const MAX_ENTRIES: usize = 1_024;
pub(super) const MAX_REGIONS: usize = 64;
const MAX_CERTIFICATES: usize = 256;
const MAX_STEPS: usize = 32;
const MAX_REMOVED: usize = 64;
const MAX_WARNINGS: usize = 20;
/// How many runs of each region the page lists. The readings keep the others.
pub(super) const RUNS_KEPT: usize = 20;
/// For how long what a check found stands in for what the next ones cannot look for.
const STANDS_IN_FOR: TimeDelta = TimeDelta::days(1);

/// What a probe says of one check.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CheckReport {
    pub(super) open_stack_cloud_check_id: Uuid,
    /// The settings it ran with.
    pub(super) settings_version: i32,
    #[serde(flatten)]
    pub(super) found: Found,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum Found {
    Api { api: ApiResult },
    Lifecycle { lifecycle: List<Run, MAX_REGIONS> },
}

impl CheckReport {
    /// `None` where it names no check, or holds nothing that one found.
    pub(super) fn read(sent: &Value) -> Option<Self> {
        let report: Self = serde_json::from_value(bounded(sent)).ok()?;
        let is_empty =
            matches!(&report.found, Found::Lifecycle { lifecycle } if lifecycle.0.is_empty());
        (!is_empty).then_some(report)
    }
}

/// A copy of what was sent, with its texts and lists cut and without what says nothing.
fn bounded(sent: &Value) -> Value {
    let says_something = |value: &Value| !value.is_null() && value.as_str() != Some("");
    match sent {
        Value::String(text) => clip_chars(text, MAX_TEXT).into(),
        Value::Array(entries) => {
            let entries = entries.iter().take(MAX_ENTRIES).map(bounded);
            entries.filter(says_something).collect()
        }
        Value::Object(fields) => {
            let fields = fields
                .iter()
                .map(|(name, value)| (name.clone(), bounded(value)));
            Value::Object(fields.filter(|(_, value)| says_something(value)).collect())
        }
        other => other.clone(),
    }
}

/// The entries of a list that can be read, `MAX` at most.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub(super) struct List<T, const MAX: usize>(pub(super) Vec<T>);

impl<T, const MAX: usize> Default for List<T, MAX> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: DeserializeOwned, const MAX: usize> Deserialize<'de> for List<T, MAX> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let entries = Vec::<Value>::deserialize(from)?.into_iter().take(MAX);
        let read = entries.filter_map(|entry| serde_json::from_value(entry).ok());
        Ok(Self(read.collect()))
    }
}

/// The entries of a map that can be read.
pub(super) fn known<'de, D, K, V>(from: D) -> Result<BTreeMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: DeserializeOwned + Ord,
    V: DeserializeOwned,
{
    let entries = BTreeMap::<String, Value>::deserialize(from)?.into_iter();
    let read = entries.filter_map(|(key, value)| {
        let key = serde_json::from_value(key.into()).ok()?;
        Some((key, serde_json::from_value(value).ok()?))
    });
    Ok(read.collect())
}

/// A field that can be read.
fn if_known<'de, D, T>(from: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(from)?).ok())
}

/// A count, or a time in whole milliseconds: never less than none.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(transparent)]
pub(super) struct Count(pub(super) u64);

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Ok(Self(f64::deserialize(from)? as u64))
    }
}

// ---------------------------------------------------------------------------
// The API checks: a token, one read of each service, each certificate
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApiResult {
    started_at: DateTime<Utc>,
    #[serde(default)]
    duration_in_ms: Count,
    #[serde(default)]
    pub(super) region_names: List<String, MAX_REGIONS>,
    #[serde(default)]
    pub(super) token: Token,
    #[serde(default)]
    pub(super) services: List<Service, MAX_ENTRIES>,
    #[serde(default)]
    pub(super) certificates: List<Certificate, MAX_CERTIFICATES>,
    #[serde(default)]
    warnings: List<String, MAX_WARNINGS>,
}

impl ApiResult {
    /// Adds what the check `before` found and this one could not look for: the catalog, which
    /// names the cloud's regions and services, comes with a token. While Keystone issues none, the
    /// regions are those that it named last, a service that did not answer is not known to answer
    /// again, and a certificate has the days left that it has.
    pub(super) fn take_over(&mut self, before: Self) {
        let is_of_late = self.started_at - before.started_at <= STANDS_IN_FOR;
        if self.region_names.0.is_empty() {
            self.region_names = before.region_names;
        }
        if self.token.status == TokenStatus::Passed || !is_of_late {
            return;
        }
        let is_checked = |region: &String| self.region_names.0.contains(region);
        let services = before.services.0.into_iter();
        self.services.0.extend(services.filter(|service| {
            service.outcome == Outcome::Failing && is_checked(&service.region_name)
        }));
        let seen = &self.certificates.0;
        let mut others = before.certificates.0;
        others.retain(|one| {
            let regions = &one.region_names.0;
            let is_seen = seen
                .iter()
                .any(|seen| seen.host == one.host && seen.port == one.port);
            !is_seen && (regions.is_empty() || regions.iter().any(is_checked))
        });
        self.certificates.0.extend(others);
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Token {
    #[serde(default)]
    pub(super) status: TokenStatus,
    #[serde(default)]
    pub(super) duration_in_ms: Count,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum TokenStatus {
    Passed,
    /// The credential was refused, and is not tried again for a while: that would lock an account.
    BackingOff,
    #[default]
    #[serde(other)]
    Failed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Service {
    #[serde(default)]
    pub(super) region_name: String,
    pub(super) service_type: String,
    #[serde(default)]
    pub(super) service_name: String,
    #[serde(default)]
    read: String,
    pub(super) outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Count>,
    #[serde(default)]
    pub(super) duration_in_ms: Count,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Outcome {
    Answered,
    /// It answered, and this credential may not read that: its API works.
    Refused,
    Failing,
    /// Its address is one that no token is sent to, so nothing is known of it.
    NotChecked,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Certificate {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) valid_to: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fingerprint256: Option<String>,
    #[serde(default)]
    pub(super) region_names: List<String, MAX_REGIONS>,
    #[serde(default)]
    service_types: List<String, MAX_ENTRIES>,
}

// ---------------------------------------------------------------------------
// The lifecycle check: an instance is started, used and deleted
// ---------------------------------------------------------------------------

/// One run in one region.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Run {
    pub(super) run_id: String,
    /// Empty for one that could not log in, of a cloud whose regions it does not know.
    #[serde(default)]
    pub(super) region_name: String,
    pub(super) started_at: DateTime<Utc>,
    pub(super) finished_at: DateTime<Utc>,
    pub(super) status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_step: Option<String>,
    #[serde(default, deserialize_with = "if_known")]
    #[serde(skip_serializing_if = "Option::is_none")]
    fault: Option<Fault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default)]
    pub(super) steps: List<Step, MAX_STEPS>,
    #[serde(default, deserialize_with = "known")]
    pub(super) phases: BTreeMap<Phase, PhaseVerdict>,
    #[serde(default, deserialize_with = "if_known")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) janitor: Option<Janitor>,
    #[serde(default)]
    pub(super) leftover_count: Count,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) verified_project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified_project_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_id: Option<String>,
    #[serde(default)]
    request_count: Count,
    #[serde(default)]
    write_count: Count,
    #[serde(default)]
    warnings: List<String, MAX_WARNINGS>,
}

impl Run {
    pub(super) fn took(&self) -> TimeDelta {
        (self.finished_at - self.started_at).max(TimeDelta::zero())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum RunStatus {
    Succeeded,
    Failed,
    /// Its credential is not one that this check writes with.
    Refused,
    /// Another run may still be going.
    Skipped,
    /// The check was switched off, and this only cleared up after it.
    Swept,
}

impl RunStatus {
    /// Whether it says that the cloud works, or that it does not.
    pub(super) fn is_verdict(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fault {
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<Count>,
    message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Step {
    pub(super) step: String,
    pub(super) status: StepStatus,
    #[serde(default)]
    pub(super) duration_in_ms: Count,
    #[serde(default, deserialize_with = "if_known")]
    #[serde(skip_serializing_if = "Option::is_none")]
    fault: Option<Fault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum StepStatus {
    Passed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Credential,
    Boot,
    FloatingIp,
    Volume,
    Cleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum PhaseVerdict {
    Passed,
    Failed,
    /// The run stopped before it.
    NotReached,
    /// This check is not set to do it.
    Off,
}

/// What a run deleted of what earlier ones had left.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Janitor {
    #[serde(default)]
    pub(super) removed: List<Removed, MAX_REMOVED>,
    /// How much of it is there still.
    pub(super) remaining_count: Count,
    #[serde(default)]
    errors: List<String, MAX_WARNINGS>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Removed {
    kind: String,
    id: String,
    name: String,
    #[serde(default)]
    age_in_minutes: Count,
}

/// A run as the page lists it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunBrief {
    pub(super) run_id: String,
    finished_at: DateTime<Utc>,
    status: RunStatus,
    #[serde(default)]
    duration_in_ms: Count,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_step: Option<String>,
    #[serde(default, deserialize_with = "if_known")]
    #[serde(skip_serializing_if = "Option::is_none")]
    fault: Option<Fault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    /// How long the instance took to start, where it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    boot_in_ms: Option<Count>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_id: Option<String>,
}

impl RunBrief {
    pub(super) fn of(run: &Run) -> Self {
        let started =
            |step: &&Step| step.step == "server_active" && step.status == StepStatus::Passed;
        let boot = run.steps.0.iter().find(started);
        Self {
            run_id: run.run_id.clone(),
            finished_at: run.finished_at,
            status: run.status,
            duration_in_ms: Count(run.took().num_milliseconds() as u64),
            failed_step: run.failed_step.clone(),
            fault: run.fault.clone(),
            message: run.message.clone(),
            boot_in_ms: boot.map(|step| step.duration_in_ms),
            trace_id: run.trace_id.clone(),
        }
    }
}
