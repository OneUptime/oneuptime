//! Probe capability gating for monitor and monitor-test steps
//! (`ProbeStepGate.ts`, `TotpProbeGate.ts`, `RequestBodyProbeGate.ts`, `ProbeStepNeeds.ts`).
//!
//! Keeps steps that require newer probe capabilities (`totp-codes`, `any-request-body`)
//! away from older probes that do not declare them in `probeCapabilities`, generating
//! synthetic `ProbeMonitorResponse` failure records (`build_step_not_run`) so criteria
//! report an actionable upgrade message instead of failing obscurely on the probe.

use crate::criteria::stored_id;
use crate::probe_secrets::request_body_needs_any_body_capability;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;

/// Probe capabilities declared by probes in `probeCapabilities` (`ProbeCapability`).
pub mod probe_capability {
    /// Probe can generate TOTP codes from `step.totpSecrets` (>= 17.1.0).
    pub const TOTP_CODES: &str = "totp-codes";
    /// Probe can send JSON arrays, scalars, and plain text API bodies (>= 17.3.0).
    pub const ANY_REQUEST_BODY: &str = "any-request-body";
    /// Probe masks `step.secretValuesToHide` in its own logs.
    pub const HIDE_SECRET_VALUES_IN_LOGS: &str = "hide-secret-values-in-logs";
}

/// Default failure message when a probe is too old to generate TOTP codes.
pub const PROBE_TOO_OLD_FOR_TOTP_MESSAGE: &str = "This probe is too old to generate one-time codes (TOTP). Update the probe to the latest release to run this monitor.";
/// Default failure message when a probe is too old to send non-object/text request bodies.
pub const PROBE_TOO_OLD_FOR_REQUEST_BODY_MESSAGE: &str = "This probe is too old to send a request body that is a JSON array, a single value, or plain text. Update the probe to the latest release to run this monitor.";

/// Whether an item gated for a probe is a Monitor or a MonitorTest (`ItemForProbeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemForProbeKind {
    Monitor,
    MonitorTest,
}

impl ItemForProbeKind {
    /// Wire job type string for the synthetic step-not-run report.
    pub const fn job_type(self) -> &'static str {
        match self {
            Self::Monitor => "probe-response",
            Self::MonitorTest => "monitor-test",
        }
    }
}

/// A step that was withheld from a probe because the probe lacks a required capability,
/// paired with the synthetic failure response to queue on `MonitorIngest`.
#[derive(Debug, Clone, PartialEq)]
pub struct WithheldStepReport {
    pub monitor_id: String,
    pub step_id: String,
    pub capability: &'static str,
    pub job_type: &'static str,
    pub response: Value,
}

/// Result of gating a batch of claimed monitors/tests against a probe's `probeCapabilities`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GatedItems {
    /// Items (with only runnable steps retained; items with zero steps left are omitted).
    pub items: Vec<Value>,
    /// Synthetic failure reports for steps withheld from the probe.
    pub withheld_reports: Vec<WithheldStepReport>,
}

/// Parses `probeCapabilities` from a probe request JSON body.
pub fn parse_probe_capabilities(request_body: &Value) -> HashSet<String> {
    let mut caps = HashSet::new();
    let Some(arr) = request_body
        .get("probeCapabilities")
        .and_then(Value::as_array)
    else {
        return caps;
    };
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            caps.insert(s.to_string());
        }
    }
    caps
}

/// Returns `true` if `request_body.probeCapabilities` declares `capability`
/// (`ProbeStepGate.isDeclaredByRequest`).
pub fn is_capability_declared(request_body: &Value, capability: &str) -> bool {
    parse_probe_capabilities(request_body).contains(capability)
}

/// Returns the capability needed by `step` that `capabilities` lacks, if any,
/// checking the newest capability first (`PROBE_STEP_NEEDS`: `AnyRequestBody`, then `TotpCodes`).
pub fn missing_capability_for_step(
    step_value: &Value,
    monitor_type: Option<&str>,
    capabilities: &HashSet<String>,
) -> Option<(&'static str, String)> {
    // 1. AnyRequestBody need (API monitors with non-object / text body).
    if monitor_type == Some("API") && !capabilities.contains(probe_capability::ANY_REQUEST_BODY) {
        let body = step_value.get("requestBody").and_then(Value::as_str);
        let fmt = step_value.get("requestBodyFormat").and_then(Value::as_str);
        if request_body_needs_any_body_capability(body, fmt) {
            return Some((
                probe_capability::ANY_REQUEST_BODY,
                PROBE_TOO_OLD_FOR_REQUEST_BODY_MESSAGE.to_string(),
            ));
        }
    }

    // 2. TotpCodes need (any step with attached totpSecrets).
    if !capabilities.contains(probe_capability::TOTP_CODES) {
        let has_totp = step_value
            .get("totpSecrets")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty());
        if has_totp {
            return Some((
                probe_capability::TOTP_CODES,
                PROBE_TOO_OLD_FOR_TOTP_MESSAGE.to_string(),
            ));
        }
    }

    None
}

/// Builds the synthetic `ProbeMonitorResponse` for a step withheld from an older probe
/// (`ProbeStepGate.buildStepNotRun`).
pub fn build_step_not_run(
    monitor_type: Option<&str>,
    step_value: &Value,
    monitor_id: &str,
    project_id: &str,
    probe_id: &str,
    at: DateTime<Utc>,
    message: &str,
) -> Value {
    let step_id = stored_id(step_value.get("id")).unwrap_or_default();
    let mut response = json!({
        "projectId": project_id,
        "monitorId": monitor_id,
        "monitorStepId": step_id,
        "probeId": probe_id,
        "failureCause": message,
        "monitoredAt": at.to_rfc3339(),
    });

    if let Some(obj) = response.as_object_mut() {
        match monitor_type {
            Some("Synthetic Monitor") => {
                let browsers: Vec<String> = step_value
                    .get("browserTypes")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                    })
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| vec!["Chromium".to_string()]);
                let screens: Vec<String> = step_value
                    .get("screenSizeTypes")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                    })
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| vec!["Desktop".to_string()]);

                let mut synthetic = Vec::with_capacity(browsers.len() * screens.len());
                for browser in &browsers {
                    for screen in &screens {
                        synthetic.push(json!({
                            "scriptError": message,
                            "logMessages": [],
                            "capturedMetrics": [],
                            "executionTimeInMS": 0,
                            "browserType": browser,
                            "screenSizeType": screen,
                        }));
                    }
                }
                obj.insert(
                    "syntheticMonitorResponse".to_string(),
                    Value::Array(synthetic),
                );
            }
            Some("Custom JavaScript Code") => {
                obj.insert(
                    "customCodeMonitorResponse".to_string(),
                    json!({
                        "scriptError": message,
                        "logMessages": [],
                        "capturedMetrics": [],
                        "executionTimeInMS": 0,
                    }),
                );
            }
            _ => {
                obj.insert("isOnline".to_string(), Value::Bool(false));
            }
        }
    }
    response
}

/// Filters out steps that `request_body.probeCapabilities` cannot run and generates
/// synthetic `WithheldStepReport`s for each withheld step
/// (`ProbeStepGate.keepStepsFromProbesTooOld`).
pub fn keep_steps_from_probes_too_old(
    items: Vec<Value>,
    probe_id: &str,
    request_body: &Value,
    kind: ItemForProbeKind,
    now: DateTime<Utc>,
) -> GatedItems {
    let caps = parse_probe_capabilities(request_body);
    let mut handed_out = Vec::with_capacity(items.len());
    let mut withheld_reports = Vec::new();

    for mut item in items {
        let monitor_type = item
            .get("monitorType")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let monitor_id = stored_id(item.get("_id")).unwrap_or_default();
        let project_id = stored_id(item.get("projectId")).unwrap_or_default();

        let Some(steps) = item
            .pointer("/monitorSteps/value/monitorStepsInstanceArray")
            .and_then(Value::as_array)
            .cloned()
        else {
            handed_out.push(item);
            continue;
        };

        if steps.is_empty() {
            handed_out.push(item);
            continue;
        }

        let mut kept_steps = Vec::with_capacity(steps.len());
        let mut any_withheld = false;
        for step in steps {
            let step_val = step.get("value").unwrap_or(&step);
            if let Some((capability, message)) =
                missing_capability_for_step(step_val, monitor_type.as_deref(), &caps)
            {
                any_withheld = true;
                let step_id = stored_id(step_val.get("id")).unwrap_or_default();
                let response = build_step_not_run(
                    monitor_type.as_deref(),
                    step_val,
                    &monitor_id,
                    &project_id,
                    probe_id,
                    now,
                    &message,
                );
                withheld_reports.push(WithheldStepReport {
                    monitor_id: monitor_id.clone(),
                    step_id,
                    capability,
                    job_type: kind.job_type(),
                    response,
                });
            } else {
                kept_steps.push(step);
            }
        }

        if any_withheld {
            if kept_steps.is_empty() {
                // No runnable steps remain for this probe — withhold the whole item.
                continue;
            }
            if let Some(arr) = item
                .pointer_mut("/monitorSteps/value/monitorStepsInstanceArray")
                .and_then(Value::as_array_mut)
            {
                *arr = kept_steps;
            }
        }
        handed_out.push(item);
    }

    GatedItems {
        items: handed_out,
        withheld_reports,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn withholds_totp_and_array_body_steps_from_old_probes_and_builds_reports() {
        let now = Utc::now();
        let items = vec![
            json!({
                "_id": "m-1",
                "projectId": {"_type": "ObjectID", "value": "p-1"},
                "monitorType": "API",
                "monitorSteps": {
                    "_type": "MonitorSteps",
                    "value": {
                        "monitorStepsInstanceArray": [
                            {
                                "_type": "MonitorStep",
                                "value": {
                                    "id": "s-totp",
                                    "totpSecrets": { "Mfa": { "secret": "JBSWY3DPEHPK3PXP" } }
                                }
                            },
                            {
                                "_type": "MonitorStep",
                                "value": {
                                    "id": "s-plain",
                                    "requestBody": "{\"ok\":true}"
                                }
                            }
                        ]
                    }
                }
            }),
            json!({
                "_id": "m-2",
                "projectId": {"_type": "ObjectID", "value": "p-1"},
                "monitorType": "API",
                "monitorSteps": {
                    "_type": "MonitorSteps",
                    "value": {
                        "monitorStepsInstanceArray": [
                            {
                                "_type": "MonitorStep",
                                "value": {
                                    "id": "s-arr",
                                    "requestBody": "[1, 2, 3]"
                                }
                            }
                        ]
                    }
                }
            }),
        ];

        // Old probe with no capabilities.
        let gated = keep_steps_from_probes_too_old(
            items.clone(),
            "probe-1",
            &json!({}),
            ItemForProbeKind::Monitor,
            now,
        );
        // m-1 keeps s-plain; m-2 is dropped entirely because its only step needed AnyRequestBody.
        assert_eq!(gated.items.len(), 1);
        assert_eq!(gated.items[0]["_id"], "m-1");
        assert_eq!(
            gated.items[0]["monitorSteps"]["value"]["monitorStepsInstanceArray"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(gated.withheld_reports.len(), 2);
        assert_eq!(
            gated.withheld_reports[0].capability,
            probe_capability::TOTP_CODES
        );
        assert_eq!(gated.withheld_reports[0].response["isOnline"], false);
        assert_eq!(
            gated.withheld_reports[1].capability,
            probe_capability::ANY_REQUEST_BODY
        );

        // Modern probe declaring both capabilities gets everything untouched.
        let modern = keep_steps_from_probes_too_old(
            items,
            "probe-2",
            &json!({"probeCapabilities": ["totp-codes", "any-request-body"]}),
            ItemForProbeKind::Monitor,
            now,
        );
        assert_eq!(modern.items.len(), 2);
        assert!(modern.withheld_reports.is_empty());
    }
}
