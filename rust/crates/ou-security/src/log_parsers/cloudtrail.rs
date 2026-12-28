//! AWS CloudTrail records as a log line (`CloudTrailLogParser.ts`): one record, or a
//! CloudTrail file's `{"Records": [...]}` forwarded whole.
//!
//! Most of what CloudTrail records is AWS reading its own configuration, so only what a
//! security team looks at becomes an event: every call AWS refused, every console sign-in,
//! everything the root user does, and every change a person or a workload made - never what an
//! AWS service did on its own behalf, nor data events that succeeded. The event keeps the
//! record as attributes, as the rule library's CloudTrail rules read it.

use serde_json::{Map, Value};

use super::cloud_audit_resources::read_cloud_trail_resource_ids;
use super::format::SecurityLogFormat;
use super::helpers::{flatten_payload, parse_event_time, read_string, read_value};
use super::js::{js_len, js_prefix, js_trim};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::{
    build_log_security_event, read_ip_address, LogSecurityEventInput, SecurityLogLine,
    MAX_JSON_LINE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// OCSF Authentication.
pub const CLOUDTRAIL_AUTHENTICATION_CLASS_UID: i32 = 3002;
/// OCSF API Activity.
pub const CLOUDTRAIL_API_ACTIVITY_CLASS_UID: i32 = 6003;

const MAX_RECORDS_PER_LINE: usize = 500;
const MAX_CLOUDTRAIL_ATTRIBUTES: usize = 300;
const MAX_CLOUDTRAIL_ATTRIBUTE_VALUE_LENGTH: usize = 1000;

/// `isCloudTrailRecord`.
pub fn is_cloud_trail_record(record: &JsObject) -> bool {
    !read_string(record, "eventSource").is_empty()
        && !read_string(record, "eventName").is_empty()
        && (read_value(record, "userIdentity").is_some()
            || !read_string(record, "awsRegion").is_empty())
}

fn is_false(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::Bool(false)))
        || matches!(value, Some(JsValue::String(text)) if text == "false")
}

/// `isSecurityRelevantCloudTrailRecord`.
pub fn is_security_relevant_cloud_trail_record(record: &JsObject) -> bool {
    if !read_string(record, "errorCode").is_empty() {
        return true;
    }

    if read_string(record, "eventName") == "ConsoleLogin" {
        return true;
    }

    if read_string(record, "userIdentity.type") == "Root" {
        return true;
    }

    if read_string(record, "eventCategory") == "Data" {
        return false;
    }

    // Only a call CloudTrail marks as a change; a record that does not say is left out.
    if !is_false(read_value(record, "readOnly")) {
        return false;
    }

    // A call an AWS service made on its own behalf.
    !(read_string(record, "userIdentity.type") == "AWSService"
        || !read_string(record, "userIdentity.invokedBy").is_empty())
}

/// `readCloudTrailActor`: who made the call, the way a person would name them.
pub fn read_cloud_trail_actor(record: &JsObject) -> String {
    [
        "userIdentity.arn",
        "userIdentity.userName",
        "userIdentity.sessionContext.sessionIssuer.userName",
        "userIdentity.principalId",
    ]
    .iter()
    .map(|path| read_string(record, path))
    .find(|value| !value.is_empty())
    .unwrap_or_default()
}

/// `readCloudTrailRecords`: the CloudTrail records a line holds.
pub fn read_cloud_trail_records(line: &SecurityLogLine) -> Vec<JsObject> {
    let body = js_trim(&line.body);

    if !body.starts_with('{')
        || js_len(body) > MAX_JSON_LINE_LENGTH
        || !body.contains("eventSource")
    {
        return Vec::new();
    }

    let Some(JsValue::Object(document)) = parse_json(body) else {
        return Vec::new();
    };

    let candidates: Vec<JsValue> = match document.get("Records") {
        Some(JsValue::Array(records)) => {
            records.iter().take(MAX_RECORDS_PER_LINE).cloned().collect()
        }
        _ => vec![JsValue::Object(document)],
    };

    candidates
        .into_iter()
        .filter_map(|candidate| match candidate {
            JsValue::Object(record) if is_cloud_trail_record(&record) => Some(record),
            _ => None,
        })
        .collect()
}

fn bounded_attributes(record: &JsObject) -> Map<String, Value> {
    let flattened = flatten_payload(record, 10);
    let mut bounded = Map::new();

    for (key, value) in flattened.iter().take(MAX_CLOUDTRAIL_ATTRIBUTES) {
        let text = js_to_string(value);
        let kept = if js_len(&text) > MAX_CLOUDTRAIL_ATTRIBUTE_VALUE_LENGTH {
            js_prefix(&text, MAX_CLOUDTRAIL_ATTRIBUTE_VALUE_LENGTH).to_owned()
        } else {
            text
        };

        bounded.insert(key, Value::String(kept));
    }

    bounded
}

/// `CloudTrailLogParser.parse`: one event per record worth keeping.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let records = read_cloud_trail_records(line);
    let mut events = Vec::new();

    for (index, record) in records.iter().enumerate() {
        if !is_security_relevant_cloud_trail_record(record) {
            continue;
        }

        let event_name = read_string(record, "eventName");
        let event_source = read_string(record, "eventSource");
        let error_code = read_string(record, "errorCode");
        let actor = read_cloud_trail_actor(record);
        let source_address = read_string(record, "sourceIPAddress");
        let source_ip = read_ip_address(&source_address);
        let account = read_string(record, "recipientAccountId");
        let event_id = read_string(record, "eventID");
        let is_console_login = event_name == "ConsoleLogin";
        let login_result = read_string(record, "responseElements.ConsoleLogin");
        let is_failure = !error_code.is_empty() || (is_console_login && login_result == "Failure");
        let is_root = read_string(record, "userIdentity.type") == "Root";
        let severity = if is_root || is_failure {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        };
        let who = if actor.is_empty() {
            "Someone"
        } else {
            actor.as_str()
        };
        let message = if is_console_login {
            format!(
                "{} for {who}{}",
                if is_failure {
                    "Failed AWS console sign-in"
                } else {
                    "AWS console sign-in"
                },
                if source_ip.is_empty() {
                    String::new()
                } else {
                    format!(" from {source_ip}")
                }
            )
        } else {
            format!(
                "{who} called {event_name} on {event_source}{}",
                if error_code.is_empty() {
                    String::new()
                } else {
                    format!(" ({error_code})")
                }
            )
        };

        let mut input = LogSecurityEventInput::new(
            line,
            SecurityLogFormat::AwsCloudTrail,
            if is_console_login {
                CLOUDTRAIL_AUTHENTICATION_CLASS_UID
            } else {
                CLOUDTRAIL_API_ACTIVITY_CLASS_UID
            },
            severity,
        );
        input.activity_name = if is_console_login {
            "Logon".to_owned()
        } else {
            event_name.clone()
        };
        input.status_name = if is_failure { "Failure" } else { "Success" }.to_owned();
        input.message = message;
        input.time = parse_event_time(read_value(record, "eventTime"));
        input.record_index = Some(index);

        if !event_id.is_empty() {
            input.event_uid = format!("cloudtrail:{event_id}");
        }

        input.principal_user = actor.clone();
        // A call from inside AWS names the service instead of an address; an address a scrub
        // rule hid is still an address, never a host every hidden call shares.
        input.principal_host = if source_ip.is_empty() {
            js_prefix(&source_address, 255).to_owned()
        } else {
            String::new()
        };
        input.principal_ip = source_ip;
        input.target_host = account;
        input.target_resource = format!("{event_source} {event_name}");
        input.resource_ids = read_cloud_trail_resource_ids(record);
        input.attributes = bounded_attributes(record);

        events.push(build_log_security_event(input));
    }

    events
}
