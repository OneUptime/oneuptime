//! The release check of an SLO (`Common/Utils/Slo/SloReleaseCheck.ts`): the options a rollout
//! tool or a pipeline sends, and the verdict on what was measured, with the sentence that a
//! person reads in the rollout's log.

use crate::slo_feed::{format_request_count, js_round};
use crate::state::SliType;
use crate::PlatformError;
use ou_config::js;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Default release check window (minutes).
const RELEASE_CHECK_DEFAULT_WINDOW_MINUTES: u32 = 10;
/// Minimum release check window (minutes).
const RELEASE_CHECK_MIN_WINDOW_MINUTES: u32 = 1;
/// Maximum release check window (minutes).
const RELEASE_CHECK_MAX_WINDOW_MINUTES: u32 = 360;
/// Maximum `serviceVersion` string length in release check.
pub const RELEASE_CHECK_MAX_VERSION_LENGTH: usize = 200;

/// Release check verdict (`Pass`, `Fail`, `NotEnoughData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReleaseCheckVerdict {
    /// Window burned within `maxBurnRate` and deploy gate is open.
    Pass,
    /// Deploy gate is frozen or burn rate exceeded `maxBurnRate`.
    Fail,
    /// Fewer than `minimumRequestCount` events or zero measured monitor seconds.
    NotEnoughData,
}

/// Parsed and validated release check options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckOptions {
    /// Lookback window in minutes (`1..=360`, default `10`).
    pub window_in_minutes: u32,
    /// Maximum allowed burn rate (`> 0`, default `1.0`).
    pub max_burn_rate: f64,
    /// Minimum request/event count (`>= 0`, default `1`).
    pub minimum_request_count: u64,
    /// Optional `resource.service.version` filter for canary analysis.
    pub service_version: Option<String>,
    /// Whether to honor the SLO's error budget policy deploy gate (default `true`).
    pub include_deployment_gate: bool,
    /// When `true`, returns HTTP 412 if `!is_safe_to_continue` (default `false`).
    pub fail_with_status_code: bool,
}

/// Measured release check metrics over the requested window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckMeasurement {
    /// Computed unrounded burn rate.
    pub burn_rate: f64,
    /// Unrounded SLI percentage (`None` when nothing was measured).
    pub sli_percentage: Option<f64>,
    /// Good request/event count (event SLIs).
    pub good_request_count: Option<u64>,
    /// Total request/event count (event SLIs).
    pub total_request_count: Option<u64>,
    /// Measured seconds (Monitor Uptime SLIs).
    pub measured_seconds: Option<f64>,
}

/// Evaluated release check decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckDecision {
    /// Verdict (`Pass`, `Fail`, `NotEnoughData`).
    pub verdict: ReleaseCheckVerdict,
    /// Boolean convenience for CI/Argo/Flagger gates.
    pub is_safe_to_continue: bool,
    /// Single-sentence explanation.
    pub reason: String,
}

/// Reads the options of a release check, those of its address and of its body together. One that
/// is sent without a value, as by a pipeline whose variable is not set, is left out.
pub fn parse_release_check_options(
    input: &Map<String, Value>,
) -> Result<ReleaseCheckOptions, PlatformError> {
    let window = option(input, "windowInMinutes")
        .map_or(f64::from(RELEASE_CHECK_DEFAULT_WINDOW_MINUTES), number);
    let windows =
        f64::from(RELEASE_CHECK_MIN_WINDOW_MINUTES)..=f64::from(RELEASE_CHECK_MAX_WINDOW_MINUTES);
    if window.fract() != 0.0 || !windows.contains(&window) {
        return Err(PlatformError::BadData(format!(
            "windowInMinutes must be a whole number of minutes from {RELEASE_CHECK_MIN_WINDOW_MINUTES} to {RELEASE_CHECK_MAX_WINDOW_MINUTES}."
        )));
    }

    let max_burn_rate = option(input, "maxBurnRate").map_or(1.0, number);
    if !max_burn_rate.is_finite() || max_burn_rate <= 0.0 {
        return Err(PlatformError::BadData(
            "maxBurnRate must be a number greater than 0, such as 1 (the window met the SLO's target) or 2.".to_string(),
        ));
    }

    let minimum_request_count = option(input, "minimumRequestCount").map_or(1.0, number);
    if minimum_request_count.fract() != 0.0 || minimum_request_count < 0.0 {
        return Err(PlatformError::BadData(
            "minimumRequestCount must be a whole number of requests from 0 up.".to_string(),
        ));
    }

    let service_version = option(input, "serviceVersion")
        .map(|value| {
            version(value).ok_or_else(|| {
                PlatformError::BadData(format!(
                    "serviceVersion must be the service.version of the release, at most {RELEASE_CHECK_MAX_VERSION_LENGTH} characters."
                ))
            })
        })
        .transpose()?;

    Ok(ReleaseCheckOptions {
        window_in_minutes: window as u32,
        max_burn_rate,
        minimum_request_count: minimum_request_count as u64,
        service_version,
        include_deployment_gate: switch(input, "includeDeploymentGate", true)?,
        fail_with_status_code: switch(input, "failWithStatusCode", false)?,
    })
}

/// An option as it was sent: of one that is named several times the last, and none for one that
/// is `null`, empty or blank.
fn option<'a>(input: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    let value = match input.get(name)? {
        Value::Array(values) => values.last()?,
        value => value,
    };
    let is_blank = |text: &str| js::trim(text).is_empty();
    let is_left_out = value.is_null() || value.as_str().is_some_and(is_blank);
    (!is_left_out).then_some(value)
}

/// The number an option holds, as itself or as a text; `NaN` for anything else.
fn number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => js::number(text),
        _ => f64::NAN,
    }
}

/// The version a release names itself by; `None` for what cannot be one.
fn version(value: &Value) -> Option<String> {
    let is_one = value.is_string() || value.is_number();
    let version = js::trim(&js::value_to_string(value)).to_string();
    (is_one && js::utf16_len(&version) <= RELEASE_CHECK_MAX_VERSION_LENGTH).then_some(version)
}

fn switch(input: &Map<String, Value>, name: &str, default: bool) -> Result<bool, PlatformError> {
    match option(input, name) {
        None => Ok(default),
        Some(Value::Bool(is_on)) => Ok(*is_on),
        Some(Value::String(text)) if matches!(js::trim(text), "true" | "1") => Ok(true),
        Some(Value::String(text)) if matches!(js::trim(text), "false" | "0") => Ok(false),
        Some(_) => Err(PlatformError::BadData(
            "includeDeploymentGate and failWithStatusCode must be true or false.".to_string(),
        )),
    }
}

/// The verdict on a release. A deploy gate that is closed fails it whatever was measured; too
/// few requests, or monitors that recorded no status, are too little to judge it by; else it
/// passes unless the window burned the error budget faster than the check allows.
pub fn decide_release_check(
    sli_type: SliType,
    target_percentage: f64,
    options: &ReleaseCheckOptions,
    measurement: &ReleaseCheckMeasurement,
    deployments_allowed: bool,
    policy_tier_name: Option<&str>,
) -> ReleaseCheckDecision {
    let window = plural(u64::from(options.window_in_minutes), "minute");

    if options.include_deployment_gate && !deployments_allowed {
        let tier = policy_tier_name.map(str::trim).filter(|s| !s.is_empty());
        let reason = match tier {
            Some(tier) => format!(
                "Deployments are frozen: this SLO is in the \"{tier}\" tier of its error budget policy, which freezes deployments."
            ),
            None => "Deployments are frozen by this SLO's error budget policy.".to_string(),
        };
        return decided(ReleaseCheckVerdict::Fail, reason);
    }

    if sli_type.is_event_sli() {
        let total = measurement.total_request_count.unwrap_or(0);
        let noun = if sli_type == SliType::Metric {
            "event"
        } else {
            "request"
        };
        let version = options
            .service_version
            .as_deref()
            .map(|v| format!(" of version {v}"))
            .unwrap_or_default();
        if total < options.minimum_request_count {
            let reason = format!(
                "Only {}{version} in the last {window}, and this check needs at least {} to judge.",
                plural(total, noun),
                plural(options.minimum_request_count, noun)
            );
            return decided(ReleaseCheckVerdict::NotEnoughData, reason);
        }
        if total == 0 {
            let reason = format!(
                "No {noun}s{version} in the last {window}, so nothing burned the error budget."
            );
            return decided(ReleaseCheckVerdict::Pass, reason);
        }
    } else if measurement.measured_seconds.unwrap_or(0.0) <= 0.0 {
        let reason = format!(
            "This SLO's monitors recorded no status in the last {window}, so there is nothing to judge."
        );
        return decided(ReleaseCheckVerdict::NotEnoughData, reason);
    }

    let burned = figure(measurement.burn_rate, 2);
    let allowed = figure(options.max_burn_rate, 2);
    let sli = measurement
        .sli_percentage
        .map(|sli| {
            let target = figure(target_percentage, 3);
            format!(" (SLI {}% against the {target}% target)", figure(sli, 3))
        })
        .unwrap_or_default();
    if measurement.burn_rate > options.max_burn_rate {
        let reason = format!(
            "The last {window} burned the error budget at {burned}x, faster than the {allowed}x this check allows{sli}."
        );
        return decided(ReleaseCheckVerdict::Fail, reason);
    }
    let reason = format!(
        "The last {window} burned the error budget at {burned}x, within the {allowed}x this check allows{sli}."
    );
    decided(ReleaseCheckVerdict::Pass, reason)
}

fn decided(verdict: ReleaseCheckVerdict, reason: String) -> ReleaseCheckDecision {
    ReleaseCheckDecision {
        verdict,
        is_safe_to_continue: verdict == ReleaseCheckVerdict::Pass,
        reason,
    }
}

/// A figure with at most `decimals` decimals and no zeros at its end: `1`, `99.9`, `5.12`.
fn figure(value: f64, decimals: i32) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let factor = 10_f64.powi(decimals);
    js::number_to_string(js_round(value * factor) / factor)
}

/// `1 minute`, `1,200 requests`.
fn plural(count: u64, noun: &str) -> String {
    let ending = if count == 1 { "" } else { "s" };
    format!("{} {noun}{ending}", format_request_count(count as f64))
}
