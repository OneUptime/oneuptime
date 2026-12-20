//! Google Cloud's audit logs (`GoogleCloudAuditLogParser.ts`): a `LogEntry` whose
//! `protoPayload` is an `AuditLog` — what a log sink exports or Cloud Audit Logs reads from
//! Google Cloud Logging — or the `AuditLog` payload alone.
//!
//! Google writes four audit logs, and which one an entry is in decides whether it is an event:
//! - Admin Activity (`activity`): always an event.
//! - Policy Denied (`policy`): always an event.
//! - Data Access (`data_access`) and System Event (`system_event`): only refusals
//!   (`PERMISSION_DENIED` / `UNAUTHENTICATED` / `authorizationInfo[].granted === false`) or
//!   Google Workspace sign-ins (`login.googleapis.com` / `LoginService`).

use super::cloud_audit_resources::read_google_cloud_audit_resource_ids;
use super::format::SecurityLogFormat;
use super::helpers::{flatten_payload, parse_event_time, read_value};
use super::js::{js_len, js_lower, js_string_to_number, js_trim};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::{
    bound_attributes, build_log_security_event, read_attribute, read_remote_ip_address,
    LogSecurityEventInput, SecurityLogLine, MAX_JSON_LINE_LENGTH,
    MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use crate::record_reading::SecurityRecordReading;

const AUTHENTICATION: i32 = 3002;
const API_ACTIVITY: i32 = 6003;

/// The product name stamped on Google Cloud Audit Logs events.
pub const GOOGLE_CLOUD_AUDIT_PRODUCT_NAME: &str = "Google Cloud Audit Logs";

/// How an `AuditLog` payload names its type (`AUDIT_LOG_TYPE_MARKER`).
pub const AUDIT_LOG_TYPE_MARKER: &str = "google.cloud.audit.auditlog";

/// Which of Google Cloud's four audit logs an entry belongs to (`GoogleCloudAuditLog`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleCloudAuditLog {
    /// Admin Activity (`activity`).
    Activity,
    /// Data Access (`data_access`).
    DataAccess,
    /// System Event (`system_event`).
    SystemEvent,
    /// Policy Denied (`policy`).
    Policy,
    /// A payload with no `logName` beside it.
    Unknown,
}

/// The text that lets a line naming the Data Access or System Event log be read
/// (`GOOGLE_AUDIT_REFUSAL_MARKERS`). Lowercase.
pub const GOOGLE_AUDIT_REFUSAL_MARKERS: &[&str] = &[
    "\"code\":7,",
    "\"code\":7}",
    "\"code\": 7,",
    "\"code\": 7}",
    "\"code\":16,",
    "\"code\":16}",
    "\"code\": 16,",
    "\"code\": 16}",
    "\"granted\":false",
    "\"granted\": false",
    "loginservice",
    "google.logging.v2.configservicev2",
    "google.logging.v2.loggingservicev2.deletelog",
];

/// The logs whose entries are events only with one of [`GOOGLE_AUDIT_REFUSAL_MARKERS`]
/// (`GOOGLE_AUDIT_FILTERED_LOG_MARKERS`).
pub const GOOGLE_AUDIT_FILTERED_LOG_MARKERS: &[&str] = &[
    "cloudaudit.googleapis.com%2fdata_access",
    "cloudaudit.googleapis.com/data_access",
    "cloudaudit.googleapis.com%2fsystem_event",
    "cloudaudit.googleapis.com/system_event",
];

/// Method names that only read, for a payload whose log is not named (`READ_METHOD_PREFIXES`).
const READ_METHOD_PREFIXES: &[&str] = &[
    "get", "list", "search", "lookup", "read", "check", "test", "query", "batchget", "watch",
    "describe",
];

const PERMISSION_DENIED: i64 = 7;
const UNAUTHENTICATED: i64 = 16;

fn text(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null | JsValue::Array(_) | JsValue::Object(_)) => String::new(),
        Some(scalar) => js_trim(&js_to_string(scalar)).to_owned(),
    }
}

/// Which of the four audit logs a `logName` names (`readGoogleAuditLog`).
pub fn read_google_audit_log(log_name: &str) -> GoogleCloudAuditLog {
    let name = js_lower(log_name).replace("%2f", "/");
    let marker = "cloudaudit.googleapis.com/";
    let Some(at) = name.find(marker) else {
        return GoogleCloudAuditLog::Unknown;
    };

    match &name[at + marker.len()..] {
        "activity" => GoogleCloudAuditLog::Activity,
        "data_access" => GoogleCloudAuditLog::DataAccess,
        "system_event" => GoogleCloudAuditLog::SystemEvent,
        "policy" => GoogleCloudAuditLog::Policy,
        _ => GoogleCloudAuditLog::Unknown,
    }
}

fn project_of_log_name(log_name: &str) -> &str {
    let marker = "projects/";
    let Some(rest) = log_name.strip_prefix(marker) else {
        return "";
    };
    match rest.find('/') {
        Some(end) => &rest[..end],
        None => rest,
    }
}

/// The last segment of a method name (`shortMethodName`).
pub fn short_method_name(method_name: &str) -> &str {
    match method_name.rfind('.') {
        Some(dot) => &method_name[dot + 1..],
        None => method_name,
    }
}

fn is_read_method(method_name: &str) -> bool {
    let short = js_lower(short_method_name(method_name));
    READ_METHOD_PREFIXES
        .iter()
        .any(|prefix| short.starts_with(prefix))
}

/// Whether a `LogEntry`'s `protoPayload` is an `AuditLog` (`isGoogleAuditLogPayload`).
pub fn is_google_audit_log_payload(payload: &JsObject) -> bool {
    js_lower(&text(payload.get("@type"))).ends_with(AUDIT_LOG_TYPE_MARKER)
}

/// Parsed audit entry ready for [`read_google_cloud_audit_entry`].
#[derive(Debug)]
pub struct AuditEntry {
    /// The full `LogEntry` (or synthetic `{ "protoPayload": payload }` when given a bare payload).
    pub entry: JsObject,
    /// The `AuditLog` payload object.
    pub payload: JsObject,
    /// The `logName` from the entry or line attributes.
    pub log_name: String,
}

fn read_audit_entry(line: &SecurityLogLine) -> Option<AuditEntry> {
    let body = js_trim(&line.body);

    if !body.starts_with('{')
        || js_len(body) > MAX_JSON_LINE_LENGTH
        || !js_lower(body).contains(AUDIT_LOG_TYPE_MARKER)
    {
        return None;
    }

    let Some(JsValue::Object(document)) = parse_json(body) else {
        return None;
    };

    let (entry, payload) = match document.get("protoPayload") {
        Some(JsValue::Object(proto)) => {
            let payload = proto.clone();
            (document, payload)
        }
        _ => {
            let mut wrapped = JsObject::new();
            wrapped.insert("protoPayload".to_owned(), JsValue::Object(document.clone()));
            (wrapped, document)
        }
    };

    if !is_google_audit_log_payload(&payload) {
        return None;
    }

    let doc_log_name = text(entry.get("logName"));
    let log_name = if doc_log_name.is_empty() {
        read_attribute(&line.attributes, &["gcp.log_name", "logName", "log.name"])
    } else {
        doc_log_name
    };

    Some(AuditEntry {
        entry,
        payload,
        log_name,
    })
}

fn status_code(payload: &JsObject) -> i64 {
    let number = match read_value(payload, "status.code") {
        Some(JsValue::Number(n)) => *n,
        Some(JsValue::String(s)) => js_string_to_number(s),
        _ => return 0,
    };

    if number.is_finite() {
        #[allow(clippy::cast_possible_truncation)]
        {
            number.trunc() as i64
        }
    } else {
        0
    }
}

fn is_refusal(payload: &JsObject) -> bool {
    let code = status_code(payload);
    if code == PERMISSION_DENIED || code == UNAUTHENTICATED {
        return true;
    }

    match payload.get("authorizationInfo") {
        Some(JsValue::Array(items)) => items.iter().any(|item| match item {
            JsValue::Object(obj) => matches!(obj.get("granted"), Some(JsValue::Bool(false))),
            _ => false,
        }),
        _ => false,
    }
}

fn is_login_service(payload: &JsObject) -> bool {
    js_lower(&text(payload.get("serviceName"))) == "login.googleapis.com"
        || js_lower(&text(payload.get("methodName"))).contains("loginservice")
}

/// One audit entry as a reading (`readGoogleCloudAuditEntry`), or `None` for one that is not an
/// event.
pub fn read_google_cloud_audit_entry(
    audit: &AuditEntry,
    lower_line: &str,
) -> Option<SecurityRecordReading> {
    let payload = &audit.payload;
    let method_name = text(payload.get("methodName"));
    let service_name = text(payload.get("serviceName"));

    if method_name.is_empty() || method_name.starts_with("google.longrunning") {
        return None;
    }

    let log = read_google_audit_log(&audit.log_name);
    let refused = is_refusal(payload);
    let login = is_login_service(payload);
    let names_filtered_log = GOOGLE_AUDIT_FILTERED_LOG_MARKERS
        .iter()
        .any(|marker| lower_line.contains(marker));
    let shows_exception = GOOGLE_AUDIT_REFUSAL_MARKERS
        .iter()
        .any(|marker| lower_line.contains(marker));

    // As the database's prefilter reads the line, first.
    if names_filtered_log && !shows_exception {
        return None;
    }

    if matches!(
        log,
        GoogleCloudAuditLog::DataAccess | GoogleCloudAuditLog::SystemEvent
    ) && !refused
        && !login
    {
        return None;
    }

    if log == GoogleCloudAuditLog::Unknown && is_read_method(&method_name) && !refused && !login {
        return None;
    }

    let principal = {
        let email = text(read_value(payload, "authenticationInfo.principalEmail"));
        if email.is_empty() {
            text(read_value(payload, "authenticationInfo.principalSubject"))
        } else {
            email
        }
    };
    let caller_ip = text(read_value(payload, "requestMetadata.callerIp"));
    let principal_ip = read_remote_ip_address(&caller_ip);
    let resource_name = text(payload.get("resourceName"));
    let project = {
        let from_label = text(read_value(&audit.entry, "resource.labels.project_id"));
        if from_label.is_empty() {
            project_of_log_name(&audit.log_name).to_owned()
        } else {
            from_label
        }
    };
    let code = status_code(payload);
    let failed = code != 0 || refused;
    let status_message = text(read_value(payload, "status.message"));
    let insert_id = text(audit.entry.get("insertId"));
    let event_uid = if insert_id.is_empty() {
        String::new()
    } else {
        format!("gcp-audit:{insert_id}")
    };
    let timestamp = audit
        .entry
        .get("timestamp")
        .filter(|v| !matches!(v, JsValue::Null))
        .or_else(|| audit.entry.get("receiveTimestamp"));
    let time = parse_event_time(timestamp);
    let short_method = short_method_name(&method_name);
    let attributes = bound_attributes(
        &flatten_payload(&audit.entry, 10),
        MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
    );

    if login {
        let lower = js_lower(short_method);
        if lower == "logout" {
            return None;
        }
        let login_failed = lower.contains("failure") || failed;
        let message = format!(
            "{}{}{}",
            if login_failed {
                "Failed Google sign-in"
            } else {
                "Google sign-in"
            },
            if principal.is_empty() {
                String::new()
            } else {
                format!(" for {principal}")
            },
            if principal_ip.is_empty() {
                String::new()
            } else {
                format!(" from {principal_ip}")
            }
        );

        return Some(SecurityRecordReading {
            time,
            event_uid,
            class_uid: AUTHENTICATION,
            activity_name: "Logon".to_owned(),
            status_name: if login_failed { "Failure" } else { "Success" }.to_owned(),
            severity: if login_failed {
                OcsfSeverity::Low
            } else {
                OcsfSeverity::Informational
            },
            message,
            principal_user: principal,
            principal_ip,
            target_resource: service_name,
            attributes,
            ..SecurityRecordReading::default()
        });
    }

    let who = if principal.is_empty() {
        "Someone"
    } else {
        principal.as_str()
    };
    let svc = if service_name.is_empty() {
        "Google Cloud"
    } else {
        service_name.as_str()
    };
    let reason = if status_message.is_empty() {
        "refused"
    } else {
        status_message.as_str()
    };
    let message = format!(
        "{who} called {short_method} on {svc}{}{}",
        if resource_name.is_empty() {
            String::new()
        } else {
            format!(" ({resource_name})")
        },
        if failed {
            format!(": {reason}")
        } else {
            String::new()
        }
    );
    let target_resource = if resource_name.is_empty() {
        js_trim(&format!("{service_name} {short_method}")).to_owned()
    } else {
        resource_name
    };

    Some(SecurityRecordReading {
        time,
        event_uid,
        class_uid: API_ACTIVITY,
        activity_name: short_method.to_owned(),
        status_name: if failed { "Failure" } else { "Success" }.to_owned(),
        severity: if failed || log == GoogleCloudAuditLog::Policy {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        },
        message,
        principal_user: principal,
        principal_ip,
        target_host: project,
        target_resource,
        resource_ids: read_google_cloud_audit_resource_ids(&audit.entry, payload),
        attributes,
        ..SecurityRecordReading::default()
    })
}

/// `GoogleCloudAuditLogParser.parse`: one event when `line` holds a security-relevant Google
/// Cloud audit log entry.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let Some(audit) = read_audit_entry(line) else {
        return Vec::new();
    };
    let Some(reading) = read_google_cloud_audit_entry(&audit, &js_lower(&line.body)) else {
        return Vec::new();
    };

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::GoogleCloudAudit,
        reading.class_uid,
        reading.severity,
    );
    input.activity_name = reading.activity_name;
    input.status_name = reading.status_name;
    input.message = reading.message;
    input.time = reading.time;
    input.event_uid = reading.event_uid;
    input.principal_user = reading.principal_user;
    input.principal_ip = reading.principal_ip;
    input.target_host = reading.target_host;
    input.target_resource = reading.target_resource;
    input.resource_ids = reading.resource_ids;
    input.attributes = reading.attributes;

    vec![build_log_security_event(input)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    fn line_of(body: serde_json::Value) -> SecurityLogLine {
        SecurityLogLine {
            body: body.to_string(),
            time: Utc::now(),
            ..SecurityLogLine::default()
        }
    }

    #[test]
    fn parses_admin_activity_change_with_resource_ids() {
        let entry = json!({
            "insertId": "gcp-ins-1",
            "timestamp": "2026-10-30T10:00:00.000Z",
            "logName": "projects/acme-prod/logs/cloudaudit.googleapis.com%2Factivity",
            "resource": {
                "type": "gce_instance",
                "labels": {
                    "project_id": "acme-prod",
                    "zone": "us-central1-a",
                    "instance_id": "12345"
                }
            },
            "protoPayload": {
                "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                "serviceName": "iam.googleapis.com",
                "methodName": "google.iam.admin.v1.CreateServiceAccountKey",
                "resourceName": "projects/123456789012/serviceAccounts/deploy@acme-prod.iam.gserviceaccount.com",
                "authenticationInfo": { "principalEmail": "alice@example.com" },
                "requestMetadata": { "callerIp": "203.0.113.7" }
            }
        });

        let events = parse(&line_of(entry));
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.event_uid, "gcp-audit:gcp-ins-1");
        assert_eq!(event.vendor_name, "Google");
        assert_eq!(event.product_name, "Google Cloud Audit Logs");
        assert_eq!(event.class_uid, 6003);
        assert_eq!(event.activity_name, "CreateServiceAccountKey");
        assert_eq!(event.status_name, "Success");
        assert_eq!(event.severity_name, "Informational");
        assert_eq!(event.principal_user, "alice@example.com");
        assert_eq!(event.principal_ip, "203.0.113.7");
        assert_eq!(event.target_host, "acme-prod");
        assert!(event.observables.contains(
            &"//iam.googleapis.com/projects/acme-prod/serviceAccounts/deploy@acme-prod.iam.gserviceaccount.com".to_owned()
        ));
        assert!(event.observables.contains(
            &"//compute.googleapis.com/projects/acme-prod/zones/us-central1-a/instances/12345"
                .to_owned()
        ));
    }

    #[test]
    fn skips_data_access_reads_but_keeps_permission_denied_refusals() {
        let ok_read = json!({
            "insertId": "da-ok",
            "logName": "projects/acme-prod/logs/cloudaudit.googleapis.com%2Fdata_access",
            "protoPayload": {
                "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                "serviceName": "storage.googleapis.com",
                "methodName": "storage.objects.get"
            }
        });
        assert!(parse(&line_of(ok_read)).is_empty());

        let denied = json!({
            "insertId": "da-denied",
            "logName": "projects/acme-prod/logs/cloudaudit.googleapis.com%2Fdata_access",
            "protoPayload": {
                "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                "serviceName": "storage.googleapis.com",
                "methodName": "storage.objects.get",
                "status": { "code": 7, "message": "Permission denied" }
            }
        });
        let events = parse(&line_of(denied));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].status_name, "Failure");
        assert_eq!(events[0].severity_name, "Low");
    }

    #[test]
    fn skips_longrunning_operations_and_workspace_logouts() {
        let lro = json!({
            "insertId": "lro-1",
            "logName": "projects/acme-prod/logs/cloudaudit.googleapis.com%2Factivity",
            "protoPayload": {
                "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                "serviceName": "compute.googleapis.com",
                "methodName": "google.longrunning.Operations.GetOperation"
            }
        });
        assert!(parse(&line_of(lro)).is_empty());

        let logout = json!({
            "insertId": "lo-1",
            "logName": "projects/acme-prod/logs/cloudaudit.googleapis.com%2Fdata_access",
            "protoPayload": {
                "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                "serviceName": "login.googleapis.com",
                "methodName": "google.login.LoginService.logout"
            }
        });
        assert!(parse(&line_of(logout)).is_empty());
    }
}
