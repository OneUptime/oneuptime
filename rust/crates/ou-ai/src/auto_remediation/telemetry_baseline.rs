//! How the services and SLOs of an incident or alert with no monitor were just before its fix
//! ran (Node's `Types/AutoRemediation/TelemetryVerificationBaseline.ts`).
//!
//! It is kept inside the fix's plan (`telemetryVerificationBaseline`), once: every look at
//! whether the fix helped compares the services as they are now with the same readings. A
//! runbook's fix has no plan to keep it in, so each look reads the time before it again.

use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use serde::Serialize;
use serde_json::{Map, Value};

/// The most services a fix is judged by.
pub const MAX_VERIFIED_SERVICES: usize = 10;
/// The most SLOs.
pub const MAX_VERIFIED_SLOS: usize = 10;
const MAX_NAME_CHARS: usize = 200;
const MAX_ID_CHARS: usize = 64;
const MAX_TIME_CHARS: usize = 40;

stored_names! {
    /// How an SLO stands, as its evaluation left it (`SloStatus`).
    pub enum SloStatus {
        /// Its objective is met.
        Healthy = "Healthy",
        /// Its error budget runs low.
        AtRisk = "At Risk",
        /// Its error budget is spent.
        BudgetExhausted = "Budget Exhausted",
        /// Nothing was measured yet.
        Waiting = "Waiting",
        /// Its setup measures nothing.
        Misconfigured = "Misconfigured",
        /// It is paused.
        Paused = "Paused",
    }
}

impl SloStatus {
    /// Whether its evaluation measured nothing, so it says nothing of the service
    /// (`isSloUnmeasuredStatus`).
    pub const fn is_unmeasured(self) -> bool {
        matches!(self, Self::Waiting | Self::Misconfigured | Self::Paused)
    }
}

/// What a service's spans and exceptions came to over a stretch of time
/// (`ServiceTelemetrySnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSnapshot {
    /// The service.
    pub service_id: String,
    /// Its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    /// When the stretch starts.
    pub window_start: String,
    /// When it ends.
    pub window_end: String,
    /// How many spans it had.
    pub span_count: u64,
    /// How many of them were errors.
    pub error_span_count: u64,
    /// Their share, from 0 to 1; 0 with no span.
    pub error_rate: f64,
    /// What 99% of the spans were faster than, in milliseconds.
    pub p99_duration_ms: f64,
    /// How many exceptions were raised.
    pub exception_count: u64,
    /// How many a minute.
    pub exception_rate_per_minute: f64,
}

impl ServiceSnapshot {
    /// How long the stretch is, in minutes; 0 when its ends say nothing.
    pub fn minutes(&self) -> f64 {
        let (Some(start), Some(end)) = (time(&self.window_start), time(&self.window_end)) else {
            return 0.0;
        };
        let milliseconds = (end - start).num_milliseconds();
        if milliseconds <= 0 {
            return 0.0;
        }
        milliseconds as f64 / 60_000.0
    }

    fn parse(value: &Value) -> Option<Self> {
        let stored = value.as_object()?;
        Some(Self {
            service_id: text(stored, "serviceId", MAX_ID_CHARS)?,
            service_name: text(stored, "serviceName", MAX_NAME_CHARS),
            window_start: time_text(stored, "windowStart")?,
            window_end: time_text(stored, "windowEnd")?,
            span_count: count(stored, "spanCount")?,
            error_span_count: count(stored, "errorSpanCount")?,
            error_rate: not_negative(stored, "errorRate")?.min(1.0),
            p99_duration_ms: not_negative(stored, "p99DurationMs")?,
            exception_count: count(stored, "exceptionCount")?,
            exception_rate_per_minute: not_negative(stored, "exceptionRatePerMinute")?,
        })
    }
}

/// How an SLO stood at a time (`SloVerificationSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SloSnapshot {
    /// The SLO.
    pub slo_id: String,
    /// Its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slo_name: Option<String>,
    /// When it was read, or the time it was read for.
    pub captured_at: String,
    /// Its status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slo_status: Option<SloStatus>,
    /// How fast it spends its error budget: 1 spends it exactly over its window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_burn_rate: Option<f64>,
    /// The share of good events, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_sli_percentage: Option<f64>,
    /// What is left of its error budget, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_budget_remaining_percentage: Option<f64>,
    /// Its objective, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_percentage: Option<f64>,
    /// The lowest burn rate one of its rules fires at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burn_rate_threshold: Option<f64>,
    /// Whether one of its burn rate rules is firing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_firing_burn_rate_rule: Option<bool>,
    /// Whether one fired before the fix and resolved after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_resolved_after_remediation: Option<bool>,
    /// When the SLO was last evaluated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_evaluated_at: Option<String>,
}

impl SloSnapshot {
    /// The SLO `slo_id` at `captured_at`, with nothing known of it.
    pub fn new(slo_id: impl Into<String>, captured_at: impl Into<String>) -> Self {
        Self {
            slo_id: slo_id.into(),
            slo_name: None,
            captured_at: captured_at.into(),
            slo_status: None,
            current_burn_rate: None,
            current_sli_percentage: None,
            error_budget_remaining_percentage: None,
            target_percentage: None,
            burn_rate_threshold: None,
            has_firing_burn_rate_rule: None,
            rule_resolved_after_remediation: None,
            last_evaluated_at: None,
        }
    }

    fn parse(value: &Value) -> Option<Self> {
        let stored = value.as_object()?;
        let number = |key: &str| stored.get(key).and_then(Value::as_f64);
        let flag = |key: &str| stored.get(key).and_then(Value::as_bool);
        Some(Self {
            slo_id: text(stored, "sloId", MAX_ID_CHARS)?,
            slo_name: text(stored, "sloName", MAX_NAME_CHARS),
            captured_at: time_text(stored, "capturedAt")?,
            slo_status: stored
                .get("sloStatus")
                .and_then(Value::as_str)
                .and_then(SloStatus::from_value),
            current_burn_rate: not_negative(stored, "currentBurnRate"),
            current_sli_percentage: number("currentSliPercentage"),
            error_budget_remaining_percentage: number("errorBudgetRemainingPercentage"),
            target_percentage: number("targetPercentage"),
            burn_rate_threshold: not_negative(stored, "burnRateThreshold")
                .filter(|threshold| *threshold > 0.0),
            has_firing_burn_rate_rule: flag("hasFiringBurnRateRule"),
            rule_resolved_after_remediation: flag("ruleResolvedAfterRemediation"),
            last_evaluated_at: time_text(stored, "lastEvaluatedAt"),
        })
    }
}

/// The services and SLOs before a fix (`TelemetryVerificationBaseline`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryBaseline {
    /// When it was read.
    pub captured_at: String,
    /// When the fix started: what it holds is from before.
    pub executed_at: String,
    /// How long before the fix the services' readings go back.
    pub pre_window_minutes: f64,
    /// The services.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ServiceSnapshot>,
    /// The SLOs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slos: Vec<SloSnapshot>,
}

impl TelemetryBaseline {
    /// The readings `value` holds, or none when they are malformed; an entry that is, and one
    /// that is there twice, is left out (`TelemetryVerificationBaselineUtil.parse`).
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let stored = value?.as_object()?;
        let pre_window_minutes =
            not_negative(stored, "preWindowMinutes").filter(|minutes| *minutes > 0.0)?;
        Some(Self {
            captured_at: time_text(stored, "capturedAt")?,
            executed_at: time_text(stored, "executedAt")?,
            pre_window_minutes,
            services: entries(
                stored.get("services"),
                MAX_VERIFIED_SERVICES,
                ServiceSnapshot::parse,
                |service| &service.service_id,
            ),
            slos: entries(
                stored.get("slos"),
                MAX_VERIFIED_SLOS,
                SloSnapshot::parse,
                |slo| &slo.slo_id,
            ),
        })
    }

    /// The readings as they are stored.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Whether there is anything to judge a fix by.
    pub fn has_signals(&self) -> bool {
        !self.services.is_empty() || !self.slos.is_empty()
    }
}

/// The entries of `list` that `parse` reads, each id once, at most `max`.
fn entries<T>(
    list: Option<&Value>,
    max: usize,
    parse: impl Fn(&Value) -> Option<T>,
    id: impl Fn(&T) -> &String,
) -> Vec<T> {
    let mut kept: Vec<T> = Vec::new();
    for entry in list.and_then(Value::as_array).into_iter().flatten() {
        if kept.len() >= max {
            break;
        }
        let Some(entry) = parse(entry) else {
            continue;
        };
        if !kept
            .iter()
            .any(|known| id(known).eq_ignore_ascii_case(id(&entry)))
        {
            kept.push(entry);
        }
    }
    kept
}

/// The time `text` says, as the server writes one.
pub(super) fn time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn text(object: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    let value = js::trim(object.get(key)?.as_str()?);
    (!value.is_empty()).then(|| js::slice(value, max).to_string())
}

fn time_text(object: &Map<String, Value>, key: &str) -> Option<String> {
    text(object, key, MAX_TIME_CHARS).filter(|text| time(text).is_some())
}

fn not_negative(object: &Map<String, Value>, key: &str) -> Option<f64> {
    object
        .get(key)?
        .as_f64()
        .filter(|number| number.is_finite() && *number >= 0.0)
}

fn count(object: &Map<String, Value>, key: &str) -> Option<u64> {
    not_negative(object, key).map(|number| number as u64)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_was_stored_is_read_back_and_what_is_malformed_is_left_out() {
        let service = json!({
            "serviceId": "c8b1c0de-0000-4000-8000-000000000001",
            "serviceName": "checkout",
            "windowStart": "2026-12-17T07:45:00.000Z",
            "windowEnd": "2026-12-17T08:00:00.000Z",
            "spanCount": 400,
            "errorSpanCount": 100,
            "errorRate": 0.25,
            "p99DurationMs": 812.5,
            "exceptionCount": 30,
            "exceptionRatePerMinute": 2.5
        });
        let slo = json!({
            "sloId": "c8b1c0de-0000-4000-8000-000000000002",
            "sloName": "Checkout availability",
            "capturedAt": "2026-12-17T08:00:00.000Z",
            "sloStatus": "At Risk",
            "currentBurnRate": 14.5,
            "currentSliPercentage": 98.5,
            "errorBudgetRemainingPercentage": -3.5,
            "targetPercentage": 99.5,
            "burnRateThreshold": 6.5,
            "hasFiringBurnRateRule": true,
            "ruleResolvedAfterRemediation": false,
            "lastEvaluatedAt": "2026-12-17T07:59:00.000Z"
        });
        let stored = json!({
            "capturedAt": "2026-12-17T08:01:00.000Z",
            "executedAt": "2026-12-17T08:00:00.000Z",
            "preWindowMinutes": 15.0,
            "services": [service],
            "slos": [slo]
        });
        let baseline = TelemetryBaseline::parse(Some(&stored));
        assert_eq!(
            baseline.as_ref().map(TelemetryBaseline::to_json),
            Some(stored.clone())
        );
        assert_eq!(
            baseline.and_then(|baseline| baseline.services.first().map(ServiceSnapshot::minutes)),
            Some(15.0)
        );

        let mut twice = stored.clone();
        twice["services"] = json!([
            service,
            service,
            { "serviceId": "another", "windowStart": "then" },
            7
        ]);
        twice["slos"] = json!("none");
        let read = TelemetryBaseline::parse(Some(&twice));
        assert_eq!(
            read.map(|baseline| (baseline.services.len(), baseline.slos.len())),
            Some((1, 0))
        );
        for (key, value) in [
            ("capturedAt", json!("yesterday")),
            ("executedAt", Value::Null),
            ("preWindowMinutes", json!(0)),
        ] {
            let mut broken = stored.clone();
            broken[key] = value;
            assert!(TelemetryBaseline::parse(Some(&broken)).is_none(), "{key}");
        }
    }
}
