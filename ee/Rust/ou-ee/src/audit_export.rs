//! Audit log coverage metadata, session-entry formatting, and real destination
//! delivery for Enterprise Audit Log Export (`#14481`).
//!
//! Mirrors:
//! - `packages/Common/Types/AuditLog/AuditLogCoverage.ts`
//! - `packages/Common/Types/AuditLog/AuditLogSessionEvent.ts`
//! - `packages/Common/Types/AuditLog/Export/AuditLogExportRecord.ts`
//! - `ee/Server/AuditLogExport/Destinations/{Webhook,S3,AzureBlobStorage,GoogleCloudStorage,Syslog}Destination.ts`

use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::find_table;
use ou_db_pg::session_audit::{SessionAuditEvent, SignInFailureAuditEvent};
use ou_http_kit::{send_pinned_request_direct, RetryConfig, SsrfPolicy};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};
use url::Url;
use uuid::Uuid;

/// Default folder inside an object-storage bucket/container for audit log exports.
pub const AUDIT_LOG_EXPORT_DEFAULT_FOLDER: &str = "oneuptime/audit-logs/";

/// Default HTTP header carrying a webhook credential.
pub const AUDIT_LOG_EXPORT_DEFAULT_WEBHOOK_HEADER: &str = "Authorization";

/// Value of `X-OneUptime-Event` on webhook export requests.
pub const AUDIT_LOG_EXPORT_WEBHOOK_EVENT: &str = "audit-log-export";

/// RFC 5424 priority for facility 13 (log audit) * 8 + severity 6 (informational).
pub const AUDIT_LOG_EXPORT_SYSLOG_PRIORITY: u8 = 110;

/// Default maximum UDP datagram size for syslog exports (`8192` bytes).
pub const AUDIT_LOG_EXPORT_DEFAULT_SYSLOG_UDP_MAX_BYTES: usize = 8192;

/// Minimum allowed UDP datagram size for syslog exports (`1024` bytes).
pub const AUDIT_LOG_EXPORT_MIN_SYSLOG_UDP_MAX_BYTES: usize = 1024;

/// Maximum serialized string length stored inside an audit log change value.
pub const AUDIT_LOG_MAX_STRING_CHARS: usize = 2048;

/// Maximum serialized JSON byte length stored inside an audit log change value.
pub const AUDIT_LOG_MAX_JSON_BYTES: usize = 16 * 1024;

/// Exact 49 top-level tables with their own Audit Logs tab (`AUDIT_LOG_ROOT_RESOURCE_TABLES`).
pub const AUDIT_LOG_ROOT_RESOURCE_TABLES: &[&str] = &[
    "Alert",
    "AlertEpisode",
    "CephCluster",
    "CloudAccount",
    "CloudResource",
    "CodeRepository",
    "CustomRole",
    "Dashboard",
    "DataAsset",
    "DataPipeline",
    "DataProduct",
    "DataSecurityIssue",
    "DataStore",
    "DatabaseServer",
    "DockerHost",
    "DockerSwarmCluster",
    "Form",
    "Host",
    "Incident",
    "IncidentEpisode",
    "IncomingCallPolicy",
    "InventoryItem",
    "IoTFleet",
    "KubernetesCluster",
    "MessageQueue",
    "Monitor",
    "MonitorGroup",
    "NetworkDevice",
    "NetworkSite",
    "OnCallDutyPolicy",
    "OnCallDutyPolicySchedule",
    "OpenStackCloud",
    "PodmanHost",
    "ProxmoxCluster",
    "RumApplication",
    "Runbook",
    "ScheduledMaintenance",
    "SecurityCase",
    "ServerlessFunction",
    "Service",
    "ServiceLevelObjective",
    "StatusPage",
    "StatusPageAnnouncement",
    "StorageArray",
    "Team",
    "TelemetryException",
    "VMwareVCenter",
    "Workflow",
    "XcpNgPool",
];

/// Project-scoped tables excluded from automatic CRUD audit logging (`AUDIT_LOG_EXEMPT_TABLES`).
pub const AUDIT_LOG_EXEMPT_TABLES: &[&str] = &[
    // Logs of messages
    "CallLog",
    "EmailLog",
    "IncomingCallLog",
    "IncomingCallLogItem",
    "OpenStackProjectNoticeDelivery",
    "OwnerNotificationDelivery",
    "PushNotificationLog",
    "SmsLog",
    "TelegramLog",
    "UserOnCallLog",
    "UserOnCallLogTimeline",
    "UserOnCallShiftReminderLog",
    "WebhookLog",
    "WhatsAppLog",
    "WorkspaceNotificationLog",
    // Records of runs
    "AIAgentTaskPullRequest",
    "AIConversation",
    "AIConversationMessage",
    "AIRun",
    "AIRunEvent",
    "AutoRemediationDecision",
    "AutoRemediationSuggestion",
    "DataSecurityAiDecision",
    "DataSecurityAiProposal",
    "DataSecurityScan",
    "GuidedSetupRun",
    "LlmLog",
    "NetworkDeviceDiscoveryImport",
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "OnCallDutyPolicyTimeLog",
    "ProjectSCIMLog",
    "CloudSavingsAction",
    "RumSessionReplayView",
    "SecurityEventConnectionRun",
    "SecurityHuntRun",
    "StatusPageSCIMLog",
    "ToolImportRecord",
    "ToolImportRun",
    "WorkflowLog",
    // Reported telemetry / inventory state
    "AIInsight",
    "AlertMeasurementValue",
    "BillingInvoice",
    "CephResource",
    "CloudApp",
    "CloudAppRevision",
    "CloudCostRecommendation",
    "CloudResourceInstance",
    "DataAlert",
    "DataAssetLineage",
    "DataAssetUsage",
    "DataDashboard",
    "DataPipelineRun",
    "DataSecurityFlow",
    "DataSecurityIdentity",
    "DataStoreAccess",
    "DataWarehouseJob",
    "DockerResource",
    "DockerSwarmResource",
    "IncidentMeasurementValue",
    "IoTDevice",
    "KubernetesAiAgent",
    "KubernetesContainer",
    "KubernetesResource",
    "NetworkEndpoint",
    "OpenStackProjectUsage",
    "OpenStackResource",
    "PodmanResource",
    "ProxmoxResource",
    "ResourceAiAgent",
    "RumApplicationClient",
    "ScheduledMaintenanceExternalCalendarEvent",
    "ScheduledMaintenanceMeasurementValue",
    "SecurityDetection",
    "ServerlessFunctionInstance",
    "StorageArrayResource",
    "TelemetryExceptionActivity",
    "TelemetryIngestionKeyRefusal",
    "TelemetryUsageBilling",
    "VMwareResource",
    "XcpNgResource",
    // Activity feeds
    "AlertEpisodeFeed",
    "AlertFeed",
    "CephClusterFeed",
    "CloudAccountFeed",
    "CloudResourceFeed",
    "DataAssetFeed",
    "DataSecurityIssueFeed",
    "DataStoreFeed",
    "DatabaseServerFeed",
    "DockerHostFeed",
    "DockerSwarmClusterFeed",
    "FormSubmissionMessage",
    "HostFeed",
    "IncidentEpisodeFeed",
    "IncidentFeed",
    "KubernetesClusterFeed",
    "MonitorFeed",
    "OnCallDutyPolicyFeed",
    "OpenStackCloudFeed",
    "PodmanHostFeed",
    "ProxmoxClusterFeed",
    "ScheduledMaintenanceFeed",
    "SecurityCaseFeed",
    "ServiceFeed",
    "ServiceLevelObjectiveFeed",
    "StorageArrayFeed",
    "VMwareVCenterFeed",
    "XcpNgPoolFeed",
    // Working state
    "CodeRepositoryConnection",
    "CodeRepositoryMintedToken",
    "HostCollectorConfigVersion",
    "IncidentSla",
    "PublicNoteApprovalRequest",
    "RunnerJob",
    "StatusPagePrivateUserSession",
    "UserNotificationEmailRollupBatch",
    "UserNotificationEmailRollupItem",
    "WorkflowVersion",
    "WorkspaceHomeChoice",
    "WorkspaceLiveMessage",
    "WorkspacePublicNoteApprovalMessage",
    "WorkspaceSetting",
    // Personal setup & preferences
    "UserCall",
    "UserEmail",
    "UserIncomingCallNumber",
    "UserMattermost",
    "UserMicrosoftTeams",
    "UserNotificationEmailRollupSetting",
    "UserNotificationRule",
    "UserNotificationSetting",
    "UserOnCallCalendarFeed",
    "UserOnCallShiftReminder",
    "UserPush",
    "UserSlack",
    "UserSMS",
    "UserTelegram",
    "UserWebhook",
    "UserWhatsApp",
    "WorkspaceUserAuthToken",
    "ProjectUserPreference",
];

/// Global agent/worker-reported column names excluded from audit diffs.
const REPORTED_COLUMN_NAMES: &[&str] = &[
    "firstSeenAt",
    "lastAlive",
    "otelCollectorStatus",
    "agentVersion",
];

/// Per-table agent/worker-reported columns excluded from audit diffs (`AUDIT_LOG_REPORTED_COLUMNS`).
const AUDIT_LOG_REPORTED_COLUMNS: &[(&str, &[&str])] = &[
    (
        "CephCluster",
        &[
            "monCount",
            "osdCount",
            "osdUpCount",
            "osdInCount",
            "poolCount",
            "healthStatus",
        ],
    ),
    (
        "DockerHost",
        &["containersRunning", "containersStopped", "containersPaused"],
    ),
    (
        "DockerSwarmCluster",
        &[
            "nodeCount",
            "readyNodeCount",
            "managerNodeCount",
            "serviceCount",
            "taskCount",
            "runningTaskCount",
            "stackCount",
            "networkCount",
        ],
    ),
    (
        "Host",
        &[
            "osType",
            "osVersion",
            "hostId",
            "hostArch",
            "hostType",
            "hostIpAddresses",
            "cpuCores",
            "totalMemoryBytes",
            "processCount",
            "containerRuntime",
            "collectorFailedConfigHash",
        ],
    ),
    ("InventoryItemRelationship", &["callCount", "errorCount"]),
    ("IoTFleet", &["deviceCount", "onlineDeviceCount"]),
    (
        "KubernetesCluster",
        &["nodeCount", "podCount", "namespaceCount"],
    ),
    (
        "NetworkDevice",
        &[
            "discoveredName",
            "discoveredNameSource",
            "discoveredDetails",
            "macAddress",
            "isMacAddressLearned",
            "sysDescr",
            "sysName",
            "sysObjectId",
            "sysLocation",
            "sysContact",
            "vendor",
            "deviceModel",
            "serialNumber",
            "firmwareVersion",
            "softwareVersion",
            "cdpNeighbors",
            "lldpNeighbors",
            "snmpTableSnapshot",
            "transceiverSnapshot",
            "isReachable",
            "isSnmpReachable",
            "interfacesTotal",
            "interfacesUp",
            "interfacesDown",
        ],
    ),
    (
        "PodmanHost",
        &["containersRunning", "containersStopped", "containersPaused"],
    ),
    ("Probe", &["probeVersion"]),
    (
        "ProxmoxCluster",
        &[
            "nodeCount",
            "onlineNodeCount",
            "guestCount",
            "storageCount",
            "guestsWithoutBackupCount",
        ],
    ),
    ("Runner", &["connectionStatus"]),
    ("RunbookExecution", &["failureReason"]),
    ("ScheduledMaintenanceTemplate", &["scheduleNextEventAt"]),
    (
        "StorageArray",
        &[
            "openAlertCount",
            "criticalAlertCount",
            "warningAlertCount",
            "volumeCount",
            "hostCount",
            "podCount",
            "fileSystemCount",
            "bucketCount",
            "hardwareComponentCount",
            "unhealthyHardwareCount",
            "healthStatus",
        ],
    ),
    (
        "TelemetryException",
        &[
            "occuranceCount",
            "firstSeenInRelease",
            "lastSeenInRelease",
            "regressedAt",
        ],
    ),
    (
        "XcpNgPool",
        &[
            "hostCount",
            "runningHostCount",
            "disabledHostCount",
            "vmCount",
            "runningVmCount",
            "storageRepositoryCount",
            "vdiCount",
            "storageCapacityBytes",
            "storageUsedBytes",
        ],
    ),
];

/// Per-table secret columns always redacted to `[REDACTED]` (`AUDIT_LOG_SECRET_COLUMNS`).
const AUDIT_LOG_SECRET_COLUMNS: &[(&str, &[&str])] = &[
    ("AIAgent", &["key"]),
    ("DashboardDomain", &["customCertificateKey"]),
    ("Form", &["shareKey"]),
    ("FormDomain", &["customCertificateKey"]),
    ("IoTDeviceCredential", &["secretKey"]),
    (
        "NetworkDevice",
        &[
            "snmpCommunityString",
            "snmpV3Auth",
            "snmpV3AuthKey",
            "snmpV3PrivKey",
        ],
    ),
    (
        "NetworkDeviceDiscoveryScan",
        &[
            "snmpCommunityString",
            "snmpConfigs",
            "snmpV3AuthKey",
            "snmpV3PrivKey",
        ],
    ),
    ("OpenStackProjectNotice", &["webhookUrl"]),
    ("Probe", &["key"]),
    ("ProjectSCIM", &["bearerToken"]),
    ("ProjectSMTPConfig", &["password", "clientSecret"]),
    ("Runner", &["key"]),
    ("StatusPageDomain", &["customCertificateKey"]),
    ("StatusPageSCIM", &["bearerToken"]),
    ("StatusPageSubscriber", &["subscriberWebhook"]),
    ("TelemetryIngestionKey", &["secretKey"]),
    ("Workflow", &["webhookSecretKey", "incomingEmailSecretKey"]),
    ("WorkspaceProjectAuthToken", &["miscData"]),
];

/// Per-table display-name fallback columns (`AUDIT_LOG_RESOURCE_NAME_COLUMNS`).
const AUDIT_LOG_RESOURCE_NAME_COLUMNS: &[(&str, &[&str])] = &[
    ("TelemetryException", &["exceptionType", "message"]),
    ("DataPipeline", &["jobNamespace", "jobName"]),
    ("RunbookExecution", &["runbookNameSnapshot"]),
    ("IncomingCallPolicyPhoneNumber", &["phoneNumber"]),
];

/// Generic name-like fallback columns (`NAME_LIKE_COLUMNS`).
pub const AUDIT_NAME_LIKE_COLUMNS: &[&str] = &["templateName", "fullDomain"];

/// Secret name fragments checked after stripping `-`, `_`, `.`, and spaces (`SECRET_NAME_PARTS`).
const SECRET_NAME_PARTS: &[&str] = &[
    "secret",
    "password",
    "passwd",
    "passphrase",
    "token",
    "apikey",
    "privatekey",
    "privkey",
    "authkey",
    "accesskey",
    "signingkey",
    "credential",
    "bearer",
    "community",
    "webhook",
    "connectionstring",
    "authorization",
    "cookie",
];

/// Per-operation audit exclusions from Node `@EnableAuditLog({ create: false, ... })`.
pub fn is_operation_excluded_from_audit(table_name: &str, action: &str) -> bool {
    matches!(
        (table_name, action),
        ("InventoryItem", "Create")
            | ("SecurityEntityRisk", "Create")
            | ("SecurityEntityRisk", "Update")
    )
}

/// Returns `true` if `table_name` is excluded from automatic CRUD audit logging.
pub fn is_audit_table_exempt(table_name: &str) -> bool {
    AUDIT_LOG_EXEMPT_TABLES.contains(&table_name)
}

/// Returns `true` if `table_name` is a top-level resource with its own Audit Logs tab.
pub fn is_audit_root_resource_table(table_name: &str) -> bool {
    AUDIT_LOG_ROOT_RESOURCE_TABLES.contains(&table_name)
}

/// Returns `true` if `name` is a worker bookkeeping timestamp (`last*At` / `next*At`).
pub fn is_worker_timestamp_name(name: &str) -> bool {
    if !name.ends_with("At") || name.len() < 7 {
        return false;
    }
    let Some(rest) = name
        .strip_prefix("last")
        .or_else(|| name.strip_prefix("next"))
    else {
        return false;
    };
    rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Normalizes a column or JSON key name for secret-name matching (`toComparableName`).
pub fn to_comparable_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' '))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Returns `true` if a column or JSON key name looks like it holds a secret (`looksLikeSecretName`).
pub fn looks_like_secret_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 256 {
        return false;
    }
    let comparable = to_comparable_name(name);
    SECRET_NAME_PARTS
        .iter()
        .any(|part| comparable.contains(part))
}

/// Returns `true` if `(table_name, col_name)` is listed in `AUDIT_LOG_REPORTED_COLUMNS`,
/// `REPORTED_COLUMN_NAMES`, or is a worker timestamp (`last*At`/`next*At`).
pub fn is_audit_reported_column(table_name: &str, col_name: &str) -> bool {
    REPORTED_COLUMN_NAMES.contains(&col_name)
        || is_worker_timestamp_name(col_name)
        || AUDIT_LOG_REPORTED_COLUMNS
            .iter()
            .any(|(t, cols)| *t == table_name && cols.contains(&col_name))
}

/// Returns `true` if `(table_name, col_name)` is listed in `AUDIT_LOG_SECRET_COLUMNS`
/// or carries a secret name/flag (excluding ObjectID `*Id` columns).
pub fn is_audit_secret_column(
    table_name: &str,
    col_name: &str,
    col: Option<&PgColumnDescriptor>,
) -> bool {
    if AUDIT_LOG_SECRET_COLUMNS
        .iter()
        .any(|(t, cols)| *t == table_name && cols.contains(&col_name))
    {
        return true;
    }
    if let Some(c) = col {
        if c.secret
            || c.encrypted
            || c.hashed
            || matches!(c.column_type, Some("Hashed String" | "One Time Password"))
        {
            return true;
        }
        if matches!(c.column_type, Some("Object ID" | "ObjectID" | "Entity"))
            && (col_name.ends_with("Id") || col_name.ends_with("ID"))
        {
            return false;
        }
    }
    looks_like_secret_name(col_name)
}

/// Returns per-table custom resource name columns from `AUDIT_LOG_RESOURCE_NAME_COLUMNS`.
pub fn resource_name_columns_for_table(table_name: &str) -> Option<&'static [&'static str]> {
    AUDIT_LOG_RESOURCE_NAME_COLUMNS
        .iter()
        .find(|(t, _)| *t == table_name)
        .map(|(_, cols)| *cols)
}

/// Helper to insert a header value when valid.
fn insert_header(headers: &mut HeaderMap, name: HeaderName, val: &str) {
    if let Ok(v) = HeaderValue::from_str(val) {
        headers.insert(name, v);
    }
}

/// Helper to insert a header name/value pair when both are valid HTTP tokens.
fn insert_header_pair(headers: &mut HeaderMap, name: &str, val: &str) {
    if let Ok(hdr_name) = HeaderName::from_bytes(name.as_bytes()) {
        insert_header(headers, hdr_name, val);
    }
}

/// Shared transient delivery error adapter.
fn transient_err<E: fmt::Display>(err: E) -> AuditExportDeliveryError {
    AuditExportDeliveryError::transient(err.to_string())
}

/// Infers `(root_resource_type, fk_column_name)` from a table name and `(relation_type, target_table, join_column)` tuples.
fn infer_root_resource_from_relations<'a>(
    table_name: &str,
    relations: &[(&'a str, &'a str, Option<&'a str>)],
) -> Option<(&'static str, &'a str)> {
    if is_audit_root_resource_table(table_name) {
        return None;
    }
    let mut best_len: usize = 0;
    let mut best: Option<(&'static str, &'a str)> = None;
    let mut tied = false;

    for &(rel_type, target, join_col) in relations {
        if rel_type != "many-to-one" {
            continue;
        }
        if target == table_name
            || !table_name.starts_with(target)
            || !is_audit_root_resource_table(target)
        {
            continue;
        }
        let Some(fk_col) = join_col else {
            continue;
        };
        let target_type = find_table(target)
            .map(|t| t.singular_name)
            .unwrap_or("Unknown");
        let len = target.len();
        if best.is_some() && len == best_len {
            if best.is_some_and(|(_, existing_fk)| existing_fk != fk_col) {
                tied = true;
            }
            continue;
        }
        if len > best_len {
            best_len = len;
            best = Some((target_type, fk_col));
            tied = false;
        }
    }
    if tied {
        None
    } else {
        best
    }
}

/// Infers `(root_resource_type, fk_column_name)` for `table` using Node's exact
/// `inferRootResource` rules (`packages/Common/Types/AuditLog/AuditLogCoverage.ts`):
///
/// - A table in [`AUDIT_LOG_ROOT_RESOURCE_TABLES`] is ALWAYS its own root (`None`).
/// - Otherwise, searches `many-to-one` relations pointing to a table in
///   [`AUDIT_LOG_ROOT_RESOURCE_TABLES`] whose table name is a prefix of `table.table_name`,
///   picking the longest matching root table name; ties between distinct FK columns resolve to `None`.
pub fn infer_root_resource_column(
    table: &PgTableDescriptor,
) -> Option<(&'static str, &'static str)> {
    let rels: Vec<(&'static str, &'static str, Option<&'static str>)> = table
        .relations()
        .iter()
        .map(|r| (r.relation_type, r.target_table, r.join_column))
        .collect();
    infer_root_resource_from_relations(table.table_name, &rels)
}

/// Bounds large string or JSON values so huge payloads never flood ClickHouse `AuditLogV2`.
pub fn limit_audit_value(value: Value) -> Value {
    match value {
        Value::String(s) => {
            if s.chars().count() <= AUDIT_LOG_MAX_STRING_CHARS {
                Value::String(s)
            } else {
                let prefix: String = s.chars().take(AUDIT_LOG_MAX_STRING_CHARS).collect();
                Value::String(format!("{prefix}… (truncated)"))
            }
        }
        Value::Object(map) => {
            let encoded = Value::Object(map.clone()).to_string();
            if encoded.len() <= AUDIT_LOG_MAX_JSON_BYTES {
                Value::Object(map)
            } else {
                Value::String(format!(
                    "[JSON object: {} keys, {} bytes]",
                    map.len(),
                    encoded.len()
                ))
            }
        }
        Value::Array(items) => {
            let encoded = Value::Array(items.clone()).to_string();
            if encoded.len() <= AUDIT_LOG_MAX_JSON_BYTES {
                Value::Array(items)
            } else {
                Value::String(format!(
                    "[JSON array: {} items, {} bytes]",
                    items.len(),
                    encoded.len()
                ))
            }
        }
        other => other,
    }
}

/// The fields of `project_id`'s entry about a session event, in Node's order
/// (`AuditLogSessionEntries.getSessionEntryChanges`, `getStatusPageSessionEntryChanges`): each
/// only when it is known. A project's own single sign-on provider is named in that project's
/// audit log alone.
pub fn build_session_audit_changes(event: &SessionAuditEvent, project_id: Uuid) -> Vec<Value> {
    let provider = event
        .sso_provider
        .as_ref()
        .filter(|_| event.sso_project_id.is_none_or(|owner| owner == project_id));
    let at = |moment: Option<DateTime<Utc>>| {
        moment.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
    };
    [
        ("reason", event.reason.clone()),
        ("signInMethod", event.sign_in_method.clone()),
        ("ssoProvider", provider.cloned()),
        ("secondFactor", event.second_factor.clone()),
        ("device", event.device.clone()),
        ("ipAddress", event.ip_address.clone()),
        ("location", event.location.clone()),
        ("signedInAt", at(event.signed_in_at)),
        ("lastActiveAt", at(event.last_active_at)),
        ("endedAt", at(event.ended_at)),
    ]
    .into_iter()
    .filter_map(|(field, value)| {
        let value = value?.trim().to_string();
        (!value.is_empty()).then(|| json!({ "field": field, "newValue": value }))
    })
    .collect()
}

/// The fields of `project_id`'s entry about a failed sign-in, in Node's order
/// (`AuditLogSessionEntries.getSignInFailureEntryChanges`, issue #6788): why it failed, how many
/// attempts the entry stands for when more than its own, how it tried to sign in - a project's
/// own single sign-on provider named in that project's entry alone - the device, the address and
/// the place, and when the first of its attempts was made. Never anything the person typed.
pub fn build_sign_in_failure_changes(
    event: &SignInFailureAuditEvent,
    project_id: Uuid,
) -> Vec<Value> {
    let failed_attempts = event.failed_attempts.max(1);
    let stands_for_more = failed_attempts > 1;
    let is_single_sign_on = matches!(
        event.sign_in_method.as_deref(),
        Some("SAML single sign-on" | "OpenID Connect single sign-on")
    );
    let provider = event
        .sso_provider
        .clone()
        .filter(|_| is_single_sign_on)
        .filter(|_| event.sso_project_id.is_none_or(|owner| owner == project_id));
    [
        ("reason", Some(event.reason.description().to_string())),
        (
            "failedAttempts",
            stands_for_more.then(|| failed_attempts.to_string()),
        ),
        ("signInMethod", event.sign_in_method.clone()),
        ("ssoProvider", provider),
        ("device", event.device.clone()),
        ("ipAddress", event.ip_address.clone()),
        ("location", event.location.clone()),
        (
            "firstFailedAt",
            event
                .first_failed_at
                .filter(|_| stands_for_more)
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ),
    ]
    .into_iter()
    .filter_map(|(field, value)| {
        let value = value?.trim().to_string();
        (!value.is_empty()).then(|| json!({ "field": field, "newValue": value }))
    })
    .collect()
}

// ============================================================================
// Secret decryption & merging (AuditLogExport.secrets & BackupSetting.secrets)
// ============================================================================

/// Decrypts an encrypted JSON secrets string (OpenSSL `SaltedAES` via `ou_crypto`) or parses
/// a plain JSON object (for tests or unsaved requests).
pub fn decrypt_json_secrets(
    raw: Option<&str>,
    encryption_secret: &str,
    previous_secret: Option<&str>,
) -> Result<Map<String, Value>, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Map::new());
    };
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let parsed: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("Invalid secrets JSON: {e}"))?;
        return parsed
            .as_object()
            .cloned()
            .ok_or_else(|| "Secrets JSON must be an object".to_string());
    }
    let plaintext = ou_crypto::decrypt_strict(trimmed, encryption_secret)
        .or_else(|| previous_secret.and_then(|prev| ou_crypto::decrypt_strict(trimmed, prev)))
        .ok_or_else(|| "Failed to decrypt stored secrets".to_string())?;
    let parsed: Value = serde_json::from_str(&plaintext)
        .map_err(|e| format!("Decrypted secrets are not valid JSON: {e}"))?;
    parsed
        .as_object()
        .cloned()
        .ok_or_else(|| "Decrypted secrets must be a JSON object".to_string())
}

/// Overlays unsaved form secret edits onto stored decrypted secrets using Node's exact rules:
/// - `null` removes the key,
/// - non-empty string replaces the key,
/// - empty string keeps the stored key.
pub fn merge_secret_overrides(
    stored: &Map<String, Value>,
    overrides: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut out = stored.clone();
    if let Some(patch) = overrides {
        for (k, v) in patch {
            match v {
                Value::Null => {
                    out.remove(k);
                }
                Value::String(s) if s.trim().is_empty() => {}
                other => {
                    out.insert(k.clone(), other.clone());
                }
            }
        }
    }
    out
}

// ============================================================================
// Audit Log Export Record Formatting & Retry Backoff
// ============================================================================

/// Exponential retry backoff in minutes (`1, 2, 4, 8, 16, 32, 60`).
pub fn export_backoff_minutes(consecutive_failures: i32) -> i64 {
    let n = consecutive_failures.max(1) as u32;
    if n > 7 {
        return 60;
    }
    (1i64 << (n - 1)).min(60)
}

/// Converts a ClickHouse `AuditLogV2` JSON row into Node's versioned `AuditLogExportRecord`.
pub fn format_export_record(ch_row: &Value, schema_version: u8) -> Value {
    let version = if matches!(schema_version, 1..=3) {
        schema_version
    } else {
        1
    };
    let parsed_changes: Vec<Value> = match ch_row.get("changes") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_default(),
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };
    let changes: Vec<Value> = parsed_changes
        .into_iter()
        .map(|mut ch| {
            if let Some(obj) = ch.as_object_mut() {
                if version == 1 {
                    obj.remove("summary");
                } else if !obj.contains_key("summary") {
                    obj.insert("summary".to_string(), Value::Null);
                }
            }
            ch
        })
        .collect();

    let opt_str = |key: &str| -> Value {
        ch_row
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null)
    };
    let id_val = ch_row
        .get("_id")
        .or_else(|| ch_row.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let created_at_raw = ch_row
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let created_at = normalize_iso_timestamp(created_at_raw);

    let mut out = Map::new();
    out.insert("schemaVersion".to_string(), json!(version));
    out.insert("id".to_string(), json!(id_val));
    out.insert("createdAt".to_string(), json!(created_at));
    out.insert("projectId".to_string(), opt_str("projectId"));
    out.insert("action".to_string(), opt_str("action"));
    out.insert("resourceType".to_string(), opt_str("resourceType"));
    out.insert("resourceId".to_string(), opt_str("resourceId"));
    out.insert("resourceName".to_string(), opt_str("resourceName"));
    out.insert("rootResourceType".to_string(), opt_str("rootResourceType"));
    out.insert("rootResourceId".to_string(), opt_str("rootResourceId"));
    out.insert("userId".to_string(), opt_str("userId"));
    out.insert("userName".to_string(), opt_str("userName"));
    out.insert("userEmail".to_string(), opt_str("userEmail"));
    out.insert("userType".to_string(), opt_str("userType"));
    out.insert("apiKeyId".to_string(), opt_str("apiKeyId"));
    out.insert("apiKeyName".to_string(), opt_str("apiKeyName"));
    out.insert("mcpOAuthGrantId".to_string(), opt_str("mcpOAuthGrantId"));
    out.insert("mcpClientName".to_string(), opt_str("mcpClientName"));
    out.insert("workflowId".to_string(), opt_str("workflowId"));
    out.insert("workflowName".to_string(), opt_str("workflowName"));
    if version >= 3 {
        out.insert("workflowRunAs".to_string(), opt_str("workflowRunAs"));
        out.insert(
            "workflowRunAsCustomRoleName".to_string(),
            opt_str("workflowRunAsCustomRoleName"),
        );
        out.insert(
            "workflowRunAsGiverUserId".to_string(),
            opt_str("workflowRunAsGiverUserId"),
        );
        out.insert(
            "workflowRunAsGiverApiKeyId".to_string(),
            opt_str("workflowRunAsGiverApiKeyId"),
        );
        out.insert(
            "workflowRunAsGiverName".to_string(),
            opt_str("workflowRunAsGiverName"),
        );
    }
    out.insert("changes".to_string(), Value::Array(changes));
    Value::Object(out)
}

/// Builds a synthetic `action: "Test"` export record for `/audit-log-export/test`.
pub fn build_test_export_record(
    project_id: Option<Uuid>,
    schema_version: u8,
    now: DateTime<Utc>,
) -> Value {
    let raw = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": now.to_rfc3339(),
        "projectId": project_id.map(|id| id.to_string()),
        "action": "Test",
        "resourceType": "Audit Log Export",
        "resourceId": Uuid::nil().to_string(),
        "resourceName": "OneUptime audit log export connection test",
        "rootResourceType": "Audit Log Export",
        "rootResourceId": Uuid::nil().to_string(),
        "userType": "System",
        "changes": [],
    });
    format_export_record(&raw, schema_version)
}

fn normalize_iso_timestamp(raw: &str) -> String {
    if raw.contains('T') {
        return raw.to_string();
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f") {
        return dt.and_utc().to_rfc3339();
    }
    raw.to_string()
}

/// Receipt returned after an audit log export destination confirms delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditExportDeliveryReceipt {
    /// Destination path / URL / endpoint where the batch was delivered.
    pub location: String,
    /// Human-readable confirmation sentence.
    pub message: String,
}

/// Error returned when delivering an audit log export batch fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditExportDeliveryError {
    /// Operator-facing explanation.
    pub message: String,
    /// True for transient errors (5xx, 408, 429, network) that should be retried.
    pub retryable: bool,
}

impl AuditExportDeliveryError {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }

    fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }
}

fn cfg_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn normalize_folder(raw: Option<&str>, default_folder: &str) -> String {
    let base = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_folder);
    let stripped = base.trim_start_matches('/');
    if stripped.ends_with('/') {
        stripped.to_string()
    } else {
        format!("{stripped}/")
    }
}

fn records_to_ndjson(records: &[Value]) -> String {
    let mut out = String::new();
    for rec in records {
        out.push_str(&rec.to_string());
        out.push('\n');
    }
    out
}

/// Validates required configuration & secret fields for an audit log export destination.
pub fn validate_export_destination(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<(), AuditExportDeliveryError> {
    match dest_type {
        "webhook" => {
            let url = cfg_str(config, "url").ok_or_else(|| {
                AuditExportDeliveryError::permanent("Webhook destination requires a valid `url`.")
            })?;
            let parsed = Url::parse(url).map_err(|e| {
                AuditExportDeliveryError::permanent(format!("Invalid webhook URL: {e}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(AuditExportDeliveryError::permanent(
                    "Webhook URL must use http or https.",
                ));
            }
            Ok(())
        }
        "s3" | "s3-compatible" => {
            if cfg_str(config, "bucket").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "S3 destination requires `bucket`.",
                ));
            }
            if dest_type == "s3-compatible" && cfg_str(config, "endpoint").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "S3-compatible destination requires `endpoint`.",
                ));
            }
            if cfg_str(config, "accessKeyId").is_none()
                || cfg_str(secrets, "secretAccessKey").is_none()
            {
                return Err(AuditExportDeliveryError::permanent(
                    "S3 destination requires `accessKeyId` and `secretAccessKey`.",
                ));
            }
            Ok(())
        }
        "azure-blob-storage" => {
            if cfg_str(config, "accountName").is_none() || cfg_str(config, "container").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "Azure Blob Storage destination requires `accountName` and `container`.",
                ));
            }
            let auth = cfg_str(config, "authentication").unwrap_or("sas");
            match auth {
                "access-key" => {
                    if cfg_str(secrets, "accountKey").is_none() {
                        return Err(AuditExportDeliveryError::permanent(
                            "Azure Blob Storage access-key authentication requires `accountKey`.",
                        ));
                    }
                }
                _ => {
                    if cfg_str(secrets, "sasToken").is_none() {
                        return Err(AuditExportDeliveryError::permanent(
                            "Azure Blob Storage SAS authentication requires `sasToken`.",
                        ));
                    }
                }
            }
            Ok(())
        }
        "google-cloud-storage" => {
            if cfg_str(config, "bucket").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "Google Cloud Storage destination requires `bucket`.",
                ));
            }
            if cfg_str(secrets, "serviceAccountJson").is_none()
                && cfg_str(secrets, "accessToken").is_none()
            {
                return Err(AuditExportDeliveryError::permanent(
                    "Google Cloud Storage destination requires `serviceAccountJson`.",
                ));
            }
            Ok(())
        }
        "syslog" => {
            if cfg_str(config, "host").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "Syslog destination requires `host`.",
                ));
            }
            let protocol = cfg_str(config, "protocol").unwrap_or("tls");
            if !matches!(protocol, "tcp" | "udp" | "tls") {
                return Err(AuditExportDeliveryError::permanent(
                    "Syslog protocol must be `tls`, `tcp`, or `udp`.",
                ));
            }
            Ok(())
        }
        other => Err(AuditExportDeliveryError::permanent(format!(
            "Unsupported audit log export destination type: `{other}`."
        ))),
    }
}

/// Computes `sha256=<hex>` HMAC-SHA256 webhook signature (`signWebhookBody`).
pub fn sign_webhook_body(secret: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let sig = hmac::sign(&key, body);
    format!("sha256={}", hex::encode(sig.as_ref()))
}

fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> Vec<u8> {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().to_vec()
}

/// Whose request to an S3 API it is, and where.
#[derive(Clone, Copy)]
pub struct S3SigningKey<'a> {
    /// The bucket's region.
    pub region: &'a str,
    /// The access key's ID.
    pub access_key_id: &'a str,
    /// The access key's secret.
    pub secret_access_key: &'a str,
}

/// Never prints the secret.
impl fmt::Debug for S3SigningKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3SigningKey")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// A request to an S3 API, as its signature covers it.
#[derive(Debug, Clone, Copy)]
pub struct S3Request<'a> {
    /// Its HTTP method.
    pub method: &'a str,
    /// Its path, encoded.
    pub path: &'a str,
    /// Its query, encoded and in order.
    pub query: &'a str,
    /// Its `Host` header.
    pub host: &'a str,
    /// Its own `x-amz-*` headers, beside the ones the signature adds.
    pub headers: &'a [(&'a str, &'a str)],
    /// The SHA-256 of its body, in hexadecimal.
    pub payload_sha256: &'a str,
}

impl S3SigningKey<'_> {
    /// The headers that sign a request (AWS Signature Version 4): `x-amz-date`,
    /// `x-amz-content-sha256` and `Authorization`.
    pub fn sign(&self, request: &S3Request<'_>, now: DateTime<Utc>) -> Vec<(String, String)> {
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let mut headers = vec![
            ("host", request.host),
            ("x-amz-content-sha256", request.payload_sha256),
            ("x-amz-date", &amz_date),
        ];
        headers.extend_from_slice(request.headers);
        headers.sort_unstable();
        let canonical_headers: String = headers
            .iter()
            .map(|(name, value)| format!("{name}:{value}\n"))
            .collect();
        let names: Vec<&str> = headers.iter().map(|(name, _)| *name).collect();
        let signed_headers = names.join(";");
        let S3Request {
            method,
            path,
            query,
            payload_sha256,
            ..
        } = request;
        let canonical_request = format!(
            "{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let canonical_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));
        let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{canonical_hash}");

        let k_date = hmac_sha256_bytes(
            format!("AWS4{}", self.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        );
        let k_region = hmac_sha256_bytes(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256_bytes(&k_region, b"s3");
        let k_signing = hmac_sha256_bytes(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256_bytes(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key_id
        );
        vec![
            ("x-amz-date".to_string(), amz_date),
            (
                "x-amz-content-sha256".to_string(),
                payload_sha256.to_string(),
            ),
            ("Authorization".to_string(), authorization),
        ]
    }
}

/// Resolves the Azure Blob Storage host for `account_name` and `cloud` (`public`/`usgov`/`china`).
pub fn azure_blob_host(account_name: &str, cloud: Option<&str>) -> String {
    let suffix = match cloud.unwrap_or("public") {
        "usgov" => "blob.core.usgovcloudapi.net",
        "china" => "blob.core.chinacloudapi.cn",
        _ => "blob.core.windows.net",
    };
    format!("{account_name}.{suffix}")
}

/// Builds an Azure Storage SharedKey authorization header for `PUT` Block Blob / `GET` / `DELETE`.
#[allow(clippy::too_many_arguments)]
pub fn sign_azure_shared_key(
    method: &str,
    account_name: &str,
    account_key_b64: &str,
    canonicalized_resource: &str,
    content_length: Option<u64>,
    content_type: &str,
    x_ms_headers: &[(&str, &str)],
) -> Result<String, String> {
    let key_bytes = BASE64_STD
        .decode(account_key_b64.trim())
        .map_err(|e| format!("Invalid Azure accountKey base64: {e}"))?;
    let len_str = content_length
        .filter(|&n| n > 0)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let mut sorted_ms: Vec<(&str, &str)> = x_ms_headers.to_vec();
    sorted_ms.sort_by_key(|(k, _)| *k);
    let canonical_headers: String = sorted_ms
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect();
    let string_to_sign = format!(
        "{method}\n\n\n{len_str}\n\n{content_type}\n\n\n\n\n\n\n{canonical_headers}{canonicalized_resource}"
    );
    let sig = hmac_sha256_bytes(&key_bytes, string_to_sign.as_bytes());
    Ok(format!(
        "SharedKey {account_name}:{}",
        BASE64_STD.encode(sig)
    ))
}

/// Percent-encodes an object key path while preserving `/` separators.
pub fn encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

/// Percent-encodes a single URL query parameter value.
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

async fn resolve_url_ips(parsed: &Url) -> Result<Vec<IpAddr>, AuditExportDeliveryError> {
    let host = parsed.host_str().unwrap_or_default();
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let port = parsed.port_or_known_default().unwrap_or(443);
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    tokio::net::lookup_host((bare_host, port))
        .await
        .map(|addrs| addrs.map(|a| a.ip()).collect())
        .map_err(|e| AuditExportDeliveryError::transient(format!("DNS lookup failed: {e}")))
}

async fn send_ssrf_checked(
    policy: &SsrfPolicy,
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Bytes>,
) -> Result<(u16, String), AuditExportDeliveryError> {
    let parsed = Url::parse(url)
        .map_err(|e| AuditExportDeliveryError::permanent(format!("Invalid URL: {e}")))?;
    let ips = resolve_url_ips(&parsed).await?;
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(30),
        ..RetryConfig::default()
    };
    match send_pinned_request_direct(policy, &retry, method, url, ips, headers, body).await {
        Ok(resp) => {
            let status = resp.status.as_u16();
            let text = String::from_utf8_lossy(&resp.body)
                .chars()
                .take(400)
                .collect();
            Ok((status, text))
        }
        Err(err) => {
            let msg = err.to_string();
            let retryable = !msg.contains("SSRF") && !msg.contains("blocked");
            Err(AuditExportDeliveryError {
                message: msg,
                retryable,
            })
        }
    }
}

fn classify_http_failure(service: &str, status: u16, detail: &str) -> AuditExportDeliveryError {
    let retryable = status == 408 || status == 429 || status >= 500;
    let suffix = if detail.trim().is_empty() {
        String::new()
    } else {
        format!(" Response: {}", detail.trim())
    };
    AuditExportDeliveryError {
        message: format!("{service} rejected the audit log export (HTTP {status}).{suffix}"),
        retryable,
    }
}

fn parse_pem_der(pem: &str) -> Result<Vec<u8>, String> {
    let normalized = pem.replace("\\n", "\n");
    let body: String = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    BASE64_STD
        .decode(body)
        .map_err(|e| format!("Invalid PEM private key base64: {e}"))
}

async fn fetch_gcs_access_token(
    policy: &SsrfPolicy,
    service_account_json: &str,
    now: DateTime<Utc>,
) -> Result<String, AuditExportDeliveryError> {
    #[derive(Deserialize)]
    struct ServiceAccount {
        client_email: String,
        private_key: String,
        #[serde(default)]
        token_uri: Option<String>,
    }
    let sa: ServiceAccount = serde_json::from_str(service_account_json).map_err(|e| {
        AuditExportDeliveryError::permanent(format!("Invalid Google serviceAccountJson: {e}"))
    })?;
    let token_uri = sa
        .token_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://oauth2.googleapis.com/token");
    let der = parse_pem_der(&sa.private_key).map_err(AuditExportDeliveryError::permanent)?;
    let key_pair = RsaKeyPair::from_pkcs8(&der).map_err(|_| {
        AuditExportDeliveryError::permanent(
            "Invalid RSA PKCS#8 private_key in Google serviceAccountJson.",
        )
    })?;
    let header_b64 = BASE64_URL.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let iat = now.timestamp();
    let claims = json!({
        "iss": sa.client_email,
        "scope": "https://www.googleapis.com/auth/devstorage.read_write",
        "aud": token_uri,
        "iat": iat,
        "exp": iat + 3600,
    });
    let claims_b64 = BASE64_URL.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        )
        .map_err(transient_err)?;
    let assertion = format!("{signing_input}.{}", BASE64_URL.encode(&sig));
    let form_body = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let (status, body) = send_ssrf_checked(
        policy,
        Method::POST,
        token_uri,
        headers,
        Some(Bytes::from(form_body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure(
            "Google OAuth token endpoint",
            status,
            &body,
        ));
    }
    let parsed: Value = serde_json::from_str(&body).map_err(|e| {
        AuditExportDeliveryError::transient(format!("Invalid Google OAuth token JSON: {e}"))
    })?;
    parsed["access_token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            AuditExportDeliveryError::transient(
                "Google OAuth response did not include `access_token`.",
            )
        })
}

/// Formats one audit log record as an RFC 5424 syslog message (`<110>1 ...`).
pub fn format_rfc5424_syslog_message(hostname: &str, record: &Value, now: DateTime<Utc>) -> String {
    let ts = record
        .get("createdAt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| now.to_rfc3339());
    let clean_host = if hostname.trim().is_empty() {
        "oneuptime"
    } else {
        hostname.trim()
    };
    format!(
        "<{AUDIT_LOG_EXPORT_SYSLOG_PRIORITY}>1 {ts} {clean_host} oneuptime - audit-log - {}",
        record
    )
}

/// Frames an RFC 5424 syslog message with octet counting (`<len> <msg>`) or newline (`<msg>\n`).
pub fn frame_syslog_message(message: &str, framing: &str) -> String {
    if framing == "newline" {
        format!("{message}\n")
    } else {
        format!("{} {message}", message.len())
    }
}

/// Delivers one batch of formatted [`AuditLogExportRecord`] JSON objects to the configured
/// destination (`webhook`, `s3`, `s3-compatible`, `azure-blob-storage`, `google-cloud-storage`,
/// `syslog`). Never fakes success!
#[allow(clippy::too_many_arguments)]
pub async fn deliver_audit_export_batch(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    validate_export_destination(dest_type, config, secrets)?;
    if records.is_empty() {
        return Err(AuditExportDeliveryError::permanent(
            "Refusing to deliver an empty audit log export batch.",
        ));
    }

    match dest_type {
        "webhook" => deliver_webhook_batch(config, secrets, batch_id, records, ssrf_policy).await,
        "s3" | "s3-compatible" => {
            deliver_s3_batch(
                dest_type,
                config,
                secrets,
                batch_id,
                records,
                ssrf_policy,
                is_test,
                now,
            )
            .await
        }
        "azure-blob-storage" => {
            deliver_azure_batch(
                config,
                secrets,
                batch_id,
                records,
                ssrf_policy,
                is_test,
                now,
            )
            .await
        }
        "google-cloud-storage" => {
            deliver_gcs_batch(
                config,
                secrets,
                batch_id,
                records,
                ssrf_policy,
                is_test,
                now,
            )
            .await
        }
        _ => deliver_syslog_batch(config, records, now).await,
    }
}

/// Retries [`deliver_audit_export_batch`] up to `max_attempts` on retryable failures.
#[allow(clippy::too_many_arguments)]
pub async fn deliver_audit_export_batch_with_retries(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
    max_attempts: usize,
    retry_delay: Duration,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let attempts = max_attempts.max(1);
    let mut last_err = AuditExportDeliveryError::permanent("Audit log export delivery failed.");
    for attempt in 0..attempts {
        match deliver_audit_export_batch(
            dest_type,
            config,
            secrets,
            batch_id,
            records,
            ssrf_policy,
            is_test,
            now,
        )
        .await
        {
            Ok(receipt) => return Ok(receipt),
            Err(err) => {
                let retryable = err.retryable;
                last_err = err;
                if !retryable || attempt + 1 >= attempts {
                    break;
                }
                if !retry_delay.is_zero() {
                    tokio::time::sleep(retry_delay).await;
                }
            }
        }
    }
    Err(last_err)
}

async fn deliver_webhook_batch(
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let url = cfg_str(config, "url").unwrap_or_default();
    let body_format = cfg_str(config, "bodyFormat").unwrap_or("json-array");
    let header_name_str =
        cfg_str(config, "headerName").unwrap_or(AUDIT_LOG_EXPORT_DEFAULT_WEBHOOK_HEADER);
    let header_value = cfg_str(secrets, "headerValue");
    let signing_secret = cfg_str(secrets, "signingSecret");

    // Iterative stack so HTTP 413 Payload Too Large splits the batch without async recursion.
    let mut chunks: Vec<(usize, usize)> = vec![(0, records.len())];
    while let Some((start, end)) = chunks.pop() {
        let slice = &records[start..end];
        let (payload, content_type) = if body_format == "ndjson" {
            (records_to_ndjson(slice), "application/x-ndjson")
        } else {
            (Value::Array(slice.to_vec()).to_string(), "application/json")
        };
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        headers.insert(
            HeaderName::from_static("x-oneuptime-event"),
            HeaderValue::from_static(AUDIT_LOG_EXPORT_WEBHOOK_EVENT),
        );
        insert_header(
            &mut headers,
            HeaderName::from_static("x-oneuptime-batch-id"),
            batch_id,
        );
        insert_header(
            &mut headers,
            HeaderName::from_static("x-oneuptime-entry-count"),
            &slice.len().to_string(),
        );
        if let Some(secret) = signing_secret {
            let sig = sign_webhook_body(secret, payload.as_bytes());
            insert_header(
                &mut headers,
                HeaderName::from_static("x-oneuptime-signature"),
                &sig,
            );
        }
        if let Some(cred) = header_value {
            let hdr_name = HeaderName::from_bytes(header_name_str.as_bytes()).map_err(|_| {
                AuditExportDeliveryError::permanent("Invalid webhook credential headerName.")
            })?;
            let hdr_val = HeaderValue::from_str(cred).map_err(|_| {
                AuditExportDeliveryError::permanent("Invalid webhook credential headerValue.")
            })?;
            headers.insert(hdr_name, hdr_val);
        }

        let (status, detail) = send_ssrf_checked(
            ssrf_policy,
            Method::POST,
            url,
            headers,
            Some(Bytes::from(payload)),
        )
        .await?;
        if (200..300).contains(&status) {
            continue;
        }
        if status == 413 && slice.len() > 1 {
            let mid = start + slice.len() / 2;
            chunks.push((mid, end));
            chunks.push((start, mid));
            continue;
        }
        return Err(classify_http_failure(
            "The webhook endpoint",
            status,
            &detail,
        ));
    }

    Ok(AuditExportDeliveryReceipt {
        location: url.to_string(),
        message: format!("Delivered {} audit log entry(ies) to {url}.", records.len()),
    })
}

fn build_export_object_key(
    folder: &str,
    batch_id: &str,
    is_test: bool,
    now: DateTime<Utc>,
) -> String {
    if is_test {
        format!("{folder}.oneuptime-audit-log-export-test.ndjson")
    } else {
        format!(
            "{folder}{}/{}/{}/{batch_id}.ndjson",
            now.format("%Y"),
            now.format("%m"),
            now.format("%d")
        )
    }
}

fn resolve_s3_export_target(
    bucket: &str,
    region: &str,
    endpoint: Option<&str>,
    encoded_key: &str,
) -> Result<(String, String, String), AuditExportDeliveryError> {
    if let Some(ep) = endpoint {
        let ep_trim = ep.trim_end_matches('/');
        let parsed = Url::parse(ep_trim).map_err(|e| {
            AuditExportDeliveryError::permanent(format!("Invalid S3 endpoint: {e}"))
        })?;
        let base_path = parsed.path().trim_end_matches('/');
        let uri = format!("{base_path}/{bucket}/{encoded_key}");
        let host_hdr = match parsed.port() {
            Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or_default()),
            None => parsed.host_str().unwrap_or_default().to_string(),
        };
        Ok((format!("{ep_trim}/{bucket}/{encoded_key}"), uri, host_hdr))
    } else {
        let host_hdr = format!("{bucket}.s3.{region}.amazonaws.com");
        let uri = format!("/{encoded_key}");
        Ok((format!("https://{host_hdr}{uri}"), uri, host_hdr))
    }
}

fn resolve_azure_export_base_url(
    account: &str,
    cloud: Option<&str>,
    endpoint: Option<&str>,
) -> String {
    match endpoint {
        Some(ep) => ep.trim_end_matches('/').to_string(),
        None => format!("https://{}", azure_blob_host(account, cloud)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn deliver_s3_batch(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let bucket = cfg_str(config, "bucket").unwrap_or_default();
    let region = cfg_str(config, "region").unwrap_or("us-east-1");
    let access_key = cfg_str(config, "accessKeyId").unwrap_or_default();
    let secret_key = cfg_str(secrets, "secretAccessKey").unwrap_or_default();
    let folder = normalize_folder(cfg_str(config, "folder"), AUDIT_LOG_EXPORT_DEFAULT_FOLDER);
    let key = build_export_object_key(&folder, batch_id, is_test, now);
    let encoded_key = encode_uri_path(&key);

    let (url, canonical_uri, host) =
        resolve_s3_export_target(bucket, region, cfg_str(config, "endpoint"), &encoded_key)?;
    let _ = dest_type;

    let body = records_to_ndjson(records);
    let payload_sha256 = hex::encode(Sha256::digest(body.as_bytes()));
    let key_of_bucket = S3SigningKey {
        region,
        access_key_id: access_key,
        secret_access_key: secret_key,
    };
    let signed = key_of_bucket.sign(
        &S3Request {
            method: "PUT",
            path: &canonical_uri,
            query: "",
            host: &host,
            headers: &[],
            payload_sha256: &payload_sha256,
        },
        now,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    for (k, v) in signed {
        insert_header_pair(&mut headers, &k, &v);
    }

    let (status, detail) = send_ssrf_checked(
        ssrf_policy,
        Method::PUT,
        &url,
        headers,
        Some(Bytes::from(body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure("S3 storage", status, &detail));
    }
    let location = format!("s3://{bucket}/{key}");
    Ok(AuditExportDeliveryReceipt {
        location: location.clone(),
        message: format!("A file was written to {location}."),
    })
}

async fn deliver_azure_batch(
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let account = cfg_str(config, "accountName").unwrap_or_default();
    let container = cfg_str(config, "container").unwrap_or_default();
    let cloud = cfg_str(config, "cloud");
    let auth = cfg_str(config, "authentication").unwrap_or("sas");
    let folder = normalize_folder(cfg_str(config, "folder"), AUDIT_LOG_EXPORT_DEFAULT_FOLDER);
    let key = build_export_object_key(&folder, batch_id, is_test, now);
    let encoded_key = encode_uri_path(&key);
    let base_url = resolve_azure_export_base_url(account, cloud, cfg_str(config, "endpoint"));

    let body = records_to_ndjson(records);
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(
        HeaderName::from_static("x-ms-blob-type"),
        HeaderValue::from_static("BlockBlob"),
    );
    headers.insert(
        HeaderName::from_static("x-ms-version"),
        HeaderValue::from_static("2022-11-02"),
    );

    let url = if auth == "access-key" {
        let key_b64 = cfg_str(secrets, "accountKey").unwrap_or_default();
        let x_ms_date = now.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        insert_header(
            &mut headers,
            HeaderName::from_static("x-ms-date"),
            &x_ms_date,
        );
        let canonical_res = format!("/{account}/{container}/{encoded_key}");
        let auth_hdr = sign_azure_shared_key(
            "PUT",
            account,
            key_b64,
            &canonical_res,
            Some(body.len() as u64),
            "application/x-ndjson",
            &[
                ("x-ms-blob-type", "BlockBlob"),
                ("x-ms-date", &x_ms_date),
                ("x-ms-version", "2022-11-02"),
            ],
        )
        .map_err(AuditExportDeliveryError::permanent)?;
        insert_header(
            &mut headers,
            HeaderName::from_static("authorization"),
            &auth_hdr,
        );
        format!("{base_url}/{container}/{encoded_key}")
    } else {
        let sas = cfg_str(secrets, "sasToken")
            .unwrap_or_default()
            .trim_start_matches('?');
        format!("{base_url}/{container}/{encoded_key}?{sas}")
    };

    let (status, detail) = send_ssrf_checked(
        ssrf_policy,
        Method::PUT,
        &url,
        headers,
        Some(Bytes::from(body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure("Azure Blob Storage", status, &detail));
    }
    let location = format!("azure://{account}/{container}/{key}");
    Ok(AuditExportDeliveryReceipt {
        location: location.clone(),
        message: format!("A file was written to {location}."),
    })
}

async fn deliver_gcs_batch(
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let bucket = cfg_str(config, "bucket").unwrap_or_default();
    let folder = normalize_folder(cfg_str(config, "folder"), AUDIT_LOG_EXPORT_DEFAULT_FOLDER);
    let key = build_export_object_key(&folder, batch_id, is_test, now);
    let token = if let Some(direct) = cfg_str(secrets, "accessToken") {
        direct.to_string()
    } else {
        let sa_json = cfg_str(secrets, "serviceAccountJson").unwrap_or_default();
        fetch_gcs_access_token(ssrf_policy, sa_json, now).await?
    };
    let endpoint = cfg_str(config, "endpoint")
        .map(|s| s.trim_end_matches('/'))
        .unwrap_or("https://storage.googleapis.com");
    let url = format!(
        "{endpoint}/upload/storage/v1/b/{}/o?uploadType=media&name={}",
        encode_uri_component(bucket),
        encode_uri_component(&key)
    );
    let body = records_to_ndjson(records);
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    insert_header(
        &mut headers,
        HeaderName::from_static("authorization"),
        &format!("Bearer {token}"),
    );

    let (status, detail) = send_ssrf_checked(
        ssrf_policy,
        Method::POST,
        &url,
        headers,
        Some(Bytes::from(body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure(
            "Google Cloud Storage",
            status,
            &detail,
        ));
    }
    let location = format!("gs://{bucket}/{key}");
    Ok(AuditExportDeliveryReceipt {
        location: location.clone(),
        message: format!("A file was written to {location}."),
    })
}

async fn deliver_syslog_batch(
    config: &Map<String, Value>,
    records: &[Value],
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let host = cfg_str(config, "host").unwrap_or_default();
    let protocol = cfg_str(config, "protocol").unwrap_or("tls");
    let default_port: u16 = if protocol == "udp" { 514 } else { 6514 };
    let port: u16 = config
        .get("port")
        .and_then(|v| {
            v.as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u16>().ok()))
        })
        .filter(|&p| p > 0)
        .unwrap_or(default_port);
    let framing = cfg_str(config, "framing").unwrap_or("octet-counting");
    let addr = format!("{host}:{port}");

    if protocol == "tls" {
        return Err(AuditExportDeliveryError::permanent(
            "Syslog over TLS is not yet configured in this runtime; use Webhook over HTTPS or Syslog over TCP/UDP on a private network.",
        ));
    }

    if protocol == "udp" {
        let max_size = config
            .get("maxMessageSize")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(AUDIT_LOG_EXPORT_MIN_SYSLOG_UDP_MAX_BYTES, 65507))
            .unwrap_or(AUDIT_LOG_EXPORT_DEFAULT_SYSLOG_UDP_MAX_BYTES);
        let socket = UdpSocket::bind("0.0.0.0:0").await.map_err(transient_err)?;
        socket.connect(&addr).await.map_err(transient_err)?;
        for rec in records {
            let mut msg = format_rfc5424_syslog_message("oneuptime", rec, now);
            if msg.len() > max_size {
                msg.truncate(max_size);
            }
            socket.send(msg.as_bytes()).await.map_err(transient_err)?;
        }
        return Ok(AuditExportDeliveryReceipt {
            location: format!("udp://{addr}"),
            message: format!("Sent {} syslog datagram(s) to udp://{addr}.", records.len()),
        });
    }

    let mut stream = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&addr))
        .await
        .map_err(transient_err)?
        .map_err(transient_err)?;

    for rec in records {
        let msg = format_rfc5424_syslog_message("oneuptime", rec, now);
        let framed = frame_syslog_message(&msg, framing);
        stream
            .write_all(framed.as_bytes())
            .await
            .map_err(transient_err)?;
    }
    stream.shutdown().await.map_err(transient_err)?;

    Ok(AuditExportDeliveryReceipt {
        location: format!("tcp://{addr}"),
        message: format!("Sent {} syslog message(s) to tcp://{addr}.", records.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::http::StatusCode;
    use axum::routing::{post, put};
    use axum::Router;
    use ou_db_pg::session_audit::{SessionAuditAction, SessionOwner};
    use ou_http_kit::AllowlistEntry;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    fn loopback_policy() -> SsrfPolicy {
        SsrfPolicy {
            allowlist: [AllowlistEntry::parse("127.0.0.1")]
                .into_iter()
                .flatten()
                .collect(),
            ..SsrfPolicy::default()
        }
    }

    #[test]
    fn an_s3_signing_key_prints_its_region_and_never_its_secret() {
        let key = S3SigningKey {
            region: "eu-west-1",
            access_key_id: "AKIATEST",
            secret_access_key: "the-secret-key",
        };
        let printed = format!("{key:?}");
        assert!(printed.contains("eu-west-1"), "{printed}");
        assert!(!printed.contains("the-secret-key"), "{printed}");
    }

    #[test]
    fn audit_coverage_tables_and_root_resource_inference() -> Result<(), Box<dyn std::error::Error>>
    {
        assert!(is_audit_root_resource_table("Monitor"));
        assert!(is_audit_root_resource_table("Incident"));
        assert!(is_audit_root_resource_table("StatusPage"));
        assert!(!is_audit_root_resource_table("MonitorStatus"));

        assert!(is_audit_table_exempt("EmailLog"));
        assert!(is_audit_table_exempt("MonitorFeed"));
        assert!(is_audit_table_exempt("UserNotificationRule"));
        assert!(!is_audit_table_exempt("Monitor"));

        assert!(is_operation_excluded_from_audit("InventoryItem", "Create"));
        assert!(is_operation_excluded_from_audit(
            "SecurityEntityRisk",
            "Update"
        ));
        assert!(!is_operation_excluded_from_audit("Monitor", "Create"));

        assert!(is_worker_timestamp_name("lastPingAt"));
        assert!(is_worker_timestamp_name("nextSendAt"));
        assert!(!is_worker_timestamp_name("lastat"));
        assert!(!is_worker_timestamp_name("createdAt"));
        assert!(!is_worker_timestamp_name("last"));

        assert!(is_audit_reported_column("Host", "cpuCores"));
        assert!(is_audit_reported_column("Monitor", "lastAlive"));
        assert!(is_audit_reported_column("Monitor", "lastCheckedAt"));
        assert!(!is_audit_reported_column("Monitor", "name"));

        assert_eq!(to_comparable_name("X-Api_Key.Name "), "xapikeyname");
        assert!(looks_like_secret_name("X-Api-Key"));
        assert!(looks_like_secret_name("webhookUrl"));
        assert!(!looks_like_secret_name(""));
        assert!(!looks_like_secret_name(&"a".repeat(300)));
        assert!(!looks_like_secret_name("displayName"));

        assert!(is_audit_secret_column("Probe", "key", None));
        assert!(is_audit_secret_column("Project", "apiSecret", None));
        assert!(!is_audit_secret_column("Monitor", "name", None));
        assert_eq!(
            resource_name_columns_for_table("TelemetryException"),
            Some(&["exceptionType", "message"][..])
        );
        assert!(resource_name_columns_for_table("Monitor").is_none());

        // Real schema descriptors: top-level Monitor resolves to None (itself), NOT MonitorStatus!
        let monitor = find_table("Monitor").ok_or("Monitor table")?;
        assert_eq!(infer_root_resource_column(monitor), None);
        let id_col = monitor.find_column("projectId").ok_or("projectId col")?;
        assert!(!is_audit_secret_column(
            "Monitor",
            "secretTokenId",
            Some(id_col)
        ));
        let name_col = monitor.find_column("name").ok_or("name col")?;
        assert!(!is_audit_secret_column("Monitor", "name", Some(name_col)));
        let user_tbl = find_table("User").ok_or("User table")?;
        let pwd_col = user_tbl.find_column("password").ok_or("password col")?;
        assert!(is_audit_secret_column("User", "password", Some(pwd_col)));

        let sp_domain = find_table("StatusPageDomain").ok_or("StatusPageDomain")?;
        let inferred = infer_root_resource_column(sp_domain);
        assert_eq!(inferred.map(|(_, fk)| fk), Some("statusPageId"));

        let inc_ep_member = find_table("IncidentEpisodeMember").ok_or("IncidentEpisodeMember")?;
        // Longest prefix wins: IncidentEpisode beats Incident!
        let inferred = infer_root_resource_column(inc_ep_member);
        assert_eq!(inferred.map(|(_, fk)| fk), Some("incidentEpisodeId"));

        // Synthetic relation cases: non-many-to-one, None join column, tie between two FKs, longer prefix beats shorter.
        assert_eq!(
            infer_root_resource_from_relations(
                "IncidentCustom",
                &[
                    ("one-to-many", "Incident", Some("incidentId")),
                    ("many-to-one", "Incident", None),
                    ("many-to-one", "Incident", Some("incidentId")),
                    ("many-to-one", "Incident", Some("otherIncidentId")),
                ]
            ),
            None
        );
        assert_eq!(
            infer_root_resource_from_relations(
                "IncidentEpisodeCustom",
                &[
                    ("many-to-one", "Incident", Some("incidentId")),
                    ("many-to-one", "IncidentEpisode", Some("incidentEpisodeId")),
                    ("many-to-one", "IncidentEpisode", Some("incidentEpisodeId")),
                    ("many-to-one", "Incident", Some("incidentId")),
                ]
            ),
            Some(("Incident Episode", "incidentEpisodeId"))
        );
        Ok(())
    }

    #[test]
    fn audit_value_limits_session_changes_and_secrets_roundtrip() {
        let short = limit_audit_value(json!("hello"));
        assert_eq!(short, json!("hello"));
        let long_s = limit_audit_value(json!("x".repeat(AUDIT_LOG_MAX_STRING_CHARS + 50)));
        assert!(long_s.as_str().unwrap_or("").ends_with("… (truncated)"));

        let small_obj = limit_audit_value(json!({"a": 1}));
        assert_eq!(small_obj, json!({"a": 1}));
        let big_obj = limit_audit_value(json!({"big": "z".repeat(AUDIT_LOG_MAX_JSON_BYTES + 10)}));
        assert!(big_obj.as_str().unwrap_or("").starts_with("[JSON object:"));

        let small_arr = limit_audit_value(json!([1, 2]));
        assert_eq!(small_arr, json!([1, 2]));
        let big_arr = limit_audit_value(json!(vec!["w".repeat(1024); 20]));
        assert!(big_arr.as_str().unwrap_or("").starts_with("[JSON array:"));
        assert_eq!(limit_audit_value(json!(42)), json!(42));

        let now = Utc::now();
        // A session entry says what is known, in Node's order, and a project's own provider only
        // in that project's audit log.
        let (project, elsewhere) = (Uuid::new_v4(), Uuid::new_v4());
        let signed_in_at = DateTime::from_timestamp(1_790_000_000, 5_000_000).unwrap_or_default();
        let owner = SessionOwner::User {
            user_id: Uuid::new_v4(),
        };
        let nothing_known =
            SessionAuditEvent::new(SessionAuditAction::SignIn, Uuid::new_v4(), owner.clone());
        assert!(build_session_audit_changes(&nothing_known, project).is_empty());
        let ended = SessionAuditEvent {
            reason: Some("Not used for 30 days".to_string()),
            sign_in_method: Some("SAML single sign-on".to_string()),
            sso_provider: Some("Okta".to_string()),
            sso_project_id: Some(project),
            second_factor: Some("Authenticator app".to_string()),
            device: Some("Chrome 130 on Linux".to_string()),
            ip_address: Some("203.0.113.5".to_string()),
            location: Some(" ".to_string()),
            signed_in_at: Some(signed_in_at),
            last_active_at: Some(signed_in_at),
            ended_at: Some(signed_in_at),
            ..SessionAuditEvent::new(SessionAuditAction::SessionTimeout, Uuid::new_v4(), owner)
        };
        let fields = |project: Uuid| -> Vec<String> {
            build_session_audit_changes(&ended, project)
                .iter()
                .map(|change| format!("{}={}", change["field"], change["newValue"]))
                .collect()
        };
        assert_eq!(
            fields(project),
            [
                r#""reason"="Not used for 30 days""#,
                r#""signInMethod"="SAML single sign-on""#,
                r#""ssoProvider"="Okta""#,
                r#""secondFactor"="Authenticator app""#,
                r#""device"="Chrome 130 on Linux""#,
                r#""ipAddress"="203.0.113.5""#,
                r#""signedInAt"="2026-09-21T14:13:20.005Z""#,
                r#""lastActiveAt"="2026-09-21T14:13:20.005Z""#,
                r#""endedAt"="2026-09-21T14:13:20.005Z""#,
            ]
        );
        assert!(!fields(elsewhere)
            .iter()
            .any(|field| field.contains("ssoProvider")));

        // Secret decryption (plaintext, empty, non-object JSON, OpenSSL ciphertext with primary & previous key) + merge.
        assert!(decrypt_json_secrets(None, "sec", None).is_ok());
        assert!(decrypt_json_secrets(Some("[1,2]"), "sec", None).is_err());
        assert!(decrypt_json_secrets(Some("not-json"), "sec", None).is_err());
        assert!(decrypt_json_secrets(Some("{bad"), "sec", None).is_err());
        let plain =
            decrypt_json_secrets(Some(r#"{"token":"abc"}"#), "sec", None).unwrap_or_default();
        assert_eq!(plain["token"], "abc");

        let enc = ou_crypto::encrypt(r#"{"secretAccessKey":"s3sec"}"#, "old-key");
        let dec_prev =
            decrypt_json_secrets(Some(&enc), "new-key", Some("old-key")).unwrap_or_default();
        assert_eq!(dec_prev["secretAccessKey"], "s3sec");
        assert!(decrypt_json_secrets(Some(&enc), "wrong-key", None).is_err());

        let enc_non_obj = ou_crypto::encrypt("[]", "sec");
        assert!(decrypt_json_secrets(Some(&enc_non_obj), "sec", None).is_err());
        let enc_bad = ou_crypto::encrypt("{bad", "sec");
        assert!(decrypt_json_secrets(Some(&enc_bad), "sec", None).is_err());

        assert_eq!(merge_secret_overrides(&plain, None), plain);
        let merged = merge_secret_overrides(
            &plain,
            Some(
                json!({"token": "", "newKey": "v2", "dropMe": null})
                    .as_object()
                    .unwrap_or(&Map::new()),
            ),
        );
        assert_eq!(merged["token"], "abc");
        assert_eq!(merged["newKey"], "v2");
        assert!(!merged.contains_key("dropMe"));

        assert_eq!(export_backoff_minutes(0), 1);
        assert_eq!(export_backoff_minutes(1), 1);
        assert_eq!(export_backoff_minutes(3), 4);
        assert_eq!(export_backoff_minutes(7), 60);
        assert_eq!(export_backoff_minutes(10), 60);

        let rec1 = format_export_record(
            &json!({
                "_id": "id-1",
                "createdAt": "2026-01-01 10:00:00.000",
                "action": "Update",
                "changes": "[{\"field\":\"name\",\"oldValue\":\"a\",\"newValue\":\"b\",\"summary\":[\"x\"]}]"
            }),
            1,
        );
        let rec_v2_extra = format_export_record(
            &json!({
                "id": "id-fallback",
                "createdAt": "2026-01-01T10:00:00Z",
                "action": "Update",
                "changes": [{"field": "name", "summary": ["kept"]}, "non-object"]
            }),
            2,
        );
        assert_eq!(rec_v2_extra["id"], "id-fallback");
        assert_eq!(rec_v2_extra["changes"][0]["summary"], json!(["kept"]));

        // Header helper invalid-value path, empty-detail failure, empty-host syslog, S3/Azure URL builders.
        let mut h = HeaderMap::new();
        insert_header_pair(&mut h, "", "x");
        insert_header(&mut h, CONTENT_TYPE, "bad\nval");
        assert!(h.is_empty());
        assert!(!classify_http_failure("Svc", 500, "")
            .message
            .contains("Response:"));
        assert!(format_rfc5424_syslog_message("  ", &rec1, now).contains(" oneuptime "));
        assert!(resolve_s3_export_target("bk", "us-east-1", Some("not a url"), "k").is_err());
        let (aws_url, _, _) =
            resolve_s3_export_target("bk", "eu-west-1", None, "f/a.ndjson").unwrap_or_default();
        assert_eq!(aws_url, "https://bk.s3.eu-west-1.amazonaws.com/f/a.ndjson");
        let (_, _, portless_host) =
            resolve_s3_export_target("bk", "us-east-1", Some("https://s3.custom.example"), "k")
                .unwrap_or_default();
        assert_eq!(portless_host, "s3.custom.example");
        assert_eq!(
            resolve_azure_export_base_url("acct", Some("usgov"), None),
            "https://acct.blob.core.usgovcloudapi.net"
        );
        assert_eq!(rec1["schemaVersion"], 1);
        assert!(rec1["changes"][0].get("summary").is_none());
        let rec3 = format_export_record(
            &json!({
                "_id": "id-2",
                "createdAt": "2026-01-01T10:00:00Z",
                "action": "Create",
                "changes": [{"field": "name", "newValue": "c"}]
            }),
            3,
        );
        assert_eq!(rec3["schemaVersion"], 3);
        assert!(rec3.get("workflowRunAs").is_some());
        assert!(rec3["changes"][0].get("summary").is_some());
        let rec_fallback = format_export_record(&json!({"_id": "x", "createdAt": "bad"}), 99);
        assert_eq!(rec_fallback["schemaVersion"], 1);

        let test_rec = build_test_export_record(Some(Uuid::nil()), 3, now);
        assert_eq!(test_rec["action"], "Test");

        assert_eq!(
            azure_blob_host("acct", Some("public")),
            "acct.blob.core.windows.net"
        );
        assert_eq!(
            azure_blob_host("acct", Some("usgov")),
            "acct.blob.core.usgovcloudapi.net"
        );
        assert_eq!(
            azure_blob_host("acct", Some("china")),
            "acct.blob.core.chinacloudapi.cn"
        );
        assert_eq!(encode_uri_path("a/b c"), "a/b%20c");
        assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");
        assert!(sign_azure_shared_key("PUT", "acct", "not!b64", "/a", None, "", &[]).is_err());
    }

    #[test]
    fn validation_catches_every_missing_field() {
        let empty = Map::new();
        assert!(validate_export_destination("webhook", &empty, &empty).is_err());
        let bad_url: Map<String, Value> =
            serde_json::from_value(json!({"url": "ftp://example.com"})).unwrap_or_default();
        assert!(validate_export_destination("webhook", &bad_url, &empty).is_err());
        let unparseable: Map<String, Value> =
            serde_json::from_value(json!({"url": "not a url"})).unwrap_or_default();
        assert!(validate_export_destination("webhook", &unparseable, &empty).is_err());

        assert!(validate_export_destination("s3", &empty, &empty).is_err());
        let s3_bucket: Map<String, Value> =
            serde_json::from_value(json!({"bucket": "b"})).unwrap_or_default();
        assert!(validate_export_destination("s3-compatible", &s3_bucket, &empty).is_err());
        assert!(validate_export_destination("s3", &s3_bucket, &empty).is_err());

        assert!(validate_export_destination("azure-blob-storage", &empty, &empty).is_err());
        let az_sas: Map<String, Value> =
            serde_json::from_value(json!({"accountName": "a", "container": "c"}))
                .unwrap_or_default();
        assert!(validate_export_destination("azure-blob-storage", &az_sas, &empty).is_err());
        let az_key: Map<String, Value> = serde_json::from_value(
            json!({"accountName": "a", "container": "c", "authentication": "access-key"}),
        )
        .unwrap_or_default();
        assert!(validate_export_destination("azure-blob-storage", &az_key, &empty).is_err());

        assert!(validate_export_destination("google-cloud-storage", &empty, &empty).is_err());
        assert!(validate_export_destination("google-cloud-storage", &s3_bucket, &empty).is_err());

        assert!(validate_export_destination("syslog", &empty, &empty).is_err());
        let bad_proto: Map<String, Value> =
            serde_json::from_value(json!({"host": "127.0.0.1", "protocol": "icmp"}))
                .unwrap_or_default();
        assert!(validate_export_destination("syslog", &bad_proto, &empty).is_err());
        assert!(validate_export_destination("unknown", &empty, &empty).is_err());
    }

    #[tokio::test]
    async fn webhook_s3_azure_gcs_and_syslog_deliveries_work_end_to_end(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let webhook_calls = Arc::new(AtomicUsize::new(0));
        let split_calls = Arc::new(AtomicUsize::new(0));
        let flaky_calls = Arc::new(AtomicUsize::new(0));
        let wc = Arc::clone(&webhook_calls);
        let sc = Arc::clone(&split_calls);
        let fc = Arc::clone(&flaky_calls);

        let app = Router::new()
            .route(
                "/hook",
                post(move |headers: HeaderMap, body: Bytes| {
                    let wc = Arc::clone(&wc);
                    async move {
                        wc.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(
                            headers
                                .get("x-oneuptime-event")
                                .and_then(|v| v.to_str().ok()),
                            Some(AUDIT_LOG_EXPORT_WEBHOOK_EVENT)
                        );
                        assert!(!body.is_empty());
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/split",
                post(move |body: Bytes| {
                    let sc = Arc::clone(&sc);
                    async move {
                        let count = sc.fetch_add(1, Ordering::SeqCst);
                        if count == 0 && body.len() > 20 {
                            (StatusCode::PAYLOAD_TOO_LARGE, "too large")
                        } else {
                            (StatusCode::OK, "ok")
                        }
                    }
                }),
            )
            .route(
                "/flaky",
                post(move || {
                    let fc = Arc::clone(&fc);
                    async move {
                        if fc.fetch_add(1, Ordering::SeqCst) == 0 {
                            (StatusCode::SERVICE_UNAVAILABLE, "retry me")
                        } else {
                            (StatusCode::OK, "ok")
                        }
                    }
                }),
            )
            .route(
                "/fail",
                post(|| async { (StatusCode::UNAUTHORIZED, "denied") }),
            )
            .route(
                "/hook-500",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            )
            .route("/s3/{bucket}/{*key}", put(|| async { StatusCode::OK }))
            .route(
                "/s3-fail/{bucket}/{*key}",
                put(|| async { (StatusCode::FORBIDDEN, "AccessDenied") }),
            )
            .route(
                "/az/{container}/{*key}",
                put(|| async { StatusCode::CREATED }),
            )
            .route(
                "/az-fail/{container}/{*key}",
                put(|| async { (StatusCode::FORBIDDEN, "AuthFailed") }),
            )
            .route(
                "/gcs/upload/storage/v1/b/{bucket}/o",
                post(|| async { StatusCode::OK }),
            )
            .route(
                "/gcs-fail/upload/storage/v1/b/{bucket}/o",
                post(|| async { (StatusCode::FORBIDDEN, "Denied") }),
            )
            .route(
                "/gcs-oauth-ok",
                post(|| async { (StatusCode::OK, r#"{"access_token":"gcs-jwt-token"}"#) }),
            )
            .route(
                "/gcs-oauth-500",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "oauth down") }),
            )
            .route(
                "/gcs-oauth-bad-json",
                post(|| async { (StatusCode::OK, "not-json") }),
            )
            .route(
                "/gcs-oauth-no-token",
                post(|| async { (StatusCode::OK, r#"{"token_type":"Bearer"}"#) }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        let now = Utc::now();
        let policy = loopback_policy();
        let rec1 = build_test_export_record(Some(Uuid::nil()), 3, now);
        let rec2 = build_test_export_record(Some(Uuid::nil()), 3, now);

        // Empty batch rejected.
        let hook_cfg: Map<String, Value> = serde_json::from_value(json!({
            "url": format!("http://{addr}/hook"),
            "bodyFormat": "ndjson",
            "headerName": "X-API-Key"
        }))
        .unwrap_or_default();
        let hook_sec: Map<String, Value> = serde_json::from_value(json!({
            "headerValue": "secret-val",
            "signingSecret": "my-signing-secret"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "webhook",
            &hook_cfg,
            &hook_sec,
            "b1",
            &[],
            &policy,
            true,
            now
        )
        .await
        .is_err());

        // Webhook NDJSON + signature + credential succeeds.
        let receipt = deliver_audit_export_batch(
            "webhook",
            &hook_cfg,
            &hook_sec,
            "b1",
            std::slice::from_ref(&rec1),
            &policy,
            true,
            now,
        )
        .await;
        assert!(receipt.is_ok());
        assert_eq!(webhook_calls.load(Ordering::SeqCst), 1);

        // Webhook 413 splits batch of 2 into two 1-entry requests.
        let split_cfg: Map<String, Value> = serde_json::from_value(json!({
            "url": format!("http://{addr}/split"),
            "bodyFormat": "json-array"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "webhook",
            &split_cfg,
            &Map::new(),
            "b2",
            &[rec1.clone(), rec2.clone()],
            &policy,
            false,
            now
        )
        .await
        .is_ok());
        assert_eq!(split_calls.load(Ordering::SeqCst), 3);

        // Flaky 503 succeeds on retry.
        let flaky_cfg: Map<String, Value> = serde_json::from_value(json!({
            "url": format!("http://{addr}/flaky")
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch_with_retries(
            "webhook",
            &flaky_cfg,
            &Map::new(),
            "b3",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now,
            3,
            Duration::from_millis(1)
        )
        .await
        .is_ok());

        // Permanent 401 fails without retrying.
        let fail_cfg: Map<String, Value> = serde_json::from_value(json!({
            "url": format!("http://{addr}/fail")
        }))
        .unwrap_or_default();
        let err = deliver_audit_export_batch_with_retries(
            "webhook",
            &fail_cfg,
            &Map::new(),
            "b4",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now,
            3,
            Duration::ZERO,
        )
        .await;
        assert!(err.is_err());

        // Invalid webhook header name / value rejected.
        let bad_hdr_cfg: Map<String, Value> = serde_json::from_value(json!({
            "url": format!("http://{addr}/hook"),
            "headerName": "Bad Header Name"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "webhook",
            &bad_hdr_cfg,
            &hook_sec,
            "b1",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());
        let bad_val_sec: Map<String, Value> = serde_json::from_value(json!({
            "headerValue": "bad\r\nval"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "webhook",
            &hook_cfg,
            &bad_val_sec,
            "b1",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());

        // S3-compatible success & failure.
        let s3_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/s3"),
            "bucket": "audit-bucket",
            "region": "us-east-1",
            "accessKeyId": "AKIA123",
            "folder": "custom/logs"
        }))
        .unwrap_or_default();
        let s3_sec: Map<String, Value> = serde_json::from_value(json!({
            "secretAccessKey": "secret123"
        }))
        .unwrap_or_default();
        let s3_ok = deliver_audit_export_batch(
            "s3-compatible",
            &s3_cfg,
            &s3_sec,
            "batch-s3",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now,
        )
        .await;
        assert!(s3_ok.is_ok());
        let s3_fail_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/s3-fail"),
            "bucket": "audit-bucket",
            "accessKeyId": "AKIA123"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "s3-compatible",
            &s3_fail_cfg,
            &s3_sec,
            "batch-s3",
            std::slice::from_ref(&rec1),
            &policy,
            true,
            now
        )
        .await
        .is_err());

        // Azure Blob Storage SAS & SharedKey success & failure.
        let az_sas_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/az"),
            "accountName": "myacct",
            "container": "audit",
            "authentication": "sas"
        }))
        .unwrap_or_default();
        let az_sas_sec: Map<String, Value> =
            serde_json::from_value(json!({"sasToken": "?sv=2022-11-02&sig=abc"}))
                .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "azure-blob-storage",
            &az_sas_cfg,
            &az_sas_sec,
            "batch-az1",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_ok());

        let az_key_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/az"),
            "accountName": "myacct",
            "container": "audit",
            "authentication": "access-key"
        }))
        .unwrap_or_default();
        let az_key_sec: Map<String, Value> = serde_json::from_value(json!({
            "accountKey": BASE64_STD.encode(b"0123456789abcdef0123456789abcdef")
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "azure-blob-storage",
            &az_key_cfg,
            &az_key_sec,
            "batch-az2",
            std::slice::from_ref(&rec1),
            &policy,
            true,
            now
        )
        .await
        .is_ok());

        let az_fail_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/az-fail"),
            "accountName": "myacct",
            "container": "audit",
            "authentication": "sas"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "azure-blob-storage",
            &az_fail_cfg,
            &az_sas_sec,
            "batch-az3",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());

        // GCS success & failure (plus bad serviceAccountJson).
        let gcs_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/gcs"),
            "bucket": "gcs-audit"
        }))
        .unwrap_or_default();
        let gcs_sec: Map<String, Value> =
            serde_json::from_value(json!({"accessToken": "tok-123"})).unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "google-cloud-storage",
            &gcs_cfg,
            &gcs_sec,
            "batch-gcs",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_ok());
        let gcs_fail_cfg: Map<String, Value> = serde_json::from_value(json!({
            "endpoint": format!("http://{addr}/gcs-fail"),
            "bucket": "gcs-audit"
        }))
        .unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "google-cloud-storage",
            &gcs_fail_cfg,
            &gcs_sec,
            "batch-gcs",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());
        let bad_sa_sec: Map<String, Value> =
            serde_json::from_value(json!({"serviceAccountJson": "not-json"})).unwrap_or_default();
        assert!(deliver_audit_export_batch(
            "google-cloud-storage",
            &gcs_cfg,
            &bad_sa_sec,
            "batch-gcs",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());

        fn json_map(v: Value) -> Map<String, Value> {
            v.as_object().cloned().unwrap_or_default()
        }
        // Real RS256 OAuth2 JWT assertion exchange for GCS serviceAccountJson + all OAuth error paths.
        let rsa_pdk = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let rsa_der = rsa_pdk.as_der()?;
        let rsa_pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STD.encode(rsa_der.as_ref())
        );
        let sa_ok_sec = json_map(json!({
            "serviceAccountJson": json!({
                "client_email": "audit@proj.iam.gserviceaccount.com",
                "private_key": rsa_pem,
                "token_uri": format!("http://{addr}/gcs-oauth-ok")
            }).to_string()
        }));
        assert!(deliver_audit_export_batch(
            "google-cloud-storage",
            &gcs_cfg,
            &sa_ok_sec,
            "batch-gcs-sa",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_ok());
        for bad_path in [
            "/gcs-oauth-500",
            "/gcs-oauth-bad-json",
            "/gcs-oauth-no-token",
        ] {
            let sa_err = json!({
                "client_email": "audit@proj.iam.gserviceaccount.com",
                "private_key": rsa_pem,
                "token_uri": format!("http://{addr}{bad_path}")
            })
            .to_string();
            assert!(fetch_gcs_access_token(&policy, &sa_err, now).await.is_err());
        }
        assert!(fetch_gcs_access_token(
            &policy,
            &json!({
                "client_email": "a@b",
                "private_key": "!!!not-base64!!!",
                "token_uri": format!("http://{addr}/gcs-oauth-ok")
            })
            .to_string(),
            now
        )
        .await
        .is_err());
        assert!(fetch_gcs_access_token(
            &policy,
            &json!({
                "client_email": "a@b",
                "private_key": BASE64_STD.encode(b"not-a-pkcs8-key"),
                "token_uri": format!("http://{addr}/gcs-oauth-ok")
            })
            .to_string(),
            now
        )
        .await
        .is_err());

        // Resolve URL IPs (IPv6 bracket, hostname, invalid DNS) + send_ssrf_checked error paths + unsupported dest + nonzero retry delay.
        assert!(resolve_url_ips(&Url::parse("http://[::1]:80/")?)
            .await
            .is_ok());
        assert!(resolve_url_ips(&Url::parse("http://localhost:80/")?)
            .await
            .is_ok());
        assert!(resolve_url_ips(&Url::parse("http://nonexistent.invalid/")?)
            .await
            .is_err());
        assert!(
            send_ssrf_checked(&policy, Method::POST, "not-a-url", HeaderMap::new(), None)
                .await
                .is_err()
        );
        let ssrf_err = send_ssrf_checked(
            &SsrfPolicy::default(),
            Method::POST,
            &format!("http://{addr}/hook"),
            HeaderMap::new(),
            None,
        )
        .await;
        assert!(ssrf_err.is_err());
        let conn_err = send_ssrf_checked(
            &policy,
            Method::POST,
            "http://127.0.0.1:1/unreachable",
            HeaderMap::new(),
            None,
        )
        .await;
        assert!(conn_err.is_err());
        assert!(deliver_audit_export_batch(
            "unsupported-dest",
            &Map::new(),
            &Map::new(),
            "b-unsup",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());
        let hook_500_cfg = json_map(json!({"url": format!("http://{addr}/hook-500")}));
        for delay in [Duration::ZERO, Duration::from_millis(1)] {
            assert!(deliver_audit_export_batch_with_retries(
                "webhook",
                &hook_500_cfg,
                &Map::new(),
                "b-retry-delay",
                std::slice::from_ref(&rec1),
                &policy,
                false,
                now,
                2,
                delay,
            )
            .await
            .is_err());
        }

        // Syslog TCP (octet-counting & newline, numeric & string port, connect error), UDP (short & truncated), and TLS refusal.
        let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let tcp_port = tcp_listener.local_addr()?.port();
        let tcp_srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = tcp_listener.accept().await?;
                let mut buf = Vec::new();
                let _ = sock.read_to_end(&mut buf).await;
            }
            Ok::<(), std::io::Error>(())
        });
        for (idx, framing) in ["octet-counting", "newline"].into_iter().enumerate() {
            let port_val = if idx == 0 {
                json!(tcp_port)
            } else {
                json!(tcp_port.to_string())
            };
            let sys_cfg = json_map(json!({
                "host": "127.0.0.1",
                "port": port_val,
                "protocol": "tcp",
                "framing": framing
            }));
            assert!(deliver_audit_export_batch(
                "syslog",
                &sys_cfg,
                &Map::new(),
                "sys-tcp",
                std::slice::from_ref(&rec1),
                &policy,
                false,
                now
            )
            .await
            .is_ok());
        }
        let _ = tcp_srv.await;
        let sys_tcp_closed = json_map(json!({
            "host": "127.0.0.1",
            "port": 1,
            "protocol": "tcp"
        }));
        assert!(deliver_audit_export_batch(
            "syslog",
            &sys_tcp_closed,
            &Map::new(),
            "sys-tcp-fail",
            std::slice::from_ref(&rec1),
            &policy,
            false,
            now
        )
        .await
        .is_err());

        let udp_srv = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_port = udp_srv.local_addr()?.port();
        let sys_udp_cfg = json_map(json!({
            "host": "127.0.0.1",
            "port": udp_port,
            "protocol": "udp",
            "maxMessageSize": 1024
        }));
        let big_rec = json!({"createdAt": "", "big": "a".repeat(2000)});
        assert!(deliver_audit_export_batch(
            "syslog",
            &sys_udp_cfg,
            &Map::new(),
            "sys-udp",
            &[rec1.clone(), big_rec],
            &policy,
            false,
            now
        )
        .await
        .is_ok());
        let mut buf = [0u8; 2048];
        let recv = tokio::time::timeout(Duration::from_secs(2), udp_srv.recv(&mut buf)).await;
        assert!(recv.is_ok());

        let sys_tls_cfg = json_map(json!({
            "host": "127.0.0.1",
            "protocol": "tls"
        }));
        assert!(deliver_audit_export_batch(
            "syslog",
            &sys_tls_cfg,
            &Map::new(),
            "sys-tls",
            &[rec1],
            &policy,
            false,
            now
        )
        .await
        .is_err());

        let _ = shutdown_tx.send(());
        let _ = srv.await;
        Ok(())
    }

    #[test]
    fn a_failed_sign_in_entry_says_why_how_and_from_where_never_what_was_typed() {
        use ou_db_pg::session_audit::SignInFailureReason;
        let project = Uuid::from_u128(1);
        let other_project = Uuid::from_u128(2);
        let first = DateTime::parse_from_rfc3339("2026-12-19T09:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let refused = SignInFailureAuditEvent {
            user_id: Uuid::from_u128(3),
            attempt_id: Uuid::from_u128(4),
            reason: SignInFailureReason::SingleSignOnRefused,
            sign_in_method: Some("SAML single sign-on".to_string()),
            sso_provider: Some("Okta".to_string()),
            sso_project_id: Some(project),
            device: Some("Chrome 130 on macOS".to_string()),
            ip_address: Some("203.0.113.9".to_string()),
            location: Some(" ".to_string()),
            failed_attempts: 4,
            first_failed_at: Some(first),
        };
        assert_eq!(
            build_sign_in_failure_changes(&refused, project),
            vec![
                json!({ "field": "reason", "newValue": "Single sign-on refused" }),
                json!({ "field": "failedAttempts", "newValue": "4" }),
                json!({ "field": "signInMethod", "newValue": "SAML single sign-on" }),
                json!({ "field": "ssoProvider", "newValue": "Okta" }),
                json!({ "field": "device", "newValue": "Chrome 130 on macOS" }),
                json!({ "field": "ipAddress", "newValue": "203.0.113.9" }),
                json!({ "field": "firstFailedAt", "newValue": "2026-12-19T09:00:00.000Z" }),
            ]
        );
        // A project's own provider is named in that project's entry alone.
        let elsewhere = build_sign_in_failure_changes(&refused, other_project);
        assert!(!elsewhere
            .iter()
            .any(|change| change["field"] == "ssoProvider"));
        // One attempt: no count and no first time; a provider is named only for single sign-on.
        let wrong_password = SignInFailureAuditEvent {
            reason: SignInFailureReason::WrongPassword,
            sign_in_method: Some("Password".to_string()),
            sso_project_id: None,
            failed_attempts: 1,
            ..refused
        };
        assert_eq!(
            build_sign_in_failure_changes(&wrong_password, project),
            vec![
                json!({ "field": "reason", "newValue": "Wrong password" }),
                json!({ "field": "signInMethod", "newValue": "Password" }),
                json!({ "field": "device", "newValue": "Chrome 130 on macOS" }),
                json!({ "field": "ipAddress", "newValue": "203.0.113.9" }),
            ]
        );
    }
}
