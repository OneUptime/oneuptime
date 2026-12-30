//! Audit log coverage metadata and session-entry formatting
//! (`packages/Common/Types/AuditLog/AuditLogCoverage.ts` and `AuditLogSessionEvent.ts`), and the
//! deliveries of an audit log export (Node's `ee/Server/AuditLogExport`): one entry as it is sent
//! ([`AuditExportRecord`]) and the destinations it goes to.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::find_table;
use ou_db_pg::session_audit::{SessionAuditEvent, SignInFailureAuditEvent};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

mod delivery;
mod files;
mod object_storage;
mod record;
mod syslog;
#[cfg(test)]
mod testing;
mod webhook;

pub(crate) use delivery::{
    azure_blob_host, encode_uri_component, encode_uri_path, export_backoff_minutes,
    sign_azure_shared_key, AuditExportDestination, S3Request, S3SigningKey,
};
pub(crate) use record::audit_export_version;
pub use record::AuditExportRecord;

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
    "clientkey",
    "encryptionkey",
    "sharedkey",
    "sslkey",
    "tlskey",
    "subscriptionkey",
    "credential",
    "bearer",
    "community",
    "webhook",
    "connectionstring",
    "authorization",
    "cookie",
];

/// Columns that only sound like a secret's: what a key ends with, by which people tell it from
/// another, and which credential a connection was made with.
const COLUMNS_THAT_SOUND_SECRET: &[(&str, &[&str])] = &[
    ("ApiKey", &["apiKeyHint"]),
    ("OpenStackCloud", &["applicationCredentialId"]),
    (
        "OpenStackCloudCheck",
        &[
            "applicationCredentialId",
            "credentialProjectDomainName",
            "credentialProjectName",
        ],
    ),
    ("SecurityBlocklistFeed", &["secretHint"]),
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
/// type that can (`looksLikeSecretColumn`), but for [`COLUMNS_THAT_SOUND_SECRET`].
pub fn is_audit_secret_column(
    table_name: &str,
    col_name: &str,
    col: Option<&PgColumnDescriptor>,
) -> bool {
    let is_in = |list: &[(&str, &[&str])]| {
        let mut columns = list.iter().filter(|(table, _)| *table == table_name);
        columns.any(|(_, columns)| columns.contains(&col_name))
    };
    let is_kept_as_one = col.is_some_and(|it| {
        it.secret
            || it.encrypted
            || it.hashed
            || matches!(it.column_type, Some("Hashed String" | "One Time Password"))
    });
    let sounds_like_one = looks_like_secret_name(col_name) && !is_in(COLUMNS_THAT_SOUND_SECRET);
    is_in(AUDIT_LOG_SECRET_COLUMNS)
        || is_kept_as_one
        || (sounds_like_one && !col.is_some_and(holds_no_secret))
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
    let is_encrypted = trimmed.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX);
    let plaintext = ou_crypto::try_read_stored_value(trimmed, encryption_secret, previous_secret)
        .map_err(|_| "Failed to decrypt stored secrets".to_string())?;
    let parsed: Value = serde_json::from_str(&plaintext).map_err(|e| {
        if is_encrypted {
            format!("Decrypted secrets are not valid JSON: {e}")
        } else {
            format!("Invalid secrets JSON: {e}")
        }
    })?;
    parsed.as_object().cloned().ok_or_else(|| {
        if is_encrypted {
            "Decrypted secrets must be a JSON object".to_string()
        } else {
            "Secrets JSON must be an object".to_string()
        }
    })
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
    use ou_db_pg::session_audit::{SessionAuditAction, SessionOwner};

    #[test]
    fn audit_coverage_tables_and_root_resource_inference() -> Result<(), Box<dyn std::error::Error>>
    {
        assert!(is_audit_root_resource_table("Monitor"));
        assert!(is_audit_root_resource_table("Incident"));
        assert!(is_audit_root_resource_table("StatusPage"));
        assert!(!is_audit_root_resource_table("MonitorStatus"));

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
        // What a key ends with tells people which one it is, and is no secret.
        for (table, columns) in COLUMNS_THAT_SOUND_SECRET {
            let table = find_table(table).ok_or(*table)?;
            for column in *columns {
                let held = table.find_column(column).ok_or(*column)?;
                let is_secret = is_audit_secret_column(table.table_name, column, Some(held));
                assert!(looks_like_secret_name(column) && !is_secret, "{column}");
            }
        }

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
    fn session_changes_and_secrets_roundtrip() {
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
        assert_eq!(
            decrypt_json_secrets(Some("[1,2]"), "sec", None),
            Err("Secrets JSON must be an object".to_string())
        );
        assert!(matches!(
            decrypt_json_secrets(Some("not-json"), "sec", None),
            Err(err) if err.starts_with("Invalid secrets JSON:")
        ));
        assert!(matches!(
            decrypt_json_secrets(Some("{bad"), "sec", None),
            Err(err) if err.starts_with("Invalid secrets JSON:")
        ));
        let plain =
            decrypt_json_secrets(Some(r#"{"token":"abc"}"#), "sec", None).unwrap_or_default();
        assert_eq!(plain["token"], "abc");

        let enc =
            ou_crypto::encrypt_with_salt(r#"{"secretAccessKey":"s3sec"}"#, "old-key", b"audit-s1");
        let dec_prev =
            decrypt_json_secrets(Some(&enc), "new-key", Some("old-key")).unwrap_or_default();
        assert_eq!(dec_prev["secretAccessKey"], "s3sec");
        assert_eq!(
            decrypt_json_secrets(Some(&enc), "wrong-key", None),
            Err("Failed to decrypt stored secrets".to_string())
        );
        assert_eq!(
            decrypt_json_secrets(
                Some(&format!("{}corrupt", ou_crypto::ENCRYPTED_VALUE_PREFIX)),
                "sec",
                None
            ),
            Err("Failed to decrypt stored secrets".to_string())
        );

        let enc_non_obj = ou_crypto::encrypt("[]", "sec");
        assert_eq!(
            decrypt_json_secrets(Some(&enc_non_obj), "sec", None),
            Err("Decrypted secrets must be a JSON object".to_string())
        );
        let enc_bad = ou_crypto::encrypt("{bad", "sec");
        assert!(matches!(
            decrypt_json_secrets(Some(&enc_bad), "sec", None),
            Err(err) if err.starts_with("Decrypted secrets are not valid JSON:")
        ));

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
}
