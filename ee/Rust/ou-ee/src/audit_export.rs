//! Audit log coverage metadata, session-entry formatting, and real destination
//! delivery for Enterprise Audit Log Export (`#14481`).
//!
//! Mirrors:
//! - `packages/Common/Types/AuditLog/AuditLogCoverage.ts`
//! - `packages/Common/Types/AuditLog/AuditLogSessionEvent.ts`
//! - `packages/Common/Types/AuditLog/Export/AuditLogExportRecord.ts`
//! - `ee/Server/AuditLogExport/Destinations/{Webhook,S3,AzureBlobStorage,GoogleCloudStorage,Syslog}Destination.ts`

use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::find_table;
use ou_db_pg::session_audit::{SessionAuditEvent, SignInFailureAuditEvent};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Map, Value};
use std::fmt;
use uuid::Uuid;

mod delivery;
pub use delivery::*;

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

/// The tables whose model says itself which record each of theirs belongs to
/// (`@EnableAuditLog({ rootResource })`), where its name does not: the type that record's entries
/// are stored under, and the column that names it.
const DECLARED_ROOT_RESOURCES: &[(&str, (&str, &str))] = &[
    ("ApiKeyCustomRole", ("API Key", "apiKeyId")),
    ("SecurityPlaybookRun", ("Security Case", "securityCaseId")),
    (
        "SecurityWatchlistItem",
        ("Watchlist", "securityWatchlistId"),
    ),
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

/// Whether the audit log leaves out every `action` the database service does in `table_name`
/// (Node's `@EnableAuditLog({ create: false, ... })`): OneUptime's own bookkeeping, which would
/// bury what people do there.
pub fn is_operation_excluded_from_audit(table_name: &str, action: &str) -> bool {
    match action {
        "Create" => matches!(
            table_name,
            "DataStoreFinding" | "InventoryItem" | "SecurityEntityRisk"
        ),
        "Update" => matches!(
            table_name,
            "McpOAuthGrant" | "PacketCapture" | "SecurityEntityRisk"
        ),
        _ => false,
    }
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

/// Whether an entry never holds the value of `col_name`: a column listed in
/// `AUDIT_LOG_SECRET_COLUMNS`, one kept as a secret, or one whose name says it holds one, on a
/// type that can (`looksLikeSecretColumn`).
pub fn is_audit_secret_column(
    table_name: &str,
    col_name: &str,
    col: Option<&PgColumnDescriptor>,
) -> bool {
    let is_listed = AUDIT_LOG_SECRET_COLUMNS
        .iter()
        .any(|(table, columns)| *table == table_name && columns.contains(&col_name));
    let is_kept_as_one = col.is_some_and(|it| {
        it.secret
            || it.encrypted
            || it.hashed
            || matches!(it.column_type, Some("Hashed String" | "One Time Password"))
    });
    is_listed
        || is_kept_as_one
        || (!col.is_some_and(holds_no_secret) && looks_like_secret_name(col_name))
}

/// Whether nothing `column` can hold is a secret, whatever it is called: a switch, a number, a
/// date, a record's id, or one of the values its model lists (`VALUE_TYPES_THAT_HOLD_NO_SECRET`,
/// `holdsOnlyListedValues`).
fn holds_no_secret(column: &PgColumnDescriptor) -> bool {
    let is_records_id = column.column_type == Some("Object ID")
        && (column.name.ends_with("Id") || column.name.ends_with("ID"));
    let is_plain_value = matches!(
        column.column_type,
        Some(
            "Boolean"
                | "Date"
                | "Number"
                | "Small Number"
                | "Big Number"
                | "Positive Number"
                | "Small Positive Number"
                | "Big Positive Number"
                | "Color"
                | "Version"
        )
    );
    is_records_id || is_plain_value || !column.allowed_values().is_empty()
}

/// Returns per-table custom resource name columns from `AUDIT_LOG_RESOURCE_NAME_COLUMNS`.
pub fn resource_name_columns_for_table(table_name: &str) -> Option<&'static [&'static str]> {
    AUDIT_LOG_RESOURCE_NAME_COLUMNS
        .iter()
        .find(|(t, _)| *t == table_name)
        .map(|(_, cols)| *cols)
}

/// The relation whose record names a row that has no name of its own (`resourceNameRelation`):
/// the one its model says, else the person, else the team, the row is about.
pub fn resource_name_relation(table: &PgTableDescriptor) -> Option<&'static str> {
    match table.table_name {
        "ApiKeyCustomRole" | "TeamCustomRole" => return Some("customRole"),
        "SecurityPlaybookRun" => return Some("securityPlaybook"),
        _ => {}
    }
    let has_name = ["name", "title", "displayName"]
        .iter()
        .any(|column| table.find_column(column).is_some());
    let names_a_record = |relation: &&str| {
        let mut relations = table.relations().iter();
        relations.any(|it| it.property_name == *relation && it.join_column.is_some())
    };
    let mut candidates = ["user", "team"].into_iter().filter(|_| !has_name);
    candidates.find(names_a_record)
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
/// - A table in `DECLARED_ROOT_RESOURCES` belongs to what its model says.
/// - A table in [`AUDIT_LOG_ROOT_RESOURCE_TABLES`] is ALWAYS its own root (`None`).
/// - Otherwise, searches `many-to-one` relations pointing to a table in
///   [`AUDIT_LOG_ROOT_RESOURCE_TABLES`] whose table name is a prefix of `table.table_name`,
///   picking the longest matching root table name; ties between distinct FK columns resolve to `None`.
pub fn infer_root_resource_column(
    table: &PgTableDescriptor,
) -> Option<(&'static str, &'static str)> {
    let mut declared = DECLARED_ROOT_RESOURCES.iter();
    if let Some((_, root)) = declared.find(|(name, _)| *name == table.table_name) {
        return Some(*root);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::http::StatusCode;
    use axum::routing::{post, put};
    use axum::Router;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use bytes::Bytes;
    use ou_db_pg::session_audit::{SessionAuditAction, SessionOwner};
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose,
        IsCa, KeyPair, KeyUsagePurpose,
    };
    use reqwest::header::CONTENT_TYPE;
    use reqwest::Method;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::ServerConfig;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;
    use tokio::net::UdpSocket;
    use tokio_rustls::TlsAcceptor;
    use url::Url;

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

        // What only OneUptime does there, by the thousand, and nothing else of the same table.
        for (table, action, is_left_out) in [
            ("DataStoreFinding", "Create", true),
            ("DataStoreFinding", "Update", false),
            ("InventoryItem", "Create", true),
            ("InventoryItem", "Update", false),
            ("McpOAuthGrant", "Create", false),
            ("McpOAuthGrant", "Update", true),
            ("McpOAuthGrant", "Delete", false),
            ("Monitor", "Create", false),
            ("Monitor", "Update", false),
            ("PacketCapture", "Create", false),
            ("PacketCapture", "Update", true),
            ("PacketCapture", "Download", false),
            ("SecurityEntityRisk", "Create", true),
            ("SecurityEntityRisk", "Update", true),
        ] {
            let left_out = is_operation_excluded_from_audit(table, action);
            assert_eq!(left_out, is_left_out, "{action} of {table}");
        }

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

        // What a model says its records belong to, under the name that record's entries go by.
        for (table, (root_type, column)) in DECLARED_ROOT_RESOURCES {
            let child = find_table(table).ok_or(*table)?;
            assert_eq!(
                infer_root_resource_column(child),
                Some((*root_type, *column))
            );
            let mut relations = child.relations().iter();
            let relation = relations.find(|it| it.join_column == Some(column));
            let root = relation.and_then(|it| find_table(it.target_table));
            assert_eq!(root.map(|it| it.singular_name), Some(*root_type));
        }

        // An owner is named after the person or the team, and a record with a name after itself.
        for (table, relation) in [
            ("IncidentOwnerTeam", Some("team")),
            ("IncidentOwnerUser", Some("user")),
            ("Monitor", None),
            ("SecurityPlaybookRun", Some("securityPlaybook")),
            ("TeamCustomRole", Some("customRole")),
            ("TeamMember", Some("user")),
            ("TeamPermission", Some("team")),
        ] {
            let table = find_table(table).ok_or(table)?;
            let named_by = resource_name_relation(table);
            assert_eq!(named_by, relation, "{}", table.table_name);
        }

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
    fn a_failed_sign_in_entry_says_why_how_and_from_where_never_what_was_typed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use ou_db_pg::session_audit::SignInFailureReason;
        let project = Uuid::from_u128(1);
        let other_project = Uuid::from_u128(2);
        let first = DateTime::parse_from_rfc3339("2026-12-19T09:00:00Z")?.with_timezone(&Utc);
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
        Ok(())
    }

    #[tokio::test]
    async fn syslog_enforces_ssrf_policy_and_dns_pinning_for_tcp_udp_and_tls(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let rec = build_test_export_record(Some(Uuid::nil()), 3, now);
        let default_policy = SsrfPolicy::default();

        // Bind live loopback TCP & UDP listeners to verify zero packets reach them under default policy.
        let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let tcp_port = tcp_listener.local_addr()?.port();
        let udp_listener = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_port = udp_listener.local_addr()?.port();

        for protocol in ["tcp", "udp", "tls"] {
            let port = if protocol == "udp" {
                udp_port
            } else {
                tcp_port
            };
            for host in [
                "127.0.0.1",
                "[::1]",
                "169.254.169.254",
                "10.0.0.1",
                "192.168.1.1",
                "localhost",
                "metadata.google.internal",
                "postgres",
                "redis.default.svc.cluster.local",
            ] {
                let cfg: Map<String, Value> = serde_json::from_value(json!({
                    "host": host,
                    "port": port,
                    "protocol": protocol,
                }))
                .unwrap_or_default();
                let res = deliver_audit_export_batch(
                    "syslog",
                    &cfg,
                    &Map::new(),
                    "sys-ssrf",
                    std::slice::from_ref(&rec),
                    &default_policy,
                    true,
                    now,
                )
                .await;
                assert!(
                    res.is_err_and(|err| !err.retryable),
                    "SSRF rejection must be permanent for {protocol}://{host}"
                );
            }
        }

        // Neither loopback socket received any traffic.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), tcp_listener.accept())
                .await
                .is_err()
        );
        let mut udp_buf = [0u8; 64];
        assert!(
            tokio::time::timeout(Duration::from_millis(50), udp_listener.recv(&mut udp_buf))
                .await
                .is_err()
        );

        // Allowlisted hostname resolves via DNS and returns pinned SocketAddrs.
        let localhost_policy = SsrfPolicy {
            allowlist: [AllowlistEntry::parse("localhost")]
                .into_iter()
                .flatten()
                .collect(),
            ..SsrfPolicy::default()
        };
        let pinned = resolve_syslog_addrs(&localhost_policy, "localhost", tcp_port)
            .await
            .ok()
            .ok_or("expected pinned localhost addrs")?;
        assert!(!pinned.is_empty());
        assert!(pinned.iter().all(|a| a.port() == tcp_port));

        // Unresolvable public-looking hostname returns transient DNS error, respecting opaque_errors.
        assert!(
            resolve_syslog_addrs(&default_policy, "nonexistent.invalid", 514)
                .await
                .is_err_and(|e| e.retryable && e.message.contains("DNS lookup failed"))
        );

        let opaque_policy = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        assert!(
            resolve_syslog_addrs(&opaque_policy, "nonexistent.invalid", 514)
                .await
                .is_err_and(|e| e.retryable && e.message == "Target could not be reached.")
        );

        // send_ssrf_checked validates hostname/URL BEFORE DNS resolution so opaque_errors never leaks DNS.
        assert!(send_ssrf_checked(
            &opaque_policy,
            Method::POST,
            "http://redis:6379/hook",
            HeaderMap::new(),
            None,
        )
        .await
        .is_err_and(|e| !e.retryable && e.message == "Target could not be reached."));

        // IPv4 vs IPv6 UDP bind address selection.
        assert_eq!(
            udp_bind_addr(&[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 514)]),
            "0.0.0.0:0"
        );
        assert_eq!(
            udp_bind_addr(&[SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 514)]),
            "[::]:0"
        );
        Ok(())
    }

    #[tokio::test]
    async fn syslog_udp_handles_multibyte_utf8_and_structured_shortening_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Direct char-boundary truncation across 2-, 3-, and 4-byte UTF-8 characters.
        assert_eq!(truncate_utf8_bytes("abc", 10), "abc");
        assert_eq!(truncate_utf8_bytes("aé", 2), "a");
        assert_eq!(truncate_utf8_bytes("日本語", 4), "日");
        assert_eq!(truncate_utf8_bytes("🔥🎉", 5), "🔥");

        let now = Utc::now();
        // Structured shortening keeps valid JSON when name/changes values exceed max_bytes.
        let rich = json!({
            "schemaVersion": 3,
            "createdAt": "2026-12-22T00:00:00Z",
            "resourceName": "日本語".repeat(80),
            "changes": [
                {
                    "field": "description",
                    "oldValue": "αβγ".repeat(600),
                    "newValue": { "nested": "🔥".repeat(400) },
                    "summary": ["line-1 ".repeat(40), "line-2", "line-3", 42]
                },
                {
                    "field": "smallObj",
                    "oldValue": { "a": 1 },
                    "newValue": 123
                },
                "non-object-change"
            ]
        });
        let fitted = fit_syslog_udp_message("oneuptime", &rich, now, 1024);
        assert!(fitted.len() <= 1024, "len={}", fitted.len());
        let json_part = fitted
            .split_once(" - ")
            .and_then(|(_, rest)| rest.split_once(" - "))
            .map(|(_, body)| body)
            .ok_or("missing RFC 5424 delimiter")?;
        let parsed: Value = serde_json::from_str(json_part)?;
        assert!(parsed["resourceName"]
            .as_str()
            .is_some_and(|s| s.contains("more characters")));

        // Many changes trigger binary search keeping a prefix + "[… N more changes]" / "[… 1 more change]".
        let many_changes: Vec<Value> = (0..30)
            .map(|i| json!({ "field": format!("field_{i:02}"), "newValue": "val" }))
            .collect();
        let crowded_v3 = json!({
            "schemaVersion": 3,
            "createdAt": "2026-12-22T00:00:00Z",
            "changes": many_changes,
        });
        let kept_subset = fit_syslog_udp_message("oneuptime", &crowded_v3, now, 600);
        assert!(kept_subset.len() <= 600);
        assert!(kept_subset.contains("more change"));

        // Schema v1 with a single omitted change covers singular "change" + schemaVersion < 2.
        let two_changes = json!({
            "schemaVersion": 1,
            "createdAt": "2026-12-22T00:00:00Z",
            "changes": [
                { "field": "first_field_name_01", "newValue": "abcdefgh" },
                { "field": "second_field_name_02", "newValue": "abcdefgh" },
            ]
        });
        let full_v1 = format_rfc5424_syslog_message("oneuptime", &two_changes, now);
        let kept_one = fit_syslog_udp_message("oneuptime", &two_changes, now, full_v1.len() - 10);
        assert!(kept_one.len() <= full_v1.len() - 10);
        assert!(kept_one.contains("1 more change]"));

        // Tiny budget forces mid == 0 break and falls back to UTF-8-safe byte truncation.
        let tiny = fit_syslog_udp_message("oneuptime", &crowded_v3, now, 40);
        assert!(tiny.len() <= 40);
        assert!(std::str::from_utf8(tiny.as_bytes()).is_ok());

        // Non-object JSON record exceeding max_bytes also truncates safely on a UTF-8 char boundary.
        let non_obj = fit_syslog_udp_message("oneuptime", &json!("日本語🔥".repeat(20)), now, 90);
        assert!(non_obj.len() <= 90);
        assert!(std::str::from_utf8(non_obj.as_bytes()).is_ok());

        // Real UDP delivery of a >65507-byte multi-byte UTF-8 record must NOT panic and must arrive
        // as valid UTF-8 within the 65507-byte UDP ceiling.
        let udp_srv = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_port = udp_srv.local_addr()?.port();
        let policy = loopback_policy();
        let huge_utf8 = json!({
            "createdAt": "2026-12-22T00:00:00Z",
            "userName": "管理者🔥",
            "big": "日本語🔥".repeat(10_000),
        });
        for max_size in [1024u64, 65507u64] {
            let cfg: Map<String, Value> = serde_json::from_value(json!({
                "host": "127.0.0.1",
                "port": udp_port,
                "protocol": "udp",
                "maxMessageSize": max_size,
            }))
            .unwrap_or_default();
            assert!(deliver_audit_export_batch(
                "syslog",
                &cfg,
                &Map::new(),
                "sys-udp-utf8",
                std::slice::from_ref(&huge_utf8),
                &policy,
                false,
                now,
            )
            .await
            .is_ok());
            let mut buf = vec![0u8; 65535];
            let n = tokio::time::timeout(Duration::from_secs(2), udp_srv.recv(&mut buf)).await??;
            assert!(n <= max_size as usize, "received {n} > {max_size}");
            let received = std::str::from_utf8(&buf[..n])?;
            assert!(received.starts_with("<110>1 "));
        }
        Ok(())
    }

    fn issue_syslog_test_tls_cert(
        names: &[&str],
    ) -> Result<(String, TlsAcceptor), Box<dyn std::error::Error>> {
        let mut ca_params = CertificateParams::new(Vec::<String>::new())?;
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "OneUptime Syslog Test CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate()?)?;
        let ca_pem = ca.pem();

        let leaf_key = KeyPair::generate()?;
        let mut leaf_params =
            CertificateParams::new(names.iter().map(ToString::to_string).collect::<Vec<_>>())?;
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let leaf_cert = leaf_params.signed_by(&leaf_key, &ca)?;
        let cert_chain = vec![CertificateDer::from(leaf_cert.der().to_vec())];
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(cert_chain, key_der)?;
        Ok((ca_pem, TlsAcceptor::from(Arc::new(server_cfg))))
    }

    #[tokio::test]
    async fn syslog_over_tls_rfc5425_delivers_framed_messages_and_enforces_ca_and_sni(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let rec = build_test_export_record(Some(Uuid::nil()), 3, now);

        // Invalid ServerName helper and invalid caCertificate PEM are permanently refused.
        assert!(syslog_server_name("").is_err());
        let bad_ca_cfg: Map<String, Value> = serde_json::from_value(json!({
            "host": "localhost",
            "protocol": "tls",
            "caCertificate": "not-a-pem-cert",
        }))
        .unwrap_or_default();
        assert!(validate_export_destination("syslog", &bad_ca_cfg, &Map::new()).is_err());

        // Start a real loopback TLS syslog receiver for ["localhost", "127.0.0.1"].
        let (ca_pem, acceptor) = issue_syslog_test_tls_cert(&["localhost", "127.0.0.1"])?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server_task = tokio::spawn(async move {
            let mut captured = Vec::new();
            for _ in 0..3 {
                let (tcp, _) = listener.accept().await?;
                match acceptor.accept(tcp).await {
                    Ok(mut tls) => {
                        let sni = tls.get_ref().1.server_name().map(str::to_string);
                        let mut buf = Vec::new();
                        let _ = tls.read_to_end(&mut buf).await;
                        captured.push((sni, String::from_utf8_lossy(&buf).into_owned()));
                    }
                    Err(_) => {
                        // Rejected client handshake (e.g. untrusted root test).
                    }
                }
            }
            Ok::<_, std::io::Error>(captured)
        });

        let policy = SsrfPolicy {
            allowlist: [
                AllowlistEntry::parse("localhost"),
                AllowlistEntry::parse("127.0.0.1"),
            ]
            .into_iter()
            .flatten()
            .collect(),
            ..SsrfPolicy::default()
        };

        // 1. Default protocol ("tls") + default octet-counting framing over SNI "localhost".
        let tls_octet_cfg: Map<String, Value> = serde_json::from_value(json!({
            "host": "localhost",
            "port": port,
            "caCertificate": ca_pem,
        }))
        .unwrap_or_default();
        let receipt = deliver_audit_export_batch(
            "syslog",
            &tls_octet_cfg,
            &Map::new(),
            "sys-tls-octet",
            std::slice::from_ref(&rec),
            &policy,
            false,
            now,
        )
        .await
        .ok()
        .ok_or("expected TLS octet-counting syslog delivery to succeed")?;
        assert_eq!(receipt.location, format!("syslog+tls://localhost:{port}"));

        // 2. Explicit newline framing over TLS to pinned IP 127.0.0.1.
        let tls_nl_cfg: Map<String, Value> = serde_json::from_value(json!({
            "host": "127.0.0.1",
            "port": port,
            "protocol": "tls",
            "framing": "newline",
            "caCertificate": ca_pem,
        }))
        .unwrap_or_default();
        let nl_receipt = deliver_audit_export_batch(
            "syslog",
            &tls_nl_cfg,
            &Map::new(),
            "sys-tls-nl",
            std::slice::from_ref(&rec),
            &policy,
            false,
            now,
        )
        .await
        .ok()
        .ok_or("expected TLS newline syslog delivery to succeed")?;
        assert_eq!(
            nl_receipt.location,
            format!("syslog+tls://127.0.0.1:{port}")
        );

        // 3. Omitting caCertificate uses process roots -> rejects self-signed cert permanently!
        let tls_default_roots_cfg: Map<String, Value> = serde_json::from_value(json!({
            "host": "localhost",
            "port": port,
            "protocol": "tls",
        }))
        .unwrap_or_default();
        let untrusted_err = deliver_audit_export_batch(
            "syslog",
            &tls_default_roots_cfg,
            &Map::new(),
            "sys-tls-untrusted",
            std::slice::from_ref(&rec),
            &policy,
            false,
            now,
        )
        .await
        .err()
        .ok_or("expected untrusted cert failure")?;
        assert!(
            !untrusted_err.retryable,
            "certificate failure must be permanent: {}",
            untrusted_err.message
        );

        let captured = server_task.await??;
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[0].0.as_deref(), Some("localhost"));
        let (len_prefix, msg_body) = captured[0]
            .1
            .split_once(' ')
            .ok_or("expected RFC 5425 octet-counting prefix")?;
        assert_eq!(len_prefix.parse::<usize>()?, msg_body.len());
        assert!(msg_body.starts_with("<110>1 "));
        assert!(captured[1].1.ends_with('\n'));
        assert!(captured[1].1.starts_with("<110>1 "));

        // 4. Hostname/SNI mismatch against a cert issued by the trusted CA is permanently rejected.
        let (mismatch_ca, mismatch_acceptor) = issue_syslog_test_tls_cert(&["other.example.com"])?;
        let mismatch_listener = TcpListener::bind("127.0.0.1:0").await?;
        let mismatch_port = mismatch_listener.local_addr()?.port();
        let mismatch_srv = tokio::spawn(async move {
            let (tcp, _) = mismatch_listener.accept().await?;
            let _ = mismatch_acceptor.accept(tcp).await;
            Ok::<_, std::io::Error>(())
        });
        let mismatch_cfg: Map<String, Value> = serde_json::from_value(json!({
            "host": "localhost",
            "port": mismatch_port,
            "protocol": "tls",
            "caCertificate": mismatch_ca,
        }))
        .unwrap_or_default();
        let mismatch_err = deliver_audit_export_batch(
            "syslog",
            &mismatch_cfg,
            &Map::new(),
            "sys-tls-mismatch",
            std::slice::from_ref(&rec),
            &policy,
            false,
            now,
        )
        .await
        .err()
        .ok_or("expected SNI mismatch failure")?;
        assert!(!mismatch_err.retryable);
        mismatch_srv.await??;

        // 5. Non-TLS TCP drop during handshake is classified as transient (retryable).
        let drop_listener = TcpListener::bind("127.0.0.1:0").await?;
        let drop_port = drop_listener.local_addr()?.port();
        let drop_srv = tokio::spawn(async move {
            let (tcp, _) = drop_listener.accept().await?;
            drop(tcp);
            Ok::<_, std::io::Error>(())
        });
        let drop_cfg: Map<String, Value> = serde_json::from_value(json!({
            "host": "127.0.0.1",
            "port": drop_port,
            "protocol": "tls",
            "caCertificate": ca_pem,
        }))
        .unwrap_or_default();
        let drop_err = deliver_audit_export_batch(
            "syslog",
            &drop_cfg,
            &Map::new(),
            "sys-tls-drop",
            std::slice::from_ref(&rec),
            &policy,
            false,
            now,
        )
        .await
        .err()
        .ok_or("expected transient TLS handshake EOF error")?;
        assert!(drop_err.retryable);
        drop_srv.await??;
        Ok(())
    }
}
