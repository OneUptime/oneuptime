//! Probe capability gating for monitor and monitor-test steps
//! (`ProbeStepGate.ts`, `TotpProbeGate.ts`, `RequestBodyProbeGate.ts`, `ProbeStepNeeds.ts`).
//!
//! Keeps steps that require newer probe capabilities (`totpCodes`, `anyRequestBody`,
//! `ldapAnswer`) away from older probes that do not declare them in `probeCapabilities`, generating
//! synthetic `ProbeMonitorResponse` failure records (`build_step_not_run`) so criteria
//! report an actionable upgrade message instead of failing obscurely on the probe.

use crate::criteria::stored_id;
use crate::probe_secrets::request_body_needs_any_body_capability;
use crate::probe_store::canonical_version;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;

/// Maximum capabilities parsed from a probe request (`MAX_PROBE_CAPABILITIES`).
pub const MAX_PROBE_CAPABILITIES: usize = 32;
/// Maximum length of a single capability name (`MAX_PROBE_CAPABILITY_LENGTH`).
pub const MAX_PROBE_CAPABILITY_LENGTH: usize = 64;

/// Probe capabilities declared by probes in `probeCapabilities`
/// (`packages/Common/Types/Probe/ProbeCapability.ts` and `ou-probe::wire::PROBE_CAPABILITIES`).
pub mod probe_capability {
    /// Probe can ping credential-less network devices.
    pub const NETWORK_DEVICE_PING: &str = "networkDevicePing";
    /// Probe walks SNMP tables and reports `tableResults`.
    pub const SNMP_TABLES: &str = "snmpTables";
    /// Probe executes SNMP Walk diagnostics.
    pub const SNMP_WALK: &str = "snmpWalk";
    /// Probe runs Data Security database scans.
    pub const DATA_SECURITY_SCAN: &str = "dataSecurityScan";
    /// Probe runs Data Security search cluster scans.
    pub const DATA_SECURITY_SEARCH_SCAN: &str = "dataSecuritySearchScan";
    /// Probe collects Data Observability table health.
    pub const DATA_OBSERVABILITY_COLLECT: &str = "dataObservabilityCollect";
    /// Probe handles HTTP 429 on scheduling endpoints without treating it as an error.
    pub const RETRY_WHEN_BUSY: &str = "retryWhenBusy";
    /// Probe handles HTTP 429 on every work-fetch endpoint.
    pub const RETRY_ALL_WORK_WHEN_BUSY: &str = "retryAllWorkWhenBusy";
    /// Probe can generate TOTP codes from `step.totpSecrets` (>= 17.1.0).
    pub const TOTP_CODES: &str = "totpCodes";
    /// Probe can send JSON arrays, scalars, and plain text API bodies (>= 17.2.1).
    pub const ANY_REQUEST_BODY: &str = "anyRequestBody";
    /// Probe masks `step.secretValuesToHide` in its own logs.
    pub const HIDE_SECRET_VALUES_IN_LOGS: &str = "hideSecretValuesInLogs";
    /// Probe polls SNMPv3 devices using `contextName`.
    pub const SNMP_V3_CONTEXT: &str = "snmpV3Context";
    /// Probe asks the directory behind a Port step's port for an LDAP answer (#14359).
    pub const LDAP_ANSWER: &str = "ldapAnswer";
}

/// The version of a development or test build.
const DEVELOPMENT_VERSION: &str = "1.0.0";

/// The release that `version` of OneUptime is. `None` for a development, test or pre-release
/// build, which no probe can be updated to (`ProbeImage.isRelease`).
pub(crate) fn release_of(version: &str) -> Option<String> {
    canonical_version(version)
        .filter(|release| release != DEVELOPMENT_VERSION && !release.contains('-'))
}

/// Why a step that needs `capability` did not run on a probe without it, and what to update the
/// probe to: `release`, which this OneUptime runs, or the latest one where it runs none. The
/// Dashboard knows these sentences by heart (`ProbeFailureCauses.ts`).
fn step_not_run_message(capability: &str, release: Option<&str>) -> String {
    let reason = match capability {
        probe_capability::TOTP_CODES => "This check needs a one-time code, and this probe is too old to make one, so the check did not run.",
        probe_capability::LDAP_ANSWER => "This check needs an LDAP answer, and this probe is too old to ask for one, so the check did not run.",
        _ => "This probe is too old to send a request body that is a JSON array, a single value or text, so the check did not run.",
    };
    match release {
        Some(release) => format!(
            "{reason} Update the probe to OneUptime {release}, the release this OneUptime runs."
        ),
        None => format!("{reason} Update the probe to the latest OneUptime release."),
    }
}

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

/// Parses `probeCapabilities` from a probe request JSON body (`ProbeCapabilityUtil.parse`).
pub fn parse_probe_capabilities(request_body: &Value) -> HashSet<String> {
    let mut caps = HashSet::new();
    let Some(arr) = request_body
        .get("probeCapabilities")
        .and_then(Value::as_array)
    else {
        return caps;
    };
    for item in arr {
        if caps.len() >= MAX_PROBE_CAPABILITIES {
            break;
        }
        if let Some(s) = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_PROBE_CAPABILITY_LENGTH)
        {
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
/// checking the newest capability first.
pub fn missing_capability_for_step(
    step_value: &Value,
    monitor_type: Option<&str>,
    capabilities: &HashSet<String>,
) -> Option<&'static str> {
    // Without it a probe takes the open port alone for an answer.
    if monitor_type == Some("Port")
        && step_value.get("requireLdapAnswer") == Some(&Value::Bool(true))
        && !capabilities.contains(probe_capability::LDAP_ANSWER)
    {
        return Some(probe_capability::LDAP_ANSWER);
    }

    // API monitors with a non-object or text body.
    if monitor_type == Some("API") && !capabilities.contains(probe_capability::ANY_REQUEST_BODY) {
        let body = step_value.get("requestBody").and_then(Value::as_str);
        let fmt = step_value.get("requestBodyFormat").and_then(Value::as_str);
        if request_body_needs_any_body_capability(body, fmt) {
            return Some(probe_capability::ANY_REQUEST_BODY);
        }
    }

    // Any step with attached totpSecrets.
    if !capabilities.contains(probe_capability::TOTP_CODES) {
        let has_totp = step_value
            .get("totpSecrets")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty());
        if has_totp {
            return Some(probe_capability::TOTP_CODES);
        }
    }

    None
}

/// A list of a Synthetic step, whose script runs for each name in it, and the names a probe knows.
type RunsIn = (&'static str, &'static [&'static str]);
const BROWSERS: RunsIn = ("browserTypes", &["Chromium", "Firefox"]);
const SCREEN_SIZES: RunsIn = ("screenSizeTypes", &["Desktop", "Mobile", "Tablet"]);

/// The names in a step's list that a probe knows, each once and in the list's order. Of a list
/// without any it is the first that a probe knows, as a probe runs it.
fn named_once(step: &Value, (list, known): RunsIn) -> Vec<&'static str> {
    let list = step.get(list).and_then(Value::as_array);
    let mut named = Vec::new();
    for name in list.into_iter().flatten().filter_map(Value::as_str) {
        let name = known.iter().copied().find(|known| *known == name);
        named.extend(name.filter(|name| !named.contains(name)));
    }
    if named.is_empty() {
        named.extend(known.first());
    }
    named
}

/// Has the lists of a step name each browser and screen size once. They are stored as somebody
/// wrote them, and a probe of 19.1.0 or older runs the script for each pair of their names, also
/// for one that it has run already.
fn name_each_once(step: &mut Value) {
    let step = match step.get_mut("value") {
        Some(step) => step,
        None => step,
    };
    for runs_in in [BROWSERS, SCREEN_SIZES] {
        let once = json!(named_once(step, runs_in));
        if let Some(names) = step.get_mut(runs_in.0).filter(|names| !names.is_null()) {
            *names = once;
        }
    }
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
                let browsers = named_once(step_value, BROWSERS);
                let screens = named_once(step_value, SCREEN_SIZES);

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
/// (`ProbeStepGate.keepStepsFromProbesTooOld`). `release` is the one this OneUptime runs.
/// The steps that are left name each browser and screen size once.
pub fn keep_steps_from_probes_too_old(
    items: Vec<Value>,
    probe_id: &str,
    request_body: &Value,
    kind: ItemForProbeKind,
    release: Option<&str>,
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
        for mut step in steps {
            name_each_once(&mut step);
            let step_val = step.get("value").unwrap_or(&step);
            if let Some(capability) =
                missing_capability_for_step(step_val, monitor_type.as_deref(), &caps)
            {
                let step_id = stored_id(step_val.get("id")).unwrap_or_default();
                let response = build_step_not_run(
                    monitor_type.as_deref(),
                    step_val,
                    &monitor_id,
                    &project_id,
                    probe_id,
                    now,
                    &step_not_run_message(capability, release),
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
            None,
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

        // A probe that can do both gets everything untouched.
        let modern = keep_steps_from_probes_too_old(
            items.clone(),
            "probe-2",
            &json!({"probeCapabilities": [
                probe_capability::TOTP_CODES,
                probe_capability::ANY_REQUEST_BODY,
            ]}),
            ItemForProbeKind::Monitor,
            None,
            now,
        );
        assert_eq!(modern.items.len(), 2);
        assert!(modern.withheld_reports.is_empty());

        // Legacy hyphenated typos must NOT satisfy the camelCase ProbeCapability enum values.
        let typo = keep_steps_from_probes_too_old(
            items,
            "probe-3",
            &json!({"probeCapabilities": ["totp-codes", "any-request-body"]}),
            ItemForProbeKind::Monitor,
            None,
            now,
        );
        assert_eq!(typo.withheld_reports.len(), 2);
    }

    /// #14359: an older probe takes the port that a hanging directory keeps open for an answer.
    #[test]
    fn a_port_step_that_needs_an_ldap_answer_waits_for_a_probe_that_asks_for_one() {
        let withheld = |monitor_type: &str, option: Value, capabilities: Value| {
            let step = json!({ "id": "s", "requireLdapAnswer": option });
            let item = json!({
                "_id": "m-1",
                "projectId": "p-1",
                "monitorType": monitor_type,
                "monitorSteps": { "value": { "monitorStepsInstanceArray": [{ "value": step }] } }
            });
            keep_steps_from_probes_too_old(
                vec![item],
                "probe-1",
                &json!({ "probeCapabilities": capabilities }),
                ItemForProbeKind::Monitor,
                None,
                Utc::now(),
            )
        };
        let before = [
            probe_capability::TOTP_CODES,
            probe_capability::SNMP_V3_CONTEXT,
        ];
        for old in [json!([]), Value::Null, json!(before)] {
            let gated = withheld("Port", json!(true), old);
            assert!(gated.items.is_empty());
            assert_eq!(gated.withheld_reports.len(), 1);
            let report = &gated.withheld_reports[0];
            assert_eq!(report.capability, "ldapAnswer");
            assert_eq!(report.response["isOnline"], false);
        }
        // An open port is all that these steps ask for, as ever.
        for (monitor_type, option) in [
            ("Port", json!(false)),
            ("Port", Value::Null),
            ("Port", json!("true")),
            ("Website", json!(true)),
        ] {
            let gated = withheld(monitor_type, option.clone(), json!([]));
            assert_eq!(gated.items.len(), 1, "{monitor_type}, {option}");
        }
        let asks = withheld("Port", json!(true), json!([probe_capability::LDAP_ANSWER]));
        assert_eq!((asks.items.len(), asks.withheld_reports.len()), (1, 0));
    }

    /// A project writes both lists, and the server made a result for each name of a browser with
    /// each name of a screen size: some thousand of each were more than its memory holds.
    #[test]
    fn a_synthetic_step_that_did_not_run_has_one_result_for_each_browser_and_screen_size() {
        let results = |browsers: Value, screens: Value| -> Vec<[String; 2]> {
            let step = json!({
                "id": "s",
                "browserTypes": browsers,
                "screenSizeTypes": screens,
                "totpSecrets": { "Mfa": { "secret": "x" } },
            });
            let item = json!({
                "_id": "m-1",
                "projectId": "p-1",
                "monitorType": "Synthetic Monitor",
                "monitorSteps": { "value": { "monitorStepsInstanceArray": [{ "value": step }] } }
            });
            let gated = keep_steps_from_probes_too_old(
                vec![item],
                "probe-1",
                &json!({}),
                ItemForProbeKind::Monitor,
                None,
                Utc::now(),
            );
            let results = &gated.withheld_reports[0].response["syntheticMonitorResponse"];
            let of = |result: &Value, key: &str| result[key].as_str().unwrap_or("none").to_string();
            let each = results.as_array().into_iter().flatten();
            each.map(|result| ["browserType", "screenSizeType"].map(|key| of(result, key)))
                .collect()
        };
        let named = results(
            json!(["Firefox", "Chromium", "Netscape"].repeat(40)),
            json!(["Tablet", "Desktop", "Mobile", "Watch"].repeat(40)),
        );
        assert_eq!(named.len(), 6);
        let expected = ["Firefox", "Chromium"].map(|browser| {
            ["Tablet", "Desktop", "Mobile"].map(|screen| [browser, screen].map(str::to_string))
        });
        assert_eq!(named, expected.concat());
        // A probe runs a script that names none it knows in Chromium on a desktop.
        for none in [Value::Null, json!([]), json!(["Netscape", 1])] {
            assert_eq!(results(none.clone(), none), [["Chromium", "Desktop"]]);
        }
    }

    /// A probe of 19.1.0 runs the script for each pair of the names in the two lists, and one
    /// from before the Rust probe also for names that it does not know. What is stored names a
    /// browser as often as somebody wrote it.
    #[test]
    fn a_probe_is_handed_each_browser_and_screen_size_of_a_step_once() {
        let handed = |step: &Value, kind: ItemForProbeKind, capabilities: &[&str]| {
            let item = json!({
                "_id": "m-1",
                "projectId": "p-1",
                "monitorType": "Synthetic Monitor",
                "monitorSteps": { "value": { "monitorStepsInstanceArray": [step] } }
            });
            let asked = json!({ "probeCapabilities": capabilities });
            let now = Utc::now();
            let gated =
                keep_steps_from_probes_too_old(vec![item], "probe-1", &asked, kind, None, now);
            assert!(gated.withheld_reports.is_empty());
            gated.items[0]["monitorSteps"]["value"]["monitorStepsInstanceArray"][0].clone()
        };
        let browsers = ["Firefox", "Chromium", "Netscape"].repeat(40);
        let screens = ["Tablet", "Desktop", "Mobile", "Watch"].repeat(40);
        let stored = json!({
            "id": "s",
            "customCode": "return 1;",
            "browserTypes": browsers,
            "screenSizeTypes": screens,
        });
        let once = json!({
            "id": "s",
            "customCode": "return 1;",
            "browserTypes": ["Firefox", "Chromium"],
            "screenSizeTypes": ["Tablet", "Desktop", "Mobile"],
        });
        for kind in [ItemForProbeKind::Monitor, ItemForProbeKind::MonitorTest] {
            for capabilities in [&[][..], &[probe_capability::TOTP_CODES]] {
                assert_eq!(handed(&stored, kind, capabilities), once);
                let in_its_envelope = json!({ "_type": "MonitorStep", "value": stored });
                assert_eq!(handed(&in_its_envelope, kind, capabilities)["value"], once);
            }
        }
        // A probe from before the Rust probe runs the script for each letter of a text.
        let none_named =
            json!({ "id": "s", "browserTypes": "Firefox".repeat(40), "screenSizeTypes": [] });
        let as_a_probe_runs_it =
            json!({ "id": "s", "browserTypes": ["Chromium"], "screenSizeTypes": ["Desktop"] });
        let without = json!({ "id": "s", "customCode": "return 1;", "browserTypes": null });
        for (step, expected) in [(&none_named, &as_a_probe_runs_it), (&without, &without)] {
            let step = handed(step, ItemForProbeKind::MonitorTest, &[]);
            assert_eq!(step, *expected);
        }
    }

    /// In the Dashboard's own words, which it shows in the reader's language (issue #18152).
    #[test]
    fn a_step_that_did_not_run_says_what_to_update_the_probe_to() -> std::io::Result<()> {
        let lists = ou_testkit::FailureSentences::read()?;
        let one_time_code = json!({ "id": "s", "totpSecrets": { "Mfa": { "secret": "x" } } });
        let array = json!({ "id": "s", "requestBody": "[1, 2, 3]" });
        let directory = json!({ "id": "s", "requireLdapAnswer": true });
        for (version, form, values) in [
            (
                "18.8.0",
                "NamingServerRelease",
                &[("version", "18.8.0")][..],
            ),
            (
                "v18.8.0+build.7",
                "NamingServerRelease",
                &[("version", "18.8.0")],
            ),
            // Builds that are no release.
            ("1.0.0", "", &[]),
            ("18.9.0-beta.1", "", &[]),
            ("unknown", "", &[]),
        ] {
            for (monitor_type, step, name) in [
                ("API", &one_time_code, "ProbeTooOldForOneTimeCodes"),
                ("API", &array, "ProbeTooOldForRequestBody"),
                ("Port", &directory, "ProbeTooOldForLdapAnswer"),
            ] {
                let item = json!({
                    "_id": "m-1",
                    "projectId": "p-1",
                    "monitorType": monitor_type,
                    "monitorSteps": { "value": { "monitorStepsInstanceArray": [{ "value": step }] } }
                });
                let gated = keep_steps_from_probes_too_old(
                    vec![item],
                    "probe-1",
                    &json!({}),
                    ItemForProbeKind::Monitor,
                    release_of(version).as_deref(),
                    Utc::now(),
                );
                let said = gated.withheld_reports[0].response["failureCause"].as_str();
                let expected = lists.cause(&format!("{name}{form}"), values);
                assert_eq!(said, expected.as_deref(), "{version}");
            }
        }
        Ok(())
    }

    #[test]
    fn server_capability_list_matches_ou_probe_wire_capabilities() {
        let probe_wire_src = include_str!("../../ou-probe/src/wire.rs");
        let start = probe_wire_src
            .find("pub const PROBE_CAPABILITIES: &[&str] = &[")
            .unwrap_or(0);
        assert!(
            start > 0,
            "PROBE_CAPABILITIES declaration missing in ou-probe/src/wire.rs"
        );
        let after = &probe_wire_src[start..];
        let end = after.find("];").unwrap_or(0);
        assert!(end > 0, "PROBE_CAPABILITIES closing bracket missing");
        let block = &after[..end];

        let mut probe_caps = Vec::new();
        for line in block.lines().skip(1) {
            let trimmed = line.trim().trim_end_matches(',');
            if let Some(quoted) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                probe_caps.push(quoted);
            }
        }
        for asked in [
            probe_capability::NETWORK_DEVICE_PING,
            probe_capability::SNMP_TABLES,
            probe_capability::SNMP_WALK,
            probe_capability::DATA_SECURITY_SCAN,
            probe_capability::DATA_SECURITY_SEARCH_SCAN,
            probe_capability::DATA_OBSERVABILITY_COLLECT,
            probe_capability::RETRY_WHEN_BUSY,
            probe_capability::RETRY_ALL_WORK_WHEN_BUSY,
            probe_capability::TOTP_CODES,
            probe_capability::ANY_REQUEST_BODY,
            probe_capability::HIDE_SECRET_VALUES_IN_LOGS,
            probe_capability::SNMP_V3_CONTEXT,
            probe_capability::LDAP_ANSWER,
        ] {
            assert!(probe_caps.contains(&asked), "no probe declares {asked}");
        }
    }
}
