//! The readings that the checks of an OpenStack cloud come to, under the names that alerts, SLOs
//! and charts ask for: never rename one.
//!
//! What the newest run of the lifecycle check found is said again with every report, also of the
//! API checks. It runs every half hour, and an alert looks at the last few minutes.

use super::check_report::{
    ApiResult, Count, Outcome, PhaseVerdict, RunStatus, StepStatus, TokenStatus,
};
use super::checks::Records;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const REGION: &str = "openstack.region.name";

/// The name of a metric, its unit and its description.
type Metric = (&'static str, &'static str, &'static str);

const TOKEN_SUCCESS: Metric = (
    "openstack_check_token_success",
    "1",
    "Whether Keystone issued this check a token (1) or not (0)",
);
const TOKEN_DURATION: Metric = (
    "openstack_check_token_duration_seconds",
    "s",
    "How long Keystone took to issue this check a token",
);
const API_SUCCESS: Metric = (
    "openstack_check_api_success",
    "1",
    "Whether a service in the catalog answered this check's read (1) or not (0)",
);
const API_DURATION: Metric = (
    "openstack_check_api_duration_seconds",
    "s",
    "How long a service in the catalog took to answer",
);
const CERTIFICATE_EXPIRY: Metric = (
    "openstack_check_certificate_expiry_days",
    "d",
    "Days until an endpoint's certificate expires",
);
const LIFECYCLE_SUCCESS: Metric = (
    "openstack_check_lifecycle_success",
    "1",
    "Whether the last lifecycle run to finish passed every step (1) or not (0)",
);
const LIFECYCLE_PHASE_SUCCESS: Metric = (
    "openstack_check_lifecycle_phase_success",
    "1",
    "What each phase of the lifecycle check last came to",
);
const LIFECYCLE_STEP_SUCCESS: Metric = (
    "openstack_check_lifecycle_step_success",
    "1",
    "Whether each step of the last lifecycle run passed",
);
const LIFECYCLE_STEP_DURATION: Metric = (
    "openstack_check_lifecycle_step_duration_seconds",
    "s",
    "How long each step of the last lifecycle run took",
);
const LIFECYCLE_RUN_DURATION: Metric = (
    "openstack_check_lifecycle_run_duration_seconds",
    "s",
    "How long the last lifecycle run took, from start to finish",
);
const LIFECYCLE_RUN_AGE: Metric = (
    "openstack_check_lifecycle_run_age_seconds",
    "s",
    "How long ago the last lifecycle run finished",
);
const LIFECYCLE_LEFTOVERS: Metric = (
    "openstack_check_lifecycle_leftovers",
    "1",
    "What the last lifecycle run could not delete",
);
const LIFECYCLE_JANITOR_REMOVED: Metric = (
    "openstack_check_lifecycle_janitor_removed",
    "1",
    "What the janitor removed at the start of the last lifecycle run",
);
const LIFECYCLE_REFUSED: Metric = (
    "openstack_check_lifecycle_refused",
    "1",
    "Whether the lifecycle check is refusing its credential, so no run has a verdict",
);

/// Whether something holds, as a reading.
fn yes(holds: bool) -> f64 {
    f64::from(u8::from(holds))
}

fn seconds(time: TimeDelta) -> f64 {
    time.num_milliseconds().max(0) as f64 / 1_000.0
}

impl Count {
    fn as_seconds(self) -> f64 {
        self.0 as f64 / 1_000.0
    }
}

/// The label that names a region. A cloud whose regions nobody knows yet has none.
fn of_region(name: &str) -> Value {
    if name.is_empty() {
        return json!({});
    }
    json!({ (REGION): name })
}

/// The labels of what holds in each of `regions`, a reading for each: a monitor may look at one
/// region only. Where no region is known, the one reading says it of the cloud.
fn in_each(regions: &[String]) -> Vec<Value> {
    if regions.is_empty() {
        return vec![of_region("")];
    }
    regions.iter().map(|region| of_region(region)).collect()
}

/// What the checks of one cloud say as of `now`.
pub(super) struct CheckReadings {
    now: DateTime<Utc>,
    points: BTreeMap<Metric, Vec<Value>>,
}

impl CheckReadings {
    pub(super) fn new(now: DateTime<Utc>) -> Self {
        Self {
            now,
            points: BTreeMap::new(),
        }
    }

    /// One reading, with `labels` an object of texts.
    fn add(&mut self, metric: Metric, value: f64, labels: &Value) {
        let labels = labels.as_object().into_iter().flatten();
        let attributes =
            labels.map(|(key, text)| json!({ "key": key, "value": { "stringValue": text } }));
        let point = json!({
            "timeUnixNano": format!("{}000000", self.now.timestamp_millis()),
            "asDouble": value,
            "attributes": Vec::from_iter(attributes),
        });
        self.points.entry(metric).or_default().push(point);
    }

    /// What the API checks found. `known` are the cloud's regions, for a result that names none.
    pub(super) fn add_api(&mut self, result: &ApiResult, known: &[String]) {
        let regions = match result.region_names.0.as_slice() {
            [] => known,
            named => named,
        };
        let token = &result.token;
        let is_issued = token.status == TokenStatus::Passed;
        for labels in in_each(regions) {
            self.add(TOKEN_SUCCESS, yes(is_issued), &labels);
            // What was not asked says nothing of how fast Keystone is.
            if token.status != TokenStatus::BackingOff {
                self.add(TOKEN_DURATION, token.duration_in_ms.as_seconds(), &labels);
            }
        }
        for service in &result.services.0 {
            if service.outcome == Outcome::NotChecked {
                continue;
            }
            let mut labels = json!({
                (REGION): service.region_name,
                "service_type": service.service_type,
                "service_name": service.service_name,
            });
            // Without a token none was asked: what is said of one is what it last came to.
            if is_issued {
                self.add(API_DURATION, service.duration_in_ms.as_seconds(), &labels);
            }
            labels["outcome"] = json!(service.outcome);
            self.add(
                API_SUCCESS,
                yes(service.outcome != Outcome::Failing),
                &labels,
            );
        }
        for certificate in &result.certificates.0 {
            let left = certificate.valid_to - self.now;
            let days =
                left.num_milliseconds() as f64 / TimeDelta::days(1).num_milliseconds() as f64;
            let regions = match certificate.region_names.0.as_slice() {
                [] => regions,
                served => served,
            };
            for mut labels in in_each(regions) {
                labels["host"] = json!(certificate.host);
                labels["port"] = json!(certificate.port.to_string());
                self.add(CERTIFICATE_EXPIRY, (days * 100.0).round() / 100.0, &labels);
            }
        }
    }

    /// What the newest run in each region said. `interval` is the time from one run to the next.
    pub(super) fn add_lifecycle(&mut self, records: &Records, interval: TimeDelta) {
        for (name, record) in records {
            let region = of_region(name);
            let with = |label: &str, text: Value| {
                let mut labels = region.clone();
                labels[label] = text;
                labels
            };
            let attempt = record.last_attempt.as_ref();
            let is_refused = attempt.is_some_and(|run| run.status == RunStatus::Refused);
            self.add(LIFECYCLE_REFUSED, yes(is_refused), &region);
            // Two and a half intervals after a run nothing is known any more. It is not said to
            // have recovered: an incident that is open stays open.
            let speaks = |at: DateTime<Utc>| !is_refused && self.now - at <= interval * 5 / 2;
            let verdict = record.last_verdict.as_ref();
            let Some(run) = verdict.filter(|run| speaks(run.finished_at)) else {
                continue;
            };
            self.add(
                LIFECYCLE_SUCCESS,
                yes(run.status == RunStatus::Succeeded),
                &region,
            );
            for (phase, verdict) in &record.phase_verdicts {
                self.add(
                    LIFECYCLE_PHASE_SUCCESS,
                    yes(*verdict == PhaseVerdict::Passed),
                    &with("phase", json!(phase)),
                );
            }
            for step in &run.steps.0 {
                let labels = with("step", json!(step.step));
                let has_passed = step.status == StepStatus::Passed;
                self.add(LIFECYCLE_STEP_SUCCESS, yes(has_passed), &labels);
                // How long one took to fail says nothing of how slow it is.
                if has_passed {
                    self.add(
                        LIFECYCLE_STEP_DURATION,
                        step.duration_in_ms.as_seconds(),
                        &labels,
                    );
                }
            }
            let removed = run
                .janitor
                .as_ref()
                .map_or(0, |janitor| janitor.removed.0.len());
            for (metric, value) in [
                (LIFECYCLE_RUN_DURATION, seconds(run.took())),
                (LIFECYCLE_RUN_AGE, seconds(self.now - run.finished_at)),
                (LIFECYCLE_LEFTOVERS, run.leftover_count.0 as f64),
                (LIFECYCLE_JANITOR_REMOVED, removed as f64),
            ] {
                self.add(metric, value, &region);
            }
        }
    }

    /// The readings as an agent that reads `cloud` would send them. `None` where there are none.
    pub(super) fn of_the_cloud(self, cloud: &str, version: &str) -> Option<Value> {
        let metrics = self
            .points
            .into_iter()
            .map(|((name, unit, description), points)| {
                json!({
                    "name": name, "unit": unit, "description": description,
                    "gauge": { "dataPoints": points },
                })
            });
        let metrics = Vec::from_iter(metrics);
        let attribute =
            |key: &str, text: &str| json!({ "key": key, "value": { "stringValue": text } });
        // The first one says that this is no collection: a cloud whose agent has stopped does not
        // count as heard from because its checks go on.
        let attributes = [
            attribute("openstack.check.source", "probe"),
            attribute("openstack.cloud.name", cloud),
        ];
        let scope = json!({ "name": "oneuptime-probe-openstack-checks", "version": version });
        (!metrics.is_empty()).then(|| {
            json!({ "resourceMetrics": [{
                "resource": { "attributes": attributes },
                "scopeMetrics": [{ "scope": scope, "metrics": metrics }],
            }] })
        })
    }
}
