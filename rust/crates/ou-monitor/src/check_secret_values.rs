//! THE SECRETS A CHECK RAN WITH, HIDDEN IN WHAT IT REPORTS (Node's `MonitorCheckSecretValues`
//! and `MonitorSecretValueRedaction`, #10825).
//!
//! As a probe's check is taken in - a monitor's, once the monitor is read, and a Test Monitor
//! run's, once its test is - the values of the Text secrets its steps refer to, as in
//! `{{monitorSecrets.NAME}}`, are hidden wherever they stand in it, before anything reads it:
//! its criteria, the monitor's logs, the probe's latest check, an incident's root cause and the
//! notifications that quote it, the test's kept result. It is done on the server, so a probe of
//! any release leaks none.
//!
//! [`HiddenSecretValues`] finds a value however a text writes it. Every text of a check is read
//! for the values. What the monitored system said and what a script made is theirs to the names
//! and the numbers, and those are read too. All other names and numbers are OneUptime's: what the
//! probe measured, the ids and the times are kept, whatever digits a secret has. So is the
//! evaluation summary. A screenshot is an image, which no text rule reads. The destination the
//! check echoes, when it holds a value, becomes its step's as configured: the placeholder, never
//! the secret.

use crate::probe_secrets::{secret_references, DecryptedMonitorSecret, SecretReference};
use chrono::DateTime;
use ou_log_redaction::{HiddenSecretValues, REDACTED};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// Deep enough for any real check, shallow enough to bound the walk (`MAX_DEPTH`).
const MAX_DEPTH: usize = 64;

/// A check's fields OneUptime writes itself, as the probe got them: kept.
const LEFT_AS_SENT_FIELDS: &[&str] = &[
    "evaluationSummary",
    "projectId",
    "monitorId",
    "monitorStepId",
    "probeId",
];

/// Where the check went: its step's destination, filled in.
const DESTINATION_FIELD: &str = "monitorDestination";

/// The fields that hold what the monitored system said, or what a script made: a response, a
/// script's result and the attributes of its metrics, and what a query found.
const CONTENT_FIELDS: &[&str] = &[
    "responseBody",
    "responseHeaders",
    "result",
    "attributes",
    "scalarValue",
    "firstRow",
];

/// A Synthetic monitor's screenshots by the names its script gave them: images, which no text
/// rule can read.
const SCREENSHOTS_FIELD: &str = "screenshots";

/// The types of the values that OneUptime wraps in an object and that hold no text.
const TYPES_KEPT: &[&str] = &["ObjectID", "DateTime"];

/// The values of `secrets` a check made with `monitor_steps` is reported without
/// (`MonitorCheckSecretValues.getValuesToHide`): of the Text ones, each that can be filled into
/// a step as a probe is handed it ([`secret_references`]). A one-time code secret's seed is never
/// filled in - the probe makes a code of it - and a secret no step refers to was never sent.
pub fn secret_values_to_hide(
    monitor_steps: &Value,
    secrets: &[DecryptedMonitorSecret],
) -> Vec<String> {
    let texts = secrets.iter().filter(|secret| {
        !secret.name.is_empty() && !secret.secret_value.is_empty() && !secret.is_totp()
    });
    let known: BTreeSet<&str> = texts.clone().map(|secret| secret.name.as_str()).collect();
    let mut referred_to = BTreeSet::new();
    note_references_in(monitor_steps, &known, &mut referred_to);
    texts
        .filter(|secret| referred_to.contains(secret.name.as_str()))
        .map(|secret| secret.secret_value.clone())
        .collect()
}

/// Notes which of the secrets with the names `known` a text of `value` refers to.
fn note_references_in<'k>(
    value: &Value,
    known: &BTreeSet<&'k str>,
    referred_to: &mut BTreeSet<&'k str>,
) {
    match value {
        Value::String(text) => note_references(text, known, referred_to),
        Value::Array(items) => {
            for item in items {
                note_references_in(item, known, referred_to);
            }
        }
        Value::Object(fields) => {
            for (name, value) in fields {
                note_references(name, known, referred_to);
                note_references_in(value, known, referred_to);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn note_references<'k>(text: &str, known: &BTreeSet<&'k str>, referred_to: &mut BTreeSet<&'k str>) {
    for reference in secret_references(text) {
        if referred_to.len() == known.len() {
            return;
        }
        match reference {
            SecretReference::All => referred_to.extend(known),
            SecretReference::Named(name) => referred_to.extend(known.get(name)),
        }
    }
}

/// A check with `values` hidden (`MonitorCheckSecretValues.hide` and
/// `MonitorSecretValueRedaction.redactCheck`). `configured_destination` is the destination of
/// the step it was made for, as configured: it stands where the check's own holds a value, and
/// the check's is left out when there is none. The same check when there is nothing to hide.
pub fn hide_in_check(
    check: &Value,
    values: &HiddenSecretValues,
    configured_destination: Option<&Value>,
) -> Value {
    if values.is_empty() {
        return check.clone();
    }
    let Some(fields) = check.as_object() else {
        return hide_in_value(check, values, false, 0);
    };
    let mut hidden = Map::with_capacity(fields.len());
    for (name, value) in fields {
        let value = if LEFT_AS_SENT_FIELDS.contains(&name.as_str()) {
            Some(value.clone())
        } else if name == DESTINATION_FIELD && holds_value(value, values) {
            configured_destination.cloned()
        } else {
            Some(hide_in_field(name, value, values, 1))
        };
        if let Some(value) = value {
            hidden.insert(name.clone(), value);
        }
    }
    Value::Object(hidden)
}

/// Whether `value`, or a text in it, holds one of `values`.
fn holds_value(value: &Value, values: &HiddenSecretValues) -> bool {
    hide_in_value(value, values, false, 0) != *value
}

/// What the field `name` of OneUptime's own holds, with `values` hidden.
fn hide_in_field(name: &str, value: &Value, values: &HiddenSecretValues, depth: usize) -> Value {
    match value {
        // How a value is wrapped, never what it says.
        Value::String(_) if name == "_type" => value.clone(),
        Value::Object(images) if name == SCREENSHOTS_FIELD => images
            .iter()
            .map(|(name, image)| (hide_in_name(name, values), image.clone()))
            .collect(),
        _ => hide_in_value(value, values, CONTENT_FIELDS.contains(&name), depth),
    }
}

/// `value` with `values` hidden in every text in it. In what the monitored system said
/// (`is_content`) a name is read too, and a number, a true or a false that holds a value becomes
/// the text `[REDACTED]`. What lies deeper than any real check is left out.
fn hide_in_value(
    value: &Value,
    values: &HiddenSecretValues,
    is_content: bool,
    depth: usize,
) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::String(text) if is_content || DateTime::parse_from_rfc3339(text).is_err() => values
            .redact_text(text)
            .map_or_else(|| value.clone(), Value::String),
        Value::Number(_) | Value::Bool(_)
            if is_content && values.redact_text(&value.to_string()).is_some() =>
        {
            Value::from(REDACTED)
        }
        Value::Array(items) => items
            .iter()
            .map(|item| hide_in_value(item, values, is_content, depth + 1))
            .collect(),
        Value::Object(fields) if is_content => fields
            .iter()
            .map(|(name, child)| {
                let child = hide_in_value(child, values, true, depth + 1);
                (hide_in_name(name, values), child)
            })
            .collect(),
        Value::Object(fields) if !is_id_or_time(fields) => fields
            .iter()
            .map(|(name, child)| (name.clone(), hide_in_field(name, child, values, depth + 1)))
            .collect(),
        _ => value.clone(),
    }
}

/// A name that the monitored system or a script gave, with `values` hidden.
fn hide_in_name(name: &str, values: &HiddenSecretValues) -> String {
    values.redact_text(name).unwrap_or_else(|| name.to_string())
}

/// Whether `fields` are an id or a time as OneUptime writes one: `{"_type": "ObjectID", ...}`.
fn is_id_or_time(fields: &Map<String, Value>) -> bool {
    let wrapped_as = fields.get("_type").and_then(Value::as_str);
    wrapped_as.is_some_and(|name| TYPES_KEPT.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe_secrets::populate_secrets_in_monitor_steps;
    use serde_json::json;
    use uuid::Uuid;

    fn secret(name: &str, value: &str, secret_type: &str) -> DecryptedMonitorSecret {
        DecryptedMonitorSecret {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: name.to_string(),
            secret_value: value.to_string(),
            secret_type: secret_type.to_string(),
            monitor_access: "All Monitors".to_string(),
        }
    }

    #[test]
    fn only_the_text_secrets_a_step_names_are_hidden() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
                "requestHeaders": {
                    "X-Api-Key": "{{monitorSecrets.ApiKey}}",
                    "X-Otp": "{{monitorSecrets.Mfa}}",
                    "X-Quoted": "{{monitorSecrets.Quote\"d}}",
                },
            }}]}
        });
        let secrets = [
            secret("ApiKey", "sk-live-0123456789", "Text"),
            secret("Mfa", "JBSWY3DPEHPK3PXP", "TOTP"),
            secret("Unnamed", "never-sent-value", "Text"),
            secret("Quote\"d", "quoted-secret-value", "Text"),
        ];
        let values = secret_values_to_hide(&steps, &secrets);
        assert_eq!(values, ["sk-live-0123456789", "quoted-secret-value"]);
        assert!(secret_values_to_hide(&json!({}), &secrets).is_empty());
    }

    /// The steps of a monitor that has one step, with these fields.
    fn steps_with(fields: Value) -> Value {
        json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": fields }] }
        })
    }

    /// Whichever field a reference is in and however it is written, a check is read for the value
    /// that the probe is handed in its place.
    #[test]
    fn each_value_that_is_filled_in_is_hidden() {
        let secrets = [
            secret("Api-Key", "sk-live-0123456789", "Text"),
            secret("Api Key ", "another-secret-value", "Text"),
            secret("Mfa", "JBSWY3DPEHPK3PXP", "TOTP"),
        ];
        let references = [
            ("{{monitorSecrets.Api-Key}}", 1),
            ("{{ monitorSecrets.Api-Key }}", 1),
            ("{{monitorSecrets.Api Key }}", 1),
            ("{{monitorSecrets}}", 2),
            ("{{ monitorSecrets }}", 2),
            ("{{{monitorSecrets.Api-Key}}}", 1),
            ("{{ {{monitorSecrets.Api-Key}}", 1),
            ("{{a}} {{monitorSecrets.Api-Key}} {{", 1),
            ("{{monitorSecrets.Mfa}} {{monitorSecrets.none}}", 0),
        ];
        for (reference, most) in references {
            let mut most_filled = 0;
            for (monitor_type, fields) in [
                ("API", json!({ "requestHeaders": { "X-Key": reference } })),
                ("API", json!({ "requestHeaders": { reference: "yes" } })),
                ("API", json!({ "requestBody": reference })),
                (
                    "API",
                    json!({ "requestBody": format!(r#"{{"key": "{reference}"}}"#) }),
                ),
                (
                    "API",
                    json!({ "requestBody": reference, "requestBodyFormat": "Text" }),
                ),
                (
                    "Website",
                    json!({ "monitorDestination": { "_type": "URL", "value": reference } }),
                ),
                ("Synthetic Monitor", json!({ "customCode": reference })),
                (
                    "Network Device",
                    json!({ "snmpMonitor": { "communityString": reference } }),
                ),
            ] {
                let mut steps = steps_with(json!({ "aNote": "{{" }));
                let step = steps.pointer_mut("/value/monitorStepsInstanceArray/0/value");
                if let (Some(Value::Object(step)), Value::Object(fields)) = (step, fields) {
                    step.extend(fields);
                }
                let hidden = secret_values_to_hide(&steps, &secrets);
                populate_secrets_in_monitor_steps(&mut steps, Some(monitor_type), &secrets, true);
                let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
                let filled = step["secretValuesToHide"].as_array();
                let filled = filled.into_iter().flatten().filter_map(Value::as_str);
                let filled: Vec<String> = filled.map(str::to_string).collect();
                assert!(filled.iter().all(|value| hidden.contains(value)), "{steps}");
                assert!(!hidden.contains(&"JBSWY3DPEHPK3PXP".to_string()));
                most_filled = most_filled.max(filled.len());
            }
            assert_eq!(most_filled, most, "{reference}");
        }
    }

    /// The steps are read once, however many references they have.
    #[test]
    fn many_references_are_read_in_a_time_in_line_with_their_number() {
        const MANY: usize = 200_000;
        let secrets = [secret("Key", "sk-live-0123456789", "Text")];
        let hidden = |text: &str| {
            let steps = steps_with(json!({ "requestBody": text }));
            secret_values_to_hide(&steps, &secrets).len()
        };
        let opened = "{{monitorSecrets.".repeat(MANY);
        let blanks = " ".repeat(MANY);
        assert_eq!(hidden(&opened), 0);
        assert_eq!(hidden(&format!("{opened}{blanks}}}}}")), 0);
        assert_eq!(hidden(&format!("{opened}Key{blanks}}}}}")), 1);
        assert_eq!(hidden(&"{{monitorSecrets}}".repeat(MANY)), 1);
        assert_eq!(hidden(&"{".repeat(MANY)), 0);
    }

    const KEY: &str = "Sk_Live_Q1w2E3r4";

    /// What a probe reports of a check of a monitor with three secrets: a key, a PIN whose digits
    /// what the probe measured and an id have too, and one that is a year.
    fn report() -> Value {
        json!({
            "projectId": { "_type": "ObjectID", "value": "48213925-0000-4000-8000-000000000001" },
            "monitorId": "48213925-0000-4000-8000-000000000002",
            "monitorStepId": "48213925-0000-4000-8000-000000000003",
            "probeId": { "_type": "ObjectID", "value": "48213925-0000-4000-8000-000000000004" },
            "isOnline": false,
            "responseCode": 4821,
            "responseTimeInMs": 48_213_925,
            "failureCause": format!("Request failed: key {KEY} was refused in 2026"),
            "requestFailedDetails": { "errorCode": "E400", "rawErrorMessage": format!("bad key {KEY}") },
            "probeAttempts": [{
                "attemptNumber": 1,
                "attemptedAt": "2026-11-23T10:00:00.000Z",
                "responseTimeInMs": 48_213_925,
                "failureCause": format!("bad key {KEY}"),
            }],
            "responseHeaders": {
                "x-echo-authorization": format!("Bearer {KEY}"),
                format!("x-seen-{KEY}"): "yes",
                "date": "2026-11-23T10:00:00.000Z",
            },
            "responseBody": json!({
                "args": { "key": KEY },
                "pin": 48_213_925,
                "url": "https://api.example.com/get?key=Sk%5fLive%5fQ1w2E3r4",
                "count": 3,
            })
            .to_string(),
            "syntheticMonitorResponse": [{
                "result": { KEY: true, "echoed": KEY, "pin": 48_213_925, "count": 3 },
                "scriptError": format!("page.goto: net::ERR_FAILED at https://app.example.com/?token={KEY}"),
                "logMessages": [format!("token is {KEY}"), "done"],
                "capturedMetrics": [
                    { "name": "login_ms", "value": 4821, "attributes": { "token": KEY, KEY: "token" } },
                ],
                "executionTimeInMS": 48_213_925,
                "screenshots": { "after-login": "U2tfTGl2ZV9RMXcyRTNyNA==", KEY: "aW1hZ2U=" },
                "browserType": "Chromium",
            }],
            "customCodeMonitorResponse": { "result": format!("returned {KEY}"), "logMessages": [] },
            "sqlQueryMonitorResponse": {
                "rowCount": 4821,
                "scalarValue": 48_213_925,
                "firstRow": { format!("token = '{KEY}'"): 1, "pin": 48_213_925, "waiting": 7 },
            },
            "monitorDestination": { "_type": "URL", "value": format!("https://api.example.com/v1?key={KEY}") },
            "monitorDestinationPort": { "_type": "Port", "value": 4821 },
            "monitoredAt": { "_type": "DateTime", "value": "2026-11-23T10:00:01.000Z" },
            "ingestedAt": "2026-11-23T10:00:02.123456789+00:00",
            "evaluationSummary": { "events": [{ "at": "2026", "message": KEY }] },
        })
    }

    fn values() -> HiddenSecretValues {
        HiddenSecretValues::compile([KEY, "48213925", "4821", "2026"])
    }

    #[test]
    fn a_check_says_no_secret_and_all_the_rest_as_it_was() {
        let configured = json!({
            "_type": "URL",
            "value": "https://api.example.com/v1?key={{monitorSecrets.ApiKey}}",
        });
        let mut hidden = hide_in_check(&report(), &values(), Some(&configured));
        let body = hidden["responseBody"].take();
        let body = body.as_str().map(serde_json::from_str::<Value>);
        assert_eq!(
            body.and_then(Result::ok),
            Some(json!({
                "args": { "key": "[REDACTED]" },
                "pin": "[REDACTED]",
                "url": "https://api.example.com/get?key=[REDACTED]",
                "count": 3,
            }))
        );
        let mut expected = report();
        for (at, value) in [
            (
                "/failureCause",
                json!("Request failed: key [REDACTED] was refused in [REDACTED]"),
            ),
            (
                "/requestFailedDetails/rawErrorMessage",
                json!("bad key [REDACTED]"),
            ),
            ("/probeAttempts/0/failureCause", json!("bad key [REDACTED]")),
            (
                "/responseHeaders",
                json!({
                    "x-echo-authorization": "Bearer [REDACTED]",
                    "x-seen-[REDACTED]": "yes",
                    "date": "[REDACTED]-11-23T10:00:00.000Z",
                }),
            ),
            ("/responseBody", Value::Null),
            (
                "/syntheticMonitorResponse/0/result",
                json!({ "[REDACTED]": true, "echoed": "[REDACTED]", "pin": "[REDACTED]", "count": 3 }),
            ),
            (
                "/syntheticMonitorResponse/0/scriptError",
                json!("page.goto: net::ERR_FAILED at https://app.example.com/?token=[REDACTED]"),
            ),
            (
                "/syntheticMonitorResponse/0/logMessages",
                json!(["token is [REDACTED]", "done"]),
            ),
            (
                "/syntheticMonitorResponse/0/capturedMetrics/0/attributes",
                json!({ "token": "[REDACTED]", "[REDACTED]": "token" }),
            ),
            (
                "/syntheticMonitorResponse/0/screenshots",
                json!({ "after-login": "U2tfTGl2ZV9RMXcyRTNyNA==", "[REDACTED]": "aW1hZ2U=" }),
            ),
            (
                "/customCodeMonitorResponse/result",
                json!("returned [REDACTED]"),
            ),
            ("/sqlQueryMonitorResponse/scalarValue", json!("[REDACTED]")),
            (
                "/sqlQueryMonitorResponse/firstRow",
                json!({ "token = '[REDACTED]'": 1, "pin": "[REDACTED]", "waiting": 7 }),
            ),
            ("/monitorDestination", configured.clone()),
        ] {
            let field = expected.pointer_mut(at);
            assert!(field.is_some(), "{at}");
            if let Some(field) = field {
                *field = value;
            }
        }
        assert_eq!(hidden, expected);
        // With no step to name it, the destination is left out.
        let hidden = hide_in_check(&report(), &values(), None);
        assert_eq!(hidden.get("monitorDestination"), None);
    }

    #[test]
    fn a_check_that_says_no_secret_is_as_it_came() {
        let check = json!({
            "monitorDestination": { "_type": "URL", "value": "https://api.example.com/health" },
            "failureCause": "Connection refused",
            "responseBody": { "status": "down", "since": [1, 2.5, null, true] },
            "syntheticMonitorResponse": [{ "result": { "ok": false }, "screenshots": null }],
        });
        assert_eq!(hide_in_check(&check, &values(), None), check);
        assert_eq!(
            hide_in_check(&report(), &HiddenSecretValues::default(), None),
            report()
        );
    }

    #[test]
    fn what_lies_deeper_than_any_check_is_left_out() {
        let deep = |levels: usize| (0..levels).fold(json!(KEY), |inner, _| json!([inner]));
        let hidden = hide_in_check(&json!({ "responseBody": deep(63) }), &values(), None);
        assert!(hidden.to_string().contains("[REDACTED]"), "{hidden}");
        let hidden = hide_in_check(&json!({ "responseBody": deep(64) }), &values(), None);
        assert!(hidden.to_string().contains("[null]"), "{hidden}");
    }
}
