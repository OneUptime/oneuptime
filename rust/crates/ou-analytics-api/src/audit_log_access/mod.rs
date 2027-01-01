//! Per-record PostgreSQL read authorization, column-level redaction, resource
//! type spelling rewrites, and related-record name lookups for `AuditLogV2`
//! (`AuditLogReadAccess.ts`, `AuditLogRelatedNames.ts`, `AuditLogResourceTypes.ts`,
//! `AuditLogService.ts`, #14249).

pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
pub(super) use std::sync::{Arc, OnceLock};

use ou_config::each_once;
pub(super) use ou_db_pg::record_privacy::{
    seen_conditions, service_narrowing, should_bypass_record_privacy, ServiceRequest,
};
pub(super) use ou_db_pg::{
    effective_column_permissions, effective_relation_permissions, operational_wildcard_for,
    other_parent_rule, parent_access_rule, DatabaseRequestType, DbError, FindBy, HeldPermissions,
    InteractionProps, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
pub(super) use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor, PgTableDescriptor};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use tracing::debug;
pub(super) use uuid::Uuid;

pub(super) use crate::scope::CallerContext;

mod reads;

pub use reads::*;

/// Placeholder value written in place of hidden field values and hidden record names
/// (`AUDIT_LOG_HIDDEN_VALUE`).
pub const AUDIT_LOG_HIDDEN_VALUE: &str = "[HIDDEN]";

/// Marker key placed on a redacted change object (`AUDIT_LOG_VALUE_HIDDEN_KEY`).
pub const AUDIT_LOG_VALUE_HIDDEN_KEY: &str = "valueHidden";

/// Column holding the audited record's name (`AUDIT_LOG_NAME_COLUMN`).
pub const AUDIT_LOG_NAME_COLUMN: &str = "resourceName";

/// Column holding the recorded change array (`AUDIT_LOG_CHANGES_COLUMN`).
pub const AUDIT_LOG_CHANGES_COLUMN: &str = "changes";

/// Columns required to hold an entry to its reader (`COLUMNS_AN_ENTRY_IS_HELD_BY`).
pub const COLUMNS_AN_ENTRY_IS_HELD_BY: &[&str] = &["resourceType", "resourceId"];

/// Refusal message when a non-root caller attempts to create an audit log entry
/// (`AUDIT_LOG_CREATE_REFUSED_MESSAGE`).
pub const AUDIT_LOG_CREATE_REFUSED_MESSAGE: &str =
    "Audit log entries are recorded by OneUptime and cannot be created directly.";

/// Bookkeeping columns never recorded in audit log entries (`AUDIT_LOG_UNRECORDED_COLUMNS`).
pub const AUDIT_LOG_UNRECORDED_COLUMNS: &[&str] = &[
    "_id",
    "id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "slug",
];

/// Default columns tried in order to name an audited or related record
/// (`AUDIT_LOG_NAME_COLUMNS`).
pub const AUDIT_LOG_NAME_COLUMNS: &[&str] = &["name", "title", "displayName"];

/// Query keys that hold an audit log resource type (`AUDIT_LOG_RESOURCE_TYPE_KEYS`).
pub const AUDIT_LOG_RESOURCE_TYPE_KEYS: &[&str] = &["resourceType", "rootResourceType"];

/// Maximum distinct IDs looked up per related table (`MAX_AUDIT_LOG_RELATED_RECORDS_PER_TABLE`).
pub const MAX_AUDIT_LOG_RELATED_RECORDS_PER_TABLE: usize = 500;

/// Maximum characters returned for a related record name (`MAX_AUDIT_LOG_RELATED_NAME_LENGTH`).
pub const MAX_AUDIT_LOG_RELATED_NAME_LENGTH: usize = 300;

/// Audit log's own auth/session resource types readable by any audit log reader
/// (`OWN_RESOURCE_TYPES` in `AuditLogReadAccess.ts`).
pub const AUDIT_LOG_OWN_RESOURCE_TYPES: &[&str] = &[
    "User Session",
    "Sign-In Attempt",
    "User",
    "Status Page Private User Session",
];

/// Roles that read every record of a table whose read list names them
/// (`OWNER_AND_ADMIN` in `AuditLogReadAccess.ts`).
const OWNER_AND_ADMIN: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// Kept API/audit-log singular names mapped to their current screen names
/// (`SCREEN_SINGULAR_NAMES` in `Common/Utils/ModelApiName.ts`).
const SCREEN_SINGULAR_NAMES: &[(&str, &str)] = &[
    // #6817 part 1: On-Call.
    ("On-Call Policy Schedule", "On-Call Schedule"),
    (
        "User's On-Call Duty Escalation Rule",
        "Escalation Rule User",
    ),
    ("Team On-Call Duty Escalation Rule", "Escalation Rule Team"),
    (
        "Schedule's On-Call Duty Escalation Rule",
        "Escalation Rule Schedule",
    ),
    ("On-Call Duty Execution Log", "On-Call Policy Execution Log"),
    (
        "On-Call Duty Execution Log Timeline",
        "On-Call Policy Execution Log Timeline",
    ),
    ("On Call Duty Policy Feed", "On-Call Policy Feed"),
    ("On Call Time Log", "On-Call Time Log"),
    ("OnCallDutyPolicy User Owner", "On-Call Policy User Owner"),
    ("OnCallDutyPolicy Team Owner", "On-Call Policy Team Owner"),
    // #6817 part 2: Ingestion Keys.
    ("Telemetry Ingestion Key", "Ingestion Key"),
    ("Telemetry Ingestion Key Refusal", "Ingestion Key Refusal"),
    // #6817 part 3: Maintenance Events.
    ("Scheduled Maintenance Event", "Maintenance Event"),
    (
        "Scheduled Event Internal Note",
        "Maintenance Event Internal Note",
    ),
    (
        "Scheduled Event Public Note",
        "Maintenance Event Public Note",
    ),
    // #7474: Docker Swarm.
    ("DockerSwarm Cluster", "Docker Swarm Cluster"),
    (
        "DockerSwarm Cluster User Owner",
        "Docker Swarm Cluster User Owner",
    ),
    (
        "DockerSwarm Cluster Team Owner",
        "Docker Swarm Cluster Team Owner",
    ),
    (
        "DockerSwarm Cluster Label Rule",
        "Docker Swarm Cluster Label Rule",
    ),
    (
        "DockerSwarm Cluster Owner Rule",
        "Docker Swarm Cluster Owner Rule",
    ),
];

/// Per-model `@EnableAuditLog(...)` configuration used by `AuditLogReadAccess`
/// (`ignoreColumns`, `resourceNameColumns`, `resourceNameRelation`).
#[derive(Debug, Clone, Copy, Default)]
struct ModelAuditConfig {
    ignore_columns: &'static [&'static str],
    resource_name_columns: &'static [&'static str],
    resource_name_relation: Option<&'static str>,
}

fn model_audit_config(table_name: &str) -> ModelAuditConfig {
    match table_name {
        "ApiKeyCustomRole" | "TeamCustomRole" => ModelAuditConfig {
            resource_name_relation: Some("customRole"),
            ..ModelAuditConfig::default()
        },
        "AuditLogExport" => ModelAuditConfig {
            ignore_columns: &[
                "cursorCreatedAt",
                "cursorEntryId",
                "exportedEntryCount",
                "lastExportedAt",
                "lastAttemptAt",
                "lastError",
                "failingSince",
                "consecutiveFailureCount",
                "nextAttemptAt",
            ],
            ..ModelAuditConfig::default()
        },
        "DataSecurityComplianceSetting" => ModelAuditConfig {
            resource_name_columns: &[
                "framework",
                "requirement",
                "namespace",
                "objectKind",
                "objectName",
            ],
            ..ModelAuditConfig::default()
        },
        "HostCredentialProfile" => ModelAuditConfig {
            ignore_columns: &[
                "isPasswordSet",
                "isSshPrivateKeySet",
                "isSshPassphraseSet",
                "isSnmpCommunitySet",
                "isSnmpV3AuthKeySet",
                "isSnmpV3PrivKeySet",
                "credentialsUpdatedAt",
            ],
            ..ModelAuditConfig::default()
        },
        "McpOAuthGrant" => ModelAuditConfig {
            ignore_columns: &["lastUsedAt", "expiresAt", "activatedAt"],
            ..ModelAuditConfig::default()
        },
        "OpenStackCloud" => ModelAuditConfig {
            ignore_columns: &[
                "otelCollectorStatus",
                "agentVersion",
                "lastSeenAt",
                "regionCount",
                "availabilityZoneCount",
                "hypervisorCount",
                "instanceCount",
                "activeInstanceCount",
                "volumeCount",
                "networkCount",
                "routerCount",
                "floatingIpCount",
                "projectCount",
                "serviceCount",
                "downServiceCount",
                "vcpuCapacity",
                "vcpuAllocated",
                "memoryCapacityBytes",
                "memoryAllocatedBytes",
                "storageCapacityBytes",
                "storageUsedBytes",
                "collectionStatus",
                "collectionErrorCode",
                "collectionError",
                "presentedCertificate",
                "collectionSummary",
                "nextCollectionAt",
                "lastCollectionAt",
                "lastSuccessfulCollectionAt",
                "collectionSettingsVersion",
            ],
            ..ModelAuditConfig::default()
        },
        "OpenStackCloudCheck" => ModelAuditConfig {
            ignore_columns: &[
                "nextApiCheckAt",
                "lastApiCheckAt",
                "apiCheckResult",
                "nextLifecycleCheckAt",
                "lastLifecycleCheckAt",
                "lifecycleRecords",
                "pinnedLifecycleProjectId",
                "settingsVersion",
                "checkError",
            ],
            ..ModelAuditConfig::default()
        },
        "SecurityAutomaticResponsePolicy" | "SecurityBlockCloudWaf" | "SecurityBlocklistFeed" => {
            ModelAuditConfig {
                resource_name_columns: &["name"],
                ..ModelAuditConfig::default()
            }
        }
        "SecurityBlock" => ModelAuditConfig {
            resource_name_columns: &["value"],
            ..ModelAuditConfig::default()
        },
        "SecurityHunt" => ModelAuditConfig {
            ignore_columns: &[
                "searchedUpToAt",
                "nextRunAt",
                "lastRunAt",
                "lastRunEventCount",
                "lastRunError",
                "lastFoundAt",
                "lastFoundSinceAt",
                "lastFoundEventCount",
            ],
            ..ModelAuditConfig::default()
        },
        "SecurityPlaybookRun" => ModelAuditConfig {
            resource_name_relation: Some("securityPlaybook"),
            ..ModelAuditConfig::default()
        },
        "SecurityUserErasureRequest" => ModelAuditConfig {
            ignore_columns: &[
                "userToErase",
                "namesToErase",
                "progress",
                "status",
                "completedAt",
                "attempts",
                "failureReason",
                "vaultEntriesDeleted",
                "eventsUnnamed",
                "casesUnnamed",
                "proposalsWithdrawn",
            ],
            resource_name_columns: &["reference"],
            ..ModelAuditConfig::default()
        },
        "SecurityWatchlist" => ModelAuditConfig {
            ignore_columns: &[
                "valueCount",
                "nextImportAt",
                "lastImportAt",
                "lastImportSucceededAt",
                "lastImportError",
                "lastImportErrorDetail",
                "lastImportLinesLeftOut",
            ],
            ..ModelAuditConfig::default()
        },
        "ServiceAINote" => ModelAuditConfig {
            resource_name_columns: &["note"],
            ..ModelAuditConfig::default()
        },
        "ServiceLevelObjective" => ModelAuditConfig {
            ignore_columns: &[
                "currentSliPercentage",
                "errorBudgetRemainingPercentage",
                "errorBudgetRemainingSeconds",
                "errorBudgetTotalSeconds",
                "goodEventCount",
                "totalEventCount",
                "errorBudgetTotalEvents",
                "errorBudgetRemainingEvents",
                "firstAccumulatedBucketStartAt",
                "eventAccumulationFingerprint",
                "currentBurnRate",
                "sloStatus",
                "statusChangeNotificationSentAt",
                "currentErrorBudgetPolicyTierId",
                "currentErrorBudgetPolicyTierEnteredAt",
                "deploymentsFrozenAt",
                "lastEvaluatedAt",
                "nextEvaluationAt",
                "lastAccumulatedBucketEndAt",
                "autoAddedMonitors",
            ],
            ..ModelAuditConfig::default()
        },
        "ServiceLevelObjectiveBurnRateRule" | "ServiceLevelObjectiveErrorBudgetPolicyTier" => {
            ModelAuditConfig {
                ignore_columns: &[
                    "lastAlertCreatedAt",
                    "lastAlertResolvedAt",
                    "lastIncidentCreatedAt",
                    "lastIncidentResolvedAt",
                ],
                ..ModelAuditConfig::default()
            }
        }
        "ServiceLevelObjectiveOwnerTeam" => ModelAuditConfig {
            ignore_columns: &["isOwnerNotified"],
            resource_name_relation: Some("team"),
            ..ModelAuditConfig::default()
        },
        "ServiceLevelObjectiveOwnerUser" => ModelAuditConfig {
            ignore_columns: &["isOwnerNotified"],
            resource_name_relation: Some("user"),
            ..ModelAuditConfig::default()
        },
        "VMwareVCenter" => ModelAuditConfig {
            ignore_columns: &[
                "otelCollectorStatus",
                "agentVersion",
                "lastSeenAt",
                "datacenterCount",
                "clusterCount",
                "hostCount",
                "vmCount",
                "poweredOnVmCount",
                "datastoreCount",
                "resourcePoolCount",
                "datastoreCapacityBytes",
                "datastoreUsedBytes",
                "aiAccessLastVerifiedAt",
                "aiAccessLastError",
                "collectionStatus",
                "collectionErrorCode",
                "collectionError",
                "presentedCertificate",
                "collectionSummary",
                "nextCollectionAt",
                "lastCollectionAt",
                "lastSuccessfulCollectionAt",
                "collectionSettingsVersion",
            ],
            ..ModelAuditConfig::default()
        },
        "XcpNgConnection" => ModelAuditConfig {
            ignore_columns: &[
                "isOpenMetricsSecretSet",
                "isApiTokenSet",
                "isPasswordSet",
                "credentialsUpdatedAt",
                "apiTokenExpiresAt",
                "apiTokenExpiryWarnedAt",
                "xapiAccountKind",
                "xapiPoolId",
                "xapiMasterAddress",
                "xapiPoolHosts",
                "messageWatermark",
                "collectionStatus",
                "collectionErrorCode",
                "collectionError",
                "presentedCertificate",
                "collectionSummary",
                "nextCollectionAt",
                "lastCollectionAt",
                "lastSuccessfulCollectionAt",
                "collectionSettingsVersion",
            ],
            ..ModelAuditConfig::default()
        },
        _ => ModelAuditConfig::default(),
    }
}

// ============================================================================
// Resource Type Spellings (`withAuditLogResourceTypeSpellings`, #7580)
// ============================================================================

/// The singular name the API / audit log keeps for a screen name.
pub fn get_kept_singular_name(singular_name: &str) -> &str {
    SCREEN_SINGULAR_NAMES
        .iter()
        .find(|&&(_, screen)| screen == singular_name)
        .map_or(singular_name, |&(kept, _)| kept)
}

/// The current screen name for a kept API/audit-log singular name.
pub fn get_screen_singular_name(api_singular_name: &str) -> &str {
    SCREEN_SINGULAR_NAMES
        .iter()
        .find(|&&(kept, _)| kept == api_singular_name)
        .map_or(api_singular_name, |&(_, screen)| screen)
}

/// Every spelling a resource type's entries may be stored under, the kept API
/// name first (`getAuditLogResourceTypeSpellings`).
pub fn get_audit_log_resource_type_spellings(resource_type: &str) -> Vec<String> {
    let kept = get_kept_singular_name(resource_type);
    let screen = get_screen_singular_name(kept);
    if kept == screen {
        vec![kept.to_string()]
    } else {
        vec![kept.to_string(), screen.to_string()]
    }
}

/// Every resource type string under which entries about `table` can be stored,
/// including kept name, screen name, and `former_singular_name` (#10664).
pub fn get_audit_log_resource_types_of_model(table: &PgTableDescriptor) -> Vec<String> {
    let mut types = if !table.singular_name.is_empty() {
        get_audit_log_resource_type_spellings(table.singular_name)
    } else if !table.table_name.is_empty() {
        vec![table.table_name.to_string()]
    } else {
        Vec::new()
    };
    if let Some(former) = table.former_singular_name.map(str::trim) {
        if !former.is_empty() && !types.iter().any(|t| t == former) {
            types.push(former.to_string());
        }
    }
    types
}

fn expand_spelling_list(items: &[Value]) -> Option<Vec<Value>> {
    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(s) = item.as_str() {
            let spellings = get_audit_log_resource_type_spellings(s);
            out.extend(spellings.into_iter().map(Value::String));
        } else {
            out.push(item.clone());
        }
    }
    let out = each_once(out);
    (out.len() > items.len()).then_some(out)
}

/// Rewrites one filter value on `resourceType` or `rootResourceType` to match
/// both the kept and screen spellings (`toAuditLogResourceTypeCondition`).
pub fn to_audit_log_resource_type_condition(value: &Value) -> Value {
    if let Some(s) = value.as_str() {
        let spellings = get_audit_log_resource_type_spellings(s);
        return if spellings.len() > 1 {
            json!({ "_type": "Includes", "value": spellings })
        } else {
            value.clone()
        };
    }
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let ty = obj.get("_type").and_then(Value::as_str);
    match ty {
        Some("EqualTo") => {
            if let Some(s) = obj.get("value").and_then(Value::as_str) {
                let spellings = get_audit_log_resource_type_spellings(s);
                if spellings.len() > 1 {
                    return json!({ "_type": "Includes", "value": spellings });
                }
            }
            value.clone()
        }
        Some("NotEqual") => {
            if let Some(s) = obj.get("value").and_then(Value::as_str) {
                let spellings = get_audit_log_resource_type_spellings(s);
                if spellings.len() > 1 {
                    return json!({ "_type": "IncludesNone", "value": spellings });
                }
            }
            value.clone()
        }
        Some("Includes") => {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                if let Some(expanded) = expand_spelling_list(arr) {
                    return json!({ "_type": "Includes", "value": expanded });
                }
            }
            value.clone()
        }
        Some("IncludesNone") => {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                if let Some(expanded) = expand_spelling_list(arr) {
                    return json!({ "_type": "IncludesNone", "value": expanded });
                }
            }
            value.clone()
        }
        _ => value.clone(),
    }
}

/// Rewrites `resourceType` and `rootResourceType` filters in `query` so every
/// renamed model matches both its kept and screen names
/// (`withAuditLogResourceTypeSpellings`, #7580).
pub fn with_audit_log_resource_type_spellings(query: &mut Map<String, Value>) {
    for &key in AUDIT_LOG_RESOURCE_TYPE_KEYS {
        if let Some(val) = query.get(key) {
            if !val.is_null() {
                let rewritten = to_audit_log_resource_type_condition(val);
                query.insert(key.to_string(), rewritten);
            }
        }
    }
}

// ============================================================================
// Hidden Values & Model Registry
// ============================================================================

/// Whether `resource_type` is one of the audit log's own auth/session entry types.
pub fn is_own_resource_type(resource_type: Option<&str>) -> bool {
    resource_type.is_some_and(|rt| AUDIT_LOG_OWN_RESOURCE_TYPES.contains(&rt))
}

/// OneUptime itself and server admins read every audit log entry as recorded. A run that reads
/// for others is shown no name or value: which of them every one of its readers may read is not
/// worked out.
pub fn reads_everything(props: &InteractionProps) -> bool {
    props.reads_everything()
}

/// Hides a single recorded change object (`hideAuditLogChange`).
pub fn hide_audit_log_change(change: &Map<String, Value>) -> Value {
    let mut hidden = Map::new();
    hidden.insert(
        "field".to_string(),
        change.get("field").cloned().unwrap_or(Value::Null),
    );
    hidden.insert(AUDIT_LOG_VALUE_HIDDEN_KEY.to_string(), Value::Bool(true));
    for key in ["oldValue", "newValue"] {
        if change.contains_key(key) {
            hidden.insert(
                key.to_string(),
                Value::String(AUDIT_LOG_HIDDEN_VALUE.to_string()),
            );
        }
    }
    Value::Object(hidden)
}

/// Whether a change object's values have been hidden (`isAuditLogChangeHidden`).
pub fn is_audit_log_change_hidden(change: &Value) -> bool {
    change
        .as_object()
        .and_then(|o| o.get(AUDIT_LOG_VALUE_HIDDEN_KEY))
        .and_then(Value::as_bool)
        == Some(true)
}

/// Parses ClickHouse stringified `changes` JSON arrays into `Value::Array`
/// (`CommonModel.fromJSON` for `TableColumnType.JSONArray`).
pub fn normalize_audit_log_changes(row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    let Some(val) = obj.get_mut(AUDIT_LOG_CHANGES_COLUMN) else {
        return;
    };
    if let Value::String(raw) = val {
        let parsed = serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_array)
            .unwrap_or_else(|| Value::Array(Vec::new()));
        *val = parsed;
    }
}

struct ResourceTypeIndex {
    by_type: HashMap<String, Vec<&'static PgTableDescriptor>>,
    sharing_name: HashSet<&'static str>,
}

fn resource_type_index() -> &'static ResourceTypeIndex {
    static INDEX: OnceLock<ResourceTypeIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut by_type: HashMap<String, Vec<&'static PgTableDescriptor>> = HashMap::new();
        for table in pg_tables() {
            if table.singular_name.is_empty() {
                continue;
            }
            for spelling in get_audit_log_resource_types_of_model(table) {
                if AUDIT_LOG_OWN_RESOURCE_TYPES.contains(&spelling.as_str()) {
                    continue;
                }
                let entry = by_type.entry(spelling).or_default();
                if !entry.iter().any(|t| t.table_name == table.table_name) {
                    entry.push(table);
                }
            }
        }
        let mut sharing_name: HashSet<&'static str> = HashSet::new();
        for tables in by_type.values() {
            if tables.len() > 1 {
                for t in tables {
                    sharing_name.insert(t.table_name);
                }
            }
        }
        ResourceTypeIndex {
            by_type,
            sharing_name,
        }
    })
}

/// PostgreSQL tables whose entries can be stored under `resource_type`
/// (`AuditLogReadAccess.getModelTypesOf`).
pub fn model_tables_of_resource_type(
    resource_type: Option<&str>,
) -> Vec<&'static PgTableDescriptor> {
    let Some(rt) = resource_type else {
        return Vec::new();
    };
    if is_own_resource_type(Some(rt)) {
        return Vec::new();
    }
    resource_type_index()
        .by_type
        .get(rt)
        .cloned()
        .unwrap_or_default()
}

fn table_shares_a_name(table_name: &str) -> bool {
    resource_type_index().sharing_name.contains(table_name)
}

/// Whether `table` has a column or relation named `field`.
fn is_table_field(table: &PgTableDescriptor, field: &str) -> bool {
    table.find_column(field).is_some() || table.relations().iter().any(|r| r.property_name == field)
}

/// Related PostgreSQL table reached by an `Entity`/`EntityArray` relation named `field`
/// (`getRelatedModelType` in `AuditLogReadAccess.ts`).
fn related_table_of_relation(
    table: &PgTableDescriptor,
    field: &str,
) -> Option<&'static PgTableDescriptor> {
    let rel = table
        .relations()
        .iter()
        .find(|r| r.property_name == field)?;
    find_pg_table(rel.target_table)
}

/// Related PostgreSQL table referenced by either a relation property (`labels`,
/// `monitors`) or a many-to-one FK column (`currentMonitorStatusId`)
/// (`AuditLogRelatedNames.getRelatedModelTypeOf`).
pub fn related_table_of_field(
    table: &PgTableDescriptor,
    field: &str,
) -> Option<&'static PgTableDescriptor> {
    if let Some(rel_table) = related_table_of_relation(table, field) {
        return Some(rel_table);
    }
    if let Some(rel) = table
        .relations()
        .iter()
        .find(|r| r.relation_type == "many-to-one" && r.join_column == Some(field))
    {
        return find_pg_table(rel.target_table);
    }
    None
}

/// Whether every reader of a relation reads `col` through the relation
/// (`RelationReadersUtil.isReadByEveryReaderOfTheRelation`).
fn is_read_by_every_reader_of_relation(col: &PgColumnDescriptor) -> bool {
    col.can_read_on_relation_query && col.relation_readers != Some("column-readers")
}

/// Strips `"name"` from a recorded relation reference (`{ _id, name }`) or array
/// of references (`withoutNames` in `AuditLogReadAccess.ts`).
fn without_names(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(without_names).collect()),
        Value::Object(map) if map.contains_key("name") => {
            let mut copy = map.clone();
            copy.remove("name");
            Value::Object(copy)
        }
        other => other.clone(),
    }
}

/// Synthesizes PostgreSQL [`InteractionProps`] from a [`CallerContext`],
/// preserving `caller.interaction_props` whenever resolved by `AuthenticatedCallers`.
pub fn interaction_props_for_caller(caller: &CallerContext) -> InteractionProps {
    if let Some(ref props) = caller.interaction_props {
        return props.clone();
    }
    let mut props = InteractionProps {
        tenant_id: caller.tenant_id.clone(),
        user_id: caller.user_id.clone(),
        api_key_id: caller.api_key.clone(),
        is_root: caller.is_root,
        is_master_admin: caller.is_master_admin,
        is_multi_tenant_request: caller.is_multi_tenant_query,
        is_read_only_credential: !caller.can_write,
        user_type: if caller.is_master_admin || caller.is_root {
            UserType::MasterAdmin
        } else if caller.api_key.is_some() && caller.user_id.is_none() {
            UserType::Api
        } else if caller.user_id.is_some() {
            UserType::User
        } else {
            UserType::Public
        },
        ..InteractionProps::default()
    };

    if !caller.permission_rows.is_empty() {
        for (project_id, rows) in &caller.permission_rows {
            props.user_tenant_access_permission.insert(
                project_id.to_lowercase(),
                UserTenantAccessPermission {
                    permissions: rows.clone(),
                    is_sso_sign_in_awaited: false,
                },
            );
        }
    } else {
        let mut rows: Vec<UserPermission> =
            Vec::with_capacity(caller.permissions.len() + caller.blocked_permissions.len());
        for perm in &caller.permissions {
            rows.push(UserPermission {
                permission: perm.clone(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            });
        }
        for perm in &caller.blocked_permissions {
            rows.push(UserPermission {
                permission: perm.clone(),
                label_ids: Vec::new(),
                is_block_permission: true,
                scope: None,
                team_id: None,
                team_name: None,
            });
        }
        if let Some(ref tid) = caller.tenant_id {
            props.user_tenant_access_permission.insert(
                tid.to_lowercase(),
                UserTenantAccessPermission {
                    permissions: rows.clone(),
                    is_sso_sign_in_awaited: false,
                },
            );
        }
        for pid in &caller.allowed_project_ids {
            props
                .user_tenant_access_permission
                .entry(pid.to_lowercase())
                .or_insert_with(|| UserTenantAccessPermission {
                    permissions: rows.clone(),
                    is_sso_sign_in_awaited: false,
                });
        }
    }

    if caller.is_multi_tenant_query && !caller.allowed_project_ids.is_empty() {
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: caller.allowed_project_ids.clone(),
            global_permissions: Vec::new(),
        });
    }

    props
}

/// Derives single-project [`InteractionProps`] scoped to `project_id` (used when
/// holding multi-tenant audit log entries to each entry's own project).
fn props_for_project(props: &InteractionProps, project_id: &str) -> InteractionProps {
    let mut scoped = props.clone();
    scoped.tenant_id = Some(project_id.to_string());
    scoped.is_multi_tenant_request = false;
    scoped
}

// ============================================================================
// PostgreSQL Column & Table Read Helpers
// ============================================================================

fn pg_column_wildcard(
    table: &PgTableDescriptor,
    table_readers: &[&str],
    col_readers: &[&str],
) -> Option<&'static str> {
    if table_readers.is_empty() || !table_readers.iter().all(|p| col_readers.contains(p)) {
        return None;
    }
    operational_wildcard_for(table, DatabaseRequestType::Read)
}

fn holds_pg_any_of(
    held: &HeldPermissions,
    accepted: &[&str],
    wildcard: Option<&str>,
    project_wide_only: bool,
    labelled_blocks_refuse: bool,
    include_public: bool,
) -> bool {
    if accepted.is_empty() {
        return false;
    }
    let is_blocked = |perm: &str| {
        held.blocked.contains(perm)
            || (labelled_blocks_refuse && held.blocked_for_some_labels.contains(perm))
    };
    if accepted.iter().any(|p| is_blocked(p)) {
        return false;
    }
    let grants = if project_wide_only {
        &held.allowed_project_wide
    } else {
        &held.allowed
    };
    if accepted
        .iter()
        .any(|p| (include_public && *p == "Public") || grants.contains(*p))
    {
        return true;
    }
    wildcard.is_some_and(|w| grants.contains(w) && !is_blocked(w))
}

/// Whether `held` may read a PostgreSQL column/relation with effective `readers`
/// (`ColumnPermissions.getModelColumnsByPermissions`).
fn holds_pg_column_read(
    held: &HeldPermissions,
    table: &PgTableDescriptor,
    table_readers: &[&str],
    readers: &[&str],
) -> bool {
    let wildcard = pg_column_wildcard(table, table_readers, readers);
    holds_pg_any_of(held, readers, wildcard, false, false, true)
}

/// Columns & relations on `table` whose values a reader may see in audit log
/// entries (`getShownColumnsOf` in `AuditLogReadAccess.ts`).
pub fn shown_columns_of(table: &PgTableDescriptor, held: &HeldPermissions) -> HashSet<String> {
    let table_readers = table.read_permissions();
    let mut shown = HashSet::new();

    let mut consider = |name: &str, readers: &[&str]| {
        if !holds_pg_column_read(held, table, table_readers, readers) {
            return;
        }
        let covers_table = table_readers.iter().all(|p| readers.contains(p));
        if covers_table
            || holds_pg_any_of(
                held,
                readers,
                pg_column_wildcard(table, table_readers, readers),
                true,
                true,
                true,
            )
        {
            shown.insert(name.to_string());
        }
    };

    for col in table.columns() {
        let readers = effective_column_permissions(table, col, DatabaseRequestType::Read);
        consider(col.name, &readers);
    }
    for rel in table.relations() {
        let readers = effective_relation_permissions(table, rel, DatabaseRequestType::Read);
        consider(rel.property_name, &readers);
    }

    shown
}

/// Columns and relations a change of `table` can record (`getRecordableColumns`
/// in `AuditLogReadAccess.ts`).
fn get_recordable_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    let ignored = model_audit_config(table.table_name).ignore_columns;
    let mut out = Vec::new();
    for col in table.columns() {
        if AUDIT_LOG_UNRECORDED_COLUMNS.contains(&col.name) || ignored.contains(&col.name) {
            continue;
        }
        if !effective_column_permissions(table, col, DatabaseRequestType::Read).is_empty() {
            out.push(col.name);
        }
    }
    for rel in table.relations() {
        if AUDIT_LOG_UNRECORDED_COLUMNS.contains(&rel.property_name)
            || ignored.contains(&rel.property_name)
        {
            continue;
        }
        if !effective_relation_permissions(table, rel, DatabaseRequestType::Read).is_empty()
            && !out.contains(&rel.property_name)
        {
            out.push(rel.property_name);
        }
    }
    out
}

/// Whether `props` read every record of `table` in their project without any
/// label, owned, block, parent, or record-privacy narrowing
/// (`DatabaseService.readsEveryRecordInProject`).
pub fn reads_every_record_in_project(table: &PgTableDescriptor, props: &InteractionProps) -> bool {
    let Some(tenant_col) = table.tenant_column else {
        return false;
    };
    if table.table_name == "TableView" && !props.is_root && !props.is_master_admin {
        return false;
    }
    if !service_narrowing(table.table_name, props, ServiceRequest::Find).is_empty() {
        return false;
    }
    let rbac = RbacEngine::new();
    let Ok(plan) = rbac.check_query_permissions(
        table,
        &Map::new(),
        None,
        None,
        props,
        DatabaseRequestType::Read,
        None,
    ) else {
        return false;
    };
    if plan.branches.len() != 1 {
        return false;
    }
    let branch = &plan.branches[0];
    branch.scope_predicates.is_empty()
        && branch.query.len() == 1
        && branch.query.contains_key(tenant_col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_audit_config_spellings_hidden_changes_and_caller_props_cover_all_branches() {
        // Cover all 22 configured tables + default arm in model_audit_config
        for table in [
            "ApiKeyCustomRole",
            "TeamCustomRole",
            "AuditLogExport",
            "DataSecurityComplianceSetting",
            "HostCredentialProfile",
            "McpOAuthGrant",
            "OpenStackCloud",
            "OpenStackCloudCheck",
            "SecurityAutomaticResponsePolicy",
            "SecurityBlockCloudWaf",
            "SecurityBlocklistFeed",
            "SecurityBlock",
            "SecurityHunt",
            "SecurityPlaybookRun",
            "SecurityUserErasureRequest",
            "SecurityWatchlist",
            "ServiceAINote",
            "ServiceLevelObjective",
            "ServiceLevelObjectiveBurnRateRule",
            "ServiceLevelObjectiveErrorBudgetPolicyTier",
            "ServiceLevelObjectiveOwnerTeam",
            "ServiceLevelObjectiveOwnerUser",
            "VMwareVCenter",
            "XcpNgConnection",
            "UnconfiguredModel",
        ] {
            let cfg = model_audit_config(table);
            if table == "UnconfiguredModel" {
                assert!(cfg.ignore_columns.is_empty());
                assert!(cfg.resource_name_columns.is_empty());
                assert!(cfg.resource_name_relation.is_none());
            } else {
                assert!(
                    !cfg.ignore_columns.is_empty()
                        || !cfg.resource_name_columns.is_empty()
                        || cfg.resource_name_relation.is_some(),
                    "expected config for {table}"
                );
            }
        }

        // Spellings & condition rewriting across String, EqualTo, NotEqual, Includes, IncludesNone, unknown
        assert_eq!(
            get_kept_singular_name("On-Call Schedule"),
            "On-Call Policy Schedule"
        );
        assert_eq!(
            get_screen_singular_name("On-Call Policy Schedule"),
            "On-Call Schedule"
        );
        assert_eq!(
            get_audit_log_resource_type_spellings("Monitor"),
            vec!["Monitor"]
        );
        assert_eq!(
            to_audit_log_resource_type_condition(&json!("On-Call Schedule"))["_type"],
            json!("Includes")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(&json!("Monitor")),
            json!("Monitor")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(
                &json!({ "_type": "EqualTo", "value": "Ingestion Key" })
            )["_type"],
            json!("Includes")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(
                &json!({ "_type": "NotEqual", "value": "Maintenance Event" })
            )["_type"],
            json!("IncludesNone")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(
                &json!({ "_type": "Includes", "value": ["Ingestion Key", 42] })
            )["_type"],
            json!("Includes")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(
                &json!({ "_type": "IncludesNone", "value": ["Docker Swarm Cluster"] })
            )["_type"],
            json!("IncludesNone")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(&json!({ "_type": "Other", "value": "x" }))
                ["_type"],
            json!("Other")
        );
        assert_eq!(
            to_audit_log_resource_type_condition(&json!(123)),
            json!(123)
        );

        let mut q = Map::new();
        q.insert("resourceType".into(), json!("Ingestion Key"));
        q.insert("rootResourceType".into(), Value::Null);
        with_audit_log_resource_type_spellings(&mut q);
        assert_eq!(q["resourceType"]["_type"], json!("Includes"));

        // hide_audit_log_change, is_audit_log_change_hidden, normalize_audit_log_changes, without_names
        let change_obj = json!({ "field": "secret", "oldValue": "a", "newValue": "b" });
        let hidden = hide_audit_log_change(change_obj.as_object().unwrap_or(&Map::new()));
        assert!(is_audit_log_change_hidden(&hidden));
        assert_eq!(hidden["oldValue"], json!(AUDIT_LOG_HIDDEN_VALUE));
        let mut row = json!({ "changes": r#"[{"field":"name"}]"# });
        normalize_audit_log_changes(&mut row);
        assert!(row["changes"].is_array());
        let mut bad_row = json!({ "changes": "not-json" });
        normalize_audit_log_changes(&mut bad_row);
        assert_eq!(bad_row["changes"], json!([]));
        let stripped = without_names(&json!([
            { "_id": "1", "name": "Secret" },
            { "_id": "2" },
            "plain"
        ]));
        assert!(stripped[0].get("name").is_none());
        assert_eq!(stripped[1]["_id"], json!("2"));

        // Resource type index, recordable columns, related_table_of_field
        assert!(model_tables_of_resource_type(None).is_empty());
        assert!(model_tables_of_resource_type(Some("User Session")).is_empty());
        let mon_tables = model_tables_of_resource_type(Some("Monitor"));
        assert!(!mon_tables.is_empty());
        let mon_tbl = mon_tables[0];
        let rec_cols = get_recordable_columns(mon_tbl);
        assert!(!rec_cols.is_empty());
        assert!(is_table_field(mon_tbl, "name"));
        assert!(related_table_of_field(mon_tbl, "currentMonitorStatusId").is_some());
        assert!(related_table_of_field(mon_tbl, "nonExistentCol").is_none());

        // interaction_props_for_caller across permission_rows, blocked_permissions, multi-tenant, api_key, public
        let mut caller_rows = CallerContext {
            tenant_id: Some("00000000-0000-0000-0000-000000000001".to_string()),
            user_id: Some("00000000-0000-0000-0000-000000000002".to_string()),
            ..CallerContext::default()
        };
        caller_rows.permission_rows.insert(
            "00000000-0000-0000-0000-000000000001".to_string(),
            vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
        );
        let p_rows = interaction_props_for_caller(&caller_rows);
        assert!(p_rows
            .user_tenant_access_permission
            .contains_key("00000000-0000-0000-0000-000000000001"));
        assert!(reads_every_record_in_project(mon_tbl, &p_rows));

        let caller_mt = CallerContext {
            api_key: Some("ak-1".to_string()),
            is_multi_tenant_query: true,
            allowed_project_ids: vec!["00000000-0000-0000-0000-000000000001".to_string()],
            permissions: BTreeSet::from(["ReadMonitor".to_string()]),
            blocked_permissions: BTreeSet::from(["DeleteMonitor".to_string()]),
            ..CallerContext::default()
        };
        let p_mt = interaction_props_for_caller(&caller_mt);
        assert_eq!(p_mt.user_type, UserType::Api);
        assert!(p_mt.user_global_access_permission.is_some());
        let scoped = props_for_project(&p_mt, "00000000-0000-0000-0000-000000000001");
        assert!(!scoped.is_multi_tenant_request);

        let public_props = interaction_props_for_caller(&CallerContext::default());
        assert_eq!(public_props.user_type, UserType::Public);
        assert!(!reads_every_record_in_project(mon_tbl, &public_props));
    }

    #[tokio::test]
    async fn a_run_that_reads_for_others_is_shown_no_name_and_no_value() {
        let recorded = json!({
            "resourceType": "Monitor",
            "resourceId": "00000000-0000-0000-0000-000000000003",
            "resourceName": "Salaries API",
            "changes": [{ "field": "name", "oldValue": "Salaries", "newValue": "Salaries API" }],
        });
        let shown = |props: InteractionProps| {
            let mut entries = vec![recorded.clone()];
            async move {
                hold_entries_to_reader(&mut entries, &props, None).await;
                Value::from(entries).to_string()
            }
        };
        let for_others = ou_db_pg::ReadAudience::of_project(Uuid::nil()).read_props();
        assert!(!reads_everything(&for_others));
        assert!(!shown(for_others).await.contains("Salaries"));
        // What OneUptime reads for itself is as it was recorded.
        assert!(reads_everything(&InteractionProps::root()));
        assert!(shown(InteractionProps::root())
            .await
            .contains("Salaries API"));
    }

    #[test]
    fn table_view_never_reads_every_record_in_project_for_non_admin_callers() {
        let Some(tv_tbl) = find_pg_table("TableView") else {
            return;
        };
        let project = "00000000-0000-0000-0000-000000000001";
        let mut member = InteractionProps {
            tenant_id: Some(project.to_string()),
            user_id: Some("00000000-0000-0000-0000-000000000002".to_string()),
            user_type: UserType::User,
            ..InteractionProps::default()
        };
        member.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ProjectMember"),
                    UserPermission::allow("ReadAuditLog"),
                ],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(!reads_every_record_in_project(tv_tbl, &member));

        let mut api_key = InteractionProps::for_api_key(
            project,
            "00000000-0000-0000-0000-000000000003",
            Some("Key"),
        );
        api_key.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ReadTableView"),
                    UserPermission::allow("ReadAuditLog"),
                ],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(!reads_every_record_in_project(tv_tbl, &api_key));
    }
}
