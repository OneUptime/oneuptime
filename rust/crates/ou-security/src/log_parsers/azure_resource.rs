//! Azure resource audit log parser (`AzureResourceLogParser.ts`, `#10110`):
//! - Azure Key Vault (`AuditEvent`): refusals (401 with caller & non-Authentication, 403),
//!   secret reads (`SecretGet`, `SecretGetDeleted`), deletes, purges, backups, access policy
//!   changes, and modifications.
//! - Azure Storage (`StorageRead`, `StorageWrite`, `StorageDelete`): 401/403/`PublicAccessNotPermitted`
//!   refusals, non-static-website anonymous access, ACL changes, container/share/queue/table whole
//!   deletes, and SAS writes/deletes (never CORS preflights or ordinary SAS reads).
//! - Azure SQL (`SQLSecurityAuditEvents`): failed sign-ins, non-pooled sign-ins, permission/password/
//!   principal changes, and failed non-batch permission checks.

use sha2::{Digest, Sha256};
use std::collections::HashMap;

use super::azure_activity::{read_azure_records, subscription_of};
use super::cloud_audit_resources::read_azure_resource_log_resource_ids;
use super::format::SecurityLogFormat;
use super::helpers::{flatten_payload, get_azure_resource_id_key, parse_event_time};
use super::js::{js_len, js_lower, js_trim};
use super::json::{js_to_string, JsObject, JsValue};
use super::log_line::{
    bound_attributes, build_log_security_event, read_remote_ip_address, LogSecurityEventInput,
    SecurityLogLine, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use super::SecurityLogPrefilterGroup;
use crate::normalized_event::NormalizedEvent;
use crate::record_reading::SecurityRecordReading;

const AUTHENTICATION: i32 = 3002;
const API_ACTIVITY: i32 = 6003;

/// Product name stamped on Azure Key Vault events (`AZURE_KEY_VAULT_PRODUCT_NAME`).
pub const AZURE_KEY_VAULT_PRODUCT_NAME: &str = "Azure Key Vault";
/// Product name stamped on Azure Storage events (`AZURE_STORAGE_PRODUCT_NAME`).
pub const AZURE_STORAGE_PRODUCT_NAME: &str = "Azure Storage";
/// Product name stamped on Azure SQL events (`AZURE_SQL_PRODUCT_NAME`).
pub const AZURE_SQL_PRODUCT_NAME: &str = "Azure SQL";

/// The products Azure resource audit log events carry (`AZURE_RESOURCE_LOG_PRODUCT_NAMES`).
pub const AZURE_RESOURCE_LOG_PRODUCT_NAMES: [&str; 3] = [
    AZURE_KEY_VAULT_PRODUCT_NAME,
    AZURE_STORAGE_PRODUCT_NAME,
    AZURE_SQL_PRODUCT_NAME,
];

/// Which of the three Azure resource audit log services a record belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AzureResourceLogService {
    /// Azure Key Vault (`key-vault`).
    KeyVault,
    /// Azure Storage (`storage`).
    Storage,
    /// Azure SQL (`sql`).
    Sql,
}

impl AzureResourceLogService {
    fn uid_prefix(self) -> &'static str {
        match self {
            Self::KeyVault => "azure-keyvault",
            Self::Storage => "azure-storage",
            Self::Sql => "azure-sql",
        }
    }

    fn product_name(self) -> &'static str {
        match self {
            Self::KeyVault => AZURE_KEY_VAULT_PRODUCT_NAME,
            Self::Storage => AZURE_STORAGE_PRODUCT_NAME,
            Self::Sql => AZURE_SQL_PRODUCT_NAME,
        }
    }
}

/// Key Vault diagnostic category, lowercase.
pub const AZURE_KEY_VAULT_AUDIT_CATEGORY: &str = "auditevent";
/// Storage diagnostic categories, lowercase.
pub const AZURE_STORAGE_CATEGORIES: &[&str] = &["storageread", "storagewrite", "storagedelete"];
/// Azure SQL audit diagnostic category, lowercase.
pub const AZURE_SQL_AUDIT_CATEGORY: &str = "sqlsecurityauditevents";
/// Resource ID marker identifying an Azure Key Vault.
pub const AZURE_KEY_VAULT_ID_MARKER: &str = "/providers/microsoft.keyvault/vaults/";

// ---------- reading helpers ----------

fn text(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null | JsValue::Array(_) | JsValue::Object(_)) => String::new(),
        Some(scalar) => js_trim(&js_to_string(scalar)).to_owned(),
    }
}

fn as_object(value: Option<&JsValue>) -> Option<&JsObject> {
    match value {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    }
}

/// Case-insensitive field lookup matching Node's `field(record, name)`.
fn field<'a>(record: &'a JsObject, name: &str) -> Option<&'a JsValue> {
    if let Some(value) = record.get(name) {
        return Some(value);
    }
    for (key, value) in record.iter() {
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

fn status_number(value: Option<&JsValue>) -> u16 {
    let candidate = text(value);
    if candidate.is_empty() || candidate.len() > 3 || !candidate.bytes().all(|b| b.is_ascii_digit())
    {
        return 0;
    }
    candidate.parse::<u16>().unwrap_or(0)
}

fn is_served(status: u16) -> bool {
    (200..400).contains(&status)
}

/// `readAzureCallerAddress`: bare IP (Key Vault) or IP with port (Storage: `"192.0.2.10:52314"`,
/// `"[2001:db8::1]:443"`).
pub fn read_azure_caller_address(value: &str) -> String {
    let candidate = js_trim(value);
    if candidate.is_empty() || js_len(candidate) > 80 {
        return String::new();
    }
    let bare = read_remote_ip_address(candidate);
    if !bare.is_empty() {
        return bare;
    }
    if candidate.starts_with('[') {
        if let Some(end) = candidate.find(']') {
            if end > 1 {
                return read_remote_ip_address(&candidate[1..end]);
            }
        }
        return String::new();
    }
    if let Some(colon) = candidate.rfind(':') {
        if colon > 0 && candidate.find(':') == Some(colon) {
            return read_remote_ip_address(&candidate[..colon]);
        }
    }
    String::new()
}

fn name_of(resource_id: &str) -> &str {
    let trimmed = resource_id.strip_suffix('/').unwrap_or(resource_id);
    match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn segment_after(resource_id: &str, marker: &str) -> String {
    let lower = js_lower(resource_id);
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

fn category_of(record: &JsObject) -> String {
    js_lower(&text(field(record, "category")))
}

fn resource_id_of(record: &JsObject) -> String {
    text(field(record, "resourceId"))
}

/// `getAzureResourceLogService`: classifies a diagnostic record into Key Vault, Storage, or SQL.
pub fn get_azure_resource_log_service(record: &JsObject) -> Option<AzureResourceLogService> {
    let category = category_of(record);
    if category == AZURE_KEY_VAULT_AUDIT_CATEGORY {
        let key = get_azure_resource_id_key(&resource_id_of(record)).unwrap_or_default();
        return key
            .contains(AZURE_KEY_VAULT_ID_MARKER)
            .then_some(AzureResourceLogService::KeyVault);
    }
    if AZURE_STORAGE_CATEGORIES.contains(&category.as_str()) {
        return Some(AzureResourceLogService::Storage);
    }
    if category == AZURE_SQL_AUDIT_CATEGORY {
        return Some(AzureResourceLogService::Sql);
    }
    None
}

/// `isAzureResourceLogRecord`.
pub fn is_azure_resource_log_record(record: &JsObject) -> bool {
    get_azure_resource_log_service(record).is_some()
}

// ---------- deterministic record UID ----------

fn uid_of(service: AzureResourceLogService, parts: &[String]) -> String {
    let serialized = serde_json::to_string(parts).unwrap_or_default();
    let digest = format!("{:x}", Sha256::digest(serialized.as_bytes()));
    format!("{}:{}", service.uid_prefix(), &digest[..40])
}

/// `getAzureResourceLogRecordUid`: deterministic cross-source UID for deduplication.
pub fn get_azure_resource_log_record_uid(record: &JsObject) -> String {
    let Some(service) = get_azure_resource_log_service(record) else {
        return String::new();
    };
    let resource_id = resource_id_of(record);
    let resource_key = get_azure_resource_id_key(&resource_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| js_lower(&resource_id));
    let time = text(field(record, "time"));
    let operation = js_lower(&text(field(record, "operationName")));
    if resource_key.is_empty() || time.is_empty() {
        return String::new();
    }

    match service {
        AzureResourceLogService::KeyVault => {
            if operation.is_empty() {
                return String::new();
            }
            let props = as_object(field(record, "properties"));
            let prop_text = |key: &str| props.map(|p| text(p.get(key))).unwrap_or_default();
            uid_of(
                service,
                &[
                    resource_key,
                    time,
                    operation,
                    js_lower(&read_key_vault_caller(record)),
                    text(field(record, "callerIpAddress")),
                    js_lower(&prop_text("id")),
                    js_lower(&prop_text("requestUri")),
                    js_lower(&text(field(record, "resultSignature"))),
                    text(field(record, "durationMs")),
                    js_lower(&text(field(record, "correlationId"))),
                ],
            )
        }
        AzureResourceLogService::Storage => {
            let correlation_id = js_lower(&text(field(record, "correlationId")));
            if correlation_id.is_empty() || operation.is_empty() {
                return String::new();
            }
            uid_of(
                service,
                &[
                    resource_key,
                    category_of(record),
                    correlation_id,
                    operation,
                    time,
                ],
            )
        }
        AzureResourceLogService::Sql => {
            let empty = JsObject::default();
            let props = as_object(field(record, "properties")).unwrap_or(&empty);
            let event_id = js_lower(&sql_text(props, "event_id"));
            let group_id = js_lower(&sql_text(props, "sequence_group_id"));
            if event_id.is_empty() && group_id.is_empty() {
                return String::new();
            }
            let event_time = sql_text(props, "event_time");
            uid_of(
                service,
                &[
                    resource_key,
                    event_id,
                    group_id,
                    sql_text(props, "sequence_number"),
                    sql_text(props, "action_id").to_uppercase(),
                    sql_text(props, "session_id"),
                    if event_time.is_empty() {
                        time
                    } else {
                        event_time
                    },
                ],
            )
        }
    }
}

// ---------- Key Vault ----------

const KEY_VAULT_SECRET_READS: &[&str] = &["secretget", "secretgetdeleted"];
const KEY_VAULT_BACKUPS: &[&str] = &["secretbackup", "keybackup", "certificatebackup"];
const KEY_VAULT_DELETES: &[&str] = &[
    "vaultdelete",
    "secretdelete",
    "keydelete",
    "certificatedelete",
    "certificateissuerdelete",
    "certificatecontactsdelete",
    "certificatependingdelete",
];
const KEY_VAULT_PURGES: &[&str] = &["secretpurge", "keypurge", "certificatepurge"];
const KEY_VAULT_ACCESS_CHANGES: &[&str] = &["vaultaccesspolicychangedeventgridnotification"];
const KEY_VAULT_CHANGES: &[&str] = &[
    "vaultput",
    "vaultpatch",
    "vaultrecover",
    "secretset",
    "secretupdate",
    "secretrestore",
    "secretrecover",
    "keycreate",
    "keyimport",
    "keyupdate",
    "keyrestore",
    "keyrecover",
    "keyrotate",
    "keyrotationpolicyset",
    "certificatecreate",
    "certificateimport",
    "certificateupdate",
    "certificaterestore",
    "certificaterecover",
    "certificatepolicyset",
    "certificatepolicyupdate",
    "certificatecontactsset",
    "certificateissuerset",
    "certificateissuerupdate",
    "certificatependingmerge",
    "certificatependingupdate",
];

const KEY_VAULT_AUTHENTICATION: &str = "authentication";

const UPN_CLAIM: &str = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/upn";
const NAME_CLAIM: &str = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name";
const OBJECT_ID_CLAIM: &str = "http://schemas.microsoft.com/identity/claims/objectidentifier";

fn key_vault_signature_status(signature: &str) -> u16 {
    match signature {
        "ok" => 200,
        "created" => 201,
        "accepted" => 202,
        "nocontent" => 204,
        "unauthorized" => 401,
        "forbidden" => 403,
        "notfound" => 404,
        "conflict" => 409,
        "toomanyrequests" => 429,
        _ => 0,
    }
}

/// `readKeyVaultCaller`: caller UPN/name/appId/oid from `identity.claim` or `identity.claims`.
pub fn read_key_vault_caller(record: &JsObject) -> String {
    let identity = as_object(field(record, "identity"));
    let claims =
        identity.and_then(|id| as_object(id.get("claim")).or_else(|| as_object(id.get("claims"))));
    let Some(claims) = claims else {
        return String::new();
    };
    for key in [
        UPN_CLAIM,
        "upn",
        NAME_CLAIM,
        "unique_name",
        "appid",
        OBJECT_ID_CLAIM,
        "oid",
    ] {
        let value = text(claims.get(key));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn read_key_vault_status(record: &JsObject, properties: &JsObject) -> u16 {
    let status = status_number(properties.get("httpStatusCode"));
    if status != 0 {
        return status;
    }
    let signature = js_lower(&text(field(record, "resultSignature"))).replace(' ', "");
    key_vault_signature_status(&signature)
}

fn key_vault_object_path(object_id: &str) -> &str {
    let Some(scheme) = object_id.find("://") else {
        return "";
    };
    let rest = &object_id[scheme + 3..];
    let Some(slash) = rest.find('/') else {
        return "";
    };
    let value = &rest[slash + 1..];
    value.strip_suffix('/').unwrap_or(value)
}

/// `readKeyVaultAuditRecord`.
pub fn read_key_vault_audit_record(record: &JsObject) -> Option<SecurityRecordReading> {
    let empty = JsObject::default();
    let properties = as_object(field(record, "properties")).unwrap_or(&empty);
    let operation = text(field(record, "operationName"));
    if operation.is_empty() {
        return None;
    }
    let lower = js_lower(&operation);
    let status = read_key_vault_status(record, properties);
    let caller = read_key_vault_caller(record);

    // Token challenge every Azure SDK client gets first: no refusal.
    if status == 401 && (lower == KEY_VAULT_AUTHENTICATION || caller.is_empty()) {
        return None;
    }

    let refused = status == 401 || status == 403;
    let severity = if refused {
        OcsfSeverity::Low
    } else if !is_served(status) {
        return None;
    } else if KEY_VAULT_BACKUPS.contains(&lower.as_str())
        || KEY_VAULT_DELETES.contains(&lower.as_str())
        || KEY_VAULT_PURGES.contains(&lower.as_str())
        || KEY_VAULT_ACCESS_CHANGES.contains(&lower.as_str())
    {
        OcsfSeverity::Low
    } else if KEY_VAULT_SECRET_READS.contains(&lower.as_str())
        || KEY_VAULT_CHANGES.contains(&lower.as_str())
    {
        OcsfSeverity::Informational
    } else {
        return None;
    };

    let resource_id = resource_id_of(record);
    let vault = name_of(&resource_id);
    let object_id = text(properties.get("id"));
    let object = key_vault_object_path(&object_id);
    let who = if caller.is_empty() {
        "Someone"
    } else {
        caller.as_str()
    };
    let where_str = if object.is_empty() {
        format!("key vault {vault}")
    } else {
        format!("key vault {vault} ({object})")
    };
    let sig = text(field(record, "resultSignature"));
    let status_word = if sig.is_empty() {
        status.to_string()
    } else {
        sig
    };
    let message = if refused {
        format!("{who} was refused {operation} on {where_str}: {status_word}")
    } else {
        format!("{who} called {operation} on {where_str}")
    };

    Some(SecurityRecordReading {
        time: parse_event_time(field(record, "time")),
        event_uid: get_azure_resource_log_record_uid(record),
        class_uid: API_ACTIVITY,
        activity_name: operation,
        status_name: if refused {
            "Failure".to_owned()
        } else {
            "Success".to_owned()
        },
        severity,
        message,
        principal_user: caller,
        principal_ip: read_azure_caller_address(&text(field(record, "callerIpAddress"))),
        target_host: subscription_of(&resource_id),
        target_resource: if object_id.is_empty() {
            resource_id
        } else {
            object_id
        },
        resource_ids: read_azure_resource_log_resource_ids(record),
        attributes: bound_attributes(
            &flatten_payload(record, 10),
            MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
        ),
        ..SecurityRecordReading::default()
    })
}

// ---------- Storage ----------

const STORAGE_ACCESS_CHANGES: &[&str] = &[
    "setcontaineracl",
    "setshareacl",
    "setqueueacl",
    "settableacl",
    "setpathaccesscontrol",
];
const STORAGE_WHOLE_DELETES: &[&str] = &[
    "deletecontainer",
    "deletefilesystem",
    "deleteshare",
    "deletequeue",
    "deletetable",
];
const STORAGE_PUBLIC_ACCESS_NOT_PERMITTED: &str = "publicaccessnotpermitted";

/// How an Azure Storage request was authorized (`StorageAuthorization`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageAuthorization {
    /// Anonymous request.
    Anonymous,
    /// Shared Access Signature (including delegation SAS).
    SharedAccessSignature,
    /// Shared account key.
    AccountKey,
    /// Entra ID (`OAuth` or `Kerberos`).
    EntraId,
    /// Any other / unknown authorization.
    Other,
}

/// `readStorageAuthorization`.
pub fn read_storage_authorization(record: &JsObject) -> StorageAuthorization {
    let identity = as_object(field(record, "identity"));
    let kind = js_lower(&text(identity.and_then(|id| id.get("type")))).replace(' ', "");
    match kind.as_str() {
        "anonymous" => return StorageAuthorization::Anonymous,
        "sas" | "saskey" | "delegationsas" => return StorageAuthorization::SharedAccessSignature,
        "accountkey" => return StorageAuthorization::AccountKey,
        "oauth" | "kerberos" => return StorageAuthorization::EntraId,
        "" => {}
        _ => return StorageAuthorization::Other,
    }
    let status = js_lower(&text(field(record, "statusText")));
    if status.starts_with("anonymous") {
        return StorageAuthorization::Anonymous;
    }
    if status.starts_with("sas") {
        return StorageAuthorization::SharedAccessSignature;
    }
    StorageAuthorization::Other
}

fn storage_caller(record: &JsObject, authorization: StorageAuthorization) -> String {
    if authorization != StorageAuthorization::EntraId {
        return String::new();
    }
    let Some(requester) =
        as_object(field(record, "identity")).and_then(|id| as_object(id.get("requester")))
    else {
        return String::new();
    };
    for key in ["upn", "uniqueName", "appId", "objectId"] {
        let value = text(requester.get(key));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn storage_object_key(record: &JsObject) -> String {
    if let Some(props) = as_object(field(record, "properties")) {
        let key = text(props.get("objectKey"));
        if !key.is_empty() {
            return key;
        }
    }
    if let Some(id_props) =
        as_object(field(record, "identity")).and_then(|id| as_object(id.get("properties")))
    {
        return text(id_props.get("objectKey"));
    }
    String::new()
}

fn host_of(uri: &str) -> String {
    let Some(scheme) = uri.find("://") else {
        return String::new();
    };
    let rest = &uri[scheme + 3..];
    let mut end = rest.len();
    for stop in ['/', '?', '#'] {
        if let Some(at) = rest.find(stop) {
            if at < end {
                end = at;
            }
        }
    }
    js_lower(&rest[..end])
}

fn is_static_website_request(record: &JsObject) -> bool {
    let props = as_object(field(record, "properties"));
    let uri_host = host_of(&text(field(record, "uri")));
    let req_host = host_of(&props.map(|p| text(p.get("requestUrl"))).unwrap_or_default());
    if uri_host.contains(".web.core.") || req_host.contains(".web.core.") {
        return true;
    }
    let object_key = storage_object_key(record);
    object_key
        .split('/')
        .nth(2)
        .is_some_and(|seg| seg.eq_ignore_ascii_case("$web"))
}

/// `readStorageRecord`.
pub fn read_storage_record(record: &JsObject) -> Option<SecurityRecordReading> {
    let operation = text(field(record, "operationName"));
    let lower = js_lower(&operation);
    if operation.is_empty() || lower.ends_with("preflightrequest") {
        return None;
    }
    let category = category_of(record);
    let status = status_number(field(record, "statusCode"));
    let status_text = text(field(record, "statusText"));
    let authorization = read_storage_authorization(record);

    let refused = status == 401
        || status == 403
        || js_lower(&status_text) == STORAGE_PUBLIC_ACCESS_NOT_PERMITTED;
    let mut severity = OcsfSeverity::Low;

    if !refused {
        if !is_served(status) {
            return None;
        }
        if authorization == StorageAuthorization::Anonymous {
            if is_static_website_request(record) {
                return None;
            }
        } else if !STORAGE_ACCESS_CHANGES.contains(&lower.as_str())
            && !STORAGE_WHOLE_DELETES.contains(&lower.as_str())
        {
            if authorization != StorageAuthorization::SharedAccessSignature
                || (category != "storagewrite" && category != "storagedelete")
            {
                return None;
            }
            severity = OcsfSeverity::Informational;
        }
    }

    let resource_id = resource_id_of(record);
    let seg = segment_after(&resource_id, "/storageaccounts/");
    let account = if seg.is_empty() {
        name_of(&resource_id)
    } else {
        seg.as_str()
    };
    let object = storage_object_key(record);
    let caller = storage_caller(record, authorization);
    let ip = read_azure_caller_address(&text(field(record, "callerIpAddress")));
    let who = if !caller.is_empty() {
        caller.as_str()
    } else {
        match authorization {
            StorageAuthorization::Anonymous => "An anonymous caller",
            StorageAuthorization::SharedAccessSignature => "A shared access signature",
            StorageAuthorization::AccountKey => "The account key",
            _ => "Someone",
        }
    };
    let where_str = if object.is_empty() {
        format!("storage account {account}")
    } else {
        format!("storage account {account} ({object})")
    };
    let message = if refused {
        let reason = if status_text.is_empty() {
            status.to_string()
        } else {
            status_text
        };
        format!("{who} was refused {operation} on {where_str}: {reason}")
    } else if ip.is_empty() {
        format!("{who} called {operation} on {where_str}")
    } else {
        format!("{who} called {operation} on {where_str} from {ip}")
    };

    Some(SecurityRecordReading {
        time: parse_event_time(field(record, "time")),
        event_uid: get_azure_resource_log_record_uid(record),
        class_uid: API_ACTIVITY,
        activity_name: operation,
        status_name: if refused {
            "Failure".to_owned()
        } else {
            "Success".to_owned()
        },
        severity,
        message,
        principal_user: caller,
        principal_ip: ip,
        target_host: subscription_of(&resource_id),
        target_resource: if object.is_empty() {
            resource_id
        } else {
            object
        },
        resource_ids: read_azure_resource_log_resource_ids(record),
        attributes: bound_attributes(
            &flatten_payload(record, 10),
            MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
        ),
        ..SecurityRecordReading::default()
    })
}

// ---------- Azure SQL ----------

fn sql_text(properties: &JsObject, name: &str) -> String {
    for suffix in ["", "_s", "_d", "_t", "_g"] {
        let key = if suffix.is_empty() {
            name.to_owned()
        } else {
            format!("{name}{suffix}")
        };
        let value = text(properties.get(&key));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

const SQL_FAILED_SIGN_INS: &[&str] = &["DBAF", "LGIF"];
const SQL_SIGN_INS: &[&str] = &["DBAS", "LGIS"];
const SQL_FAILED_SIGN_IN_NAMES: &[&str] = &["DATABASE AUTHENTICATION FAILED", "LOGIN FAILED"];
const SQL_SIGN_IN_NAMES: &[&str] = &["DATABASE AUTHENTICATION SUCCEEDED", "LOGIN SUCCEEDED"];

/// Marker for a reused pooled SQL connection (`SQL_POOLED_CONNECTION_MARKER`).
pub const SQL_POOLED_CONNECTION_MARKER: &str = "<pooled_connection>1</pooled_connection>";

const SQL_BULK_ACTION_NAMES: &[&str] = &[
    "BATCH COMPLETED",
    "BATCH STARTED",
    "RPC COMPLETED",
    "RPC STARTED",
];
const SQL_PERMISSION_ACTION_STARTS: &[&str] = &[
    "GRANT",
    "DENY",
    "REVOKE",
    "ADD MEMBER",
    "DROP MEMBER",
    "IMPERSONATE",
];
const SQL_PASSWORD_ACTION_STARTS: &[&str] = &[
    "CHANGE PASSWORD",
    "CHANGE OWN PASSWORD",
    "RESET PASSWORD",
    "RESET OWN PASSWORD",
    "MUST CHANGE PASSWORD",
];
const SQL_PRINCIPAL_CLASSES: &[&str] = &["SL", "WL", "WG", "US", "RL", "SG", "AR"];
const SQL_PRINCIPAL_CHANGES: &[&str] = &["CREATE", "ALTER", "DROP"];

fn is_false_word(value: &str) -> bool {
    value.eq_ignore_ascii_case("false") || value == "0"
}

/// `readSqlAuditRecord`.
pub fn read_sql_audit_record(record: &JsObject) -> Option<SecurityRecordReading> {
    let empty = JsObject::default();
    let properties = as_object(field(record, "properties")).unwrap_or(&empty);
    let action_id = sql_text(properties, "action_id").to_uppercase();
    let action_name = sql_text(properties, "action_name").to_uppercase();
    if action_id.is_empty() && action_name.is_empty() {
        return None;
    }
    let succeeded = !is_false_word(&sql_text(properties, "succeeded"));
    let login = {
        let s = sql_text(properties, "server_principal_name");
        if !s.is_empty() {
            s
        } else {
            let s2 = sql_text(properties, "session_server_principal_name");
            if !s2.is_empty() {
                s2
            } else {
                sql_text(properties, "database_principal_name")
            }
        }
    };
    let database = {
        let db = sql_text(properties, "database_name");
        if !db.is_empty() {
            db
        } else {
            sql_text(properties, "server_instance_name")
        }
    };
    let ip = read_remote_ip_address(&sql_text(properties, "client_ip"));
    let resource_id = resource_id_of(record);
    let event_time = sql_text(properties, "event_time");
    let time = if !event_time.is_empty() {
        parse_event_time(Some(&JsValue::String(event_time)))
    } else {
        parse_event_time(field(record, "time"))
    };
    let event_uid = get_azure_resource_log_record_uid(record);
    let target_host = subscription_of(&resource_id);
    let resource_ids = read_azure_resource_log_resource_ids(record);
    let attributes = bound_attributes(
        &flatten_payload(record, 10),
        MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
    );

    let on_database = if database.is_empty() {
        String::new()
    } else {
        format!(" to {database}")
    };
    let from = if ip.is_empty() {
        String::new()
    } else {
        format!(" from {ip}")
    };
    let for_login = if login.is_empty() {
        String::new()
    } else {
        format!(" for {login}")
    };

    if SQL_FAILED_SIGN_INS.contains(&action_id.as_str())
        || SQL_FAILED_SIGN_IN_NAMES.contains(&action_name.as_str())
    {
        return Some(SecurityRecordReading {
            time,
            event_uid,
            class_uid: AUTHENTICATION,
            activity_name: "Logon".to_owned(),
            status_name: "Failure".to_owned(),
            severity: OcsfSeverity::Low,
            message: format!("Failed Azure SQL sign-in{for_login}{on_database}{from}"),
            principal_user: login,
            principal_ip: ip,
            target_host,
            target_resource: if database.is_empty() {
                resource_id
            } else {
                database
            },
            resource_ids,
            attributes,
            ..SecurityRecordReading::default()
        });
    }

    if SQL_SIGN_INS.contains(&action_id.as_str())
        || SQL_SIGN_IN_NAMES.contains(&action_name.as_str())
    {
        if js_lower(&sql_text(properties, "additional_information"))
            .contains(SQL_POOLED_CONNECTION_MARKER)
        {
            return None;
        }
        return Some(SecurityRecordReading {
            time,
            event_uid,
            class_uid: AUTHENTICATION,
            activity_name: "Logon".to_owned(),
            status_name: "Success".to_owned(),
            severity: OcsfSeverity::Informational,
            message: format!("Azure SQL sign-in{for_login}{on_database}{from}"),
            principal_user: login,
            principal_ip: ip,
            target_host,
            target_resource: if database.is_empty() {
                resource_id
            } else {
                database
            },
            resource_ids,
            attributes,
            ..SecurityRecordReading::default()
        });
    }

    if SQL_BULK_ACTION_NAMES.contains(&action_name.as_str()) {
        return None;
    }

    let schema_name = sql_text(properties, "schema_name");
    let object_name = sql_text(properties, "object_name");
    let object = [schema_name.as_str(), object_name.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".");
    let target = {
        let t = sql_text(properties, "target_database_principal_name");
        if !t.is_empty() {
            t
        } else {
            sql_text(properties, "target_server_principal_name")
        }
    };
    let class_type = sql_text(properties, "class_type").to_uppercase();
    let changes_access = SQL_PERMISSION_ACTION_STARTS
        .iter()
        .chain(SQL_PASSWORD_ACTION_STARTS.iter())
        .any(|start| action_name.starts_with(start))
        || (SQL_PRINCIPAL_CHANGES.contains(&action_name.as_str())
            && SQL_PRINCIPAL_CLASSES.contains(&class_type.as_str()));

    if !changes_access && succeeded {
        return None;
    }

    let action = if action_name.is_empty() {
        action_id
    } else {
        action_name
    };
    let on = format!(
        "{}{}",
        if database.is_empty() {
            String::new()
        } else {
            format!(" on {database}")
        },
        if object.is_empty() {
            String::new()
        } else {
            format!(" ({object})")
        }
    );
    let who = if login.is_empty() {
        "Someone"
    } else {
        login.as_str()
    };
    let for_target = if target.is_empty() {
        String::new()
    } else {
        format!(" for {target}")
    };
    let message = if succeeded {
        format!("{who} ran {action}{on}{for_target}")
    } else {
        format!("{who} was refused {action}{on}{for_target}")
    };
    let target_resource = [database.as_str(), object.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".");

    Some(SecurityRecordReading {
        time,
        event_uid,
        class_uid: API_ACTIVITY,
        activity_name: action,
        status_name: if succeeded {
            "Success".to_owned()
        } else {
            "Failure".to_owned()
        },
        severity: if succeeded {
            OcsfSeverity::Informational
        } else {
            OcsfSeverity::Low
        },
        message,
        principal_user: login,
        principal_ip: ip,
        target_user: target,
        target_host,
        target_resource: if target_resource.is_empty() {
            resource_id
        } else {
            target_resource
        },
        resource_ids,
        attributes,
        ..SecurityRecordReading::default()
    })
}

/// `readAzureResourceLogRecord`.
pub fn read_azure_resource_log_record(record: &JsObject) -> Option<SecurityRecordReading> {
    match get_azure_resource_log_service(record)? {
        AzureResourceLogService::KeyVault => read_key_vault_audit_record(record),
        AzureResourceLogService::Storage => read_storage_record(record),
        AzureResourceLogService::Sql => read_sql_audit_record(record),
    }
}

// ---------- prefilter groups ----------

fn markers(key: &str, values: &[&str]) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| {
            [
                format!("\"{key}\":\"{value}\""),
                format!("\"{key}\": \"{value}\""),
            ]
        })
        .collect()
}

fn start_markers(key: &str, values: &[&str]) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| {
            [
                format!("\"{key}\":\"{value}"),
                format!("\"{key}\": \"{value}"),
            ]
        })
        .collect()
}

fn number_markers(key: &str, values: &[u16]) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| {
            [
                format!("\"{key}\":{value}"),
                format!("\"{key}\": {value}"),
                format!("\"{key}\":\"{value}\""),
                format!("\"{key}\": \"{value}\""),
            ]
        })
        .collect()
}

fn sql_markers(key: &str, values: &[&str]) -> Vec<String> {
    let lowered: Vec<String> = values.iter().map(|v| js_lower(v)).collect();
    let refs: Vec<&str> = lowered.iter().map(String::as_str).collect();
    let mut out = markers(key, &refs);
    out.extend(markers(&format!("{key}_s"), &refs));
    out
}

fn sql_start_markers(key: &str, values: &[&str]) -> Vec<String> {
    let lowered: Vec<String> = values.iter().map(|v| js_lower(v)).collect();
    let refs: Vec<&str> = lowered.iter().map(String::as_str).collect();
    let mut out = start_markers(key, &refs);
    out.extend(start_markers(&format!("{key}_s"), &refs));
    out
}

fn key_vault_prefilter_groups() -> Vec<SecurityLogPrefilterGroup> {
    let requires = AZURE_KEY_VAULT_ID_MARKER[1..].to_owned();
    let mut forbidden = number_markers("httpstatuscode", &[403]);
    forbidden.extend(markers("resultsignature", &["forbidden"]));

    let mut unauthorized = number_markers("httpstatuscode", &[401]);
    unauthorized.extend(markers("resultsignature", &["unauthorized"]));

    let mut event_ops: Vec<&str> = Vec::new();
    event_ops.extend_from_slice(KEY_VAULT_SECRET_READS);
    event_ops.extend_from_slice(KEY_VAULT_BACKUPS);
    event_ops.extend_from_slice(KEY_VAULT_DELETES);
    event_ops.extend_from_slice(KEY_VAULT_PURGES);
    event_ops.extend_from_slice(KEY_VAULT_ACCESS_CHANGES);
    event_ops.extend_from_slice(KEY_VAULT_CHANGES);

    let mut first_any = markers("operationname", &event_ops);
    first_any.extend(forbidden);

    vec![
        SecurityLogPrefilterGroup {
            requires: requires.clone(),
            any_of: first_any,
            ..SecurityLogPrefilterGroup::default()
        },
        SecurityLogPrefilterGroup {
            requires,
            any_of: unauthorized,
            none_of: markers("operationname", &[KEY_VAULT_AUTHENTICATION]),
            ..SecurityLogPrefilterGroup::default()
        },
    ]
}

fn storage_prefilter_groups() -> Vec<SecurityLogPrefilterGroup> {
    let mut refused = number_markers("statuscode", &[401, 403]);
    refused.push(STORAGE_PUBLIC_ACCESS_NOT_PERMITTED.to_owned());

    let mut anonymous = markers("type", &["anonymous"]);
    anonymous.push("anonymoussuccess".to_owned());

    let mut sas = start_markers("type", &["sas"]);
    sas.extend(markers("type", &["delegationsas"]));
    sas.push("sassuccess".to_owned());

    let anonymous_by_design = vec![
        ".web.core.".to_owned(),
        "/$web/".to_owned(),
        "preflightrequest".to_owned(),
    ];

    let mut read_any = refused.clone();
    read_any.extend(anonymous.clone());

    let mut write_any = refused.clone();
    write_any.extend(anonymous.clone());
    write_any.extend(sas.clone());
    write_any.extend(markers("operationname", STORAGE_ACCESS_CHANGES));

    let mut delete_any = refused.clone();
    delete_any.extend(anonymous);
    delete_any.extend(sas);
    delete_any.extend(markers("operationname", STORAGE_WHOLE_DELETES));

    vec![
        SecurityLogPrefilterGroup {
            requires: "storageread".to_owned(),
            any_of: read_any,
            none_of: anonymous_by_design,
            unless_any_of: refused,
            ..SecurityLogPrefilterGroup::default()
        },
        SecurityLogPrefilterGroup {
            requires: "storagewrite".to_owned(),
            any_of: write_any,
            ..SecurityLogPrefilterGroup::default()
        },
        SecurityLogPrefilterGroup {
            requires: "storagedelete".to_owned(),
            any_of: delete_any,
            ..SecurityLogPrefilterGroup::default()
        },
    ]
}

fn sql_prefilter_groups() -> Vec<SecurityLogPrefilterGroup> {
    let pooled = vec![
        SQL_POOLED_CONNECTION_MARKER.to_owned(),
        "\\u003cpooled_connection\\u003e1\\u003c/pooled_connection\\u003e".to_owned(),
    ];
    let mut failed_sign_ins = sql_markers("action_id", SQL_FAILED_SIGN_INS);
    failed_sign_ins.extend(sql_markers("action_name", SQL_FAILED_SIGN_IN_NAMES));

    let mut sign_ins = sql_markers("action_id", SQL_SIGN_INS);
    sign_ins.extend(sql_markers("action_name", SQL_SIGN_IN_NAMES));

    let mut changes_any = sql_markers("succeeded", &["false", "0"]);
    changes_any.extend(number_markers("succeeded", &[0]));
    changes_any.push("\"succeeded\":false".to_owned());
    changes_any.push("\"succeeded\": false".to_owned());
    changes_any.extend(sql_start_markers(
        "action_name",
        SQL_PERMISSION_ACTION_STARTS,
    ));
    changes_any.extend(sql_start_markers("action_name", SQL_PASSWORD_ACTION_STARTS));
    changes_any.extend(sql_markers("class_type", SQL_PRINCIPAL_CLASSES));

    let mut changes_none = pooled.clone();
    changes_none.extend(sql_markers("action_name", SQL_BULK_ACTION_NAMES));

    vec![
        SecurityLogPrefilterGroup {
            requires: AZURE_SQL_AUDIT_CATEGORY.to_owned(),
            any_of: failed_sign_ins.clone(),
            ..SecurityLogPrefilterGroup::default()
        },
        SecurityLogPrefilterGroup {
            requires: AZURE_SQL_AUDIT_CATEGORY.to_owned(),
            any_of: sign_ins,
            none_of: pooled,
            ..SecurityLogPrefilterGroup::default()
        },
        SecurityLogPrefilterGroup {
            requires: AZURE_SQL_AUDIT_CATEGORY.to_owned(),
            any_of: changes_any,
            none_of: changes_none,
            unless_any_of: failed_sign_ins,
            ..SecurityLogPrefilterGroup::default()
        },
    ]
}

/// Prefilter groups for Azure Key Vault, Storage, and SQL audit logs
/// (`AZURE_RESOURCE_LOG_PREFILTER_GROUPS`).
pub fn azure_resource_log_prefilter_groups() -> Vec<SecurityLogPrefilterGroup> {
    let mut groups = key_vault_prefilter_groups();
    groups.extend(storage_prefilter_groups());
    groups.extend(sql_prefilter_groups());
    groups
}

fn service_prefilter_groups(service: AzureResourceLogService) -> Vec<SecurityLogPrefilterGroup> {
    match service {
        AzureResourceLogService::KeyVault => key_vault_prefilter_groups(),
        AzureResourceLogService::Storage => storage_prefilter_groups(),
        AzureResourceLogService::Sql => sql_prefilter_groups(),
    }
}

fn holds_any(lower_text: &str, words: &[String]) -> bool {
    words.iter().any(|word| lower_text.contains(word.as_str()))
}

/// `matchesAzureResourceLogGroups`.
pub fn matches_azure_resource_log_groups(
    lower_text: &str,
    groups: &[SecurityLogPrefilterGroup],
) -> bool {
    groups.iter().any(|group| {
        if !lower_text.contains(group.requires.as_str()) || !holds_any(lower_text, &group.any_of) {
            return false;
        }
        if !group.none_of.is_empty() && holds_any(lower_text, &group.none_of) {
            return !group.unless_any_of.is_empty() && holds_any(lower_text, &group.unless_any_of);
        }
        true
    })
}

/// `AzureResourceLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let mut events = Vec::new();
    let lower_body = js_lower(&line.body);
    let mut passes: HashMap<AzureResourceLogService, bool> = HashMap::new();

    for (index, record) in read_azure_records(&line.body).iter().enumerate() {
        let Some(service) = get_azure_resource_log_service(record) else {
            continue;
        };
        let allowed = *passes.entry(service).or_insert_with(|| {
            matches_azure_resource_log_groups(&lower_body, &service_prefilter_groups(service))
        });
        if !allowed {
            continue;
        }
        let Some(reading) = read_azure_resource_log_record(record) else {
            continue;
        };

        let mut input = LogSecurityEventInput::new(
            line,
            SecurityLogFormat::AzureResourceLogs,
            reading.class_uid,
            reading.severity,
        );
        input.activity_name = reading.activity_name;
        input.status_name = reading.status_name;
        input.message = reading.message;
        input.time = reading.time;
        input.vendor_name = "Microsoft".to_owned();
        input.product_name = service.product_name().to_owned();
        input.event_uid = reading.event_uid;
        input.record_index = Some(index);
        input.principal_user = reading.principal_user;
        input.principal_ip = reading.principal_ip;
        input.target_user = reading.target_user;
        input.target_host = reading.target_host;
        input.target_resource = reading.target_resource;
        input.resource_ids = reading.resource_ids;
        input.attributes = reading.attributes;

        events.push(build_log_security_event(input));
    }

    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn line(body: &str) -> SecurityLogLine {
        SecurityLogLine {
            body: body.to_owned(),
            time: Utc::now(),
            ..SecurityLogLine::default()
        }
    }

    #[test]
    fn parses_key_vault_secret_read_and_skips_sdk_token_challenge() {
        let read_body = SecurityLogFormat::AzureResourceLogs.example();
        let events = parse(&line(read_body));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].product_name, AZURE_KEY_VAULT_PRODUCT_NAME);
        assert_eq!(events[0].principal_user, "alice@example.com");
        assert_eq!(events[0].principal_ip, "203.0.113.7");
        assert_eq!(events[0].severity_name, "Informational");

        // SDK initial 401 challenge with no token must be skipped.
        let challenge = r#"{"category":"AuditEvent","operationName":"Authentication","resultSignature":"Unauthorized","properties":{"httpStatusCode":401},"resourceId":"/SUBSCRIPTIONS/00000000-0000-0000-0000-000000000000/RESOURCEGROUPS/PAYMENTS/PROVIDERS/MICROSOFT.KEYVAULT/VAULTS/KV-PAYMENTS"}"#;
        assert!(parse(&line(challenge)).is_empty());
    }

    #[test]
    fn parses_storage_anonymous_and_sas_write_while_ignoring_static_website() {
        let anon_blob = r#"{"time":"2026-10-19T10:00:00Z","category":"StorageRead","operationName":"GetBlob","statusCode":200,"statusText":"AnonymousSuccess","callerIpAddress":"198.51.100.10:51234","correlationId":"corr-1","identity":{"type":"Anonymous"},"uri":"https://acct.blob.core.windows.net/private/report.csv","properties":{"objectKey":"/acct/private/report.csv"},"resourceId":"/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/acct/blobServices/default"}"#;
        let events = parse(&line(anon_blob));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].product_name, AZURE_STORAGE_PRODUCT_NAME);
        assert_eq!(events[0].principal_ip, "198.51.100.10");
        assert_eq!(events[0].severity_name, "Low");
        assert!(events[0].event_uid.starts_with("azure-storage:"));

        let static_web = r#"{"time":"2026-10-19T10:00:00Z","category":"StorageRead","operationName":"GetBlob","statusCode":200,"statusText":"AnonymousSuccess","callerIpAddress":"198.51.100.10:51234","correlationId":"corr-2","identity":{"type":"Anonymous"},"uri":"https://acct.z13.web.core.windows.net/index.html","properties":{"objectKey":"/acct/$web/index.html"},"resourceId":"/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/acct/blobServices/default"}"#;
        assert!(parse(&line(static_web)).is_empty());

        let sas_write = r#"{"time":"2026-10-19T10:00:00Z","category":"StorageWrite","operationName":"PutBlob","statusCode":201,"statusText":"SASSuccess","callerIpAddress":"203.0.113.9:443","correlationId":"corr-3","identity":{"type":"SAS"},"properties":{"objectKey":"/acct/uploads/a.bin"},"resourceId":"/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/acct/blobServices/default"}"#;
        let write_events = parse(&line(sas_write));
        assert_eq!(write_events.len(), 1);
        assert_eq!(write_events[0].severity_name, "Informational");
    }

    #[test]
    fn parses_sql_failed_sign_in_and_grant_while_ignoring_pooled_sign_in_and_batch() {
        let failed = r#"{"time":"2026-10-19T10:00:00Z","category":"SQLSecurityAuditEvents","resourceId":"/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/appdb","properties":{"event_id":"e1","action_id":"DBAF","action_name":"DATABASE AUTHENTICATION FAILED","succeeded":false,"server_principal_name":"sa","database_name":"appdb","client_ip":"203.0.113.55"}}"#;
        let events = parse(&line(failed));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].product_name, AZURE_SQL_PRODUCT_NAME);
        assert_eq!(events[0].class_uid, AUTHENTICATION);
        assert_eq!(events[0].status_name, "Failure");
        assert_eq!(events[0].principal_user, "sa");

        let pooled = r#"{"time":"2026-10-19T10:00:00Z","category":"SQLSecurityAuditEvents","resourceId":"/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/appdb","properties":{"event_id":"e2","action_id":"DBAS","action_name":"DATABASE AUTHENTICATION SUCCEEDED","succeeded":true,"additional_information":"<pooled_connection>1</pooled_connection>"}}"#;
        assert!(parse(&line(pooled)).is_empty());

        let grant = r#"{"time":"2026-10-19T10:00:00Z","category":"SQLSecurityAuditEvents","resourceId":"/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/appdb","properties":{"event_id":"e3","action_id":"G   ","action_name":"GRANT","succeeded":true,"server_principal_name":"admin","target_database_principal_name":"bob","database_name":"appdb","schema_name":"dbo","object_name":"users"}}"#;
        let grant_events = parse(&line(grant));
        assert_eq!(grant_events.len(), 1);
        assert_eq!(grant_events[0].target_user, "bob");
        assert_eq!(grant_events[0].activity_name, "GRANT");
    }
}
