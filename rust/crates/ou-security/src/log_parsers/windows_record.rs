//! Windows event record reader (`WindowsEventRecord.ts`):
//! normalizes every transport shape into one [`WindowsEventRecord`]:
//! - OpenTelemetry Collector `windowseventlog` receiver (`kvlistValue` / `kvlist_value` or flat
//!   collector map `{ event_id, provider, event_data, user_data }`),
//! - Shipper JSON: NXLog (`EventID`, `SourceName`, flat fields), Fluent Bit `winevtlog`
//!   (`EventID`, `ProviderName`, positional `StringInserts`), and generic JSON,
//! - Winlogbeat ECS (`winlog.event_id`, `winlog.provider_name`, `winlog.event_data`),
//! - Raw Windows Event XML (`<Event><System>...</System><EventData>...</EventData></Event>`),
//!   parsed with bounded substring scans and XML entity decoding (zero regexes).

use chrono::{DateTime, Utc};
use std::collections::BTreeMap;

use super::helpers::parse_event_time;
use super::js::{js_len, js_lower, js_prefix, js_trim};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::MAX_JSON_LINE_LENGTH;

/// Maximum fields kept per Windows event (`MAX_WINDOWS_EVENT_FIELDS`).
pub const MAX_WINDOWS_EVENT_FIELDS: usize = 200;
/// Maximum length of one Windows field value (`MAX_WINDOWS_FIELD_VALUE_LENGTH`).
pub const MAX_WINDOWS_FIELD_VALUE_LENGTH: usize = 4096;
const MAX_DEPTH: usize = 8;

/// Normalized Windows event record (`WindowsEventRecord`).
#[derive(Debug, Clone, Default)]
pub struct WindowsEventRecord {
    /// Windows Event ID (`1..=65535`).
    pub event_id: u16,
    /// Provider name (e.g. `"Microsoft-Windows-Security-Auditing"`).
    pub provider: String,
    /// Channel name (e.g. `"Security"`).
    pub channel: String,
    /// Computer / hostname.
    pub computer: String,
    /// Event timestamp.
    pub time: Option<DateTime<Utc>>,
    /// Event record ID.
    pub record_id: String,
    /// Event level text or number.
    pub level: String,
    /// Event keywords.
    pub keywords: String,
    /// Rendered message when present.
    pub message: String,
    /// Security user SID.
    pub user_sid: String,
    /// EventData and UserData fields by their Windows field names.
    pub data: BTreeMap<String, String>,
}

const ACCOUNT_THEN_SUBJECT: &[&str] = &[
    "TargetUserName",
    "TargetDomainName",
    "TargetSid",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "PrivilegeList",
];

const GROUP_MEMBER_CHANGE: &[&str] = &[
    "MemberName",
    "MemberSid",
    "TargetUserName",
    "TargetDomainName",
    "TargetSid",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "PrivilegeList",
];

const SUBJECT: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
];

const SCHEDULED_TASK: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "TaskName",
    "TaskContent",
    "ClientProcessStartKey",
    "ClientProcessId",
    "ParentProcessId",
    "RpcCallClientLocality",
    "FQDN",
];

const DEFENDER_DETECTION: &[&str] = &[
    "Product Name",
    "Product Version",
    "Detection ID",
    "Detection Time",
    "Unused",
    "Unused2",
    "Threat ID",
    "Threat Name",
    "Severity ID",
    "Severity Name",
    "Category ID",
    "Category Name",
    "FWLink",
    "Status Code",
    "Status Description",
    "State",
    "Source ID",
    "Source Name",
    "Process Name",
    "Detection User",
    "Unused3",
    "Path",
    "Origin ID",
    "Origin Name",
    "Execution ID",
    "Execution Name",
    "Type ID",
    "Type Name",
    "Pre Execution Status",
    "Action ID",
    "Action Name",
    "Unused4",
    "Error Code",
    "Error Description",
    "Unused5",
    "Post Clean Status",
    "Additional Actions ID",
    "Additional Actions String",
    "Remediation User",
    "Unused6",
    "Security intelligence Version",
    "Engine Version",
];

const SECURITY_4624_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "TargetUserSid",
    "TargetUserName",
    "TargetDomainName",
    "TargetLogonId",
    "LogonType",
    "LogonProcessName",
    "AuthenticationPackageName",
    "WorkstationName",
    "LogonGuid",
    "TransmittedServices",
    "LmPackageName",
    "KeyLength",
    "ProcessId",
    "ProcessName",
    "IpAddress",
    "IpPort",
    "ImpersonationLevel",
    "RestrictedAdminMode",
    "TargetOutboundUserName",
    "TargetOutboundDomainName",
    "VirtualAccount",
    "TargetLinkedLogonId",
    "ElevatedToken",
];
const SECURITY_4625_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "TargetUserSid",
    "TargetUserName",
    "TargetDomainName",
    "Status",
    "FailureReason",
    "SubStatus",
    "LogonType",
    "LogonProcessName",
    "AuthenticationPackageName",
    "WorkstationName",
    "TransmittedServices",
    "LmPackageName",
    "KeyLength",
    "ProcessId",
    "ProcessName",
    "IpAddress",
    "IpPort",
];
const SECURITY_4648_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "LogonGuid",
    "TargetUserName",
    "TargetDomainName",
    "TargetLogonGuid",
    "TargetServerName",
    "TargetInfo",
    "ProcessId",
    "ProcessName",
    "IpAddress",
    "IpPort",
];
const SECURITY_4647_INSERTS: &[&str] = &[
    "TargetUserSid",
    "TargetUserName",
    "TargetDomainName",
    "TargetLogonId",
];
const SECURITY_4662_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "ObjectServer",
    "ObjectType",
    "ObjectName",
    "OperationType",
    "HandleId",
    "AccessList",
    "AccessMask",
    "Properties",
    "AdditionalInfo",
    "AdditionalInfo2",
];
const SECURITY_4688_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "NewProcessId",
    "NewProcessName",
    "TokenElevationType",
    "ProcessId",
    "CommandLine",
    "TargetUserSid",
    "TargetUserName",
    "TargetDomainName",
    "TargetLogonId",
    "ParentProcessName",
    "MandatoryLabel",
];
const SECURITY_4697_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "ServiceName",
    "ServiceFileName",
    "ServiceType",
    "ServiceStartType",
    "ServiceAccount",
];
const SECURITY_4702_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "TaskName",
    "TaskContentNew",
    "ClientProcessStartKey",
    "ClientProcessId",
    "ParentProcessId",
    "RpcCallClientLocality",
    "FQDN",
];
/// A trust added (4706); of one removed (4707) Windows writes the first six.
const SECURITY_4706_INSERTS: &[&str] = &[
    "DomainName",
    "DomainSid",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "TdoType",
    "TdoDirection",
    "TdoAttributes",
    "SidFilteringEnabled",
];
const SECURITY_4716_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "DomainName",
    "DomainSid",
    "TdoType",
    "TdoDirection",
    "TdoAttributes",
    "SidFilteringEnabled",
];
const SECURITY_4719_INSERTS: &[&str] = &[
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "CategoryId",
    "SubcategoryId",
    "SubcategoryGuid",
    "AuditPolicyChanges",
    "ClientProcessId",
    "ClientProcessStartKey",
];
const SECURITY_4720_INSERTS: &[&str] = &[
    "TargetUserName",
    "TargetDomainName",
    "TargetSid",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "PrivilegeList",
    "SamAccountName",
    "DisplayName",
    "UserPrincipalName",
    "HomeDirectory",
    "HomePath",
    "ScriptPath",
    "ProfilePath",
    "UserWorkstations",
    "PasswordLastSet",
    "AccountExpires",
    "PrimaryGroupId",
    "AllowedToDelegateTo",
    "OldUacValue",
    "NewUacValue",
    "UserAccountControl",
    "UserParameters",
    "SidHistory",
    "LogonHours",
];
const SECURITY_4739_INSERTS: &[&str] = &[
    "DomainPolicyChanged",
    "DomainName",
    "DomainSid",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "PrivilegeList",
    "MinPasswordAge",
    "MaxPasswordAge",
    "ForceLogoff",
    "LockoutThreshold",
    "LockoutObservationWindow",
    "LockoutDuration",
    "PasswordProperties",
    "MinPasswordLength",
    "PasswordHistoryLength",
    "MachineAccountQuota",
    "MixedDomainMode",
    "DomainBehaviorVersion",
    "OemInformation",
];
/// Older versions of Windows write fewer: the first eleven, or thirteen.
const SECURITY_4769_INSERTS: &[&str] = &[
    "TargetUserName",
    "TargetDomainName",
    "ServiceName",
    "ServiceSid",
    "TicketOptions",
    "TicketEncryptionType",
    "IpAddress",
    "IpPort",
    "Status",
    "LogonGuid",
    "TransmittedServices",
    "RequestTicketHash",
    "ResponseTicketHash",
    "AccountSupportedEncryptionTypes",
    "AccountAvailableKeys",
    "ServiceSupportedEncryptionTypes",
    "ServiceAvailableKeys",
    "DCSupportedEncryptionTypes",
    "DCAvailableKeys",
    "ClientAdvertizedEncryptionTypes",
    "SessionKeyEncryptionType",
];
const SECURITY_4771_INSERTS: &[&str] = &[
    "TargetUserName",
    "TargetSid",
    "ServiceName",
    "TicketOptions",
    "Status",
    "PreAuthType",
    "IpAddress",
    "IpPort",
    "CertIssuerName",
    "CertSerialNumber",
    "CertThumbprint",
];
const SECURITY_4781_INSERTS: &[&str] = &[
    "OldTargetUserName",
    "NewTargetUserName",
    "TargetDomainName",
    "TargetSid",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "PrivilegeList",
];
const SECURITY_5136_INSERTS: &[&str] = &[
    "OpCorrelationID",
    "AppCorrelationID",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "DSName",
    "DSType",
    "ObjectDN",
    "ObjectGUID",
    "ObjectClass",
    "AttributeLDAPDisplayName",
    "AttributeSyntaxOID",
    "AttributeValue",
    "OperationType",
];
/// An object of the directory deleted (5141); of one created (5137) Windows writes all but the
/// last.
const SECURITY_5141_INSERTS: &[&str] = &[
    "OpCorrelationID",
    "AppCorrelationID",
    "SubjectUserSid",
    "SubjectUserName",
    "SubjectDomainName",
    "SubjectLogonId",
    "DSName",
    "DSType",
    "ObjectDN",
    "ObjectGUID",
    "ObjectClass",
    "TreeDelete",
];
const EVENTLOG_104_INSERTS: &[&str] = &[
    "SubjectUserName",
    "SubjectDomainName",
    "Channel",
    "BackupPath",
];
const SCM_7045_INSERTS: &[&str] = &[
    "ServiceName",
    "ImagePath",
    "ServiceType",
    "StartType",
    "AccountName",
];
const POWERSHELL_4104_INSERTS: &[&str] = &[
    "MessageNumber",
    "MessageTotal",
    "ScriptBlockText",
    "ScriptBlockId",
    "Path",
];
const DEFENDER_5007_INSERTS: &[&str] =
    &["Product Name", "Product Version", "Old Value", "New Value"];
const SYSMON_1_INSERTS: &[&str] = &[
    "RuleName",
    "UtcTime",
    "ProcessGuid",
    "ProcessId",
    "Image",
    "FileVersion",
    "Description",
    "Product",
    "Company",
    "OriginalFileName",
    "CommandLine",
    "CurrentDirectory",
    "User",
    "LogonGuid",
    "LogonId",
    "TerminalSessionId",
    "IntegrityLevel",
    "Hashes",
    "ParentProcessGuid",
    "ParentProcessId",
    "ParentImage",
    "ParentCommandLine",
    "ParentUser",
];
const SYSMON_3_INSERTS: &[&str] = &[
    "RuleName",
    "UtcTime",
    "ProcessGuid",
    "ProcessId",
    "Image",
    "User",
    "Protocol",
    "Initiated",
    "SourceIsIpv6",
    "SourceIp",
    "SourceHostname",
    "SourcePort",
    "SourcePortName",
    "DestinationIsIpv6",
    "DestinationIp",
    "DestinationHostname",
    "DestinationPort",
    "DestinationPortName",
];
const SYSMON_8_INSERTS: &[&str] = &[
    "RuleName",
    "UtcTime",
    "SourceProcessGuid",
    "SourceProcessId",
    "SourceImage",
    "TargetProcessGuid",
    "TargetProcessId",
    "TargetImage",
    "NewThreadId",
    "StartAddress",
    "StartModule",
    "StartFunction",
    "SourceUser",
    "TargetUser",
];
const SYSMON_10_INSERTS: &[&str] = &[
    "RuleName",
    "UtcTime",
    "SourceProcessGUID",
    "SourceProcessId",
    "SourceThreadId",
    "SourceImage",
    "TargetProcessGUID",
    "TargetProcessId",
    "TargetImage",
    "GrantedAccess",
    "CallTrace",
    "SourceUser",
    "TargetUser",
];
const SYSMON_11_INSERTS: &[&str] = &[
    "RuleName",
    "UtcTime",
    "ProcessGuid",
    "ProcessId",
    "Image",
    "TargetFilename",
    "CreationUtcTime",
    "User",
];
const SYSMON_13_INSERTS: &[&str] = &[
    "RuleName",
    "EventType",
    "UtcTime",
    "ProcessGuid",
    "ProcessId",
    "Image",
    "TargetObject",
    "Details",
    "User",
];
const SYSMON_22_INSERTS: &[&str] = &[
    "RuleName",
    "UtcTime",
    "ProcessGuid",
    "ProcessId",
    "QueryName",
    "QueryStatus",
    "QueryResults",
    "Image",
    "User",
];

/// Positional field names for Fluent Bit `winevtlog` `StringInserts` (`getStringInsertNames`).
pub fn get_string_insert_names(
    provider: &str,
    event_id: u16,
    insert_count: usize,
) -> &'static [&'static str] {
    let lower = js_lower(js_trim(provider));
    let (names, min_count): (&'static [&'static str], usize) = match (lower.as_str(), event_id) {
        ("microsoft-windows-security-auditing", 4624) => (SECURITY_4624_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4625) => (SECURITY_4625_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4647) => (SECURITY_4647_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4662) => (SECURITY_4662_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4688) => (SECURITY_4688_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4648) => (SECURITY_4648_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4697) => (SECURITY_4697_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4698..=4701) => (SCHEDULED_TASK, 1),
        ("microsoft-windows-security-auditing", 4702) => (SECURITY_4702_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4706 | 4707) => (SECURITY_4706_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4716) => (SECURITY_4716_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4719) => (SECURITY_4719_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4720) => (SECURITY_4720_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4722 | 4723 | 4724 | 4725 | 4726 | 4740 | 4767) => {
            (ACCOUNT_THEN_SUBJECT, 1)
        }
        ("microsoft-windows-security-auditing", 4728 | 4729 | 4732 | 4733 | 4756 | 4757) => {
            (GROUP_MEMBER_CHANGE, 1)
        }
        ("microsoft-windows-security-auditing", 4739) => (SECURITY_4739_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4769) => (SECURITY_4769_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4771) => (SECURITY_4771_INSERTS, 1),
        ("microsoft-windows-security-auditing", 4781) => (SECURITY_4781_INSERTS, 1),
        ("microsoft-windows-security-auditing", 5136) => (SECURITY_5136_INSERTS, 1),
        ("microsoft-windows-security-auditing", 5137 | 5141) => (SECURITY_5141_INSERTS, 1),
        ("microsoft-windows-eventlog", 1102) => (SUBJECT, 1),
        ("microsoft-windows-eventlog", 104) => (EVENTLOG_104_INSERTS, 1),
        ("service control manager", 7045) => (SCM_7045_INSERTS, 1),
        ("microsoft-windows-powershell", 4104) => (POWERSHELL_4104_INSERTS, 1),
        ("microsoft-windows-windows defender", 1116..=1119) => (DEFENDER_DETECTION, 1),
        ("microsoft-windows-windows defender", 5007) => (DEFENDER_5007_INSERTS, 1),
        // Sysmon 10+ (schema 4.21+) gained OriginalFileName in the middle; fewer than 22 stays paramN.
        ("microsoft-windows-sysmon", 1) => (SYSMON_1_INSERTS, 22),
        ("microsoft-windows-sysmon", 3) => (SYSMON_3_INSERTS, 1),
        ("microsoft-windows-sysmon", 8) => (SYSMON_8_INSERTS, 1),
        ("microsoft-windows-sysmon", 10) => (SYSMON_10_INSERTS, 1),
        ("microsoft-windows-sysmon", 11) => (SYSMON_11_INSERTS, 1),
        ("microsoft-windows-sysmon", 13) => (SYSMON_13_INSERTS, 1),
        ("microsoft-windows-sysmon", 22) => (SYSMON_22_INSERTS, 1),
        _ => return &[],
    };
    if insert_count < min_count {
        &[]
    } else {
        names
    }
}

fn cap(value: &str) -> String {
    if js_len(value) > MAX_WINDOWS_FIELD_VALUE_LENGTH {
        js_prefix(value, MAX_WINDOWS_FIELD_VALUE_LENGTH).to_owned()
    } else {
        value.to_owned()
    }
}

fn as_object(value: Option<&JsValue>) -> Option<&JsObject> {
    match value {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    }
}

fn scalar_text(value: Option<&JsValue>) -> String {
    match value {
        Some(JsValue::String(s)) => s.clone(),
        Some(JsValue::Number(n)) if n.is_finite() => js_to_string(&JsValue::Number(*n)),
        Some(JsValue::Bool(b)) => if *b { "true" } else { "false" }.to_owned(),
        _ => String::new(),
    }
}

fn first_text(object: &JsObject, keys: &[&str]) -> String {
    for &key in keys {
        let raw = scalar_text(object.get(key));
        let text = js_trim(&raw);
        if !text.is_empty() {
            return text.to_owned();
        }
    }
    String::new()
}

fn read_event_id(value: Option<&JsValue>) -> u16 {
    let raw = scalar_text(value);
    let text = js_trim(&raw);
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    text.parse::<u16>().unwrap_or(0)
}

/// `readOtlpAnyValue`: unwraps an OTLP AnyValue JSON wrapper (`stringValue`, `intValue`,
/// `kvlistValue`, `arrayValue`, snake_case or camelCase) up to `MAX_DEPTH`.
pub fn read_otlp_any_value(value: Option<&JsValue>, depth: usize) -> JsValue {
    let Some(wrapper) = as_object(value) else {
        return JsValue::Null;
    };
    if depth > MAX_DEPTH {
        return JsValue::Null;
    }
    for key in [
        "stringValue",
        "string_value",
        "intValue",
        "int_value",
        "doubleValue",
        "double_value",
        "boolValue",
        "bool_value",
    ] {
        if let Some(v) = wrapper.get(key) {
            return JsValue::String(scalar_text(Some(v)));
        }
    }
    if let Some(kvlist) =
        as_object(wrapper.get("kvlistValue")).or_else(|| as_object(wrapper.get("kvlist_value")))
    {
        let mut result = JsObject::default();
        if let Some(JsValue::Array(values)) = kvlist.get("values") {
            for entry in values.iter().take(MAX_WINDOWS_EVENT_FIELDS * 2) {
                let Some(pair) = as_object(Some(entry)) else {
                    continue;
                };
                let key = scalar_text(pair.get("key"));
                if key == "__proto__" {
                    continue;
                }
                result.insert(key, read_otlp_any_value(pair.get("value"), depth + 1));
            }
        }
        return JsValue::Object(result);
    }
    if let Some(array) =
        as_object(wrapper.get("arrayValue")).or_else(|| as_object(wrapper.get("array_value")))
    {
        let out = match array.get("values") {
            Some(JsValue::Array(values)) => values
                .iter()
                .take(MAX_WINDOWS_EVENT_FIELDS)
                .map(|item| read_otlp_any_value(Some(item), depth + 1))
                .collect(),
            _ => Vec::new(),
        };
        return JsValue::Array(out);
    }
    JsValue::Null
}

fn add_field_str(data: &mut BTreeMap<String, String>, name: &str, value: &str) {
    let key = js_trim(name);
    if key.is_empty()
        || key == "__proto__"
        || data.len() >= MAX_WINDOWS_EVENT_FIELDS
        || data.contains_key(key)
    {
        return;
    }
    data.insert(key.to_owned(), cap(value));
}

fn add_field(data: &mut BTreeMap<String, String>, name: &str, value: Option<&JsValue>) {
    let text = scalar_text(value);
    add_field_str(data, name, &text);
}

fn read_collector_event_data(event_data: Option<&JsValue>, data: &mut BTreeMap<String, String>) {
    let Some(object) = as_object(event_data) else {
        return;
    };
    if let Some(JsValue::Array(list)) = object.get("data") {
        let mut anonymous = 1usize;
        for item in list.iter().take(MAX_WINDOWS_EVENT_FIELDS) {
            if let Some(field) = as_object(Some(item)) {
                for (name, val) in field.iter() {
                    if !name.is_empty() {
                        add_field(data, &name, Some(val));
                    } else {
                        add_field(data, &format!("param{anonymous}"), Some(val));
                        anonymous += 1;
                    }
                }
            } else {
                add_field(data, &format!("param{anonymous}"), Some(item));
                anonymous += 1;
            }
        }
    }
    for (name, val) in object.iter() {
        if matches!(name.as_str(), "data" | "binary" | "name") {
            continue;
        }
        add_field(data, &name, Some(val));
    }
}

fn read_collector_user_data(user_data: Option<&JsValue>, data: &mut BTreeMap<String, String>) {
    let Some(fields) = as_object(user_data).and_then(|u| as_object(u.get("data"))) else {
        return;
    };
    for (name, val) in fields.iter() {
        add_field(data, &name, Some(val));
    }
}

fn keywords_text(value: Option<&JsValue>) -> String {
    if let Some(JsValue::Array(arr)) = value {
        return arr
            .iter()
            .map(|item| scalar_text(Some(item)))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
    }
    scalar_text(value)
}

fn from_collector_map(body: &JsObject) -> Option<WindowsEventRecord> {
    let event_id_val = body.get("event_id");
    let event_id = read_event_id(
        as_object(event_id_val)
            .and_then(|o| o.get("id"))
            .or(event_id_val),
    );
    let provider_val = body.get("provider");
    let provider = {
        let nested = as_object(provider_val)
            .map(|o| js_trim(&scalar_text(o.get("name"))).to_owned())
            .unwrap_or_default();
        if !nested.is_empty() {
            nested
        } else {
            js_trim(&scalar_text(provider_val)).to_owned()
        }
    };
    if event_id == 0 || provider.is_empty() {
        return None;
    }

    let mut data = BTreeMap::new();
    read_collector_event_data(body.get("event_data"), &mut data);
    read_collector_user_data(body.get("user_data"), &mut data);

    let system_time = scalar_text(body.get("system_time"));
    let time = if system_time.is_empty() {
        None
    } else {
        parse_event_time(Some(&JsValue::String(system_time)))
    };

    Some(WindowsEventRecord {
        event_id,
        provider,
        channel: js_trim(&scalar_text(body.get("channel"))).to_owned(),
        computer: js_trim(&scalar_text(body.get("computer"))).to_owned(),
        time,
        record_id: js_trim(&scalar_text(body.get("record_id"))).to_owned(),
        level: js_trim(&scalar_text(body.get("level"))).to_owned(),
        keywords: keywords_text(body.get("keywords")),
        message: scalar_text(body.get("message")),
        user_sid: as_object(body.get("security"))
            .map(|sec| js_trim(&scalar_text(sec.get("user_id"))).to_owned())
            .unwrap_or_default(),
        data,
    })
}

const SHIPPER_SYSTEM_KEYS: &[&str] = &[
    "EventTime",
    "EventReceivedTime",
    "Hostname",
    "Keywords",
    "EventType",
    "SeverityValue",
    "Severity",
    "EventID",
    "SourceName",
    "ProviderGuid",
    "Version",
    "Task",
    "OpcodeValue",
    "Opcode",
    "RecordNumber",
    "ProcessID",
    "ThreadID",
    "Channel",
    "Message",
    "Category",
    "AccountName",
    "AccountType",
    "Domain",
    "UserID",
    "SourceModuleName",
    "SourceModuleType",
    "ProviderName",
    "Qualifiers",
    "Level",
    "TimeCreated",
    "EventRecordID",
    "ActivityID",
    "RelatedActivityID",
    "Computer",
    "StringInserts",
    "@timestamp",
    "@metadata",
    "timestamp",
    "host",
    "EventId",
    "eventId",
    "Provider",
    "Provider_Name",
    "providerName",
    "ComputerName",
    "LevelText",
    "UserSID",
    "EventData",
    "UserData",
    "event_data",
    "user_data",
];

fn from_shipper_json(body: &JsObject) -> Option<WindowsEventRecord> {
    let event_id = read_event_id(
        body.get("EventID")
            .or_else(|| body.get("EventId"))
            .or_else(|| body.get("eventId")),
    );
    let provider = {
        let direct = first_text(
            body,
            &[
                "ProviderName",
                "SourceName",
                "Provider_Name",
                "providerName",
            ],
        );
        if !direct.is_empty() {
            direct
        } else {
            let nested = as_object(body.get("Provider"))
                .map(|p| js_trim(&scalar_text(p.get("Name"))).to_owned())
                .unwrap_or_default();
            if !nested.is_empty() {
                nested
            } else {
                js_trim(&scalar_text(body.get("Provider"))).to_owned()
            }
        }
    };
    if event_id == 0 || provider.is_empty() {
        return None;
    }

    let mut data = BTreeMap::new();
    if let Some(event_data) = body.get("EventData").or_else(|| body.get("event_data")) {
        read_collector_event_data(Some(event_data), &mut data);
    }
    if let Some(user_data) =
        as_object(body.get("UserData")).or_else(|| as_object(body.get("user_data")))
    {
        for (name, val) in user_data.iter() {
            if let Some(inner) = as_object(Some(val)) {
                for (field, inner_val) in inner.iter() {
                    add_field(&mut data, &field, Some(inner_val));
                }
            } else {
                add_field(&mut data, &name, Some(val));
            }
        }
    }
    if let Some(JsValue::Array(inserts)) = body.get("StringInserts") {
        let names = get_string_insert_names(&provider, event_id, inserts.len());
        for (idx, value) in inserts.iter().take(MAX_WINDOWS_EVENT_FIELDS).enumerate() {
            let key = names
                .get(idx)
                .map(|s| (*s).to_owned())
                .unwrap_or_else(|| format!("param{}", idx + 1));
            add_field(&mut data, &key, Some(value));
        }
    }
    for (key, value) in body.iter() {
        if SHIPPER_SYSTEM_KEYS.contains(&key.as_str()) {
            continue;
        }
        if matches!(
            value,
            JsValue::Null | JsValue::Array(_) | JsValue::Object(_)
        ) {
            continue;
        }
        add_field(&mut data, &key, Some(value));
    }

    let time_str = first_text(
        body,
        &["TimeCreated", "EventTime", "@timestamp", "timestamp"],
    );
    let time = if time_str.is_empty() {
        None
    } else {
        parse_event_time(Some(&JsValue::String(time_str)))
    };

    Some(WindowsEventRecord {
        event_id,
        provider,
        channel: first_text(body, &["Channel", "channel"]),
        computer: first_text(body, &["Computer", "Hostname", "ComputerName"]),
        time,
        record_id: first_text(body, &["EventRecordID", "RecordNumber"]),
        level: first_text(body, &["Level", "Severity", "LevelText"]),
        keywords: keywords_text(body.get("Keywords")),
        message: scalar_text(body.get("Message")),
        user_sid: first_text(body, &["UserID", "UserSID"]),
        data,
    })
}

fn from_winlogbeat(body: &JsObject) -> Option<WindowsEventRecord> {
    let winlog = as_object(body.get("winlog"))?;
    let event_id = read_event_id(winlog.get("event_id"));
    let provider = js_trim(&scalar_text(winlog.get("provider_name"))).to_owned();
    if event_id == 0 || provider.is_empty() {
        return None;
    }

    let mut data = BTreeMap::new();
    for fields in [
        as_object(winlog.get("event_data")),
        as_object(winlog.get("user_data")),
    ]
    .into_iter()
    .flatten()
    {
        for (name, val) in fields.iter() {
            add_field(&mut data, &name, Some(val));
        }
    }

    let ts = scalar_text(body.get("@timestamp"));
    let time = if ts.is_empty() {
        None
    } else {
        parse_event_time(Some(&JsValue::String(ts)))
    };

    Some(WindowsEventRecord {
        event_id,
        provider,
        channel: js_trim(&scalar_text(winlog.get("channel"))).to_owned(),
        computer: js_trim(&scalar_text(winlog.get("computer_name"))).to_owned(),
        time,
        record_id: js_trim(&scalar_text(winlog.get("record_id"))).to_owned(),
        level: as_object(body.get("log"))
            .map(|l| js_trim(&scalar_text(l.get("level"))).to_owned())
            .unwrap_or_default(),
        keywords: keywords_text(winlog.get("keywords")),
        message: scalar_text(body.get("message")),
        user_sid: as_object(winlog.get("user"))
            .map(|u| js_trim(&scalar_text(u.get("identifier"))).to_owned())
            .unwrap_or_default(),
        data,
    })
}

// ---------- XML reader ----------

/// The longest entity that is decoded, from its `&` to its `;`.
const MAX_XML_ENTITY_LENGTH: usize = 11;

/// `decodeXmlText`: decodes the five named XML entities and decimal/hex numeric entities.
pub fn decode_xml_text(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < text.len() {
        let Some(rel_amp) = text[index..].find('&') else {
            output.push_str(&text[index..]);
            break;
        };
        let amp = index + rel_amp;
        output.push_str(&text[index..amp]);
        let mut nearest = text[amp..].bytes().take(MAX_XML_ENTITY_LENGTH);
        let Some(rel_semi) = nearest.position(|byte| byte == b';') else {
            output.push('&');
            index = amp + 1;
            continue;
        };
        let semi = amp + rel_semi;
        let entity = &text[amp..=semi];
        match entity {
            "&amp;" => output.push('&'),
            "&lt;" => output.push('<'),
            "&gt;" => output.push('>'),
            "&quot;" => output.push('"'),
            "&apos;" => output.push('\''),
            _ if entity.starts_with("&#") => {
                let is_hex = matches!(entity.as_bytes().get(2), Some(b'x' | b'X'));
                let digits = &entity[if is_hex { 3 } else { 2 }..entity.len() - 1];
                let parsed = u32::from_str_radix(digits, if is_hex { 16 } else { 10 })
                    .ok()
                    .filter(|&c| c > 0)
                    .and_then(char::from_u32);
                match parsed {
                    Some(ch) => output.push(ch),
                    None => output.push_str(entity),
                }
            }
            _ => output.push_str(entity),
        }
        index = semi + 1;
    }
    output
}

fn find_in(xml: &str, needle: &str, from: usize, until: usize) -> Option<usize> {
    let slice = xml.get(from..until)?;
    slice.find(needle).map(|rel| from + rel)
}

fn xml_element_text(xml: &str, tag: &str, from: usize, until: usize) -> Option<String> {
    let open_marker = format!("<{tag}");
    let open = find_in(xml, &open_marker, from, until)?;
    let after_byte = *xml.as_bytes().get(open + open_marker.len())?;
    if !matches!(after_byte, b'>' | b' ' | b'/') {
        return None;
    }
    let close = find_in(xml, ">", open, until)?;
    if xml.as_bytes().get(close.saturating_sub(1)) == Some(&b'/') {
        return Some(String::new());
    }
    let end_marker = format!("</{tag}>");
    let end = xml
        .get(close..until)?
        .find(&end_marker)
        .map(|rel| close + rel)?;
    Some(decode_xml_text(&xml[close + 1..end]))
}

fn xml_attribute(tag_text: &str, name: &str) -> String {
    for quote in ['\'', '"'] {
        let marker = format!("{name}={quote}");
        let Some(at) = tag_text.find(&marker) else {
            continue;
        };
        if at > 0 && !matches!(tag_text.as_bytes()[at - 1], b' ' | b'\t' | b'\n') {
            continue;
        }
        let start = at + marker.len();
        if let Some(rel_end) = tag_text[start..].find(quote) {
            return decode_xml_text(&tag_text[start..start + rel_end]);
        }
        return String::new();
    }
    String::new()
}

fn xml_opening_tag<'a>(xml: &'a str, tag: &str, from: usize, until: usize) -> &'a str {
    let open_marker = format!("<{tag}");
    let Some(open) = find_in(xml, &open_marker, from, until) else {
        return "";
    };
    let Some(close) = find_in(xml, ">", open, until.min(xml.len())) else {
        return "";
    };
    &xml[open..=close]
}

fn read_xml_event_data(xml: &str, start: usize, end: usize, data: &mut BTreeMap<String, String>) {
    let mut index = start;
    let mut anonymous = 1usize;
    while index < end && data.len() < MAX_WINDOWS_EVENT_FIELDS {
        let Some(open) = find_in(xml, "<Data", index, end) else {
            return;
        };
        let Some(tag_end) = find_in(xml, ">", open, end) else {
            return;
        };
        let tag_text = &xml[open..=tag_end];
        let name = xml_attribute(tag_text, "Name");
        let (value, next) = if xml.as_bytes().get(tag_end.saturating_sub(1)) == Some(&b'/') {
            (String::new(), tag_end + 1)
        } else {
            let Some(close) = find_in(xml, "</Data>", tag_end, end) else {
                return;
            };
            (
                decode_xml_text(&xml[tag_end + 1..close]),
                close + "</Data>".len(),
            )
        };
        if !name.is_empty() {
            add_field_str(data, &name, &value);
        } else {
            add_field_str(data, &format!("param{anonymous}"), &value);
            anonymous += 1;
        }
        index = next;
    }
}

fn read_xml_user_data(xml: &str, start: usize, end: usize, data: &mut BTreeMap<String, String>) {
    let Some(wrapper_open) = find_in(xml, "<", start, end) else {
        return;
    };
    let Some(wrapper_close) = find_in(xml, ">", wrapper_open, end) else {
        return;
    };
    let mut index = wrapper_close + 1;
    while index < end && data.len() < MAX_WINDOWS_EVENT_FIELDS {
        let Some(open) = find_in(xml, "<", index, end) else {
            return;
        };
        if xml.as_bytes().get(open + 1) == Some(&b'/') {
            return;
        }
        let Some(tag_end) = find_in(xml, ">", open, end) else {
            return;
        };
        let mut name_end = open + 1;
        while name_end < tag_end && !matches!(xml.as_bytes()[name_end], b' ' | b'/') {
            name_end += 1;
        }
        let name = &xml[open + 1..name_end];
        if xml.as_bytes().get(tag_end.saturating_sub(1)) == Some(&b'/') {
            add_field_str(data, name, "");
            index = tag_end + 1;
            continue;
        }
        let close_marker = format!("</{name}>");
        let Some(close) = find_in(xml, &close_marker, tag_end, end) else {
            return;
        };
        add_field_str(data, name, &decode_xml_text(&xml[tag_end + 1..close]));
        index = close + close_marker.len();
    }
}

fn from_xml(xml: &str) -> Option<WindowsEventRecord> {
    let system_start = xml.find("<System")?;
    let system_end = xml.find("</System>")?;
    if system_end < system_start {
        return None;
    }
    let provider_tag = xml_opening_tag(xml, "Provider", system_start, system_end);
    let provider = xml_attribute(provider_tag, "Name");
    let event_id_str =
        xml_element_text(xml, "EventID", system_start, system_end).unwrap_or_default();
    let event_id = read_event_id(Some(&JsValue::String(event_id_str)));
    if event_id == 0 || provider.is_empty() {
        return None;
    }

    let time_tag = xml_opening_tag(xml, "TimeCreated", system_start, system_end);
    let security_tag = xml_opening_tag(xml, "Security", system_start, system_end);
    let mut data = BTreeMap::new();

    if let (Some(ed_start), Some(ed_end)) = (
        find_in(xml, "<EventData", system_end, xml.len()),
        find_in(xml, "</EventData>", system_end, xml.len()),
    ) {
        if ed_end > ed_start {
            read_xml_event_data(xml, ed_start, ed_end, &mut data);
        }
    }
    if let (Some(ud_start), Some(ud_end)) = (
        find_in(xml, "<UserData>", system_end, xml.len()),
        find_in(xml, "</UserData>", system_end, xml.len()),
    ) {
        if ud_end > ud_start {
            read_xml_user_data(xml, ud_start + "<UserData>".len(), ud_end, &mut data);
        }
    }

    let message = find_in(xml, "<RenderingInfo", system_end, xml.len())
        .and_then(|start| xml_element_text(xml, "Message", start, xml.len()))
        .unwrap_or_default();

    let system_time = xml_attribute(time_tag, "SystemTime");
    let time = if system_time.is_empty() {
        None
    } else {
        parse_event_time(Some(&JsValue::String(system_time)))
    };

    Some(WindowsEventRecord {
        event_id,
        provider,
        channel: js_trim(
            &xml_element_text(xml, "Channel", system_start, system_end).unwrap_or_default(),
        )
        .to_owned(),
        computer: js_trim(
            &xml_element_text(xml, "Computer", system_start, system_end).unwrap_or_default(),
        )
        .to_owned(),
        time,
        record_id: js_trim(
            &xml_element_text(xml, "EventRecordID", system_start, system_end).unwrap_or_default(),
        )
        .to_owned(),
        level: js_trim(
            &xml_element_text(xml, "Level", system_start, system_end).unwrap_or_default(),
        )
        .to_owned(),
        keywords: js_trim(
            &xml_element_text(xml, "Keywords", system_start, system_end).unwrap_or_default(),
        )
        .to_owned(),
        message,
        user_sid: xml_attribute(security_tag, "UserID"),
        data,
    })
}

/// `readWindowsEventRecord`: parses any supported Windows event log encoding into a
/// [`WindowsEventRecord`].
pub fn read_windows_event_record(body: &str) -> Option<WindowsEventRecord> {
    let text = js_trim(body);
    if text.is_empty() || js_len(text) > MAX_JSON_LINE_LENGTH {
        return None;
    }
    if text.starts_with("<Event") {
        return from_xml(text);
    }
    if !text.starts_with('{') {
        return None;
    }
    let JsValue::Object(object) = parse_json(text)? else {
        return None;
    };
    if object.get("kvlistValue").is_some() || object.get("kvlist_value").is_some() {
        let JsValue::Object(map) = read_otlp_any_value(Some(&JsValue::Object(object)), 0) else {
            return None;
        };
        return from_collector_map(&map);
    }
    if object.get("event_id").is_some() && object.get("provider").is_some() {
        return from_collector_map(&object);
    }
    if object.get("winlog").is_some() {
        return from_winlogbeat(&object);
    }
    from_shipper_json(&object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_of_an_event_is_read_once_from_start_to_end() {
        assert_eq!(
            decode_xml_text("&amp;&lt;&gt;&quot;&apos;&#65;&#x42; & b; &nbsp; &#0; &a_long_name;"),
            "&<>\"'AB & b; &nbsp; &#0; &a_long_name;"
        );
        assert_eq!(
            decode_xml_text("&#x010FFFF;&#x0010FFFF;"),
            "\u{10FFFF}&#x0010FFFF;"
        );
        let text = "&".repeat(8 << 20);
        assert!(decode_xml_text(&text) == text);
    }

    #[test]
    fn reads_otlp_kvlist_xml_winlogbeat_and_fluentbit_string_inserts() {
        let otlp = r#"{"kvlistValue":{"values":[{"key":"event_id","value":{"kvlistValue":{"values":[{"key":"id","value":{"intValue":"4625"}}]}}},{"key":"provider","value":{"kvlistValue":{"values":[{"key":"name","value":{"stringValue":"Microsoft-Windows-Security-Auditing"}}]}}},{"key":"computer","value":{"stringValue":"DC01"}},{"key":"event_data","value":{"kvlistValue":{"values":[{"key":"TargetUserName","value":{"stringValue":"alice"}},{"key":"IpAddress","value":{"stringValue":"203.0.113.9"}}]}}}]}}"#;
        let rec = read_windows_event_record(otlp);
        assert!(rec.is_some());
        if let Some(rec) = rec {
            assert_eq!(rec.event_id, 4625);
            assert_eq!(rec.computer, "DC01");
            assert_eq!(
                rec.data.get("TargetUserName").map(String::as_str),
                Some("alice")
            );
        }

        let xml = r#"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Eventlog'/><EventID>1102</EventID><Computer>WIN-01</Computer></System><UserData><LogFileCleared><SubjectUserName>admin &amp; co</SubjectUserName></LogFileCleared></UserData></Event>"#;
        let xml_rec = read_windows_event_record(xml);
        assert!(xml_rec.is_some());
        if let Some(rec) = xml_rec {
            assert_eq!(rec.event_id, 1102);
            assert_eq!(
                rec.data.get("SubjectUserName").map(String::as_str),
                Some("admin & co")
            );
        }

        let fluent = r#"{"EventID":7045,"ProviderName":"Service Control Manager","Computer":"SRV-1","StringInserts":["EvilSvc","C:\\temp\\evil.exe","0x10","2","LocalSystem"]}"#;
        let fl_rec = read_windows_event_record(fluent);
        assert!(fl_rec.is_some());
        if let Some(rec) = fl_rec {
            assert_eq!(
                rec.data.get("ServiceName").map(String::as_str),
                Some("EvilSvc")
            );
            assert_eq!(
                rec.data.get("ImagePath").map(String::as_str),
                Some(r"C:\temp\evil.exe")
            );
        }
    }
}
