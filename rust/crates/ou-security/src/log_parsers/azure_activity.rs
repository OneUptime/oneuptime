//! Azure Activity Log and Microsoft Entra ID diagnostic export parser (`AzureActivityLogParser.ts`):
//! one record or Azure's batch `{"records": [...]}` from diagnostic settings, or an Activity Log
//! REST API record (`category: { value }`, `status: { value }`, `caller`, `eventTimestamp`).

use chrono::{DateTime, SecondsFormat, Utc};
use sha2::{Digest, Sha256};

use super::cloud_audit_resources::read_azure_activity_resource_ids;
use super::format::SecurityLogFormat;
use super::helpers::{flatten_payload, get_azure_resource_id_key, parse_event_time, read_value};
use super::js::{js_len, js_lower, js_trim};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::{
    bound_attributes, build_log_security_event, read_remote_ip_address, LogSecurityEventInput,
    SecurityLogLine, MAX_JSON_LINE_LENGTH, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use crate::connector_normalizers::microsoft_entra_id::{
    read_directory_audit, read_risk, read_sign_in, read_sign_in_error_code, EntraLog,
    PRODUCT_NAME as ENTRA_ID_PRODUCT_NAME, VENDOR_NAME as ENTRA_ID_VENDOR_NAME,
};
use crate::normalized_event::NormalizedEvent;
use crate::record_reading::SecurityRecordReading;

const API_ACTIVITY: i32 = 6003;
const DETECTION_FINDING: i32 = 2004;

/// The product name stamped on Azure Activity Log events (`AZURE_ACTIVITY_PRODUCT_NAME`).
pub const AZURE_ACTIVITY_PRODUCT_NAME: &str = "Azure Activity Log";

const MAX_RECORDS_PER_LINE: usize = 500;

/// Activity Log categories read, lowercase (`AZURE_ACTIVITY_CATEGORIES`).
pub const AZURE_ACTIVITY_CATEGORIES: &[&str] = &["administrative", "security", "policy"];

/// Entra ID categories read in full, lowercase (`ENTRA_ALL_CATEGORIES`).
pub const ENTRA_ALL_CATEGORIES: &[&str] =
    &["signinlogs", "auditlogs", "userriskevents", "riskyusers"];

/// Entra ID categories read only for their failures, lowercase (`ENTRA_FAILURE_CATEGORIES`).
pub const ENTRA_FAILURE_CATEGORIES: &[&str] =
    &["noninteractiveusersigninlogs", "serviceprincipalsigninlogs"];

const ENDED_STATUSES: &[&str] = &["success", "succeeded", "failure", "failed"];
const FAILED_STATUSES: &[&str] = &["failure", "failed"];

fn text(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null | JsValue::Array(_) | JsValue::Object(_)) => String::new(),
        Some(scalar) => js_trim(&js_to_string(scalar)).to_owned(),
    }
}

fn value_of(field: Option<&JsValue>) -> String {
    match field {
        Some(JsValue::Object(obj)) => text(obj.get("value")),
        other => text(other),
    }
}

fn caller_of(record: &JsObject) -> String {
    let claims = match read_value(record, "identity.claims") {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => match record.get("claims") {
            Some(JsValue::Object(obj)) => Some(obj),
            _ => None,
        },
    };

    let direct = text(record.get("caller"));
    if !direct.is_empty() {
        return direct;
    }

    let Some(claims) = claims else {
        return String::new();
    };

    for key in [
        "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/upn",
        "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name",
        "name",
        "appid",
    ] {
        let value = text(claims.get(key));
        if !value.is_empty() {
            return value;
        }
    }

    String::new()
}

/// Whether a diagnostic record's category is one this parser reads
/// (`isAzureSecurityRecordCategory`).
pub fn is_azure_security_record_category(category: &str) -> bool {
    let value = js_lower(js_trim(category));
    AZURE_ACTIVITY_CATEGORIES.contains(&value.as_str())
        || ENTRA_ALL_CATEGORIES.contains(&value.as_str())
        || ENTRA_FAILURE_CATEGORIES.contains(&value.as_str())
}

/// How a record names its category in a log line (`azureCategoryMarkers`). Lowercase.
pub fn azure_category_markers(category: &str) -> [String; 4] {
    let value = js_lower(category);
    [
        format!("\"category\":\"{value}\""),
        format!("\"category\": \"{value}\""),
        format!("\"category\":{{\"value\":\"{value}\""),
        format!("\"category\": {{\"value\": \"{value}\""),
    ]
}

/// Every Activity Log and Entra ID category this parser reads, as prefilter words
/// (`AZURE_PREFILTER_WORDS`).
pub fn azure_prefilter_words() -> Vec<String> {
    AZURE_ACTIVITY_CATEGORIES
        .iter()
        .chain(ENTRA_ALL_CATEGORIES.iter())
        .chain(ENTRA_FAILURE_CATEGORIES.iter())
        .flat_map(|category| azure_category_markers(category))
        .collect()
}

/// `"/subscriptions/{id}/..."` -> the subscription id, else `""` (`subscriptionOf`).
pub fn subscription_of(resource_id: &str) -> String {
    let lower = js_lower(resource_id);
    let marker = "/subscriptions/";
    let Some(at) = lower.find(marker) else {
        return String::new();
    };
    let start = at + marker.len();
    let rest = resource_id.get(start..).unwrap_or("");
    match rest.find('/') {
        Some(end) => rest[..end].to_owned(),
        None => rest.to_owned(),
    }
}

fn outcome_word(result_word: &str) -> &str {
    match result_word {
        "success" | "succeeded" => "succeeded",
        "failure" | "failed" => "failed",
        "start" | "started" => "started",
        "accept" | "accepted" => "accepted",
        other => other,
    }
}

fn defender_severity(word: &str) -> OcsfSeverity {
    match word {
        "high" => OcsfSeverity::High,
        "medium" => OcsfSeverity::Medium,
        "low" => OcsfSeverity::Low,
        "informational" => OcsfSeverity::Informational,
        _ => OcsfSeverity::Medium,
    }
}

/// An Activity Log record's cross-shape ID (`getAzureActivityRecordUid`, `#10032`): identical
/// whether the record arrived from the REST API or a diagnostic setting's Event Hub export.
pub fn get_azure_activity_record_uid(record: &JsObject) -> String {
    let category = js_lower(&value_of(record.get("category")));
    let correlation_id = js_lower(&text(record.get("correlationId")));
    let operation = js_lower(&value_of(record.get("operationName")));
    let result_word = {
        let rt = text(record.get("resultType"));
        let raw = if rt.is_empty() {
            value_of(record.get("status"))
        } else {
            rt
        };
        js_lower(&raw)
    };
    let time_val = record
        .get("time")
        .filter(|v| !matches!(v, JsValue::Null))
        .or_else(|| record.get("eventTimestamp"));
    let Some(time) = parse_event_time(time_val) else {
        return String::new();
    };
    let resource_id = text(record.get("resourceId"));

    if category.is_empty() || correlation_id.is_empty() || operation.is_empty() {
        return String::new();
    }

    let resource_key =
        get_azure_resource_id_key(&resource_id).unwrap_or_else(|| js_lower(&resource_id));
    let iso_time = time.to_rfc3339_opts(SecondsFormat::Millis, true);
    let identity = serde_json::to_string(&[
        category.as_str(),
        correlation_id.as_str(),
        operation.as_str(),
        resource_key.as_str(),
        outcome_word(&result_word),
        iso_time.as_str(),
    ])
    .unwrap_or_default();
    let digest = hex::encode(Sha256::digest(identity.as_bytes()));

    format!("azure-activity:{}", &digest[..40])
}

/// The older IDs a record may have been stored under before `#10032`: its `eventDataId`
/// (`getAzureActivityRecordUidAliases`).
pub fn get_azure_activity_record_uid_aliases(record: &JsObject) -> Vec<String> {
    let event_data_id = text(record.get("eventDataId"));
    if event_data_id.is_empty() {
        Vec::new()
    } else {
        vec![format!("azure-activity:{event_data_id}")]
    }
}

/// `readAzureRecords`: extracts one record or the `records` batch from a JSON log line.
pub fn read_azure_records(body: &str) -> Vec<JsObject> {
    let trimmed = js_trim(body);
    if !trimmed.starts_with('{')
        || js_len(trimmed) > MAX_JSON_LINE_LENGTH
        || (!trimmed.contains("\"category\"") && !trimmed.contains("\"records\""))
    {
        return Vec::new();
    }

    let Some(JsValue::Object(document)) = parse_json(trimmed) else {
        return Vec::new();
    };

    if let Some(JsValue::Array(records)) = document.get("records") {
        return records
            .iter()
            .take(MAX_RECORDS_PER_LINE)
            .filter_map(|item| match item {
                JsValue::Object(obj) => Some(obj.clone()),
                _ => None,
            })
            .collect();
    }

    vec![document]
}

/// One Activity Log record as a reading (`readAzureActivityRecord`), or `None` for one that is
/// not an event.
pub fn read_azure_activity_record(record: &JsObject) -> Option<SecurityRecordReading> {
    let category = js_lower(&value_of(record.get("category")));
    if !AZURE_ACTIVITY_CATEGORIES.contains(&category.as_str()) {
        return None;
    }

    let operation = value_of(record.get("operationName"));
    if operation.is_empty() {
        return None;
    }

    let status = {
        let rt = text(record.get("resultType"));
        let raw = if rt.is_empty() {
            value_of(record.get("status"))
        } else {
            rt
        };
        js_lower(&raw)
    };
    let resource_id = text(record.get("resourceId"));
    let caller = caller_of(record);
    let ip_raw = {
        let direct = text(record.get("callerIpAddress"));
        if direct.is_empty() {
            text(read_value(record, "httpRequest.clientIpAddress"))
        } else {
            direct
        }
    };
    let ip = read_remote_ip_address(&ip_raw);
    let time_val = record
        .get("time")
        .filter(|v| !matches!(v, JsValue::Null))
        .or_else(|| record.get("eventTimestamp"));
    let time = parse_event_time(time_val);
    let subscription = subscription_of(&resource_id);
    let made_uid = get_azure_activity_record_uid(record);
    let stored_uids = get_azure_activity_record_uid_aliases(record);
    let (event_uid, event_uid_aliases) = if !made_uid.is_empty() {
        (made_uid, stored_uids)
    } else {
        (
            stored_uids.into_iter().next().unwrap_or_default(),
            Vec::new(),
        )
    };
    let resource_ids = read_azure_activity_resource_ids(record);
    let attributes = bound_attributes(
        &flatten_payload(record, 10),
        MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
    );

    if category == "security" {
        let properties = match record.get("properties") {
            Some(JsValue::Object(obj)) => Some(obj),
            _ => None,
        };
        let alert_name = properties
            .and_then(|props| {
                ["alertName", "AlertDisplayName", "alertDisplayName"]
                    .iter()
                    .map(|k| text(props.get(k)))
                    .find(|v| !v.is_empty())
            })
            .unwrap_or_else(|| operation.clone());
        let severity_word = properties
            .and_then(|props| {
                ["severity", "Severity"]
                    .iter()
                    .map(|k| text(props.get(k)))
                    .find(|v| !v.is_empty())
            })
            .map(|s| js_lower(&s))
            .unwrap_or_default();

        return Some(SecurityRecordReading {
            time,
            event_uid,
            event_uid_aliases,
            class_uid: DETECTION_FINDING,
            activity_name: "Create".to_owned(),
            status_name: "Detected".to_owned(),
            severity: defender_severity(&severity_word),
            message: format!(
                "Microsoft Defender for Cloud: {alert_name}{}",
                if resource_id.is_empty() {
                    String::new()
                } else {
                    format!(" on {resource_id}")
                }
            ),
            rule_name: alert_name,
            principal_user: caller,
            principal_ip: ip,
            target_host: subscription,
            target_resource: resource_id,
            resource_ids,
            attributes,
            ..SecurityRecordReading::default()
        });
    }

    if category == "policy" {
        if !js_lower(&operation).contains("/deny/") {
            return None;
        }
        return Some(SecurityRecordReading {
            time,
            event_uid,
            event_uid_aliases,
            class_uid: API_ACTIVITY,
            activity_name: operation,
            status_name: "Failure".to_owned(),
            severity: OcsfSeverity::Low,
            message: format!(
                "Azure Policy refused a request{}{}",
                if caller.is_empty() {
                    String::new()
                } else {
                    format!(" from {caller}")
                },
                if resource_id.is_empty() {
                    String::new()
                } else {
                    format!(" on {resource_id}")
                }
            ),
            principal_user: caller,
            principal_ip: ip,
            target_host: subscription,
            target_resource: resource_id,
            resource_ids,
            attributes,
            ..SecurityRecordReading::default()
        });
    }

    // Administrative: only the end of an operation.
    if !ENDED_STATUSES.contains(&status.as_str()) {
        return None;
    }

    let failed = FAILED_STATUSES.contains(&status.as_str());
    let who = if caller.is_empty() {
        "Someone"
    } else {
        caller.as_str()
    };

    Some(SecurityRecordReading {
        time,
        event_uid,
        event_uid_aliases,
        class_uid: API_ACTIVITY,
        activity_name: operation.clone(),
        status_name: if failed { "Failure" } else { "Success" }.to_owned(),
        severity: if failed {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        },
        message: format!(
            "{who} called {operation}{}{}",
            if resource_id.is_empty() {
                String::new()
            } else {
                format!(" on {resource_id}")
            },
            if failed { " (failed)" } else { "" }
        ),
        principal_user: caller,
        principal_ip: ip,
        target_host: subscription,
        target_resource: resource_id,
        resource_ids,
        attributes,
        ..SecurityRecordReading::default()
    })
}

/// One Entra ID record of a diagnostic export as a reading (`readEntraExportRecord`), or `None`.
pub fn read_entra_export_record(record: &JsObject) -> Option<SecurityRecordReading> {
    let category = js_lower(&text(record.get("category")));
    let Some(JsValue::Object(properties)) = record.get("properties") else {
        return None;
    };

    match category.as_str() {
        "signinlogs" => Some(read_sign_in(properties, EntraLog::SignInLogs)),
        "noninteractiveusersigninlogs" | "serviceprincipalsigninlogs" => {
            let result_type = text(record.get("resultType"));
            if result_type == "0" || read_sign_in_error_code(properties) == 0 {
                return None;
            }
            let log = if category == "serviceprincipalsigninlogs" {
                EntraLog::ServicePrincipalSignInLogs
            } else {
                EntraLog::NonInteractiveUserSignInLogs
            };
            Some(read_sign_in(properties, log))
        }
        "auditlogs" => Some(read_directory_audit(properties)),
        "userriskevents" => read_risk(properties, EntraLog::UserRiskEvents),
        "riskyusers" => read_risk(properties, EntraLog::RiskyUsers),
        _ => None,
    }
}

fn build_event(
    line: &SecurityLogLine,
    reading: SecurityRecordReading,
    is_entra: bool,
    record_index: usize,
) -> NormalizedEvent {
    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::AzureActivity,
        reading.class_uid,
        reading.severity,
    );
    input.class_name = reading.class_name;
    input.activity_name = reading.activity_name;
    input.status_name = reading.status_name;
    input.message = reading.message;
    input.time = reading.time;
    input.vendor_name = if is_entra {
        ENTRA_ID_VENDOR_NAME
    } else {
        "Microsoft"
    }
    .to_owned();
    input.product_name = if is_entra {
        ENTRA_ID_PRODUCT_NAME
    } else {
        AZURE_ACTIVITY_PRODUCT_NAME
    }
    .to_owned();
    input.rule_id = reading.rule_id;
    input.rule_name = reading.rule_name;
    input.event_uid = reading.event_uid;
    input.event_uid_aliases = reading.event_uid_aliases;
    input.record_index = Some(record_index);
    input.principal_user = reading.principal_user;
    input.principal_host = reading.principal_host;
    input.principal_ip = reading.principal_ip;
    input.target_user = reading.target_user;
    input.target_host = reading.target_host;
    input.target_ip = reading.target_ip;
    input.target_port = reading.target_port;
    input.target_resource = reading.target_resource;
    input.resource_ids = reading.resource_ids;
    input.attributes = reading.attributes;
    input.mitre_tactics = reading.mitre_tactics;
    input.mitre_techniques = reading.mitre_techniques;

    build_log_security_event(input)
}

/// `AzureActivityLogParser.parse`: parses a raw JSON log line (holding one record or a
/// `{"records": [...]}` batch), enforcing the log prefilter's category markers.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let mut events = Vec::new();
    let lower_body = js_lower(&line.body);

    for (index, record) in read_azure_records(&line.body).iter().enumerate() {
        let category = js_lower(&value_of(record.get("category")));
        let is_entra = ENTRA_ALL_CATEGORIES.contains(&category.as_str())
            || ENTRA_FAILURE_CATEGORIES.contains(&category.as_str());
        let names_category = azure_category_markers(&category)
            .iter()
            .any(|marker| lower_body.contains(marker.as_str()));

        if !names_category {
            continue;
        }

        let reading = if is_entra {
            read_entra_export_record(record)
        } else {
            read_azure_activity_record(record)
        };

        if let Some(reading) = reading {
            events.push(build_event(line, reading, is_entra, index));
        }
    }

    events
}

/// Parses an Azure Activity Log REST API (or diagnostic export) JSON body collected directly by
/// Cloud Audit Logs, without relying on JSON key order inside `category: { value, localizedValue }`
/// (where `serde_json::Map` sorts `"localizedValue"` before `"value"`).
pub fn parse_cloud_audit_json(body: &str, now: DateTime<Utc>) -> Vec<NormalizedEvent> {
    let line = SecurityLogLine {
        body: body.to_owned(),
        time: now,
        ..SecurityLogLine::default()
    };
    let mut events = Vec::new();

    for (index, record) in read_azure_records(body).iter().enumerate() {
        let category = js_lower(&value_of(record.get("category")));
        let is_entra = ENTRA_ALL_CATEGORIES.contains(&category.as_str())
            || ENTRA_FAILURE_CATEGORIES.contains(&category.as_str());
        let reading = if is_entra {
            read_entra_export_record(record)
        } else {
            read_azure_activity_record(record)
        };

        if let Some(reading) = reading {
            events.push(build_event(&line, reading, is_entra, index));
        }
    }

    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn export_and_rest_api_records_produce_the_exact_same_uid_even_with_sorted_json_keys() {
        let now = Utc::now();
        let api_record = json!({
            "eventDataId": "a0b1c2d3-0000-4000-8000-000000000008",
            "correlationId": "8f7e6d5c-0000-4000-8000-000000000007",
            "eventTimestamp": "2026-10-30T09:59:30.1234567Z",
            "category": { "localizedValue": "Administrative", "value": "Administrative" },
            "operationName": {
                "localizedValue": "Delete Diagnostic Settings",
                "value": "Microsoft.Insights/diagnosticSettings/delete"
            },
            "status": { "localizedValue": "Succeeded", "value": "Succeeded" },
            "caller": "mallory@contoso.example",
            "httpRequest": { "clientIpAddress": "198.51.100.66" },
            "resourceId": "/subscriptions/11111111-2222-3333-4444-555555555555/providers/Microsoft.Insights/diagnosticSettings/to-siem"
        });
        let export_record = json!({
            "time": "2026-10-30T09:59:30.1234567Z",
            "category": "Administrative",
            "operationName": "MICROSOFT.INSIGHTS/DIAGNOSTICSETTINGS/DELETE",
            "resultType": "Success",
            "correlationId": "8F7E6D5C-0000-4000-8000-000000000007",
            "callerIpAddress": "198.51.100.66",
            "identity": {
                "claims": {
                    "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/upn": "mallory@contoso.example"
                }
            },
            "resourceId": "/SUBSCRIPTIONS/11111111-2222-3333-4444-555555555555/PROVIDERS/MICROSOFT.INSIGHTS/DIAGNOSTICSETTINGS/TO-SIEM"
        });

        let api_events = parse_cloud_audit_json(&api_record.to_string(), now);
        let export_events = parse(&SecurityLogLine {
            body: export_record.to_string(),
            time: now,
            ..SecurityLogLine::default()
        });

        assert_eq!(api_events.len(), 1);
        assert_eq!(export_events.len(), 1);
        assert_eq!(api_events[0].event_uid, export_events[0].event_uid);
        assert!(api_events[0].event_uid.starts_with("azure-activity:"));
        assert_eq!(api_events[0].event_uid.len(), "azure-activity:".len() + 40);
        assert_eq!(
            api_events[0].event_uid_aliases,
            vec!["azure-activity:a0b1c2d3-0000-4000-8000-000000000008"]
        );
        assert!(export_events[0].event_uid_aliases.is_empty());
        assert_eq!(api_events[0].principal_user, "mallory@contoso.example");
        assert_eq!(api_events[0].principal_ip, "198.51.100.66");
        assert_eq!(
            api_events[0].target_host,
            "11111111-2222-3333-4444-555555555555"
        );
    }

    #[test]
    fn parses_defender_security_alert_and_policy_deny_and_skips_in_progress_and_audit() {
        let now = Utc::now();
        let defender = json!({
            "eventDataId": "sec-1",
            "correlationId": "corr-sec-1",
            "eventTimestamp": "2026-10-30T10:00:00Z",
            "category": { "value": "Security" },
            "operationName": { "value": "Microsoft.Security/locations/alerts/activate/action" },
            "resourceId": "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/prod/providers/Microsoft.Storage/storageAccounts/acct/blobServices/default",
            "properties": {
                "alertName": "Suspicious PowerShell activity detected",
                "severity": "High"
            }
        });
        let sec = parse_cloud_audit_json(&defender.to_string(), now);
        assert_eq!(sec.len(), 1);
        assert_eq!(sec[0].class_uid, 2004);
        assert_eq!(sec[0].severity_name, "High");
        assert_eq!(sec[0].rule_name, "Suspicious PowerShell activity detected");
        assert!(sec[0].observables.contains(
            &"/subscriptions/11111111-2222-3333-4444-555555555555/resourcegroups/prod/providers/microsoft.storage/storageaccounts/acct".to_owned()
        ));

        let policy_deny = json!({
            "category": "Policy",
            "operationName": "MICROSOFT.AUTHORIZATION/POLICIES/DENY/ACTION",
            "resultType": "Failure",
            "correlationId": "corr-pol-1",
            "time": "2026-10-30T10:00:00Z",
            "resourceId": "/subscriptions/11111111-2222-3333-4444-555555555555"
        });
        assert_eq!(
            parse_cloud_audit_json(&policy_deny.to_string(), now).len(),
            1
        );

        let policy_audit = json!({
            "category": "Policy",
            "operationName": "MICROSOFT.AUTHORIZATION/POLICIES/AUDIT/ACTION",
            "resultType": "Success",
            "correlationId": "corr-pol-2",
            "time": "2026-10-30T10:00:00Z"
        });
        assert!(parse_cloud_audit_json(&policy_audit.to_string(), now).is_empty());

        let started = json!({
            "category": { "value": "Administrative" },
            "operationName": { "value": "Microsoft.Compute/virtualMachines/write" },
            "status": { "value": "Started" },
            "eventTimestamp": "2026-10-30T10:00:00Z"
        });
        assert!(parse_cloud_audit_json(&started.to_string(), now).is_empty());
    }
}
