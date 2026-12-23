//! Progressive delivery Canary Gate HTTP API (`CanaryGateAPI.ts` + `ProgressiveDelivery.ts`,
//! `#13216` / `A5-T8-06`):
//!
//! - `POST /canary-gate/evaluate`: Generic / Argo Rollouts Web MetricProvider JSON contract.
//! - `POST /canary-gate/flagger`: Flagger webhook gate contract (`pre-rollout`, `rollout`,
//!   `confirm-rollout`, `confirm-promotion`).

pub mod analyzer;
pub mod statistics;
pub mod telemetry;

use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::state::PlatformDomainState;
use crate::{
    assert_authenticated_project_principal, assert_table_permission, PlatformError, RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{find_table, DatabaseRequestType, DbError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

pub use analyzer::{
    evaluate_canary, CanaryAnalysisResult, CanaryAnalyzerConfig, CanaryMetricCounts,
    CanaryMetricDirection, CanaryMetricEvaluation, CanaryMetricInput, CanaryMetricKind,
    CanaryMetricSpec, CanaryMetricStatus, CanaryOutlierFilter, CanaryStatisticalTest,
    CanaryVerdict,
};
pub use telemetry::{
    default_saturation_metric_specs, evaluate_canary_telemetry, CanaryCohortTelemetryQuery,
    CanaryCustomMetricSpec, CanaryEvaluationReport, CanaryEvaluationRequest,
    CanaryExceptionCohortSnapshot, CanaryMetricBucketAggregation, CanaryMetricCohortSnapshot,
    CanarySpanCohortSnapshot, CanaryTelemetryReader, ClickHouseCanaryTelemetryReader,
    MAX_CANARY_WINDOW_MS,
};

pub const CANARY_GATE_EVALUATE_PATH: &str = "/canary-gate/evaluate";
pub const CANARY_GATE_FLAGGER_PATH: &str = "/canary-gate/flagger";

pub const CANARY_GATE_PERMISSION_MESSAGE: &str =
    "Evaluating a canary release gate requires permission to read Services in this project.";
pub const CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE: &str =
    "Service not found. Check the serviceId and verify that your user or API key has access to this service in the project.";

pub const DEFAULT_CANARY_GATE_WINDOW_MINUTES: f64 = 15.0;
pub const MIN_CANARY_GATE_WINDOW_MINUTES: f64 = 1.0;
pub const MAX_CANARY_GATE_WINDOW_MINUTES: f64 = 24.0 * 60.0;
pub const DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE: u16 = 500;
pub const ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES: [u16; 5] = [409, 412, 422, 500, 503];

/// Gate decision emitted to Argo Rollouts and Flagger (`CanaryGateDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanaryGateDecision {
    Promote,
    Abort,
    Hold,
}

/// How `InsufficientData` verdicts map to gate decisions (default fail-closed: `Hold`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanaryGateInsufficientDataPolicy {
    #[default]
    Hold,
    Abort,
    Promote,
}

/// How `Marginal` verdicts map to gate decisions (default fail-closed: `Hold`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanaryGateMarginalPolicy {
    #[default]
    Hold,
    Abort,
    Promote,
}

/// Supported progressive delivery providers (`ProgressiveDeliveryProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgressiveDeliveryProvider {
    ArgoRollouts,
    Flagger,
    LaunchDarkly,
    Unleash,
    OpenFeatureWebhook,
}

impl ProgressiveDeliveryProvider {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ArgoRollouts" => Some(Self::ArgoRollouts),
            "Flagger" => Some(Self::Flagger),
            "LaunchDarkly" => Some(Self::LaunchDarkly),
            "Unleash" => Some(Self::Unleash),
            "OpenFeatureWebhook" => Some(Self::OpenFeatureWebhook),
            _ => None,
        }
    }
}

/// Metric entry inside `CanaryGateResponse`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryGateMetricSummary {
    pub id: String,
    pub name: String,
    pub status: CanaryMetricStatus,
    pub score: Option<f64>,
    pub weight: f64,
    pub critical: bool,
    pub p_value: Option<f64>,
    pub effect_size: Option<f64>,
    pub relative_shift: Option<f64>,
    pub explanation: String,
}

/// Argo Rollouts AnalysisTemplate `web` metric provider response (`ArgoRolloutsWebMetricResponse`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArgoRolloutsWebMetricResponse {
    pub ok: bool,
    pub pass: bool,
    pub promote: bool,
    pub abort: bool,
    pub hold: bool,
    pub decision: CanaryGateDecision,
    pub score: f64,
    pub verdict: CanaryVerdict,
    pub summary: String,
}

/// Flagger webhook gate response (`FlaggerWebhookResponse`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlaggerWebhookResponse {
    pub status: String,
    pub http_status_code: u16,
    pub pass: bool,
    pub decision: CanaryGateDecision,
    pub score: f64,
    pub verdict: CanaryVerdict,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// Time window metadata inside `CanaryGateResponse`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryGateWindow {
    pub start_time: String,
    pub end_time: String,
    pub bucket_size_in_seconds: i64,
}

/// Unified response returned by `POST /canary-gate/evaluate` (`CanaryGateResponse`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryGateResponse {
    pub decision: CanaryGateDecision,
    pub pass: bool,
    pub score: f64,
    pub raw_score: f64,
    pub verdict: CanaryVerdict,
    pub summary: String,
    pub service_id: String,
    pub baseline_version: String,
    pub canary_version: String,
    pub evaluated_at: String,
    pub window: CanaryGateWindow,
    pub critical_failures: Vec<String>,
    pub insufficient_critical_metrics: Vec<String>,
    pub counts: CanaryMetricCounts,
    pub metrics: Vec<CanaryGateMetricSummary>,
    pub argo_rollouts: ArgoRolloutsWebMetricResponse,
    pub flagger: FlaggerWebhookResponse,
}

/// Flagger webhook metadata extracted from body/query (`FlaggerWebhookPayload`).
#[derive(Debug, Clone, Default)]
pub struct FlaggerWebhookMeta {
    pub name: Option<String>,
    pub namespace: Option<String>,
    pub phase: Option<String>,
}

/// Validated canary gate request (`ParsedCanaryGateRequest`).
#[derive(Debug, Clone)]
pub struct ParsedCanaryGateRequest {
    pub requested_project_id: Option<String>,
    pub service_id: Uuid,
    pub baseline_version: String,
    pub canary_version: String,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
    pub version_attribute_key: Option<String>,
    pub bucket_size_in_seconds: Option<i64>,
    pub include_default_saturation_metrics: bool,
    pub analyzer_config: Option<CanaryAnalyzerConfig>,
    pub insufficient_data_policy: CanaryGateInsufficientDataPolicy,
    pub marginal_policy: CanaryGateMarginalPolicy,
    pub fail_with_status_code: bool,
    pub fail_http_status_code: Option<u16>,
    pub hold_http_status_code: Option<u16>,
    pub rollout_name: Option<String>,
    pub namespace: Option<String>,
    pub phase: Option<String>,
}

fn read_optional_trimmed_string(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn read_optional_bool(val: Option<&Value>, field: &str) -> Result<Option<bool>, PlatformError> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            match trimmed.to_ascii_lowercase().as_str() {
                "true" | "1" => Ok(Some(true)),
                "false" | "0" => Ok(Some(false)),
                _ => Err(PlatformError::BadData(format!(
                    "{field} must be a boolean."
                ))),
            }
        }
        _ => Err(PlatformError::BadData(format!(
            "{field} must be a boolean."
        ))),
    }
}

fn read_optional_f64(val: Option<&Value>, field: &str) -> Result<Option<f64>, PlatformError> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or_else(|| PlatformError::BadData(format!("{field} must be a finite number."))),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(Some)
                .ok_or_else(|| PlatformError::BadData(format!("{field} must be a finite number.")))
        }
        _ => Err(PlatformError::BadData(format!(
            "{field} must be a finite number."
        ))),
    }
}

fn read_optional_i64(val: Option<&Value>, field: &str) -> Result<Option<i64>, PlatformError> {
    let Some(num) = read_optional_f64(val, field)? else {
        return Ok(None);
    };
    if num.fract() != 0.0 || num < (i64::MIN as f64) || num > (i64::MAX as f64) {
        return Err(PlatformError::BadData(format!(
            "{field} must be an integer."
        )));
    }
    Ok(Some(num as i64))
}

fn read_optional_date(
    val: Option<&Value>,
    field: &str,
) -> Result<Option<DateTime<Utc>>, PlatformError> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            DateTime::parse_from_rfc3339(trimmed)
                .map(|dt| Some(dt.with_timezone(&Utc)))
                .map_err(|_| {
                    PlatformError::BadData(format!("{field} must be a valid ISO-8601 date."))
                })
        }
        _ => Err(PlatformError::BadData(format!(
            "{field} must be a valid ISO-8601 date."
        ))),
    }
}

fn parse_analyzer_config(
    raw: &Map<String, Value>,
) -> Result<Option<CanaryAnalyzerConfig>, PlatformError> {
    let nested_map = match raw.get("analyzerConfig") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(m),
        Some(_) => {
            return Err(PlatformError::BadData(
                "The analyzerConfig field must be an object. Send its settings as a JSON object, or leave it out to use the defaults.".to_owned(),
            ));
        }
    };
    let lookup = |key: &str| {
        nested_map
            .and_then(|m| m.get(key))
            .filter(|v| !v.is_null())
            .or_else(|| raw.get(key))
    };

    let mut cfg = CanaryAnalyzerConfig::default();
    let mut any = false;

    if let Some(v) = read_optional_f64(lookup("passThreshold"), "passThreshold")? {
        if !(0.0..=100.0).contains(&v) {
            return Err(PlatformError::BadData(
                "The passThreshold field must be between 0 and 100. Send a score in that range, or leave it out to use the default.".to_owned(),
            ));
        }
        cfg.pass_threshold = Some(v);
        any = true;
    }
    if let Some(v) = read_optional_f64(lookup("marginalThreshold"), "marginalThreshold")? {
        if !(0.0..=100.0).contains(&v) {
            return Err(PlatformError::BadData(
                "The marginalThreshold field must be between 0 and 100. Send a score in that range, or leave it out to use the default.".to_owned(),
            ));
        }
        cfg.marginal_threshold = Some(v);
        any = true;
    }
    if let Some(v) = read_optional_f64(lookup("defaultAlpha"), "defaultAlpha")? {
        if !(v > 0.0 && v < 1.0) {
            return Err(PlatformError::BadData(
                "The defaultAlpha field must be more than 0 and less than 1. Send a significance level such as 0.05, or leave it out to use the default.".to_owned(),
            ));
        }
        cfg.default_alpha = Some(v);
        any = true;
    }
    if let Some(v) = read_optional_i64(
        nested_map.and_then(|m| m.get("defaultMinSampleSize")),
        "defaultMinSampleSize",
    )? {
        if v < 1 {
            return Err(PlatformError::BadData(
                "The defaultMinSampleSize field must be at least 1. Send a whole number of 1 or more, or leave it out to use the default.".to_owned(),
            ));
        }
        cfg.default_min_sample_size = Some(v as usize);
        any = true;
    }
    if let Some(v) = read_optional_i64(
        nested_map.and_then(|m| m.get("defaultMinRateSampleSize")),
        "defaultMinRateSampleSize",
    )? {
        if v < 1 {
            return Err(PlatformError::BadData(
                "The defaultMinRateSampleSize field must be at least 1. Send a whole number of 1 or more, or leave it out to use the default.".to_owned(),
            ));
        }
        cfg.default_min_rate_sample_size = Some(v as usize);
        any = true;
    }
    if let Some(v) = read_optional_f64(
        nested_map.and_then(|m| m.get("minEvaluatedWeightFraction")),
        "minEvaluatedWeightFraction",
    )? {
        if !(0.0..=1.0).contains(&v) {
            return Err(PlatformError::BadData(
                "The minEvaluatedWeightFraction field must be between 0 and 1. Send a fraction in that range, or leave it out to use the default.".to_owned(),
            ));
        }
        cfg.min_evaluated_weight_fraction = Some(v);
        any = true;
    }
    if let Some(v) = read_optional_bool(
        lookup("requireCriticalMetricsData"),
        "requireCriticalMetricsData",
    )? {
        cfg.require_critical_metrics_data = Some(v);
        any = true;
    }

    Ok(any.then_some(cfg))
}

fn allowed_failure_status_list() -> String {
    ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_failure_status_code(
    val: Option<&Value>,
    field: &str,
) -> Result<Option<u16>, PlatformError> {
    let Some(raw) = read_optional_i64(val, field)? else {
        return Ok(None);
    };
    let ok = u16::try_from(raw)
        .ok()
        .filter(|code| ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES.contains(code));
    match ok {
        Some(code) => Ok(Some(code)),
        None => Err(PlatformError::BadData(format!(
            "The {field} field must be one of {}. Send one of those status codes, or leave it out to use the default.",
            allowed_failure_status_list()
        ))),
    }
}

/// Parses and validates a normalized canary gate input object (`parseCanaryGateRequestBody`).
pub fn parse_canary_gate_request_body(
    raw: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<ParsedCanaryGateRequest, PlatformError> {
    let requested_project_id = match raw.get("projectId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.trim().to_owned()),
        Some(_) => {
            return Err(PlatformError::BadData(
                "The projectId field must be text. Send the project's ID as a string, or leave it out to use the API key's project.".to_owned(),
            ));
        }
    };

    let service_id_str = raw
        .get("serviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let service_id = Uuid::parse_str(service_id_str).map_err(|_| {
        PlatformError::BadData(
            "The serviceId field is missing or is not the ID of a service. Send the ID of the service whose canary is evaluated.".to_owned(),
        )
    })?;

    let baseline_version = raw
        .get("baselineVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let canary_version = raw
        .get("canaryVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    if baseline_version.is_empty() {
        return Err(PlatformError::BadData(
            "The baselineVersion field is missing. Send the version the canary is compared with."
                .to_owned(),
        ));
    }
    if canary_version.is_empty() {
        return Err(PlatformError::BadData(
            "The canaryVersion field is missing. Send the version being rolled out.".to_owned(),
        ));
    }
    if baseline_version == canary_version {
        return Err(PlatformError::BadData(
            "The baselineVersion and canaryVersion fields hold the same version. Send two different versions to compare.".to_owned(),
        ));
    }

    let parsed_start = read_optional_date(raw.get("startTime"), "startTime")?;
    let parsed_end = read_optional_date(raw.get("endTime"), "endTime")?;
    let requested_window = read_optional_f64(raw.get("windowMinutes"), "windowMinutes")?;
    if let Some(w) = requested_window {
        if !(MIN_CANARY_GATE_WINDOW_MINUTES..=MAX_CANARY_GATE_WINDOW_MINUTES).contains(&w) {
            return Err(PlatformError::BadData(format!(
                "The windowMinutes field must be between {MIN_CANARY_GATE_WINDOW_MINUTES} and {MAX_CANARY_GATE_WINDOW_MINUTES}. Send a window in that range, or leave it out to use {DEFAULT_CANARY_GATE_WINDOW_MINUTES} minutes."
            )));
        }
    }
    let window_minutes = requested_window.unwrap_or(DEFAULT_CANARY_GATE_WINDOW_MINUTES);
    let end_time = parsed_end.unwrap_or(now);
    let start_time = parsed_start.unwrap_or_else(|| {
        end_time - Duration::milliseconds((window_minutes * 60_000.0).round() as i64)
    });

    let window_ms = (end_time - start_time).num_milliseconds();
    if window_ms <= 0 {
        return Err(PlatformError::BadData(
            "The endTime field must be after startTime. Send a window that starts before it ends."
                .to_owned(),
        ));
    }
    if window_ms > MAX_CANARY_WINDOW_MS {
        return Err(PlatformError::BadData(
            "Canary evaluation window cannot exceed 24 hours.".to_owned(),
        ));
    }

    let version_attribute_key = match raw.get("versionAttributeKey") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.trim().to_owned()),
        Some(_) => {
            return Err(PlatformError::BadData(
                "The versionAttributeKey field must be text. Send the name of the attribute that holds the version, or leave it out to use the default.".to_owned(),
            ));
        }
    };
    let bucket_size_in_seconds =
        read_optional_i64(raw.get("bucketSizeInSeconds"), "bucketSizeInSeconds")?;
    let include_default_saturation_metrics = read_optional_bool(
        raw.get("includeDefaultSaturationMetrics"),
        "includeDefaultSaturationMetrics",
    )?
    .unwrap_or(false);

    let insufficient_data_policy = match raw.get("insufficientDataPolicy") {
        None | Some(Value::Null) => CanaryGateInsufficientDataPolicy::Hold,
        Some(Value::String(s)) if s.trim().is_empty() => CanaryGateInsufficientDataPolicy::Hold,
        Some(Value::String(s)) => match s.as_str() {
            "hold" => CanaryGateInsufficientDataPolicy::Hold,
            "abort" => CanaryGateInsufficientDataPolicy::Abort,
            "promote" => CanaryGateInsufficientDataPolicy::Promote,
            other => {
                return Err(PlatformError::BadData(format!(
                    "Invalid insufficientDataPolicy \"{other}\". Expected \"hold\", \"abort\", or \"promote\"."
                )));
            }
        },
        Some(other) => {
            return Err(PlatformError::BadData(format!(
                "Invalid insufficientDataPolicy \"{other}\". Expected \"hold\", \"abort\", or \"promote\"."
            )));
        }
    };

    let marginal_policy = match raw.get("marginalPolicy") {
        None | Some(Value::Null) => CanaryGateMarginalPolicy::Hold,
        Some(Value::String(s)) if s.trim().is_empty() => CanaryGateMarginalPolicy::Hold,
        Some(Value::String(s)) => match s.as_str() {
            "hold" => CanaryGateMarginalPolicy::Hold,
            "abort" => CanaryGateMarginalPolicy::Abort,
            "promote" => CanaryGateMarginalPolicy::Promote,
            other => {
                return Err(PlatformError::BadData(format!(
                    "Invalid marginalPolicy \"{other}\". Expected \"hold\", \"abort\", or \"promote\"."
                )));
            }
        },
        Some(other) => {
            return Err(PlatformError::BadData(format!(
                "Invalid marginalPolicy \"{other}\". Expected \"hold\", \"abort\", or \"promote\"."
            )));
        }
    };

    let fail_with_status_code =
        read_optional_bool(raw.get("failWithStatusCode"), "failWithStatusCode")?.unwrap_or(false);
    let fail_http_status_code =
        parse_failure_status_code(raw.get("failHttpStatusCode"), "failHttpStatusCode")?;
    let hold_http_status_code =
        parse_failure_status_code(raw.get("holdHttpStatusCode"), "holdHttpStatusCode")?;

    if let Some(prov_val) = raw.get("provider").filter(|v| !v.is_null()) {
        let valid = prov_val
            .as_str()
            .is_some_and(|s| s.is_empty() || ProgressiveDeliveryProvider::parse(s).is_some());
        if !valid {
            let display = prov_val
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| prov_val.to_string());
            return Err(PlatformError::BadData(format!(
                "Unsupported progressive delivery provider \"{display}\"."
            )));
        }
    }

    let rollout_name = read_optional_trimmed_string(raw.get("rolloutName"));
    let namespace = read_optional_trimmed_string(raw.get("namespace"));
    let phase = read_optional_trimmed_string(raw.get("phase"));
    let analyzer_config = parse_analyzer_config(raw)?;

    Ok(ParsedCanaryGateRequest {
        requested_project_id,
        service_id,
        baseline_version,
        canary_version,
        start_time,
        end_time,
        version_attribute_key,
        bucket_size_in_seconds,
        include_default_saturation_metrics,
        analyzer_config,
        insufficient_data_policy,
        marginal_policy,
        fail_with_status_code,
        fail_http_status_code,
        hold_http_status_code,
        rollout_name,
        namespace,
        phase,
    })
}

/// Parses an Argo Rollouts AnalysisTemplate web metric request (`parseArgoRolloutsWebhookPayload`).
pub fn parse_argo_rollouts_webhook_payload(
    body: &Map<String, Value>,
    query: &HashMap<String, String>,
) -> Map<String, Value> {
    let mut merged = Map::new();
    for (k, v) in query {
        merged.insert(k.clone(), Value::String(v.clone()));
    }
    for (k, v) in body {
        merged.insert(k.clone(), v.clone());
    }

    let rollout_name = read_optional_trimmed_string(merged.get("rolloutName"))
        .or_else(|| read_optional_trimmed_string(merged.get("name")));
    let namespace = read_optional_trimmed_string(merged.get("namespace"));

    if read_optional_trimmed_string(merged.get("baselineVersion")).is_none() {
        if let Some(alias) = read_optional_trimmed_string(merged.get("stableVersion"))
            .or_else(|| read_optional_trimmed_string(merged.get("stableHash")))
        {
            merged.insert("baselineVersion".to_owned(), Value::String(alias));
        }
    }
    if read_optional_trimmed_string(merged.get("canaryVersion")).is_none() {
        if let Some(alias) = read_optional_trimmed_string(merged.get("canaryHash")) {
            merged.insert("canaryVersion".to_owned(), Value::String(alias));
        }
    }
    if let Some(rn) = rollout_name {
        merged.insert("rolloutName".to_owned(), Value::String(rn));
    }
    if let Some(ns) = namespace {
        merged.insert("namespace".to_owned(), Value::String(ns));
    }
    if !merged.contains_key("provider") {
        merged.insert("provider".to_owned(), json!("ArgoRollouts"));
    }
    merged
}

/// Parses a Flagger webhook payload (`parseFlaggerWebhookPayload`): precedence
/// `query < metadata < top-level body`.
pub fn parse_flagger_webhook_payload(
    body: &Map<String, Value>,
    query: &HashMap<String, String>,
) -> (FlaggerWebhookMeta, Map<String, Value>) {
    let name = read_optional_trimmed_string(body.get("name"))
        .or_else(|| {
            query
                .get("name")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            query
                .get("rolloutName")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
    let namespace = read_optional_trimmed_string(body.get("namespace")).or_else(|| {
        query
            .get("namespace")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    let phase = read_optional_trimmed_string(body.get("phase")).or_else(|| {
        query
            .get("phase")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });

    let mut gate_input = Map::new();
    for (k, v) in query {
        gate_input.insert(k.clone(), Value::String(v.clone()));
    }
    if let Some(meta) = body.get("metadata").and_then(Value::as_object) {
        for (k, v) in meta {
            match v {
                Value::String(s) => {
                    gate_input.insert(k.clone(), Value::String(s.clone()));
                }
                Value::Number(n) => {
                    gate_input.insert(k.clone(), Value::String(n.to_string()));
                }
                Value::Bool(b) => {
                    gate_input.insert(k.clone(), Value::String(b.to_string()));
                }
                _ => {}
            }
        }
    }
    for (k, v) in body {
        gate_input.insert(k.clone(), v.clone());
    }
    if let Some(ref n) = name {
        if read_optional_trimmed_string(gate_input.get("rolloutName")).is_none() {
            gate_input.insert("rolloutName".to_owned(), Value::String(n.clone()));
        }
    }
    if let Some(ref ns) = namespace {
        if read_optional_trimmed_string(gate_input.get("namespace")).is_none() {
            gate_input.insert("namespace".to_owned(), Value::String(ns.clone()));
        }
    }
    if let Some(ref ph) = phase {
        if read_optional_trimmed_string(gate_input.get("phase")).is_none() {
            gate_input.insert("phase".to_owned(), Value::String(ph.clone()));
        }
    }
    gate_input.insert("provider".to_owned(), json!("Flagger"));

    (
        FlaggerWebhookMeta {
            name,
            namespace,
            phase,
        },
        gate_input,
    )
}

/// Maps a statistical [`CanaryVerdict`] to a fail-closed progressive delivery decision.
pub fn map_verdict_to_gate_decision(
    verdict: CanaryVerdict,
    insufficient_data_policy: CanaryGateInsufficientDataPolicy,
    marginal_policy: CanaryGateMarginalPolicy,
) -> (CanaryGateDecision, bool) {
    match verdict {
        CanaryVerdict::Pass => (CanaryGateDecision::Promote, true),
        CanaryVerdict::Fail => (CanaryGateDecision::Abort, false),
        CanaryVerdict::InsufficientData => match insufficient_data_policy {
            CanaryGateInsufficientDataPolicy::Promote => (CanaryGateDecision::Promote, true),
            CanaryGateInsufficientDataPolicy::Abort => (CanaryGateDecision::Abort, false),
            CanaryGateInsufficientDataPolicy::Hold => (CanaryGateDecision::Hold, false),
        },
        CanaryVerdict::Marginal => match marginal_policy {
            CanaryGateMarginalPolicy::Promote => (CanaryGateDecision::Promote, true),
            CanaryGateMarginalPolicy::Abort => (CanaryGateDecision::Abort, false),
            CanaryGateMarginalPolicy::Hold => (CanaryGateDecision::Hold, false),
        },
    }
}

fn resolve_flagger_http_status_code(
    decision: CanaryGateDecision,
    fail_code: Option<u16>,
    hold_code: Option<u16>,
) -> u16 {
    match decision {
        CanaryGateDecision::Promote => 200,
        CanaryGateDecision::Hold => hold_code
            .or(fail_code)
            .filter(|c| ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES.contains(c))
            .unwrap_or(DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE),
        CanaryGateDecision::Abort => fail_code
            .filter(|c| ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES.contains(c))
            .unwrap_or(DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE),
    }
}

/// Formats an evaluation report into the unified [`CanaryGateResponse`].
pub fn format_canary_gate_response(
    report: &CanaryEvaluationReport,
    parsed: &ParsedCanaryGateRequest,
    evaluated_at: DateTime<Utc>,
) -> CanaryGateResponse {
    let analysis = &report.analysis;
    let (decision, pass) = map_verdict_to_gate_decision(
        analysis.verdict,
        parsed.insufficient_data_policy,
        parsed.marginal_policy,
    );
    let metrics: Vec<CanaryGateMetricSummary> = analysis
        .metrics
        .iter()
        .map(|m| CanaryGateMetricSummary {
            id: m.id.clone(),
            name: m.name.clone(),
            status: m.status,
            score: m.score,
            weight: m.weight,
            critical: m.critical,
            p_value: m.p_value,
            effect_size: m.effect_size,
            relative_shift: m.relative_shift,
            explanation: m.explanation.clone(),
        })
        .collect();

    let argo_rollouts = ArgoRolloutsWebMetricResponse {
        ok: pass,
        pass,
        promote: decision == CanaryGateDecision::Promote,
        abort: decision == CanaryGateDecision::Abort,
        hold: decision == CanaryGateDecision::Hold,
        decision,
        score: analysis.score,
        verdict: analysis.verdict,
        summary: analysis.summary.clone(),
    };

    let http_status_code = resolve_flagger_http_status_code(
        decision,
        parsed.fail_http_status_code,
        parsed.hold_http_status_code,
    );
    let flagger_status = match decision {
        CanaryGateDecision::Promote => "ok",
        CanaryGateDecision::Hold => "hold",
        CanaryGateDecision::Abort => "fail",
    };
    let flagger = FlaggerWebhookResponse {
        status: flagger_status.to_owned(),
        http_status_code,
        pass,
        decision,
        score: analysis.score,
        verdict: analysis.verdict,
        message: analysis.summary.clone(),
        name: parsed.rollout_name.clone(),
        namespace: parsed.namespace.clone(),
        phase: parsed.phase.clone(),
    };

    CanaryGateResponse {
        decision,
        pass,
        score: analysis.score,
        raw_score: analysis.raw_score,
        verdict: analysis.verdict,
        summary: analysis.summary.clone(),
        service_id: report.service_id.clone(),
        baseline_version: report.baseline_version.clone(),
        canary_version: report.canary_version.clone(),
        evaluated_at: evaluated_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        window: CanaryGateWindow {
            start_time: report
                .start_time
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            end_time: report.end_time.to_rfc3339_opts(SecondsFormat::Millis, true),
            bucket_size_in_seconds: report.bucket_size_in_seconds,
        },
        critical_failures: analysis.critical_failures.clone(),
        insufficient_critical_metrics: analysis.insufficient_critical_metrics.clone(),
        counts: analysis.counts.clone(),
        metrics,
        argo_rollouts,
        flagger,
    }
}

fn decode_body_object(raw: &Bytes) -> Result<Map<String, Value>, PlatformError> {
    if raw.is_empty() || raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_slice(raw)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_owned()))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

async fn verify_service_access(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    project_id: &str,
    service_id: Uuid,
) -> Result<(), PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let table = find_table("Service")
        .ok_or_else(|| PlatformError::Internal("Service table descriptor missing.".to_owned()))?;
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let mut scoped_props = headers.props()?.clone();
    scoped_props.tenant_id = Some(project_id.to_owned());
    scoped_props.is_multi_tenant_request = false;

    let select = Map::from_iter([
        ("_id".to_owned(), Value::Bool(true)),
        ("projectId".to_owned(), Value::Bool(true)),
    ]);
    let row = match service
        .find_one_by_id(table, service_id, Some(&select), &scoped_props)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) | Err(DbError::NotAuthorized(_) | DbError::Forbidden(_)) => {
            return Err(PlatformError::NotFound(
                CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE.to_owned(),
            ));
        }
        Err(err) => return Err(map_db_error(err)),
    };
    let matches_project = row
        .get("projectId")
        .and_then(Value::as_str)
        .is_some_and(|pid| pid.eq_ignore_ascii_case(project_id));
    if !matches_project {
        return Err(PlatformError::NotFound(
            CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE.to_owned(),
        ));
    }
    Ok(())
}

async fn run_canary_gate_evaluation(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    gate_input: &Map<String, Value>,
) -> Result<(ParsedCanaryGateRequest, CanaryGateResponse), PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(headers)?;
    assert_table_permission(
        &principal,
        "Service",
        DatabaseRequestType::Read,
        CANARY_GATE_PERMISSION_MESSAGE,
    )?;

    let now = state.config.now();
    let parsed = parse_canary_gate_request_body(gate_input, now)?;

    if let Some(ref req_pid) = parsed.requested_project_id {
        if !req_pid.eq_ignore_ascii_case(&project_id) {
            return Err(PlatformError::NotAuthorized(
                "You are not authorized to evaluate canary telemetry for another project."
                    .to_owned(),
            ));
        }
    }

    verify_service_access(state, headers, &project_id, parsed.service_id).await?;

    let eval_req = CanaryEvaluationRequest {
        project_id,
        service_id: parsed.service_id.to_string(),
        baseline_version: parsed.baseline_version.clone(),
        canary_version: parsed.canary_version.clone(),
        start_time: parsed.start_time,
        end_time: parsed.end_time,
        version_attribute_key: parsed.version_attribute_key.clone(),
        bucket_size_in_seconds: parsed.bucket_size_in_seconds,
        include_default_saturation_metrics: parsed.include_default_saturation_metrics,
        custom_metrics: Vec::new(),
        analyzer_config: parsed.analyzer_config.clone(),
    };

    let report = if let Some(reader) = &state.canary_telemetry_reader {
        evaluate_canary_telemetry(&eval_req, reader.as_ref()).await?
    } else if let Some(ch) = state.store.clickhouse_client() {
        let reader = ClickHouseCanaryTelemetryReader::new(ch.clone());
        evaluate_canary_telemetry(&eval_req, &reader).await?
    } else {
        evaluate_canary_telemetry(&eval_req, &telemetry::EmptyCanaryTelemetryReader).await?
    };

    let gate = format_canary_gate_response(&report, &parsed, now);
    Ok((parsed, gate))
}

async fn handle_canary_gate_evaluate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
    raw_body: Bytes,
) -> Result<Response, PlatformError> {
    let body = decode_body_object(&raw_body)?;
    let gate_input = parse_argo_rollouts_webhook_payload(&body, &query);
    let (parsed, gate) = run_canary_gate_evaluation(&state, &headers, &gate_input).await?;

    let status_u16 = if parsed.fail_with_status_code && !gate.pass {
        gate.flagger.http_status_code
    } else {
        200
    };
    let status = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    Ok((status, Json(gate)).into_response())
}

async fn handle_canary_gate_flagger(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
    raw_body: Bytes,
) -> Result<Response, PlatformError> {
    let body = decode_body_object(&raw_body)?;
    let (flagger_meta, gate_input) = parse_flagger_webhook_payload(&body, &query);
    let (_parsed, gate) = run_canary_gate_evaluation(&state, &headers, &gate_input).await?;

    let status = StatusCode::from_u16(gate.flagger.http_status_code)
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut out = match serde_json::to_value(&gate) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    out.insert(
        "status".to_owned(),
        Value::String(gate.flagger.status.clone()),
    );
    out.insert(
        "httpStatusCode".to_owned(),
        json!(gate.flagger.http_status_code),
    );
    out.insert(
        "message".to_owned(),
        Value::String(gate.flagger.message.clone()),
    );
    if let Some(name) = flagger_meta.name {
        out.insert("name".to_owned(), Value::String(name));
    }
    if let Some(ns) = flagger_meta.namespace {
        out.insert("namespace".to_owned(), Value::String(ns));
    }
    if let Some(phase) = flagger_meta.phase {
        out.insert("phase".to_owned(), Value::String(phase));
    }
    Ok((status, Json(Value::Object(out))).into_response())
}

/// Returns the Axum router mounting `POST /canary-gate/evaluate` and `POST /canary-gate/flagger`.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(CANARY_GATE_EVALUATE_PATH, post(handle_canary_gate_evaluate))
        .route(CANARY_GATE_FLAGGER_PATH, post(handle_canary_gate_flagger))
}
