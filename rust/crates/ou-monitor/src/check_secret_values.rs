//! THE SECRETS A CHECK RAN WITH, HIDDEN IN WHAT IT REPORTS (Node's `MonitorCheckSecretValues`
//! and `MonitorSecretValueRedaction`, #10825).
//!
//! As a probe's check is taken in - a monitor's, once the monitor is read, and a Test Monitor
//! run's, once its test is - the values of the Text secrets its steps name as
//! `{{monitorSecrets.NAME}}` are hidden wherever they stand in it, before anything reads it:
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

use crate::probe_secrets::{referenced_secret_names, DecryptedMonitorSecret};
use chrono::DateTime;
use ou_log_redaction::{HiddenSecretValues, REDACTED};
use serde_json::{Map, Value};
use std::collections::HashSet;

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
/// (`MonitorCheckSecretValues.getReferencedNames` and `getValuesToHide`): the Text ones with a
/// value that a step names as `{{monitorSecrets.NAME}}`. A one-time code secret's seed is never
/// filled in - the probe makes a code of it - and a secret no step names was never sent. A
/// name read from the steps' JSON is the name as JSON writes it, so a name with a quote in it
/// is matched so too.
pub fn secret_values_to_hide(
    monitor_steps: &Value,
    secrets: &[DecryptedMonitorSecret],
) -> Vec<String> {
    let text = monitor_steps.to_string();
    let names: HashSet<String> = referenced_secret_names(&text).into_iter().collect();
    if names.is_empty() {
        return Vec::new();
    }
    secrets
        .iter()
        .filter(|secret| {
            !secret.name.is_empty() && !secret.secret_value.is_empty() && !secret.is_totp()
        })
        .filter(|secret| {
            names.contains(&secret.name) || names.contains(&as_json_writes_it(&secret.name))
        })
        .map(|secret| secret.secret_value.clone())
        .collect()
}

/// `text` as JSON writes it inside a string, without the quotes.
fn as_json_writes_it(text: &str) -> String {
    let quoted = Value::String(text.to_string()).to_string();
    quoted
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(&quoted)
        .to_string()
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
