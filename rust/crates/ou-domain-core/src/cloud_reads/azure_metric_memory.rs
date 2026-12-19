//! What an Azure connection remembers of its metric reads (Node's `AzureMetricMemory.ts` and
//! `Types/Cloud/CloudResourceMetricCollection.ts`, #10291), in its pull state, from one read to
//! the next:
//!
//! - `azureMetricStatus`: per resource, what the last reads could not read of its metrics
//!   ([`MetricStatus`]). A metric Azure Monitor does not serve for it is left out of the reads
//!   until its `until`, a day on - as is every metric of a resource it could not resolve
//!   (#12990); one it was busy for, or failed, is asked again at the next read, which clears it
//!   once answered.
//! - `azureMetricBatchesOff`: who Azure refused to read in batches, and until when: a
//!   subscription (401, 403 - the app has Monitoring Reader on some of its resources, not on the
//!   subscription, as `getBatch` needs), a type in a Region (400, 404), or every batch of the
//!   connection ([`AZURE_ALL_BATCHES_KEY`], the batch API's sign-in was refused). Their resources
//!   are read one at a time until then.
//! - `azureResourcesWithoutMetrics`: the resources the inventory found Azure Monitor keeps no
//!   metrics of - the network interfaces of private endpoints (#12990) - which the reads never
//!   ask about.
//!
//! And the read's warnings about them, in the words the connection's status shows.

use super::azure_metric_reads::{
    is_metric_throttle, is_unsupported_metrics_refusal, BatchRefusal, MetricPlace, NotRead,
    NotReadKind, ResourceRead,
};
use crate::cloud_savings::cloud::{CloudError, FailureKind};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a metric Azure does not serve for a resource is left out
/// (`AZURE_UNSUPPORTED_METRIC_RECHECK_MS`).
pub const AZURE_UNSUPPORTED_METRIC_RECHECK_MS: i64 = DAY_MS;
/// How long refused batches stay off (`AZURE_METRIC_BATCH_OFF_MS`).
pub const AZURE_METRIC_BATCH_OFF_MS: i64 = DAY_MS;
/// A status no read said anything new of for this long is dropped
/// (`AZURE_METRIC_STATUS_MAX_AGE_MS`).
pub const AZURE_METRIC_STATUS_MAX_AGE_MS: i64 = 7 * DAY_MS;
/// The most statuses a connection keeps (`AZURE_MAX_METRIC_STATUSES`).
pub const AZURE_MAX_METRIC_STATUSES: usize = 2000;
/// The key of a refusal of every batch of the connection (`AZURE_ALL_BATCHES_KEY`).
pub const AZURE_ALL_BATCHES_KEY: &str = "*";
/// The longest error kept of a metric or a resource: the cloud's first words are what say why
/// (`CLOUD_METRIC_ERROR_MAX_LENGTH`).
pub const CLOUD_METRIC_ERROR_MAX_LENGTH: usize = 300;

const CUT_SHORT_ERROR: &str =
    "The read reached its limit before this resource. The next read reads it.";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A time as JavaScript's `Date.parse` reads it, as an ISO time (`readTime`).
fn read_time(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .and_then(ou_security::log_parsers::js::js_date_parse)
        .map(iso)
}

fn time_ms(text: &str) -> Option<i64> {
    ou_security::log_parsers::js::js_date_parse(text).map(|at| at.timestamp_millis())
}

fn read_text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or("").to_string()
}

/// An error as it is kept: on one line, [`CLOUD_METRIC_ERROR_MAX_LENGTH`] at most
/// (`trimCloudMetricError`).
pub fn trim_error(error: &str) -> String {
    let text = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > CLOUD_METRIC_ERROR_MAX_LENGTH {
        let kept: String = text
            .chars()
            .take(CLOUD_METRIC_ERROR_MAX_LENGTH - 1)
            .collect();
        format!("{kept}…")
    } else {
        text
    }
}

/// A cloud's words as a sentence of a warning: with its full stop (`asSentence`).
fn as_sentence(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}

/// A metric of a resource a read could not read (`CloudMetricNotRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricNotRead {
    /// The cloud's own name for it: "CpuPercentage".
    pub name: String,
    /// Why.
    pub kind: NotReadKind,
    /// What the cloud answered, in its own words.
    pub error: String,
    /// When a read first found it so (ISO).
    pub since: String,
    /// When one last did (ISO).
    pub at: String,
    /// Unsupported: it is not asked for again until then (ISO).
    pub until: Option<String>,
}

impl MetricNotRead {
    /// A metric not read, as kept; `None` when it is not one (`readCloudMetricNotRead`).
    pub fn read(value: &Value) -> Option<Self> {
        let raw = value.as_object()?;
        let name = read_text(raw.get("name"));
        let kind = raw
            .get("kind")
            .and_then(Value::as_str)
            .and_then(NotReadKind::parse)?;
        let since = read_time(raw.get("since"))?;
        let at = read_time(raw.get("at"))?;
        if name.is_empty() {
            return None;
        }
        Some(Self {
            name,
            kind,
            error: read_text(raw.get("error")),
            since,
            at,
            until: read_time(raw.get("until")),
        })
    }

    /// As the connection keeps it.
    pub fn to_json(&self) -> Value {
        let mut kept = json!({
            "name": self.name,
            "kind": self.kind.as_str(),
            "error": self.error,
            "since": self.since,
            "at": self.at,
        });
        if let Some(until) = &self.until {
            kept["until"] = json!(until);
        }
        kept
    }
}

/// No call for a resource was answered: why, and since when that has been so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceFailed {
    /// Why.
    pub error: String,
    /// Since when (ISO).
    pub since: String,
    /// When a read last found it so (ISO).
    pub at: String,
}

/// What a connection keeps of a resource whose metrics a read could not read in full
/// (`CloudResourceMetricStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricStatus {
    /// No call for it was answered.
    pub failed: Option<ResourceFailed>,
    /// Its metrics the cloud answered with an error, by their lowercased names.
    pub metrics: BTreeMap<String, MetricNotRead>,
}

impl MetricStatus {
    /// What a connection keeps of a resource, read defensively: unknown entries are dropped
    /// (`readCloudResourceMetricStatus`).
    pub fn read(value: &Value) -> Self {
        let mut status = Self::default();
        let Some(raw) = value.as_object() else {
            return status;
        };
        if let Some(failed) = raw.get("failed").and_then(Value::as_object) {
            if let (Some(since), Some(at)) =
                (read_time(failed.get("since")), read_time(failed.get("at")))
            {
                status.failed = Some(ResourceFailed {
                    error: read_text(failed.get("error")),
                    since,
                    at,
                });
            }
        }
        for (key, item) in raw
            .get("metrics")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(metric) = MetricNotRead::read(item) {
                status.metrics.insert(key.to_lowercase(), metric);
            }
        }
        status
    }

    /// Whether nothing is left to say.
    pub fn is_empty(&self) -> bool {
        self.failed.is_none() && self.metrics.is_empty()
    }

    /// As the connection keeps it.
    pub fn to_json(&self) -> Value {
        let mut kept = Map::new();
        if let Some(failed) = &self.failed {
            kept.insert(
                "failed".to_string(),
                json!({ "error": failed.error, "since": failed.since, "at": failed.at }),
            );
        }
        if !self.metrics.is_empty() {
            kept.insert(
                "metrics".to_string(),
                Value::Object(
                    self.metrics
                        .iter()
                        .map(|(key, metric)| (key.clone(), metric.to_json()))
                        .collect(),
                ),
            );
        }
        Value::Object(kept)
    }

    /// When it last said something new (`getStatusAt`).
    fn said_at_ms(&self) -> i64 {
        let failed = self
            .failed
            .as_ref()
            .and_then(|failed| time_ms(&failed.at))
            .unwrap_or(0);
        self.metrics
            .values()
            .map(|metric| time_ms(&metric.at).unwrap_or(0))
            .fold(failed, i64::max)
    }
}

/// What a connection keeps (`azureMetricStatus`), read defensively: unknown entries are dropped
/// (`readAzureMetricStatuses`).
pub fn read_statuses(value: Option<&Value>) -> BTreeMap<String, MetricStatus> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, item)| {
            let status = MetricStatus::read(item);
            (!status.is_empty()).then(|| (key.to_lowercase(), status))
        })
        .collect()
}

/// The statuses as the connection keeps them.
pub fn statuses_json(statuses: &BTreeMap<String, MetricStatus>) -> Value {
    Value::Object(
        statuses
            .iter()
            .map(|(key, status)| (key.clone(), status.to_json()))
            .collect(),
    )
}

/// Whether a read leaves a metric out: Azure does not serve it for the resource, until then
/// (`isAzureMetricUnsupportedNow`).
pub fn is_unsupported_now(
    status: Option<&MetricStatus>,
    metric_name: &str,
    now: DateTime<Utc>,
) -> bool {
    status
        .and_then(|status| status.metrics.get(&metric_name.to_lowercase()))
        .is_some_and(|known| {
            known.kind == NotReadKind::Unsupported
                && known
                    .until
                    .as_deref()
                    .and_then(time_ms)
                    .is_some_and(|until| until > now.timestamp_millis())
        })
}

/// What a resource's status is after a read (`getNextAzureMetricStatus`): each metric Azure
/// would not answer, since when (kept from the reads before), and - for one it does not serve -
/// until when it is left out; nothing of a metric it answered. What the read did not ask about
/// (a grain not due, a metric left out) stays as it was. When no call for the resource was
/// answered, the resource as a whole, and only the metrics it does not serve. `None` when
/// nothing is left to say.
pub fn next_status(
    previous: Option<&MetricStatus>,
    read: &ResourceRead,
    now: DateTime<Utc>,
) -> Option<MetricStatus> {
    let now_iso = iso(now);
    let empty = MetricStatus::default();
    let previous = previous.unwrap_or(&empty);
    let failure = read.failure.as_ref().or(read.refusal.as_ref());
    let is_failed = read.answered_calls == 0 && (failure.is_some() || read.is_cut_short);
    let mut metrics: BTreeMap<String, MetricNotRead> = BTreeMap::new();
    let mut settled: HashSet<String> = read
        .read
        .iter()
        .map(|metric| metric.name.to_lowercase())
        .collect();
    if !is_failed {
        for not_read in &read.not_read {
            let key = not_read.metric.name.to_lowercase();
            let since = previous
                .metrics
                .get(&key)
                .map_or_else(|| now_iso.clone(), |known| known.since.clone());
            settled.insert(key.clone());
            metrics.insert(
                key,
                MetricNotRead {
                    name: not_read.metric.name.clone(),
                    kind: not_read.kind,
                    error: trim_error(if not_read.message.is_empty() {
                        &not_read.code
                    } else {
                        &not_read.message
                    }),
                    since,
                    at: now_iso.clone(),
                    until: (not_read.kind == NotReadKind::Unsupported).then(|| {
                        iso(now + Duration::milliseconds(AZURE_UNSUPPORTED_METRIC_RECHECK_MS))
                    }),
                },
            );
        }
    }
    for (key, known) in &previous.metrics {
        if !settled.contains(key)
            && !metrics.contains_key(key)
            && (!is_failed || known.kind == NotReadKind::Unsupported)
        {
            metrics.insert(key.clone(), known.clone());
        }
    }
    let failed = if read.answered_calls > 0 {
        None
    } else if is_failed {
        Some(ResourceFailed {
            error: trim_error(failure.map_or(CUT_SHORT_ERROR, |failure| failure.message.as_str())),
            since: previous
                .failed
                .as_ref()
                .map_or_else(|| now_iso.clone(), |failed| failed.since.clone()),
            at: now_iso,
        })
    } else {
        previous.failed.clone()
    };
    let status = MetricStatus { failed, metrics };
    (!status.is_empty()).then_some(status)
}

/// The statuses a connection keeps (`pruneAzureMetricStatuses`): none older than
/// [`AZURE_METRIC_STATUS_MAX_AGE_MS`] - of a resource no read reaches any more - and the newest
/// [`AZURE_MAX_METRIC_STATUSES`].
pub fn prune_statuses(
    statuses: BTreeMap<String, MetricStatus>,
    now: DateTime<Utc>,
) -> BTreeMap<String, MetricStatus> {
    let oldest = now.timestamp_millis() - AZURE_METRIC_STATUS_MAX_AGE_MS;
    let mut kept: Vec<(String, MetricStatus, i64)> = statuses
        .into_iter()
        .map(|(key, status)| {
            let at = status.said_at_ms();
            (key, status, at)
        })
        .filter(|(_, _, at)| *at >= oldest)
        .collect();
    kept.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    kept.into_iter()
        .take(AZURE_MAX_METRIC_STATUSES)
        .map(|(key, status, _)| (key, status))
        .collect()
}

/// The refused batches still in force (`azureMetricBatchesOff`): each key with its ISO end
/// (`readAzureMetricBatchesOff`).
pub fn read_batches_off(kept: Option<&Value>, now: DateTime<Utc>) -> BTreeMap<String, String> {
    kept.and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, until)| {
            let until = until
                .as_str()
                .and_then(ou_security::log_parsers::js::js_date_parse)?;
            (until > now).then(|| (key.clone(), iso(until)))
        })
        .collect()
}

/// The refused batches as the connection keeps them.
pub fn batches_off_json(batches_off: &BTreeMap<String, String>) -> Value {
    Value::Object(
        batches_off
            .iter()
            .map(|(key, until)| (key.clone(), Value::from(until.clone())))
            .collect(),
    )
}

/// A subscription's key, and a type's in a Region (`getAzureMetricBatchOffKeys`).
pub fn batch_off_keys(place: &MetricPlace) -> (String, String) {
    let subscription = place.subscription_id.trim().to_lowercase();
    let type_key = format!(
        "{subscription}|{}|{}",
        place.region.trim().to_lowercase(),
        place.resource_type.trim().to_lowercase()
    );
    (subscription, type_key)
}

/// Whether Azure refused the resource's batches lately (`isAzureMetricBatchOff`).
pub fn is_batch_off(batches_off: &BTreeMap<String, String>, place: &MetricPlace) -> bool {
    let (subscription, type_key) = batch_off_keys(place);
    batches_off.contains_key(AZURE_ALL_BATCHES_KEY)
        || batches_off.contains_key(&subscription)
        || batches_off.contains_key(&type_key)
}

/// The resources a connection keeps as having no metrics (`azureResourcesWithoutMetrics`), read
/// defensively, as lowercased ARM ids (`readAzureResourcesWithoutMetrics`).
pub fn read_resources_without_metrics(kept: Option<&Value>) -> HashSet<String> {
    kept.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// What the read's refused batches leave the connection with: who is read a resource at a time,
/// until when - and the warnings that say so, one each (`rememberAzureMetricBatchRefusals`). A
/// batch refused because a resource does not publish a metric of its type's is none: that
/// resource is read with its own definitions, and its type's batches go on. One that did not get
/// through (no status) is read a resource at a time this read only.
pub fn remember_batch_refusals(
    batches_off: &mut BTreeMap<String, String>,
    refusals: &[BatchRefusal],
    sign_in_failure: Option<&CloudError>,
    now: DateTime<Utc>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let until = iso(now + Duration::milliseconds(AZURE_METRIC_BATCH_OFF_MS));
    let day = until.get(..10).unwrap_or("").to_string();
    let mut said: HashSet<String> = HashSet::new();
    if let Some(error) = sign_in_failure {
        let is_refused = error.kind == FailureKind::Authentication;
        if is_refused {
            batches_off.insert(AZURE_ALL_BATCHES_KEY.to_string(), until.clone());
        }
        warnings.push(format!(
            "Could not sign in to Azure Monitor's metrics API, which reads the metrics of many resources at once: {} Metrics are read a resource at a time{}.",
            as_sentence(&error.message),
            if is_refused {
                format!(" until {day}")
            } else {
                " this time".to_string()
            }
        ));
    }
    for refusal in refusals {
        if is_unsupported_metrics_refusal(&refusal.error) {
            continue;
        }
        let status = refusal.error.status;
        let (subscription, type_key) = batch_off_keys(&refusal.place);
        let is_subscription = matches!(status, Some(401 | 403));
        let key = if is_subscription {
            subscription
        } else {
            type_key
        };
        if !said.insert(key.clone()) {
            continue;
        }
        let who = if is_subscription {
            format!("subscription {}", refusal.place.subscription_id)
        } else {
            format!(
                "{} in {} of subscription {}",
                refusal.place.resource_type, refusal.place.region, refusal.place.subscription_id
            )
        };
        if status.is_none() || is_metric_throttle(&refusal.error) {
            warnings.push(format!(
                "Azure Monitor could not read the metrics of {who} in batches: {} They are read a resource at a time this time.",
                as_sentence(&refusal.error.message)
            ));
            continue;
        }
        batches_off.insert(key, until.clone());
        warnings.push(format!(
            "Azure Monitor refused to read the metrics of {who} in batches: {} They are read a resource at a time until {day}.{}",
            as_sentence(&refusal.error.message),
            if status == Some(401) {
                " Reading them in batches takes the Monitoring Reader role on the subscription itself."
            } else {
                ""
            }
        ));
    }
    warnings
}

/// Up to three names and how many more: "a", "a and b", "a, b and c", "a, b, c and 2 more"
/// (`nameAzureResources`).
pub fn name_resources(names: &[String]) -> String {
    let named: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
    let more = names.len().saturating_sub(named.len());
    if more > 0 {
        return format!("{} and {more} more", named.join(", "));
    }
    match named.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => (*last).to_string(),
        None => String::new(),
    }
}

fn recheck_day(now: DateTime<Utc>) -> String {
    iso(now + Duration::milliseconds(AZURE_UNSUPPORTED_METRIC_RECHECK_MS))
        .get(..10)
        .unwrap_or("")
        .to_string()
}

/// The read's one warning about the resources Azure Monitor could not resolve (#12990), however
/// many of their metrics it was asked for: which resources, what Azure said of the first, and
/// that their metrics are not asked for again until a day has passed
/// (`describeAzureUnresolvedResources`).
pub fn describe_unresolved_resources(names: &[String], said: &str, now: DateTime<Utc>) -> String {
    let one = names.len() == 1;
    format!(
        "Azure Monitor could not resolve {} {}, so it has no metrics of {}: {}. {} {} metrics are not asked for again until {}.",
        names.len(),
        if one { "resource" } else { "resources" },
        if one { "it" } else { "them" },
        name_resources(names),
        as_sentence(said),
        if one { "Its" } else { "Their" },
        recheck_day(now)
    )
}

/// A read's warning about a metric it could not read of some resources
/// (`describeAzureMetricNotRead`): "Azure Monitor could not read <metric> of <n> resources" -
/// the words a resource's unreported key metrics are matched by - then why, and what happens
/// next: a busy Azure is asked again at the next read, a metric it does not serve not until a
/// day has passed.
pub fn describe_not_read(not_read: &NotRead, resources: usize, now: DateTime<Utc>) -> String {
    let said = if not_read.message.is_empty() {
        &not_read.code
    } else {
        &not_read.message
    };
    let lead = format!(
        "Azure Monitor could not read {} of {resources} {}",
        not_read.metric.name,
        if resources == 1 {
            "resource"
        } else {
            "resources"
        }
    );
    match not_read.kind {
        NotReadKind::Throttled => {
            format!("{lead}: it was busy ({said}). The next read asks again.")
        }
        NotReadKind::Unsupported => format!(
            "{lead}: it does not serve it for {} ({said}). It is not asked for again until {}.",
            if resources == 1 { "it" } else { "them" },
            recheck_day(now)
        ),
        NotReadKind::Failed => format!("{lead}: {said}"),
    }
}

/// Why a resource could not be read at all, for the read's warning
/// (`describeAzureMetricReadFailure`).
pub fn describe_read_failure(error: &CloudError) -> String {
    if is_metric_throttle(error) {
        format!(
            "Azure Monitor was busy ({}). The next read asks again.",
            error.message
        )
    } else {
        error.message.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::super::azure_metrics::SelectedMetric;
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn metric(name: &str) -> SelectedMetric {
        SelectedMetric {
            name: name.to_string(),
            aggregation: "Average".to_string(),
            grain: "PT1M".to_string(),
            unit: "Count".to_string(),
            supported_aggregations: Vec::new(),
            ..SelectedMetric::default()
        }
    }

    fn not_read(name: &str, kind: NotReadKind, message: &str) -> NotRead {
        NotRead {
            metric: metric(name),
            kind,
            code: "BadRequest".to_string(),
            message: message.to_string(),
            is_unresolved: false,
        }
    }

    fn place() -> MetricPlace {
        MetricPlace {
            arm_id: "/subscriptions/s/resourceGroups/g/providers/Microsoft.Web/sites/a".to_string(),
            subscription_id: "S-1".to_string(),
            region: "WestEurope".to_string(),
            resource_type: "Microsoft.Web/sites".to_string(),
        }
    }

    #[test]
    fn a_metric_not_served_is_left_out_a_day_and_one_answered_is_cleared() {
        let now = at("2026-12-18T10:00:00Z");
        let mut read = ResourceRead::of(place());
        read.answered_calls = 1;
        read.read.push(metric("Requests"));
        read.not_read.push(not_read(
            "Hits",
            NotReadKind::Unsupported,
            "Sampling   type is\nnot found.",
        ));
        read.not_read
            .push(not_read("Bytes", NotReadKind::Throttled, ""));
        let previous = MetricStatus::read(&json!({ "metrics": {
            "requests": { "name": "Requests", "kind": "failed", "error": "x", "since": "2026-12-17T10:00:00Z", "at": "2026-12-17T10:00:00Z" },
            "hits": { "name": "Hits", "kind": "unsupported", "error": "x", "since": "2026-12-16T10:00:00.000Z", "at": "2026-12-17T10:00:00Z", "until": "2026-12-18T09:00:00Z" },
            "latency": { "name": "Latency", "kind": "throttled", "error": "x", "since": "2026-12-17T10:00:00Z", "at": "2026-12-17T10:00:00Z" },
            "nonsense": { "name": "", "kind": "failed" }
        }}));
        assert_eq!(previous.metrics.len(), 3);
        let next = next_status(Some(&previous), &read, now).unwrap_or_default();
        let kept = next.to_json();
        assert_eq!(
            kept["metrics"]["hits"],
            json!({ "name": "Hits", "kind": "unsupported", "error": "Sampling type is not found.",
                    "since": "2026-12-16T10:00:00.000Z", "at": "2026-12-18T10:00:00.000Z",
                    "until": "2026-12-19T10:00:00.000Z" })
        );
        // Busy: its code says why when Azure said nothing more.
        assert_eq!(kept["metrics"]["bytes"]["error"], "BadRequest");
        // Answered: cleared. Not asked: kept as it was.
        assert!(kept["metrics"].get("requests").is_none());
        assert_eq!(kept["metrics"]["latency"]["kind"], "throttled");
        assert!(is_unsupported_now(Some(&next), "HITS", now));
        assert!(!is_unsupported_now(
            Some(&next),
            "Hits",
            now + Duration::days(2)
        ));
        assert!(!is_unsupported_now(Some(&next), "Bytes", now));

        // A read whose every call failed keeps the resource's failure and what is not served.
        let mut failed = ResourceRead::of(place());
        failed.failure = Some(CloudError::settings("Azure did not answer."));
        let next = next_status(Some(&next), &failed, now + Duration::hours(1)).unwrap_or_default();
        let kept = next.to_json();
        assert_eq!(kept["failed"]["error"], "Azure did not answer.");
        assert_eq!(kept["failed"]["since"], "2026-12-18T11:00:00.000Z");
        assert_eq!(
            kept["metrics"].as_object().map(|metrics| metrics.len()),
            Some(1),
            "{kept}"
        );
        // A read in full says nothing.
        let mut whole = ResourceRead::of(place());
        whole.answered_calls = 1;
        assert_eq!(next_status(None, &whole, now), None);
        // A read cut short before the resource says so.
        let mut short = ResourceRead::of(place());
        short.is_cut_short = true;
        assert_eq!(
            next_status(None, &short, now).and_then(|status| status.failed.map(|f| f.error)),
            Some(CUT_SHORT_ERROR.to_string())
        );
    }

    #[test]
    fn statuses_are_kept_a_week_and_the_newest_two_thousand() {
        let now = at("2026-12-18T10:00:00Z");
        let status = |at: &str| MetricStatus {
            failed: Some(ResourceFailed {
                error: "x".to_string(),
                since: at.to_string(),
                at: at.to_string(),
            }),
            metrics: BTreeMap::new(),
        };
        let mut statuses = BTreeMap::new();
        statuses.insert("old".to_string(), status("2026-12-10T10:00:00.000Z"));
        for index in 0..AZURE_MAX_METRIC_STATUSES {
            statuses.insert(format!("r{index:04}"), status("2026-12-17T10:00:00.000Z"));
        }
        statuses.insert("newest".to_string(), status("2026-12-18T09:00:00.000Z"));
        let kept = prune_statuses(statuses, now);
        assert_eq!(kept.len(), AZURE_MAX_METRIC_STATUSES);
        assert!(kept.contains_key("newest"));
        assert!(!kept.contains_key("old"));
        assert!(
            !kept.contains_key("r1999"),
            "the last of the same age gives way"
        );
        let read_back = read_statuses(Some(&statuses_json(&kept)));
        assert_eq!(read_back, kept);
    }

    #[test]
    fn refused_batches_are_remembered_a_day_by_who_azure_refused() {
        let now = at("2026-12-18T10:00:00Z");
        let mut batches_off = read_batches_off(
            Some(
                &json!({ "gone": "2026-12-18T09:00:00Z", "kept": "2026-12-18T11:00:00Z", "bad": 4 }),
            ),
            now,
        );
        assert_eq!(
            batches_off.keys().cloned().collect::<Vec<_>>(),
            vec!["kept".to_string()]
        );
        let refused = |status: u16, message: &str| BatchRefusal {
            place: place(),
            error: CloudError::from_status(message, status, String::new()),
        };
        let mut unreachable =
            CloudError::settings("Azure did not answer the metrics batch request");
        unreachable.kind = FailureKind::Unavailable;
        let warnings = remember_batch_refusals(
            &mut batches_off,
            &[
                refused(403, "The client does not have authorization"),
                refused(403, "Again"),
                refused(404, "Not found."),
                refused(
                    400,
                    "Failed to find metric configuration for provider: Microsoft.Web, Valid metrics: Requests",
                ),
                BatchRefusal {
                    place: MetricPlace {
                        region: "northeurope".to_string(),
                        ..place()
                    },
                    error: unreachable,
                },
            ],
            None,
            now,
        );
        assert_eq!(
            warnings,
            vec![
                "Azure Monitor refused to read the metrics of subscription S-1 in batches: The client does not have authorization. They are read a resource at a time until 2026-12-19.".to_string(),
                "Azure Monitor refused to read the metrics of Microsoft.Web/sites in WestEurope of subscription S-1 in batches: Not found. They are read a resource at a time until 2026-12-19.".to_string(),
                "Azure Monitor could not read the metrics of Microsoft.Web/sites in northeurope of subscription S-1 in batches: Azure did not answer the metrics batch request. They are read a resource at a time this time.".to_string(),
            ]
        );
        assert_eq!(
            batches_off.get("s-1").map(String::as_str),
            Some("2026-12-19T10:00:00.000Z")
        );
        assert!(batches_off.contains_key("s-1|westeurope|microsoft.web/sites"));
        assert!(!batches_off.contains_key("s-1|northeurope|microsoft.web/sites"));
        assert!(is_batch_off(&batches_off, &place()));

        // A refused sign-in turns every batch off.
        let mut all = BTreeMap::new();
        let mut refused_sign_in =
            CloudError::from_status("AADSTS500011: no such resource", 400, String::new());
        refused_sign_in.kind = FailureKind::Authentication;
        let warnings = remember_batch_refusals(&mut all, &[], Some(&refused_sign_in), now);
        assert_eq!(
            warnings,
            vec!["Could not sign in to Azure Monitor's metrics API, which reads the metrics of many resources at once: AADSTS500011: no such resource. Metrics are read a resource at a time until 2026-12-19.".to_string()]
        );
        assert!(is_batch_off(
            &all,
            &MetricPlace {
                subscription_id: "other".to_string(),
                ..place()
            }
        ));
    }

    #[test]
    fn warnings_name_resources_and_say_what_happens_next() {
        let now = at("2026-12-18T10:00:00Z");
        let names = |list: &[&str]| {
            list.iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(name_resources(&names(&["a"])), "a");
        assert_eq!(name_resources(&names(&["a", "b"])), "a and b");
        assert_eq!(name_resources(&names(&["a", "b", "c"])), "a, b and c");
        assert_eq!(
            name_resources(&names(&["a", "b", "c", "d", "e"])),
            "a, b, c and 2 more"
        );
        assert_eq!(
            describe_unresolved_resources(&names(&["pe-1.nic"]), "The request includes a resource that could not be resolved", now),
            "Azure Monitor could not resolve 1 resource, so it has no metrics of it: pe-1.nic. The request includes a resource that could not be resolved. Its metrics are not asked for again until 2026-12-19."
        );
        assert_eq!(
            describe_not_read(&not_read("Hits", NotReadKind::Unsupported, "Sampling type is not found."), 2, now),
            "Azure Monitor could not read Hits of 2 resources: it does not serve it for them (Sampling type is not found.). It is not asked for again until 2026-12-19."
        );
        assert_eq!(
            describe_not_read(&not_read("Hits", NotReadKind::Throttled, "ServerBusy"), 1, now),
            "Azure Monitor could not read Hits of 1 resource: it was busy (ServerBusy). The next read asks again."
        );
        assert_eq!(
            describe_read_failure(&CloudError::from_status("Azure metrics request failed with HTTP 429: Busy", 429, String::new())),
            "Azure Monitor was busy (Azure metrics request failed with HTTP 429: Busy). The next read asks again."
        );
        assert_eq!(
            read_resources_without_metrics(Some(&json!([" /Subscriptions/A ", "", 4]))),
            HashSet::from(["/subscriptions/a".to_string()])
        );
        assert_eq!(
            trim_error(&"x".repeat(400)).chars().count(),
            CLOUD_METRIC_ERROR_MAX_LENGTH
        );
    }
}
