//! Per-record PostgreSQL read authorization, column-level redaction, resource
//! type spelling rewrites, and related-record name lookups for `AuditLogV2`
//! (`AuditLogReadAccess.ts`, `AuditLogRelatedNames.ts`, `AuditLogResourceTypes.ts`,
//! `AuditLogService.ts`, #14249).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use ou_db_pg::record_privacy::{service_narrowing, should_bypass_record_privacy, ServiceRequest};
use ou_db_pg::{
    effective_column_permissions, effective_relation_permissions, operational_wildcard_for,
    parent_access_rule, DatabaseRequestType, HeldPermissions, InteractionProps, PgService,
    PgServiceConfig, RbacEngine, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tracing::debug;
use uuid::Uuid;

use crate::scope::CallerContext;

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
            for spelling in get_audit_log_resource_type_spellings(s) {
                let v = Value::String(spelling);
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        } else if !out.contains(item) {
            out.push(item.clone());
        }
    }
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

/// OneUptime itself and server admins read every audit log entry as recorded.
pub fn reads_everything(props: &InteractionProps) -> bool {
    props.is_root || props.is_master_admin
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

// ============================================================================
// AuditLogReadAccess (`ReaderReads`)
// ============================================================================

struct TableRead {
    table: &'static PgTableDescriptor,
    reads_table: bool,
    reads_every_record: bool,
    shown_columns: HashSet<String>,
    found_ids: HashSet<String>,
}

struct EntryRead<'a> {
    is_record_shown: bool,
    table: Option<&'a TableRead>,
    is_every_field_shown: bool,
    shown_columns: HashSet<String>,
}

/// Cached per-reader PostgreSQL read evaluations across a batch of audit log entries
/// (`ReaderReads` in `AuditLogReadAccess.ts`).
struct ReaderReads<'a> {
    props: InteractionProps,
    held: HeldPermissions,
    pg_pool: Option<&'a PgPool>,
    tables: HashMap<&'static str, TableRead>,
    related_names: HashMap<&'static str, bool>,
}

impl<'a> ReaderReads<'a> {
    fn new(props: InteractionProps, pg_pool: Option<&'a PgPool>) -> Self {
        let held =
            RbacEngine::held_permissions_for(&props, props.normalized_tenant_id().as_deref());
        Self {
            props,
            held,
            pg_pool,
            tables: HashMap::new(),
            related_names: HashMap::new(),
        }
    }

    fn reads_table_of(&self, table: &PgTableDescriptor) -> bool {
        RbacEngine::new()
            .check_query_permissions(
                table,
                &Map::new(),
                None,
                None,
                &self.props,
                DatabaseRequestType::Read,
                None,
            )
            .is_ok()
    }

    fn reads_every_table_as_owner_or_admin(&self) -> bool {
        should_bypass_record_privacy(&self.props)
            && holds_pg_any_of(&self.held, OWNER_AND_ADMIN, None, true, true, false)
    }

    fn reads_every_record_as_owner_or_admin(&self, table: &'static PgTableDescriptor) -> bool {
        if !should_bypass_record_privacy(&self.props) {
            return false;
        }
        let mut seen: HashSet<&'static str> = HashSet::new();
        let mut current: Option<&'static PgTableDescriptor> = Some(table);
        while let Some(cur) = current {
            if !seen.insert(cur.table_name) {
                break;
            }
            let readers = cur.read_permissions();
            let roles: Vec<&str> = OWNER_AND_ADMIN
                .iter()
                .copied()
                .filter(|role| readers.contains(role))
                .collect();
            let blocked_any = readers.iter().any(|p| {
                self.held.blocked.contains(*p) || self.held.blocked_for_some_labels.contains(*p)
            });
            let granted_role = roles
                .iter()
                .any(|r| self.held.allowed_project_wide.contains(*r));
            if roles.is_empty() || blocked_any || !granted_role {
                return false;
            }
            current = parent_access_rule(cur).and_then(|rule| find_pg_table(&rule.parent_table));
        }
        true
    }

    fn ensure_table_read(&mut self, table: &'static PgTableDescriptor) {
        if self.tables.contains_key(table.table_name) {
            return;
        }
        let read = if !self.reads_table_of(table) {
            TableRead {
                table,
                reads_table: false,
                reads_every_record: false,
                shown_columns: HashSet::new(),
                found_ids: HashSet::new(),
            }
        } else {
            let reads_every = reads_every_record_in_project(table, &self.props)
                || self.reads_every_record_as_owner_or_admin(table);
            TableRead {
                table,
                reads_table: true,
                reads_every_record: reads_every,
                shown_columns: shown_columns_of(table, &self.held),
                found_ids: HashSet::new(),
            }
        };
        self.tables.insert(table.table_name, read);
    }

    async fn find_records(&mut self, table: &'static PgTableDescriptor, ids: &[String]) {
        self.ensure_table_read(table);
        let Some(tr) = self.tables.get(table.table_name) else {
            return;
        };
        if !tr.reads_table
            || ids.is_empty()
            || (tr.reads_every_record && !table_shares_a_name(table.table_name))
        {
            return;
        }
        let unknown: Vec<String> = ids
            .iter()
            .filter(|id| !tr.found_ids.contains(id.as_str()) && Uuid::parse_str(id).is_ok())
            .cloned()
            .collect();
        if unknown.is_empty() {
            return;
        }
        let Some(pool) = self.pg_pool else {
            return;
        };

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": unknown }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));

        let limit = u32::try_from(unknown.len()).unwrap_or(u32::MAX);
        match service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &self.props,
                false,
            )
            .await
        {
            Ok(result) => {
                if let Some(tr_mut) = self.tables.get_mut(table.table_name) {
                    for row in result.rows {
                        if let Some(id) = row.get("_id").and_then(read_id_of_value) {
                            tr_mut.found_ids.insert(id);
                        }
                    }
                }
            }
            Err(err) => {
                debug!(
                    table = table.table_name,
                    error = %err,
                    "audit log PG read lookup refused or failed; hiding matching records"
                );
            }
        }
    }

    fn reads_related_names(&mut self, related: &'static PgTableDescriptor) -> bool {
        if let Some(&known) = self.related_names.get(related.table_name) {
            return known;
        }
        let name_cols: &[&str] = if related.table_name == "User" {
            &["name", "email"]
        } else {
            &["name"]
        };
        let reads_names = name_cols.iter().all(|&col_name| {
            let Some(col) = related.find_column(col_name) else {
                return true;
            };
            if is_read_by_every_reader_of_relation(col) {
                return true;
            }
            self.reads_table_of(related) && shown_columns_of(related, &self.held).contains(col_name)
        });
        self.related_names.insert(related.table_name, reads_names);
        reads_names
    }

    fn is_name_shown(&mut self, table_name: &'static str) -> bool {
        let Some(tr) = self.tables.get(table_name) else {
            return false;
        };
        let table = tr.table;
        let cfg = model_audit_config(table.table_name);
        let mut cols: Vec<&str> = AUDIT_LOG_NAME_COLUMNS
            .iter()
            .copied()
            .filter(|&col_name| {
                table.find_column(col_name).is_some_and(|col| {
                    !effective_column_permissions(table, col, DatabaseRequestType::Read).is_empty()
                })
            })
            .collect();
        for &col_name in cfg.resource_name_columns {
            if is_table_field(table, col_name) && !cols.contains(&col_name) {
                cols.push(col_name);
            }
        }
        if !cols.iter().all(|c| tr.shown_columns.contains(*c)) {
            return false;
        }
        let Some(rel_name) = cfg.resource_name_relation else {
            return true;
        };
        if !tr.shown_columns.contains(rel_name) {
            return false;
        }
        let Some(related) = related_table_of_relation(table, rel_name) else {
            return false;
        };
        self.reads_related_names(related)
    }

    fn hold_related_names(
        &mut self,
        table: &'static PgTableDescriptor,
        change: &Map<String, Value>,
    ) -> Value {
        let Some(field) = change.get("field").and_then(Value::as_str) else {
            return Value::Object(change.clone());
        };
        let Some(related) = related_table_of_relation(table, field) else {
            return Value::Object(change.clone());
        };
        if self.reads_related_names(related) {
            return Value::Object(change.clone());
        }
        let mut held = change.clone();
        for key in ["oldValue", "newValue"] {
            if let Some(val) = change.get(key) {
                held.insert(key.to_string(), without_names(val));
            }
        }
        Value::Object(held)
    }

    fn get_entry_read(&self, entry: &Map<String, Value>) -> EntryRead<'_> {
        let resource_type = entry.get("resourceType").and_then(Value::as_str);
        let model_tables = model_tables_of_resource_type(resource_type);
        if model_tables.is_empty() {
            return if self.reads_every_table_as_owner_or_admin() {
                EntryRead {
                    is_record_shown: true,
                    table: None,
                    is_every_field_shown: true,
                    shown_columns: HashSet::new(),
                }
            } else {
                EntryRead {
                    is_record_shown: false,
                    table: None,
                    is_every_field_shown: false,
                    shown_columns: HashSet::new(),
                }
            };
        }

        let id = entry.get("resourceId").and_then(read_id_of_value);
        let tables: Vec<&TableRead> = model_tables
            .iter()
            .filter_map(|t| self.tables.get(t.table_name))
            .collect();

        if let Some(ref record_id) = id {
            if let Some(found) = tables
                .iter()
                .copied()
                .find(|t| t.reads_table && t.found_ids.contains(record_id.as_str()))
            {
                return EntryRead {
                    is_record_shown: true,
                    table: Some(found),
                    is_every_field_shown: false,
                    shown_columns: found.shown_columns.clone(),
                };
            }
        }

        let candidates: Vec<&TableRead> = if tables.len() > 1 {
            let fields = changed_fields_of(entry);
            let holding: Vec<&TableRead> = tables
                .iter()
                .copied()
                .filter(|tr| fields.iter().all(|f| is_table_field(tr.table, f)))
                .collect();
            if holding.is_empty() {
                tables
            } else {
                holding
            }
        } else {
            tables
        };

        if candidates.is_empty()
            || !candidates
                .iter()
                .all(|tr| tr.reads_table && tr.reads_every_record)
        {
            return EntryRead {
                is_record_shown: false,
                table: None,
                is_every_field_shown: false,
                shown_columns: HashSet::new(),
            };
        }

        if candidates.len() == 1 {
            let only = candidates[0];
            return EntryRead {
                is_record_shown: true,
                table: Some(only),
                is_every_field_shown: false,
                shown_columns: only.shown_columns.clone(),
            };
        }

        let common: HashSet<String> = candidates[0]
            .shown_columns
            .iter()
            .filter(|col| {
                candidates[1..]
                    .iter()
                    .all(|tr| tr.shown_columns.contains(*col))
            })
            .cloned()
            .collect();
        EntryRead {
            is_record_shown: true,
            table: None,
            is_every_field_shown: false,
            shown_columns: common,
        }
    }

    fn reads_every_entry_of_type_in_full(&mut self, resource_type: &str, values: bool) -> bool {
        if is_own_resource_type(Some(resource_type)) {
            return true;
        }
        let model_tables = model_tables_of_resource_type(Some(resource_type));
        if model_tables.is_empty() {
            return self.reads_every_table_as_owner_or_admin();
        }
        for table in model_tables {
            self.ensure_table_read(table);
            let (reads_table, reads_every_record) = self
                .tables
                .get(table.table_name)
                .map_or((false, false), |tr| (tr.reads_table, tr.reads_every_record));
            if !reads_table || !reads_every_record || !self.is_name_shown(table.table_name) {
                return false;
            }
            if !values {
                continue;
            }
            for col_name in get_recordable_columns(table) {
                let shown = self
                    .tables
                    .get(table.table_name)
                    .is_some_and(|tr| tr.shown_columns.contains(col_name));
                if !shown {
                    return false;
                }
                if let Some(related) = related_table_of_relation(table, col_name) {
                    if !self.reads_related_names(related) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

fn read_id_of_value(val: &Value) -> Option<String> {
    let raw = val.as_str().or_else(|| {
        val.as_object()
            .and_then(|o| o.get("value").or_else(|| o.get("_id")))
            .and_then(Value::as_str)
    })?;
    let trimmed = raw.trim().to_lowercase();
    if trimmed.is_empty() || trimmed == "[object object]" {
        None
    } else {
        Some(trimmed)
    }
}

fn changed_fields_of(entry: &Map<String, Value>) -> Vec<String> {
    let Some(changes) = entry
        .get(AUDIT_LOG_CHANGES_COLUMN)
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    for change in changes {
        if let Some(field) = change
            .as_object()
            .and_then(|o| o.get("field"))
            .and_then(Value::as_str)
        {
            if !field.is_empty() && !fields.iter().any(|f| f == field) {
                fields.push(field.to_string());
            }
        }
    }
    fields
}

/// Holds each audit log entry in `entries` to what `props` may read of its
/// audited PostgreSQL record (`AuditLogReadAccess.holdEntriesToReader`).
pub async fn hold_entries_to_reader(
    entries: &mut [Value],
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) {
    for entry in entries.iter_mut() {
        normalize_audit_log_changes(entry);
    }
    if entries.is_empty() || reads_everything(props) {
        return;
    }

    if props.is_multi_tenant_request {
        // Hold each entry against its own project's permissions.
        let mut by_project: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            let pid = entry
                .as_object()
                .and_then(|o| o.get("projectId"))
                .and_then(Value::as_str)
                .map(str::to_lowercase)
                .unwrap_or_default();
            by_project.entry(pid).or_default().push(idx);
        }
        for (pid, indices) in by_project {
            let scoped = props_for_project(props, &pid);
            let mut slice: Vec<Value> = indices.iter().map(|&i| entries[i].clone()).collect();
            hold_single_tenant_entries(&mut slice, &scoped, pg_pool).await;
            for (idx, updated) in indices.into_iter().zip(slice) {
                entries[idx] = updated;
            }
        }
        return;
    }

    hold_single_tenant_entries(entries, props, pg_pool).await;
}

async fn hold_single_tenant_entries(
    entries: &mut [Value],
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) {
    let mut reads = ReaderReads::new(props.clone(), pg_pool);

    // Batch lookup of audited record IDs, once per PostgreSQL table.
    let mut ids_by_table: BTreeMap<&'static str, (&'static PgTableDescriptor, BTreeSet<String>)> =
        BTreeMap::new();
    for entry in entries.iter() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let resource_type = obj.get("resourceType").and_then(Value::as_str);
        let id = obj.get("resourceId").and_then(read_id_of_value);
        for table in model_tables_of_resource_type(resource_type) {
            let bucket = ids_by_table
                .entry(table.table_name)
                .or_insert_with(|| (table, BTreeSet::new()));
            if let Some(ref rid) = id {
                bucket.1.insert(rid.clone());
            }
        }
    }
    for (table, ids) in ids_by_table.into_values() {
        let id_list: Vec<String> = ids.into_iter().collect();
        reads.find_records(table, &id_list).await;
    }

    for entry in entries.iter_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        let resource_type = obj.get("resourceType").and_then(Value::as_str);
        if is_own_resource_type(resource_type) {
            continue;
        }
        let (is_record_shown, table_name, is_every_field_shown, shown_columns) = {
            let er = reads.get_entry_read(obj);
            (
                er.is_record_shown,
                er.table.map(|t| t.table),
                er.is_every_field_shown,
                er.shown_columns,
            )
        };
        let is_name_shown = is_record_shown
            && (is_every_field_shown
                || table_name.is_some_and(|t| reads.is_name_shown(t.table_name)));

        if obj
            .get(AUDIT_LOG_NAME_COLUMN)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            && !is_name_shown
        {
            obj.insert(
                AUDIT_LOG_NAME_COLUMN.to_string(),
                Value::String(AUDIT_LOG_HIDDEN_VALUE.to_string()),
            );
        }

        if is_every_field_shown {
            continue;
        }

        let Some(Value::Array(changes)) = obj.get_mut(AUDIT_LOG_CHANGES_COLUMN) else {
            continue;
        };
        for change in changes.iter_mut() {
            let Some(change_obj) = change.as_object() else {
                continue;
            };
            let field = change_obj.get("field").and_then(Value::as_str);
            let field_shown = is_record_shown && field.is_some_and(|f| shown_columns.contains(f));
            if !field_shown {
                *change = hide_audit_log_change(change_obj);
            } else if let Some(table) = table_name {
                *change = reads.hold_related_names(table, change_obj);
            }
        }
    }
}

/// Whether a read filters, orders, groups or aggregates by entries' names or
/// changes (`AuditLogService.getHiddenReads`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditLogHiddenReads {
    /// Query, sort, groupBy, or aggregate references `resourceName`.
    pub names: bool,
    /// Query, sort, groupBy, or aggregate references `changes`.
    pub values: bool,
}

impl AuditLogHiddenReads {
    /// Inspects query, sort, groupBy, and optional aggregate column name.
    pub fn of(
        query: &Map<String, Value>,
        sort: &[(String, ou_db_ch::SortOrder)],
        group_by: &[String],
        aggregate_column_name: Option<&str>,
    ) -> Self {
        let mut names = query
            .get(AUDIT_LOG_NAME_COLUMN)
            .is_some_and(|v| !v.is_null())
            || sort.iter().any(|(c, _)| c == AUDIT_LOG_NAME_COLUMN)
            || group_by.iter().any(|c| c == AUDIT_LOG_NAME_COLUMN);
        let mut values = query
            .get(AUDIT_LOG_CHANGES_COLUMN)
            .is_some_and(|v| !v.is_null())
            || sort.iter().any(|(c, _)| c == AUDIT_LOG_CHANGES_COLUMN)
            || group_by.iter().any(|c| c == AUDIT_LOG_CHANGES_COLUMN);
        if let Some(agg_col) = aggregate_column_name {
            if agg_col == AUDIT_LOG_NAME_COLUMN {
                names = true;
            }
            if agg_col == AUDIT_LOG_CHANGES_COLUMN {
                values = true;
            }
        }
        Self { names, values }
    }

    /// Whether either hidden column is referenced.
    pub const fn any(self) -> bool {
        self.names || self.values
    }
}

/// Filters `resource_types` to those whose entries `props` read in full
/// (`AuditLogReadAccess.getTypesReadInFull`).
pub fn get_types_read_in_full(
    resource_types: &[String],
    values: bool,
    props: &InteractionProps,
) -> Vec<String> {
    if reads_everything(props) {
        return resource_types.to_vec();
    }
    if props.is_multi_tenant_request {
        let project_ids: Vec<String> = props
            .user_tenant_access_permission
            .keys()
            .cloned()
            .collect();
        if project_ids.is_empty() {
            return Vec::new();
        }
        return resource_types
            .iter()
            .filter(|rt| {
                project_ids.iter().all(|pid| {
                    let scoped = props_for_project(props, pid);
                    let mut reads = ReaderReads::new(scoped, None);
                    reads.reads_every_entry_of_type_in_full(rt, values)
                })
            })
            .cloned()
            .collect();
    }
    let mut reads = ReaderReads::new(props.clone(), None);
    resource_types
        .iter()
        .filter(|rt| reads.reads_every_entry_of_type_in_full(rt, values))
        .cloned()
        .collect()
}

// ============================================================================
// AuditLogRelatedNames (`GET /audit-log/{id}/related-record-names`, #10470)
// ============================================================================

/// Resolution state of a related record referenced by an audit log change
/// (`AuditLogRelatedRecordState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelatedRecordState {
    /// Record exists and its name is readable by the caller.
    Named,
    /// Record was deleted (only disclosed when the caller reads every record of the table).
    Deleted,
    /// Record is hidden from the caller or cannot be distinguished from deleted.
    Hidden,
}

impl RelatedRecordState {
    /// Wire enum string matching `AuditLogRelatedRecordState`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Named => "Named",
            Self::Deleted => "Deleted",
            Self::Hidden => "Hidden",
        }
    }
}

/// Resolved display state for one related record (`AuditLogRelatedRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedRecordEntry {
    /// Resolution state (`Named`, `Deleted`, or `Hidden`).
    pub state: RelatedRecordState,
    /// Current name (for `Named`) or recorded historical name (for `Deleted`).
    pub name: Option<String>,
}

impl RelatedRecordEntry {
    fn named(name: String) -> Self {
        Self {
            state: RelatedRecordState::Named,
            name: Some(name),
        }
    }

    const fn deleted() -> Self {
        Self {
            state: RelatedRecordState::Deleted,
            name: None,
        }
    }

    const fn hidden() -> Self {
        Self {
            state: RelatedRecordState::Hidden,
            name: None,
        }
    }

    fn to_json(&self) -> Value {
        match &self.name {
            Some(name) => json!({ "state": self.state.as_str(), "name": name }),
            None => json!({ "state": self.state.as_str() }),
        }
    }
}

fn read_valid_uuid_from_value(val: &Value) -> Option<String> {
    let text = val.as_str().or_else(|| {
        val.as_object()
            .and_then(|o| o.get("_id").or_else(|| o.get("value")))
            .and_then(Value::as_str)
    })?;
    let trimmed = text.trim();
    if Uuid::parse_str(trimmed).is_ok() {
        Some(trimmed.to_lowercase())
    } else {
        None
    }
}

/// Extracts distinct lowercased valid UUIDs from a recorded change value
/// (`readAuditLogRecordIds`).
pub fn read_audit_log_record_ids(value: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let items: Vec<&Value> = match value {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    for item in items {
        if let Some(id) = read_valid_uuid_from_value(item) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Extracts the historical name recorded in a `{ _id, name }` change value for `id`
/// (`readAuditLogRecordedName`).
pub fn read_audit_log_recorded_name(value: &Value, id: &str) -> Option<String> {
    let items: Vec<&Value> = match value {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    for item in items {
        if let Some(obj) = item.as_object() {
            if read_valid_uuid_from_value(item).as_deref() == Some(id) {
                if let Some(name) = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

fn truncate_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "[object Object]" {
        return String::new();
    }
    trimmed
        .chars()
        .take(MAX_AUDIT_LOG_RELATED_NAME_LENGTH)
        .collect()
}

fn value_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => truncate_name(s),
        Some(Value::Number(n)) => truncate_name(&n.to_string()),
        Some(Value::Bool(b)) => truncate_name(&b.to_string()),
        Some(Value::Object(o)) => o
            .get("value")
            .and_then(Value::as_str)
            .map(truncate_name)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn name_column_of(table: &PgTableDescriptor) -> Option<&'static str> {
    AUDIT_LOG_NAME_COLUMNS
        .iter()
        .copied()
        .find(|&col| table.find_column(col).is_some())
}

fn related_table_of_entry(
    model_tables: &[&'static PgTableDescriptor],
    field: &str,
) -> Option<&'static PgTableDescriptor> {
    let mut found: Option<&'static PgTableDescriptor> = None;
    for table in model_tables {
        if let Some(rel) = related_table_of_field(table, field) {
            match found {
                None => found = Some(rel),
                Some(prev) if prev.table_name == rel.table_name => {}
                Some(_) => return None,
            }
        }
    }
    found
}

struct RelatedTableBatch {
    table: &'static PgTableDescriptor,
    ids: BTreeSet<String>,
    fields: BTreeMap<String, Vec<Value>>,
}

/// Resolves current names for every related record referenced by a held audit
/// log entry (`AuditLogRelatedNames.readForHeldEntry`), serialized in Node's
/// `{ "fields": { "<field>": { "<id>": { "state": ..., "name"?: ... } } } }` shape.
pub async fn read_related_record_names_for_held_entry(
    entry: &Value,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> Value {
    let Some(obj) = entry.as_object() else {
        return json!({ "fields": {} });
    };
    let resource_type = obj.get("resourceType").and_then(Value::as_str);
    if is_own_resource_type(resource_type) {
        return json!({ "fields": {} });
    }
    let Some(changes) = obj.get(AUDIT_LOG_CHANGES_COLUMN).and_then(Value::as_array) else {
        return json!({ "fields": {} });
    };
    if changes.is_empty() {
        return json!({ "fields": {} });
    }

    let project_id = obj
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| props.normalized_tenant_id());

    let effective_props = if props.is_multi_tenant_request {
        project_id
            .as_deref()
            .map(|pid| props_for_project(props, pid))
            .unwrap_or_else(|| props.clone())
    } else {
        props.clone()
    };

    let model_tables = model_tables_of_resource_type(resource_type);
    if model_tables.is_empty() {
        return json!({ "fields": {} });
    }

    let mut batches: BTreeMap<&'static str, RelatedTableBatch> = BTreeMap::new();
    for change in changes {
        if is_audit_log_change_hidden(change) {
            continue;
        }
        let Some(change_obj) = change.as_object() else {
            continue;
        };
        let Some(field) = change_obj.get("field").and_then(Value::as_str) else {
            continue;
        };
        if field.is_empty() {
            continue;
        }
        let Some(related_table) = related_table_of_entry(&model_tables, field) else {
            continue;
        };

        let mut values = Vec::new();
        for key in ["oldValue", "newValue"] {
            if let Some(v) = change_obj.get(key) {
                if !v.is_null() {
                    values.push(v.clone());
                }
            }
        }
        let ids: Vec<String> = values.iter().flat_map(read_audit_log_record_ids).collect();
        if ids.is_empty() {
            continue;
        }

        let batch = batches
            .entry(related_table.table_name)
            .or_insert_with(|| RelatedTableBatch {
                table: related_table,
                ids: BTreeSet::new(),
                fields: BTreeMap::new(),
            });
        for id in ids {
            if batch.ids.len() < MAX_AUDIT_LOG_RELATED_RECORDS_PER_TABLE {
                batch.ids.insert(id);
            }
        }
        batch
            .fields
            .entry(field.to_string())
            .or_default()
            .extend(values);
    }

    let mut fields_out: Map<String, Value> = Map::new();
    for batch in batches.into_values() {
        let ids: Vec<String> = batch.ids.into_iter().collect();
        let resolved = read_related_table(
            batch.table,
            &ids,
            project_id.as_deref(),
            &effective_props,
            pg_pool,
        )
        .await;

        for (field, values) in batch.fields {
            let mut by_id = Map::new();
            for id in values.iter().flat_map(read_audit_log_record_ids) {
                let Some(record) = resolved.get(&id) else {
                    continue;
                };
                if record.state == RelatedRecordState::Deleted {
                    let recorded = values
                        .iter()
                        .find_map(|v| read_audit_log_recorded_name(v, &id));
                    let entry = RelatedRecordEntry {
                        state: RelatedRecordState::Deleted,
                        name: recorded,
                    };
                    by_id.insert(id, entry.to_json());
                } else {
                    by_id.insert(id, record.to_json());
                }
            }
            if !by_id.is_empty() {
                fields_out.insert(field, Value::Object(by_id));
            }
        }
    }

    json!({ "fields": fields_out })
}

async fn read_related_table(
    table: &'static PgTableDescriptor,
    ids: &[String],
    project_id: Option<&str>,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    if ids.is_empty() {
        return HashMap::new();
    }
    if table.table_name == "User" {
        return read_people(table, ids, project_id, pg_pool).await;
    }
    let Some(name_col_name) = name_column_of(table) else {
        return HashMap::new();
    };
    let Some(name_col) = table.find_column(name_col_name) else {
        return HashMap::new();
    };
    if is_read_by_every_reader_of_relation(name_col) {
        if let (Some(tenant_col), Some(pid)) = (table.tenant_column, project_id) {
            return read_through_relation(table, ids, name_col_name, tenant_col, pid, pg_pool)
                .await;
        }
    }
    read_as_reader(table, ids, name_col_name, props, pg_pool).await
}

async fn read_through_relation(
    table: &'static PgTableDescriptor,
    ids: &[String],
    name_col: &str,
    tenant_col: &str,
    project_id: &str,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    let mut records = HashMap::new();
    let Some(pool) = pg_pool else {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    };

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert(name_col.to_string(), Value::Bool(true));
    select.insert(tenant_col.to_string(), Value::Bool(true));

    let mut root_props = InteractionProps::root();
    root_props.ignore_hooks = true;
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let rows = match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            limit,
            &root_props,
            false,
        )
        .await
    {
        Ok(res) => res.rows,
        Err(err) => {
            debug!(
                table = table.table_name,
                error = %err,
                "audit log related-names read_through_relation failed"
            );
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    let project_lower = project_id.to_lowercase();
    for row in rows {
        let Some(id) = row.get("_id").and_then(read_id_of_value) else {
            continue;
        };
        let tenant = value_text(row.get(tenant_col)).to_lowercase();
        let name = value_text(row.get(name_col));
        let entry = if !name.is_empty() && (tenant.is_empty() || tenant == project_lower) {
            RelatedRecordEntry::named(name)
        } else {
            RelatedRecordEntry::hidden()
        };
        records.insert(id, entry);
    }

    for id in ids {
        records
            .entry(id.clone())
            .or_insert_with(RelatedRecordEntry::deleted);
    }
    records
}

async fn read_as_reader(
    table: &'static PgTableDescriptor,
    ids: &[String],
    name_col: &str,
    props: &InteractionProps,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    let mut records = HashMap::new();
    let Some(pool) = pg_pool else {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    };

    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    let reads_names = reads_everything(props)
        || table.find_column(name_col).is_some_and(|col| {
            let col_readers = effective_column_permissions(table, col, DatabaseRequestType::Read);
            holds_pg_column_read(&held, table, table.read_permissions(), &col_readers)
        });

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    if reads_names {
        select.insert(name_col.to_string(), Value::Bool(true));
    }

    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let rows = match service
        .find_by(table, query, Some(&select), None, 0, limit, props, false)
        .await
    {
        Ok(res) => res.rows,
        Err(err) => {
            debug!(
                table = table.table_name,
                error = %err,
                "audit log related-names read_as_reader refused or failed"
            );
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    for row in rows {
        let Some(id) = row.get("_id").and_then(read_id_of_value) else {
            continue;
        };
        let name = if reads_names {
            value_text(row.get(name_col))
        } else {
            String::new()
        };
        let entry = if !name.is_empty() {
            RelatedRecordEntry::named(name)
        } else {
            RelatedRecordEntry::hidden()
        };
        records.insert(id, entry);
    }

    let missing: Vec<&String> = ids.iter().filter(|id| !records.contains_key(*id)).collect();
    if !missing.is_empty() {
        let reads_every = reads_everything(props) || reads_every_record_in_project(table, props);
        for id in missing {
            records.insert(
                id.clone(),
                if reads_every {
                    RelatedRecordEntry::deleted()
                } else {
                    RelatedRecordEntry::hidden()
                },
            );
        }
    }
    records
}

async fn read_people(
    user_table: &'static PgTableDescriptor,
    ids: &[String],
    project_id: Option<&str>,
    pg_pool: Option<&PgPool>,
) -> HashMap<String, RelatedRecordEntry> {
    let mut records = HashMap::new();
    let is_read_through = ["name", "email"].iter().all(|&col_name| {
        user_table
            .find_column(col_name)
            .is_some_and(is_read_by_every_reader_of_relation)
    });
    let (Some(pid), Some(pool)) = (project_id.filter(|p| Uuid::parse_str(p).is_ok()), pg_pool)
    else {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    };
    if !is_read_through {
        for id in ids {
            records.insert(id.clone(), RelatedRecordEntry::hidden());
        }
        return records;
    }

    // Fetch users as root (`UserService.findBy` with `{ isRoot: true }`).
    let user_rows: Vec<(String, Option<String>, Option<String>)> = match sqlx::query_as(
        r#"SELECT "_id"::text, "name", "email" FROM "User" WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            debug!(error = %err, "audit log related-names read_people user lookup failed");
            for id in ids {
                records.insert(id.clone(), RelatedRecordEntry::hidden());
            }
            return records;
        }
    };

    // Pending invitees in `pid` who have not accepted any invitation in `pid`
    // (`PendingInviteeProfiles.readWithheldProfilesInProject`).
    let pending_rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT tm."userId"::text, tm."inviteeName", tm."inviteeEmail"
           FROM "TeamMember" tm
           WHERE tm."projectId" = $1::uuid
             AND tm."userId" = ANY($2::uuid[])
             AND tm."deletedAt" IS NULL
             AND COALESCE(tm."hasAcceptedInvitation", false) = false
             AND NOT EXISTS (
               SELECT 1 FROM "TeamMember" acc
               WHERE acc."projectId" = tm."projectId"
                 AND acc."userId" = tm."userId"
                 AND acc."deletedAt" IS NULL
                 AND acc."hasAcceptedInvitation" = true
             )
           ORDER BY tm."createdAt" DESC"#,
    )
    .bind(pid)
    .bind(ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut withheld: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    for (uid, inv_name, inv_email) in pending_rows {
        let key = uid.to_lowercase();
        let entry = withheld.entry(key).or_insert((None, None));
        if entry.0.is_none() {
            if let Some(n) = inv_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                entry.0 = Some(n);
            }
        }
        if entry.1.is_none() {
            if let Some(e) = inv_email
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                entry.1 = Some(e);
            }
        }
    }

    for (uid, name, email) in user_rows {
        let key = uid.to_lowercase();
        let account_email = email.as_deref().map(str::trim).unwrap_or("");
        let display = if let Some((inv_name, inv_email)) = withheld.get(&key) {
            inv_name
                .as_deref()
                .or(inv_email.as_deref())
                .unwrap_or(account_email)
        } else {
            name.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(account_email)
        };
        let display = truncate_name(display);
        let entry = if !display.is_empty() {
            RelatedRecordEntry::named(display)
        } else {
            RelatedRecordEntry::hidden()
        };
        records.insert(key, entry);
    }

    for id in ids {
        records
            .entry(id.clone())
            .or_insert_with(RelatedRecordEntry::deleted);
    }
    records
}
