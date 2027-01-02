//! Unit and live PostgreSQL + ClickHouse integration tests for #14249:
//! `AuditLogReadAccess` (per-record PG read holding, column withholding,
//! owner/admin deleted-record fallback, record privacy, self-owned auth/session
//! entries, full-read gating on name/changes filters/sorts/groups),
//! `AuditLogRelatedNames` (`GET /audit-log/:id/related-record-names`,
//! including `PendingInviteeProfiles`), and `withAuditLogResourceTypeSpellings`
//! (#7580).
use crate::common::{send_json, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::audit_log_access::{
    get_audit_log_resource_type_spellings, get_audit_log_resource_types_of_model,
    read_related_record_names_for_held_entry, with_audit_log_resource_type_spellings,
    AUDIT_LOG_CREATE_REFUSED_MESSAGE, AUDIT_LOG_HIDDEN_VALUE,
};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    InteractionProps, PermissionScope, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OTHER_PROJECT: &str = "33333333-3333-4000-8000-000000000001";

const LABEL_1: &str = "aaaaaaaa-0000-4000-8000-000000000101";
const LABEL_2: &str = "aaaaaaaa-0000-4000-8000-000000000102";

const MONITOR_1: &str = "bbbbbbbb-0000-4000-8000-000000000101";
const MONITOR_2: &str = "bbbbbbbb-0000-4000-8000-000000000102";
const MONITOR_DELETED: &str = "bbbbbbbb-0000-4000-8000-000000000103";

const STATUS_UP: &str = "cccccccc-0000-4000-8000-000000000101";
const STATUS_DOWN: &str = "cccccccc-0000-4000-8000-000000000102";
const STATUS_DELETED: &str = "cccccccc-0000-4000-8000-000000000103";

const INCIDENT_PUBLIC: &str = "dddddddd-0000-4000-8000-000000000101";
const INCIDENT_PRIVATE: &str = "dddddddd-0000-4000-8000-000000000102";
const INCIDENT_STATE_1: &str = "dddddddd-0000-4000-8000-000000000110";
const INCIDENT_SEV_1: &str = "dddddddd-0000-4000-8000-000000000111";

const SECURITY_CASE_1: &str = "eeeeeeee-0000-4000-8000-000000000101";
const SEC_STATUS_1: &str = "eeeeeeee-0000-4000-8000-000000000110";
const SEC_PRIO_1: &str = "eeeeeeee-0000-4000-8000-000000000111";

const DATA_STORE_1: &str = "ffffffff-0000-4000-8000-000000000101";
const FINDING_1: &str = "ffffffff-0000-4000-8000-000000000102";

const TEAM_MEMBER_1: &str = "11111111-1111-4000-8000-000000000201";
const USER_ACCEPTED: &str = "11111111-1111-4000-8000-000000000211";
const USER_PENDING: &str = "11111111-1111-4000-8000-000000000212";
const USER_DELETED: &str = "11111111-1111-4000-8000-000000000213";

const WORKFLOW_DELETED: &str = "11111111-1111-4000-8000-000000000301";
const ONCALL_SCHED_1: &str = "11111111-1111-4000-8000-000000000401";

const AU_MON_1: &str = "99999999-0000-4000-8000-000000000001";
const AU_MON_2: &str = "99999999-0000-4000-8000-000000000002";
const AU_MON_DELETED: &str = "99999999-0000-4000-8000-000000000003";
const AU_INC_PUBLIC: &str = "99999999-0000-4000-8000-000000000004";
const AU_INC_PRIVATE: &str = "99999999-0000-4000-8000-000000000005";
const AU_SEC_CASE: &str = "99999999-0000-4000-8000-000000000006";
const AU_FINDING: &str = "99999999-0000-4000-8000-000000000007";
const AU_SESSION: &str = "99999999-0000-4000-8000-000000000008";
const AU_SIGNIN: &str = "99999999-0000-4000-8000-000000000009";
const AU_TEAM_MEMBER: &str = "99999999-0000-4000-8000-000000000010";
const AU_WORKFLOW_DEL: &str = "99999999-0000-4000-8000-000000000011";
const AU_ONCALL: &str = "99999999-0000-4000-8000-000000000012";
const AU_OTHER_PROJ: &str = "99999999-0000-4000-8000-000000000013";
const SECURITY_CASE_DELETED: &str = "eeeeeeee-0000-4000-8000-000000000199";

fn grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: label_ids.iter().map(ToString::to_string).collect(),
        is_block_permission: false,
        scope: if label_ids.is_empty() {
            None
        } else {
            Some(PermissionScope::Labels)
        },
        team_id: None,
        team_name: None,
    }
}

fn block(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: true,
        scope: None,
        team_id: None,
        team_name: None,
    }
}

fn resolver() -> Arc<InMemoryAuthResolver> {
    let resolver = InMemoryAuthResolver::new(concat!("audit-log", "-access-", "signing"));
    for project_id in [TEST_TENANT_ID, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    Arc::new(resolver)
}

fn session_bearer(
    resolver: &InMemoryAuthResolver,
    rows: Vec<UserPermission>,
    is_master_admin: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    session_bearer_of(resolver, &Uuid::new_v4().to_string(), rows, is_master_admin)
}

fn session_bearer_of(
    resolver: &InMemoryAuthResolver,
    user_id: &str,
    rows: Vec<UserPermission>,
    is_master_admin: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    resolver.set_user_global_permissions(
        user_id,
        UserGlobalAccessPermission {
            project_ids: vec![TEST_TENANT_ID.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        user_id,
        TEST_TENANT_ID,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

fn audit_log_path() -> Result<&'static str, Box<dyn std::error::Error>> {
    find_ch_table("AuditLogV2")
        .and_then(|t| t.crud_api_path)
        .ok_or_else(|| "AuditLogV2 crud_api_path missing".into())
}

fn as_map(v: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    v.as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

// ============================================================================
// 1. Unit tests for `with_audit_log_resource_type_spellings` (#7580)
// ============================================================================

#[test]
fn resource_type_spellings_rewrites_bare_equal_not_equal_includes_and_leaves_search() -> TestResult
{
    // Renamed model resolves to both kept and screen spellings in either direction.
    let spellings = get_audit_log_resource_type_spellings("On-Call Schedule");
    assert!(spellings.contains(&"On-Call Policy Schedule".to_string()));
    assert!(spellings.contains(&"On-Call Schedule".to_string()));
    assert_eq!(
        get_audit_log_resource_type_spellings("On-Call Policy Schedule"),
        spellings
    );

    // Unrenamed model returns only itself.
    assert_eq!(
        get_audit_log_resource_type_spellings("Monitor"),
        vec!["Monitor".to_string()]
    );

    // Bare string on resourceType + rootResourceType.
    let mut q = as_map(json!({
        "resourceType": "On-Call Schedule",
        "rootResourceType": "Alert Episode"
    }))?;
    with_audit_log_resource_type_spellings(&mut q);
    assert_eq!(q["resourceType"]["_type"], "Includes");
    let vals = q["resourceType"]["value"]
        .as_array()
        .ok_or("expected array")?;
    assert!(vals.contains(&json!("On-Call Policy Schedule")));
    assert!(vals.contains(&json!("On-Call Schedule")));
    assert_eq!(q["rootResourceType"], json!("Alert Episode"));

    // EqualTo -> Includes; NotEqual -> IncludesNone.
    let mut q_eq = as_map(json!({
        "resourceType": { "_type": "EqualTo", "value": "On-Call Schedule" },
        "rootResourceType": { "_type": "NotEqual", "value": "On-Call Schedule" }
    }))?;
    with_audit_log_resource_type_spellings(&mut q_eq);
    assert_eq!(q_eq["resourceType"]["_type"], "Includes");
    assert_eq!(q_eq["rootResourceType"]["_type"], "IncludesNone");
    assert!(q_eq["rootResourceType"]["value"]
        .as_array()
        .is_some_and(|arr| arr.contains(&json!("On-Call Policy Schedule"))));

    // Includes and IncludesNone expand each entry and deduplicate.
    let mut q_inc = as_map(json!({
        "resourceType": { "_type": "Includes", "value": ["On-Call Schedule", "Monitor"] },
        "rootResourceType": { "_type": "IncludesNone", "value": ["On-Call Policy Schedule"] }
    }))?;
    with_audit_log_resource_type_spellings(&mut q_inc);
    let inc_vals = q_inc["resourceType"]["value"]
        .as_array()
        .ok_or("expected Includes array")?;
    assert!(inc_vals.contains(&json!("On-Call Policy Schedule")));
    assert!(inc_vals.contains(&json!("On-Call Schedule")));
    assert!(inc_vals.contains(&json!("Monitor")));

    let none_vals = q_inc["rootResourceType"]["value"]
        .as_array()
        .ok_or("expected IncludesNone array")?;
    assert!(none_vals.contains(&json!("On-Call Policy Schedule")));
    assert!(none_vals.contains(&json!("On-Call Schedule")));

    // Search operator is left untouched.
    let mut q_search = as_map(json!({
        "resourceType": { "_type": "Search", "value": "On-Call" }
    }))?;
    with_audit_log_resource_type_spellings(&mut q_search);
    assert_eq!(
        q_search["resourceType"],
        json!({ "_type": "Search", "value": "On-Call" })
    );

    // Former singular name of StatusPageSubscriberNotificationTemplateStatusPage is
    // included by `get_audit_log_resource_types_of_model` (for AuditLogReadAccess),
    // and intentionally NOT widened by the query filter `get_audit_log_resource_type_spellings`
    // because it is shared with StatusPageSubscriberNotificationTemplate.
    assert_eq!(
        get_audit_log_resource_type_spellings("Status Page Subscriber Notification Template"),
        vec!["Status Page Subscriber Notification Template".to_string()]
    );
    let link_table =
        ou_schema_ir::find_pg_table("StatusPageSubscriberNotificationTemplateStatusPage")
            .ok_or("StatusPageSubscriberNotificationTemplateStatusPage missing")?;
    let link_types = get_audit_log_resource_types_of_model(link_table);
    assert!(link_types.contains(&"Subscriber Notification Template".to_string()));
    assert!(link_types.contains(&"Status Page Subscriber Notification Template".to_string()));

    Ok(())
}

// ============================================================================
// 2. Live PostgreSQL + Live ClickHouse AuditLogReadAccess & RelatedNames tests
// ============================================================================

async fn seed_pg_and_ch() -> Result<
    Option<(
        ou_testkit::TestPgDatabase,
        PgPool,
        ou_testkit::TestClickHouseDatabase,
        ClickHouseClient,
    )>,
    Box<dyn std::error::Error>,
> {
    let Some((pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((ch_db, ch_client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(None);
    };

    let p = TEST_TENANT_ID;
    let pg_stmts = [
        format!(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color, "deletedAt") VALUES
               ('{LABEL_1}', 1, '{p}', 'Production', 'production', '#00ff00', NULL),
               ('{LABEL_2}', 1, '{p}', 'Restricted', 'restricted', '#ff0000', NULL)"#
        ),
        format!(
            r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority) VALUES
               ('{STATUS_UP}', 1, '{p}', 'Operational', 'operational', '#00ff00', 1),
               ('{STATUS_DOWN}', 1, '{p}', 'Down', 'down', '#ff0000', 2)"#
        ),
        format!(
            r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId") VALUES
               ('{MONITOR_1}', 1, '{p}', 'API Monitor', 'api-monitor', 'API', '{STATUS_UP}'),
               ('{MONITOR_2}', 1, '{p}', 'Secret Monitor', 'secret-monitor', 'API', '{STATUS_DOWN}')"#
        ),
        format!(
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES
               ('{MONITOR_1}', '{LABEL_1}'),
               ('{MONITOR_2}', '{LABEL_2}')"#
        ),
        format!(
            r#"INSERT INTO "Incident" (_id, version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "isPrivate") VALUES
               ('{INCIDENT_PUBLIC}', 1, '{p}', 'Public Outage', 'public-outage', '{INCIDENT_STATE_1}', '{INCIDENT_SEV_1}', false),
               ('{INCIDENT_PRIVATE}', 1, '{p}', 'Private Breach', 'private-breach', '{INCIDENT_STATE_1}', '{INCIDENT_SEV_1}', true)"#
        ),
        format!(
            r#"INSERT INTO "SecurityCase" (_id, version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId") VALUES
               ('{SECURITY_CASE_1}', 1, '{p}', 'Zero-Day Investigation', '{SEC_STATUS_1}', '{SEC_PRIO_1}')"#
        ),
        format!(
            r#"INSERT INTO "DataStoreFinding" (_id, version, "projectId", "dataStoreId", "findingKey", "dataTypeId", location) VALUES
               ('{FINDING_1}', 1, '{p}', '{DATA_STORE_1}', 'fk-1', 'email', 'users.email')"#
        ),
        format!(
            r#"INSERT INTO "User" (_id, version, name, email, slug) VALUES
               ('{USER_ACCEPTED}', 1, 'Alice Accepted', 'alice@example.com', 'alice'),
               ('{USER_PENDING}', 1, 'Bob Secret Real Name', 'bob@example.com', 'bob')"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail") VALUES
               ('{TEAM_MEMBER_1}', 1, '{p}', '{USER_ACCEPTED}', true, NULL, NULL),
               ('11111111-1111-4000-8000-000000000202', 1, '{p}', '{USER_PENDING}', false, 'Bob Pending Invitee', 'bob@example.com')"#
        ),
    ];

    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for stmt in &pg_stmts {
        sqlx::query(sqlx::AssertSqlSafe(stmt.as_str()))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    let audit_row = |id: &str,
                     resource_type: &str,
                     resource_id: &str,
                     resource_name: &str,
                     action: &str,
                     changes: Value,
                     sec: u32| {
        json!({
            "_id": id,
            "projectId": p,
            "resourceType": resource_type,
            "resourceId": resource_id,
            "resourceName": resource_name,
            "action": action,
            "changes": changes.to_string(),
            "createdAt": format!("2026-05-14 10:00:{sec:02}"),
            "retentionDate": "2099-01-01 00:00:00"
        })
    };

    let ch_rows = [
        audit_row(
            AU_MON_1,
            "Monitor",
            MONITOR_1,
            "API Monitor",
            "Update",
            json!([
                { "field": "name", "oldValue": "Old API", "newValue": "API Monitor" },
                {
                    "field": "currentMonitorStatusId",
                    "oldValue": STATUS_UP,
                    "newValue": { "_id": STATUS_DELETED, "name": "Historical Status" }
                },
                {
                    "field": "labels",
                    "oldValue": [{ "_id": LABEL_1, "name": "Old Prod" }],
                    "newValue": [{ "_id": LABEL_1, "name": "Production" }]
                }
            ]),
            1,
        ),
        audit_row(
            AU_MON_2,
            "Monitor",
            MONITOR_2,
            "Secret Monitor",
            "Update",
            json!([
                { "field": "name", "oldValue": "Old Secret", "newValue": "Secret Monitor" },
                { "field": "currentMonitorStatusId", "oldValue": STATUS_UP, "newValue": STATUS_DOWN }
            ]),
            2,
        ),
        audit_row(
            AU_MON_DELETED,
            "Monitor",
            MONITOR_DELETED,
            "Deleted Monitor",
            "Delete",
            json!([{ "field": "name", "oldValue": "Deleted Monitor", "newValue": null }]),
            3,
        ),
        audit_row(
            AU_INC_PUBLIC,
            "Incident",
            INCIDENT_PUBLIC,
            "Public Outage",
            "Update",
            json!([{ "field": "title", "oldValue": "Old Public", "newValue": "Public Outage" }]),
            4,
        ),
        audit_row(
            AU_INC_PRIVATE,
            "Incident",
            INCIDENT_PRIVATE,
            "Private Breach",
            "Update",
            json!([{ "field": "title", "oldValue": "Old Private", "newValue": "Private Breach" }]),
            5,
        ),
        audit_row(
            AU_SEC_CASE,
            "Security Case",
            SECURITY_CASE_1,
            "Zero-Day Investigation",
            "Update",
            json!([{ "field": "title", "oldValue": "Triage", "newValue": "Zero-Day Investigation" }]),
            6,
        ),
        audit_row(
            AU_FINDING,
            "Data Store Finding",
            FINDING_1,
            "users.email",
            "Update",
            json!([
                { "field": "sensitivity", "oldValue": "Medium", "newValue": "High" },
                { "field": "maskedSamples", "oldValue": [], "newValue": ["j***@e******.com"] }
            ]),
            7,
        ),
        audit_row(
            AU_SESSION,
            "User Session",
            "11111111-1111-4000-8000-000000000901",
            "Session",
            "SignIn",
            json!([{ "field": "ipAddress", "oldValue": null, "newValue": "203.0.113.10" }]),
            8,
        ),
        audit_row(
            AU_SIGNIN,
            "Sign-In Attempt",
            "11111111-1111-4000-8000-000000000902",
            "Failed Sign-In",
            "SignInFailed",
            json!([{ "field": "email", "oldValue": null, "newValue": "bob@example.com" }]),
            9,
        ),
        audit_row(
            AU_TEAM_MEMBER,
            "Team Member",
            TEAM_MEMBER_1,
            "Team Membership",
            "Update",
            json!([
                {
                    "field": "userId",
                    "oldValue": [
                        USER_ACCEPTED,
                        USER_PENDING,
                        { "_id": USER_DELETED, "name": "Historical Carol" }
                    ],
                    "newValue": USER_ACCEPTED
                }
            ]),
            10,
        ),
        audit_row(
            AU_WORKFLOW_DEL,
            "Workflow",
            WORKFLOW_DELETED,
            "Page On-Call Engineer",
            "Delete",
            json!([{ "field": "name", "oldValue": "Page On-Call Engineer", "newValue": null }]),
            11,
        ),
        audit_row(
            AU_ONCALL,
            "On-Call Policy Schedule",
            ONCALL_SCHED_1,
            "Primary Rotation",
            "Update",
            json!([{ "field": "name", "oldValue": "Old Rotation", "newValue": "Primary Rotation" }]),
            12,
        ),
        json!({
            "_id": AU_OTHER_PROJ,
            "projectId": OTHER_PROJECT,
            "resourceType": "Monitor",
            "resourceId": MONITOR_1,
            "resourceName": "Other Project Monitor",
            "action": "Update",
            "changes": json!([{ "field": "name", "oldValue": "Old", "newValue": "Other Project Monitor" }]).to_string(),
            "createdAt": "2026-05-14 10:00:13",
            "retentionDate": "2099-01-01 00:00:00"
        }),
    ];

    let ndjson = ch_rows
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("AuditLogV2", ndjson.as_bytes())
        .await?;

    Ok(Some((pg_db, pool, ch_db, ch_client)))
}

fn router_for(
    ch_client: ClickHouseClient,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
) -> Router {
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool)),
    ));
    let state = Arc::new(AnalyticsApiState::new(ch_client, callers));
    analytics_router(state)
}

fn row_by_id<'a>(rows: &'a [Value], id: &str) -> Result<&'a Value, Box<dyn std::error::Error>> {
    rows.iter()
        .find(|r| r["_id"].as_str() == Some(id) || r["_id"]["value"].as_str() == Some(id))
        .ok_or_else(|| format!("missing audit log row {id}").into())
}

fn change_by_field<'a>(
    row: &'a Value,
    field: &str,
) -> Result<&'a Value, Box<dyn std::error::Error>> {
    row["changes"]
        .as_array()
        .ok_or("expected changes array")?
        .iter()
        .find(|c| c["field"].as_str() == Some(field))
        .ok_or_else(|| format!("missing change field {field}").into())
}

#[tokio::test]
async fn live_audit_log_read_access_holds_entries_columns_privacy_filters_and_related_names(
) -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed_pg_and_ch().await? else {
        return Ok(());
    };
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool.clone());
    let base = audit_log_path()?;

    // ------------------------------------------------------------------------
    // A. Label-scoped reader: ReadAuditLog + ReadProjectMonitor(LABEL_1)
    // ------------------------------------------------------------------------
    let label_bearer = session_bearer(
        &resolver,
        vec![
            grant("ReadAuditLog", &[]),
            grant("ReadProjectMonitor", &[LABEL_1]),
        ],
        false,
    )?;
    let label_hdrs = [
        ("authorization", label_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &label_hdrs,
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body)?;
    let rows = list["data"].as_array().ok_or("expected data array")?;
    assert_eq!(rows.len(), 12);

    // MON_1 carries LABEL_1 -> visible in full, changes parsed to JSON array.
    let mon1 = row_by_id(rows, AU_MON_1)?;
    assert_eq!(mon1["resourceName"], "API Monitor");
    assert_eq!(change_by_field(mon1, "name")?["newValue"], "API Monitor");

    // MON_2 carries LABEL_2 -> name & change values hidden, field names kept.
    let mon2 = row_by_id(rows, AU_MON_2)?;
    assert_eq!(mon2["resourceName"], AUDIT_LOG_HIDDEN_VALUE);
    let mon2_name_change = change_by_field(mon2, "name")?;
    assert_eq!(mon2_name_change["valueHidden"], true);
    assert_eq!(mon2_name_change["oldValue"], AUDIT_LOG_HIDDEN_VALUE);
    assert_eq!(mon2_name_change["newValue"], AUDIT_LOG_HIDDEN_VALUE);

    // MON_DELETED not in PG and caller does NOT read every Monitor -> hidden.
    let mon_del = row_by_id(rows, AU_MON_DELETED)?;
    assert_eq!(mon_del["resourceName"], AUDIT_LOG_HIDDEN_VALUE);
    assert_eq!(change_by_field(mon_del, "name")?["valueHidden"], true);

    // Incident & SecurityCase unreadable -> hidden.
    assert_eq!(
        row_by_id(rows, AU_INC_PUBLIC)?["resourceName"],
        AUDIT_LOG_HIDDEN_VALUE
    );
    assert_eq!(
        row_by_id(rows, AU_SEC_CASE)?["resourceName"],
        AUDIT_LOG_HIDDEN_VALUE
    );

    // Self-owned auth/session entries stay readable in full for ReadAuditLog readers.
    let session_row = row_by_id(rows, AU_SESSION)?;
    assert_eq!(session_row["resourceName"], "Session");
    assert_eq!(
        change_by_field(session_row, "ipAddress")?["newValue"],
        "203.0.113.10"
    );
    let signin_row = row_by_id(rows, AU_SIGNIN)?;
    assert_eq!(signin_row["resourceName"], "Failed Sign-In");
    assert_eq!(
        change_by_field(signin_row, "email")?["newValue"],
        "bob@example.com"
    );

    // Selecting ONLY `resourceName` + `changes` internally injects `resourceType` /
    // `resourceId` to hold the entries and strips them before replying.
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/{AU_MON_2}/get-item"),
        &label_hdrs,
        Some(json!({"select": {"resourceName": true, "changes": true}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let item: Value = serde_json::from_str(&body)?;
    assert_eq!(item["resourceName"], AUDIT_LOG_HIDDEN_VALUE);
    assert_eq!(change_by_field(&item, "name")?["valueHidden"], true);
    assert!(item.get("resourceType").is_none(), "{item}");
    assert!(item.get("resourceId").is_none(), "{item}");

    // Full-read gating on `resourceName` filter: label-scoped reader does NOT read
    // Monitor in full, so filtering by `resourceName = "API Monitor"` returns 0 rows
    // and count 0, while filtering by `resourceName = "Session"` (self-owned) finds AU_SESSION.
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list"),
        &label_hdrs,
        Some(json!({"query": {"resourceName": "API Monitor"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let filtered: Value = serde_json::from_str(&body)?;
    assert_eq!(
        filtered["data"].as_array().map(Vec::len),
        Some(0),
        "{filtered}"
    );

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/count"),
        &label_hdrs,
        Some(json!({"query": {"resourceName": "API Monitor"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?["count"], 0);

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list"),
        &label_hdrs,
        Some(json!({"query": {"resourceName": "Session"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let session_filtered: Value = serde_json::from_str(&body)?;
    assert_eq!(
        session_filtered["data"].as_array().map(Vec::len),
        Some(1),
        "{session_filtered}"
    );
    assert_eq!(
        session_filtered["data"][0]["_id"],
        json!({"_type": "ObjectID", "value": AU_SESSION})
    );

    // Aggregate grouped by `resourceName` also gates to full-read types only (no secret Monitor names).
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/aggregate"),
        &label_hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {},
                "startTimestamp": "2026-05-14T00:00:00Z",
                "endTimestamp": "2026-05-15T00:00:00Z",
                "aggregationType": "Count",
                "aggregateColumnName": "_id",
                "aggregationTimestampColumnName": "createdAt",
                "aggregationInterval": "Day"
            },
            "groupBy": { "resourceName": true }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(!body.contains("Secret Monitor"), "{body}");
    assert!(!body.contains("API Monitor"), "{body}");
    assert!(body.contains("Session"), "{body}");

    // ------------------------------------------------------------------------
    // B. Incident record privacy: non-admin ReadProjectIncident sees public, hides private
    // ------------------------------------------------------------------------
    let inc_bearer = session_bearer(
        &resolver,
        vec![
            grant("ReadAuditLog", &[]),
            grant("ReadProjectIncident", &[]),
        ],
        false,
    )?;
    let inc_hdrs = [
        ("authorization", inc_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list"),
        &inc_hdrs,
        Some(json!({
            "query": { "resourceType": "Incident" },
            "limit": 10
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let inc_rows = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .cloned()
        .ok_or("expected incident audit rows")?;
    assert_eq!(inc_rows.len(), 2);
    assert_eq!(
        row_by_id(&inc_rows, AU_INC_PUBLIC)?["resourceName"],
        "Public Outage"
    );
    assert_eq!(
        row_by_id(&inc_rows, AU_INC_PRIVATE)?["resourceName"],
        AUDIT_LOG_HIDDEN_VALUE
    );
    assert_eq!(
        change_by_field(row_by_id(&inc_rows, AU_INC_PRIVATE)?, "title")?["valueHidden"],
        true
    );

    // ------------------------------------------------------------------------
    // C. Column-level withholding: SecurityViewer reads DataStoreFinding.sensitivity
    //    but NOT DataStoreFinding.maskedSamples; SecurityAdmin reads both!
    // ------------------------------------------------------------------------
    let sec_viewer_bearer = session_bearer(
        &resolver,
        vec![grant("ReadAuditLog", &[]), grant("SecurityViewer", &[])],
        false,
    )?;
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/{AU_FINDING}/get-item"),
        &[
            ("authorization", sec_viewer_bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let finding_viewer: Value = serde_json::from_str(&body)?;
    assert_eq!(
        change_by_field(&finding_viewer, "sensitivity")?["newValue"],
        "High"
    );
    let masked = change_by_field(&finding_viewer, "maskedSamples")?;
    assert_eq!(masked["valueHidden"], true);
    assert_eq!(masked["newValue"], AUDIT_LOG_HIDDEN_VALUE);
    assert!(!body.contains("j***@"), "{body}");

    let sec_admin_bearer = session_bearer(
        &resolver,
        vec![grant("ReadAuditLog", &[]), grant("SecurityAdmin", &[])],
        false,
    )?;
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/{AU_FINDING}/get-item"),
        &[
            ("authorization", sec_admin_bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let finding_admin: Value = serde_json::from_str(&body)?;
    assert_eq!(
        change_by_field(&finding_admin, "maskedSamples")?["newValue"],
        json!(["j***@e******.com"])
    );

    // ------------------------------------------------------------------------
    // D. SettingsAdmin cannot read SecurityCase; ProjectAdmin blocked on ReadWorkflow
    //    cannot read deleted Workflow snapshot; ProjectOwner reads all of them!
    // ------------------------------------------------------------------------
    let settings_admin_bearer = session_bearer(
        &resolver,
        vec![grant("ReadAuditLog", &[]), grant("SettingsAdmin", &[])],
        false,
    )?;
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/{AU_SEC_CASE}/get-item"),
        &[
            ("authorization", settings_admin_bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let sec_for_settings: Value = serde_json::from_str(&body)?;
    assert_eq!(sec_for_settings["resourceName"], AUDIT_LOG_HIDDEN_VALUE);

    let blocked_admin_bearer = session_bearer(
        &resolver,
        vec![grant("ProjectAdmin", &[]), block("ReadWorkflow")],
        false,
    )?;
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/{AU_WORKFLOW_DEL}/get-item"),
        &[
            ("authorization", blocked_admin_bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let wf_blocked: Value = serde_json::from_str(&body)?;
    assert_eq!(wf_blocked["resourceName"], AUDIT_LOG_HIDDEN_VALUE);
    assert_eq!(change_by_field(&wf_blocked, "name")?["valueHidden"], true);

    // ProjectOwner reads deleted Monitor, deleted Workflow, private Incident, SecurityCase,
    // AND can filter by `resourceName = "API Monitor"`.
    let owner_bearer = session_bearer(&resolver, vec![grant("ProjectOwner", &[])], false)?;
    let owner_hdrs = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &owner_hdrs,
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let owner_rows = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .cloned()
        .ok_or("expected owner rows")?;
    assert_eq!(
        row_by_id(&owner_rows, AU_MON_DELETED)?["resourceName"],
        "Deleted Monitor"
    );
    assert_eq!(
        row_by_id(&owner_rows, AU_INC_PRIVATE)?["resourceName"],
        "Private Breach"
    );
    assert_eq!(
        row_by_id(&owner_rows, AU_SEC_CASE)?["resourceName"],
        "Zero-Day Investigation"
    );
    assert_eq!(
        row_by_id(&owner_rows, AU_WORKFLOW_DEL)?["resourceName"],
        "Page On-Call Engineer"
    );

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/count"),
        &owner_hdrs,
        Some(json!({"query": {"resourceName": "API Monitor"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?["count"], 1);

    // ------------------------------------------------------------------------
    // E. Screen-name spelling rewrite (#7580) over live HTTP get-list & count
    // ------------------------------------------------------------------------
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list"),
        &owner_hdrs,
        Some(json!({"query": {"resourceType": "On-Call Schedule"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let oncall_list: Value = serde_json::from_str(&body)?;
    assert_eq!(oncall_list["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        oncall_list["data"][0]["_id"],
        json!({"_type": "ObjectID", "value": AU_ONCALL})
    );

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/count"),
        &owner_hdrs,
        Some(json!({"query": {"resourceType": "On-Call Schedule"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?["count"], 1);

    // ------------------------------------------------------------------------
    // F. POST /audit-log refused with 422 even for ProjectOwner & MasterAdmin
    // ------------------------------------------------------------------------
    let master_bearer = session_bearer(&resolver, vec![], true)?;
    for hdrs in [
        &owner_hdrs[..],
        &[
            ("authorization", master_bearer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ][..],
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            base,
            hdrs,
            Some(json!({"data": {"resourceType": "Monitor", "action": "Create"}})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(body.contains(AUDIT_LOG_CREATE_REFUSED_MESSAGE), "{body}");
    }

    // ------------------------------------------------------------------------
    // G. GET /audit-log/:id/related-record-names live Postgres + ClickHouse
    // ------------------------------------------------------------------------
    // 1. Readable Monitor entry (AU_MON_1) for ProjectOwner:
    //    - STATUS_UP -> Named "Operational"
    //    - STATUS_DELETED -> Deleted with recorded "Historical Status"
    //    - LABEL_1 -> Named "Production"
    let (st, body) = send_json(
        &router,
        Method::GET,
        &format!("{base}/{AU_MON_1}/related-record-names"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let rel: Value = serde_json::from_str(&body)?;
    assert_eq!(
        rel["fields"]["currentMonitorStatusId"][STATUS_UP],
        json!({"state": "Named", "name": "Operational"})
    );
    assert_eq!(
        rel["fields"]["currentMonitorStatusId"][STATUS_DELETED],
        json!({"state": "Deleted", "name": "Historical Status"})
    );
    assert_eq!(
        rel["fields"]["labels"][LABEL_1],
        json!({"state": "Named", "name": "Production"})
    );

    // 2. Hidden Monitor entry (AU_MON_2) for L1-scoped reader:
    //    Entry changes are held/hidden first -> returns empty `fields: {}`.
    let (st, body) = send_json(
        &router,
        Method::GET,
        &format!("{base}/{AU_MON_2}/related-record-names"),
        &label_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?, json!({"fields": {}}));

    // 3. TeamMember entry with Users (PendingInviteeProfiles parity):
    //    - USER_ACCEPTED -> Named "Alice Accepted"
    //    - USER_PENDING -> Named "Bob Pending Invitee" (NEVER "Bob Secret Real Name"!)
    //    - USER_DELETED -> Deleted with recorded "Historical Carol"
    let (st, body) = send_json(
        &router,
        Method::GET,
        &format!("{base}/{AU_TEAM_MEMBER}/related-record-names"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let people: Value = serde_json::from_str(&body)?;
    assert_eq!(
        people["fields"]["userId"][USER_ACCEPTED],
        json!({"state": "Named", "name": "Alice Accepted"})
    );
    assert_eq!(
        people["fields"]["userId"][USER_PENDING],
        json!({"state": "Named", "name": "Bob Pending Invitee"})
    );
    assert!(!body.contains("Bob Secret Real Name"), "{body}");
    assert_eq!(
        people["fields"]["userId"][USER_DELETED],
        json!({"state": "Deleted", "name": "Historical Carol"})
    );

    // 4. Invalid UUID -> 400; nonexistent UUID -> 404.
    let (st, body) = send_json(
        &router,
        Method::GET,
        &format!("{base}/not-a-uuid/related-record-names"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Audit Log ID is not valid."), "{body}");

    let (st, body) = send_json(
        &router,
        Method::GET,
        &format!("{base}/99999999-9999-4000-8000-999999999999/related-record-names"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("Audit Log not found."), "{body}");

    // 5. Related table held to the reader's own read (`SecurityCaseNote.securityCaseId`
    //    -> `SecurityCase`):
    //    - SecurityViewer sees existing -> Named, missing -> Deleted (reads every SecurityCase)
    //    - SettingsAdmin (cannot read SecurityCase) sees existing -> Hidden
    //    - Label-narrowed reader (ReadSecurityCase on LABEL_1) sees missing -> Hidden
    //      (cannot tell a missing record from one kept out of their scope)
    let note_entry = json!({
        "projectId": TEST_TENANT_ID,
        "resourceType": "Security Case Note",
        "changes": [
            {
                "field": "securityCaseId",
                "oldValue": SECURITY_CASE_1,
                "newValue": SECURITY_CASE_DELETED
            }
        ]
    });
    let props_with = |perms: Vec<UserPermission>| {
        let mut p = InteractionProps {
            tenant_id: Some(TEST_TENANT_ID.to_string()),
            user_id: Some(Uuid::new_v4().to_string()),
            user_type: UserType::User,
            ..InteractionProps::default()
        };
        p.user_tenant_access_permission.insert(
            TEST_TENANT_ID.to_lowercase(),
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
        );
        p
    };

    let viewer_rel = read_related_record_names_for_held_entry(
        &note_entry,
        &props_with(vec![grant("SecurityViewer", &[])]),
        Some(&pool),
    )
    .await;
    assert_eq!(
        viewer_rel["fields"]["securityCaseId"][SECURITY_CASE_1],
        json!({"state": "Named", "name": "Zero-Day Investigation"})
    );
    assert_eq!(
        viewer_rel["fields"]["securityCaseId"][SECURITY_CASE_DELETED],
        json!({"state": "Deleted"})
    );

    let settings_rel = read_related_record_names_for_held_entry(
        &note_entry,
        &props_with(vec![grant("SettingsAdmin", &[])]),
        Some(&pool),
    )
    .await;
    assert_eq!(
        settings_rel["fields"]["securityCaseId"][SECURITY_CASE_1],
        json!({"state": "Hidden"})
    );
    assert!(
        !settings_rel.to_string().contains("Zero-Day"),
        "{settings_rel}"
    );

    let narrowed_rel = read_related_record_names_for_held_entry(
        &note_entry,
        &props_with(vec![grant("ReadSecurityCase", &[LABEL_1])]),
        Some(&pool),
    )
    .await;
    assert_eq!(
        narrowed_rel["fields"]["securityCaseId"][SECURITY_CASE_DELETED],
        json!({"state": "Hidden"})
    );

    // ------------------------------------------------------------------------
    // H. Multi-tenant audit log read holds each entry against its own project
    // ------------------------------------------------------------------------
    let multi_user = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        &multi_user,
        UserGlobalAccessPermission {
            project_ids: vec![TEST_TENANT_ID.to_string(), OTHER_PROJECT.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        &multi_user,
        TEST_TENANT_ID,
        UserTenantAccessPermission {
            permissions: vec![grant("ProjectOwner", &[])],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        &multi_user,
        OTHER_PROJECT,
        UserTenantAccessPermission {
            permissions: vec![grant("ReadAuditLog", &[])],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let multi_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: multi_user,
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let multi_bearer = format!("Bearer {multi_token}");
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &[
            ("authorization", multi_bearer.as_str()),
            ("is-multi-tenant-query", "true"),
        ],
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let multi_rows = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .cloned()
        .ok_or("expected multi-tenant audit rows")?;
    assert_eq!(
        row_by_id(&multi_rows, AU_MON_1)?["resourceName"],
        "API Monitor"
    );
    assert_eq!(
        row_by_id(&multi_rows, AU_OTHER_PROJ)?["resourceName"],
        AUDIT_LOG_HIDDEN_VALUE
    );

    // ------------------------------------------------------------------------
    // I. Blank resourceType rows are never treated as read-in-full for non-admin
    // ------------------------------------------------------------------------
    let blank_id = "aa000000-0000-4000-8000-000000000099";
    let blank_row = json!({
        "_id": blank_id,
        "projectId": TEST_TENANT_ID,
        "resourceType": "",
        "resourceId": MONITOR_1,
        "resourceName": "Secret Blank Type Entry",
        "action": "Update",
        "changes": json!([{ "field": "secret", "oldValue": "a", "newValue": "b" }]).to_string(),
        "createdAt": "2026-05-14 10:00:14",
        "retentionDate": "2099-01-01 00:00:00"
    });
    // Querying with a search on `changes` triggers `hold_audit_log_query_to_reader`:
    // a non-admin with ReadAuditLog + ReadProjectMonitor must not match blank resourceType rows.
    let (_pg2, pool2, _ch2, ch2) = seed_pg_and_ch().await?.ok_or("expected seeded databases")?;
    ch2.insert_json_each_row_bytes("AuditLogV2", format!("{blank_row}\n").as_bytes())
        .await?;
    let resolver2 = self::resolver();
    let router2 = router_for(ch2, Arc::clone(&resolver2), pool2);
    let non_admin = session_bearer(
        &resolver2,
        vec![grant("ReadAuditLog", &[]), grant("ReadProjectMonitor", &[])],
        false,
    )?;
    let (st, body) = send_json(
        &router2,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &[
            ("authorization", non_admin.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({
            "query": { "changes": { "_type": "Search", "value": "secret" } }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let matched = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .cloned()
        .ok_or("expected data array")?;
    assert!(
        matched.is_empty(),
        "non-admin search must not match blank resourceType audit rows: {matched:?}"
    );

    Ok(())
}

/// Writes `row` into `table`, whatever it refers to.
async fn write_row(pool: &PgPool, table: &str, row: Value) -> TestResult {
    let columns: Vec<String> = row
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .map(|column| format!(r#""{column}""#))
        .collect();
    let columns = columns.join(", ");
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    )))
    .bind(row)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// A security case, a data security issue, an incident or an alert whose entry names a private
/// record tells that record's title only to those who see it. Everybody else who reads the entry
/// is told that the name is hidden, once the record is deleted too, and an API key is no owner
/// of any.
#[tokio::test]
async fn an_entry_that_names_a_private_record_tells_its_title_only_to_those_who_see_it(
) -> TestResult {
    let (_pg_db, pool, _ch_db, ch_client) = ou_testkit::or_skip!(seed_pg_and_ch().await?);
    let [issue, alert, owner] = [(); 3].map(|()| Uuid::new_v4().to_string());
    for (table, row) in [
        (
            "DataSecurityIssue",
            json!({
                "_id": issue, "version": 1, "projectId": TEST_TENANT_ID, "title": "Open bucket",
                "checkId": "public-bucket", "dataStoreId": DATA_STORE_1, "issueKey": "bucket",
                "severity": "High",
            }),
        ),
        (
            "Alert",
            json!({
                "_id": alert, "version": 1, "projectId": TEST_TENANT_ID, "title": "Long queue",
                "alertSeverityId": INCIDENT_SEV_1, "currentAlertStateId": INCIDENT_STATE_1,
            }),
        ),
    ] {
        write_row(&pool, table, row).await?;
    }

    // Each kind of record that can be private with the columns it can't be without, the record
    // whose entry names some of them, and the field it does so in, which is also the key by
    // which an owner names theirs.
    let kinds: [(&str, &[&str], &str, &str, &str); 4] = [
        (
            "Incident",
            &["currentIncidentStateId", "incidentSeverityId", "slug"],
            "Security Case",
            SECURITY_CASE_1,
            "incidentId",
        ),
        (
            "Alert",
            &["currentAlertStateId", "alertSeverityId"],
            "Data Security Issue",
            &issue,
            "alertId",
        ),
        (
            "IncidentEpisode",
            &["currentIncidentStateId"],
            "Incident",
            INCIDENT_PUBLIC,
            "incidentEpisodeId",
        ),
        (
            "AlertEpisode",
            &["currentAlertStateId"],
            "Alert",
            &alert,
            "alertEpisodeId",
        ),
    ];
    let mut entries = String::new();
    let mut named = Vec::new();
    for (table, needed, kind, record, field) in kinds {
        let ids = [(); 4].map(|()| Uuid::new_v4().to_string());
        for (id, (name, is_private, deleted_at)) in ids.iter().zip([
            ("Open", false, None),
            ("Private", true, None),
            ("Deleted", false, Some("2026-05-14T09:00:00Z")),
            ("Deleted private", true, Some("2026-05-14T09:00:00Z")),
        ]) {
            let mut row = json!({
                "_id": id, "version": 1, "projectId": TEST_TENANT_ID, "isPrivate": is_private,
                "title": format!("{name} {table}"), "deletedAt": deleted_at,
            });
            for column in needed {
                row[*column] = json!(id);
            }
            write_row(&pool, table, row).await?;
            let mut owned = json!({
                "_id": Uuid::new_v4(), "version": 1, "projectId": TEST_TENANT_ID, "userId": owner,
            });
            owned[field] = json!(id);
            write_row(&pool, &format!("{table}OwnerUser"), owned).await?;
        }
        let entry = Uuid::new_v4();
        let changes = json!([{ "field": field, "oldValue": ids[..2], "newValue": ids[2..] }]);
        entries.push_str(&format!(
            "{}\n",
            json!({
                "_id": entry, "projectId": TEST_TENANT_ID, "resourceType": kind,
                "resourceId": record, "action": "Update", "changes": changes.to_string(),
                "createdAt": "2026-05-14 11:00:00", "retentionDate": "2099-01-01 00:00:00",
            })
        ));
        named.push((table, entry, field, ids));
    }
    ch_client
        .insert_json_each_row_bytes("AuditLogV2", entries.as_bytes())
        .await?;

    let resolver = resolver();
    let reads_all =
        || Vec::from(["ReadAuditLog", "Viewer", "SecurityViewer"].map(|role| grant(role, &[])));
    let key = Uuid::new_v4();
    resolver.add_project_api_key(
        key,
        TEST_TENANT_ID,
        Uuid::new_v4().to_string(),
        "Reports",
        UserTenantAccessPermission {
            permissions: reads_all(),
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let person = |rows| session_bearer(&resolver, rows, false);
    // Who reads, by which header, how many of the kinds, and whether they see what is private.
    let readers = [
        (
            "a settings admin who reads security cases",
            "authorization",
            person(vec![
                grant("SettingsAdmin", &[]),
                grant("SecurityViewer", &[]),
            ])?,
            2,
            false,
        ),
        (
            "somebody who reads everything but what is private",
            "authorization",
            person(reads_all())?,
            4,
            false,
        ),
        ("an API key", "apikey", key.to_string(), 4, false),
        (
            "their owner",
            "authorization",
            session_bearer_of(&resolver, &owner, reads_all(), false)?,
            4,
            true,
        ),
        (
            "a project owner",
            "authorization",
            person(vec![grant("ProjectOwner", &[])])?,
            4,
            true,
        ),
    ];
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let base = audit_log_path()?;
    for (who, header, credential, kinds, sees_private) in &readers {
        for (table, entry, field, ids) in &named[..*kinds] {
            let (status, body) = send_json(
                &router,
                Method::GET,
                &format!("{base}/{entry}/related-record-names"),
                &[(header, credential.as_str()), ("tenantid", TEST_TENANT_ID)],
                None,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            let title = |name: &str| json!({ "state": "Named", "name": format!("{name} {table}") });
            let deleted = json!({ "state": "Deleted" });
            let hidden = json!({ "state": "Hidden" });
            let told: Map<String, Value> = ids
                .iter()
                .cloned()
                .zip(if *sees_private {
                    [
                        title("Open"),
                        title("Private"),
                        deleted.clone(),
                        deleted.clone(),
                    ]
                } else {
                    [title("Open"), hidden.clone(), deleted.clone(), hidden]
                })
                .collect();
            assert_eq!(
                serde_json::from_str::<Value>(&body)?["fields"][*field],
                Value::Object(told),
                "{who}, {table}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn private_table_views_are_hidden_in_audit_log_for_non_owner_readers() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };

    let project = TEST_TENANT_ID;
    let user_a = "22222222-2222-4000-8000-000000000001";
    let user_b = "22222222-2222-4000-8000-000000000002";
    let owner_id = "22222222-2222-4000-8000-000000000003";
    let view_a_private = "33333333-0000-4000-8000-000000000001";
    let view_b_private = "33333333-0000-4000-8000-000000000002";
    let view_shared = "33333333-0000-4000-8000-000000000003";
    let view_a_deleted = "33333333-0000-4000-8000-000000000004";

    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TableView" (_id, version, "projectId", "createdByUserId", name, "tableId", query, sort, facets) VALUES
           ($1::uuid, 1, $4::uuid, $5::uuid, 'Secret Private View', 'incidents-table', '{"name":"secret plan"}'::jsonb, '{}'::jsonb, '{}'::jsonb),
           ($2::uuid, 1, $4::uuid, $6::uuid, 'My Own Private View', 'incidents-table', '{"name":"my filter"}'::jsonb, '{}'::jsonb, '{}'::jsonb),
           ($3::uuid, 1, $4::uuid, $5::uuid, 'Shared Team View', 'incidents-table', '{"name":"shared filter"}'::jsonb, '{}'::jsonb, '{"_isSharedWithProject":true}'::jsonb)"#,
    )
    .bind(view_a_private)
    .bind(view_b_private)
    .bind(view_shared)
    .bind(project)
    .bind(user_a)
    .bind(user_b)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let au_a_private = "88888888-0000-4000-8000-000000000001";
    let au_b_private = "88888888-0000-4000-8000-000000000002";
    let au_shared = "88888888-0000-4000-8000-000000000003";
    let au_a_deleted = "88888888-0000-4000-8000-000000000004";

    let audit_rows = [
        json!({
            "_id": au_a_private,
            "projectId": project,
            "resourceType": "Table View",
            "resourceId": view_a_private,
            "resourceName": "Secret Private View",
            "action": "Update",
            "changes": json!([
                { "field": "name", "oldValue": "Draft", "newValue": "Secret Private View" },
                { "field": "query", "oldValue": {}, "newValue": { "name": "secret plan" } },
                { "field": "columns", "oldValue": [], "newValue": ["customerEmail"] }
            ]).to_string(),
            "createdAt": "2026-05-14 10:00:01",
            "retentionDate": "2099-01-01 00:00:00"
        }),
        json!({
            "_id": au_b_private,
            "projectId": project,
            "resourceType": "Table View",
            "resourceId": view_b_private,
            "resourceName": "My Own Private View",
            "action": "Update",
            "changes": json!([
                { "field": "query", "oldValue": {}, "newValue": { "name": "my filter" } }
            ]).to_string(),
            "createdAt": "2026-05-14 10:00:02",
            "retentionDate": "2099-01-01 00:00:00"
        }),
        json!({
            "_id": au_shared,
            "projectId": project,
            "resourceType": "Table View",
            "resourceId": view_shared,
            "resourceName": "Shared Team View",
            "action": "Update",
            "changes": json!([
                { "field": "query", "oldValue": {}, "newValue": { "name": "shared filter" } }
            ]).to_string(),
            "createdAt": "2026-05-14 10:00:03",
            "retentionDate": "2099-01-01 00:00:00"
        }),
        json!({
            "_id": au_a_deleted,
            "projectId": project,
            "resourceType": "Table View",
            "resourceId": view_a_deleted,
            "resourceName": "Deleted Private View",
            "action": "Delete",
            "changes": json!([
                { "field": "query", "oldValue": { "name": "deleted secret" }, "newValue": null }
            ]).to_string(),
            "createdAt": "2026-05-14 10:00:04",
            "retentionDate": "2099-01-01 00:00:00"
        }),
    ];
    let payload: String = audit_rows.iter().map(|row| format!("{row}\n")).collect();
    ch_client
        .insert_json_each_row_bytes("AuditLogV2", payload.as_bytes())
        .await?;

    let resolver = self::resolver();
    let sign_as =
        |uid: &str, perms: Vec<UserPermission>| -> Result<String, Box<dyn std::error::Error>> {
            resolver.set_user_global_permissions(
                uid,
                UserGlobalAccessPermission {
                    project_ids: vec![project.to_string()],
                    global_permissions: Vec::new(),
                },
            );
            resolver.set_user_tenant_permissions(
                uid,
                project,
                UserTenantAccessPermission {
                    permissions: perms,
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
            let token = resolver.sign_user_jwt(&UserSessionClaims {
                user_id: uid.to_string(),
                session_id: None,
                is_master_admin: false,
                exp: None,
            })?;
            Ok(format!("Bearer {token}"))
        };

    let member_b_bearer = sign_as(
        user_b,
        vec![grant("ProjectMember", &[]), grant("ReadAuditLog", &[])],
    )?;
    let owner_bearer = sign_as(
        owner_id,
        vec![grant("ProjectOwner", &[]), grant("ReadAuditLog", &[])],
    )?;

    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let base = audit_log_path()?;
    let member_b_hdrs = [
        ("authorization", member_b_bearer.as_str()),
        ("tenantid", project),
    ];

    // Person B (ProjectMember + ReadAuditLog) sees their own view and shared view,
    // while Person A's private view and deleted private view are hidden.
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &member_b_hdrs,
        Some(json!({ "query": { "resourceType": "Table View" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(!body.contains("Secret Private View"), "{body}");
    assert!(!body.contains("secret plan"), "{body}");
    assert!(!body.contains("customerEmail"), "{body}");
    assert!(!body.contains("Deleted Private View"), "{body}");
    assert!(!body.contains("deleted secret"), "{body}");

    let rows = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .cloned()
        .ok_or("expected audit log data array")?;
    let a_priv = row_by_id(&rows, au_a_private)?;
    assert_eq!(a_priv["resourceName"], AUDIT_LOG_HIDDEN_VALUE);
    let a_changes = a_priv["changes"]
        .as_array()
        .ok_or("expected changes array")?;
    assert_eq!(a_changes.len(), 3);
    for ch in a_changes {
        assert_eq!(ch["oldValue"], AUDIT_LOG_HIDDEN_VALUE);
        assert_eq!(ch["newValue"], AUDIT_LOG_HIDDEN_VALUE);
    }
    assert_eq!(
        row_by_id(&rows, au_a_deleted)?["resourceName"],
        AUDIT_LOG_HIDDEN_VALUE
    );
    assert_eq!(
        row_by_id(&rows, au_b_private)?["resourceName"],
        "My Own Private View"
    );
    assert_eq!(
        row_by_id(&rows, au_shared)?["resourceName"],
        "Shared Team View"
    );

    // Person B cannot match Person A's private view by searching its name or changes.
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &member_b_hdrs,
        Some(json!({
            "query": {
                "resourceType": "Table View",
                "changes": { "_type": "Search", "value": "secret plan" }
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body)?["data"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "non-owner must not match another user's private view by change search: {body}"
    );

    // ProjectOwner still sees all Table View entries.
    let owner_hdrs = [
        ("authorization", owner_bearer.as_str()),
        ("tenantid", project),
    ];
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{base}/get-list?limit=50"),
        &owner_hdrs,
        Some(json!({ "query": { "resourceType": "Table View" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let owner_rows = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .cloned()
        .ok_or("expected owner data array")?;
    assert_eq!(
        row_by_id(&owner_rows, au_a_private)?["resourceName"],
        "Secret Private View"
    );
    assert_eq!(
        row_by_id(&owner_rows, au_a_deleted)?["resourceName"],
        "Deleted Private View"
    );

    Ok(())
}

#[tokio::test]
async fn pending_invitee_lookup_failure_hides_people_in_audit_log_related_names() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project = TEST_TENANT_ID;
    let pending_user = "44444444-4444-4000-8000-000000000001";
    let team_member_id = "44444444-4444-4000-8000-000000000002";

    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug) VALUES
           ($1::uuid, 1, 'Own Profile Name', 'own-profile@example.com', 'own-profile')"#,
    )
    .bind(pending_user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail") VALUES
           ($1::uuid, 1, $2::uuid, $3::uuid, false, 'Name typed by the inviter', 'invited@example.com')"#,
    )
    .bind(team_member_id)
    .bind(project)
    .bind(pending_user)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let entry = json!({
        "projectId": project,
        "resourceType": "Team Member",
        "changes": [
            { "field": "userId", "oldValue": null, "newValue": pending_user }
        ]
    });
    let mut owner_props = InteractionProps {
        tenant_id: Some(project.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        user_type: UserType::User,
        ..InteractionProps::default()
    };
    owner_props.user_tenant_access_permission.insert(
        project.to_lowercase(),
        UserTenantAccessPermission {
            permissions: vec![grant("ProjectOwner", &[])],
            is_sso_sign_in_awaited: false,
        },
    );

    // Baseline: healthy database shows the inviter-typed name, never Own Profile Name.
    let ok_rel = read_related_record_names_for_held_entry(&entry, &owner_props, Some(&pool)).await;
    assert_eq!(
        ok_rel["fields"]["userId"][pending_user],
        json!({ "state": "Named", "name": "Name typed by the inviter" })
    );
    assert!(!ok_rel.to_string().contains("Own Profile Name"), "{ok_rel}");

    // Break ONLY the pending-invitee TeamMember query (User query still succeeds):
    // must fail closed to Hidden rather than falling back to the user's own account name.
    sqlx::query(r#"ALTER TABLE "TeamMember" RENAME COLUMN "inviteeName" TO "inviteeNameBroken""#)
        .execute(&pool)
        .await?;
    let broken_rel =
        read_related_record_names_for_held_entry(&entry, &owner_props, Some(&pool)).await;
    sqlx::query(r#"ALTER TABLE "TeamMember" RENAME COLUMN "inviteeNameBroken" TO "inviteeName""#)
        .execute(&pool)
        .await?;

    assert_eq!(
        broken_rel["fields"]["userId"][pending_user],
        json!({ "state": "Hidden" })
    );
    assert!(
        !broken_rel.to_string().contains("Own Profile Name"),
        "pending-invitee query error leaked own account name: {broken_rel}"
    );
    assert!(
        !broken_rel.to_string().contains("own-profile@example.com"),
        "pending-invitee query error leaked own account email: {broken_rel}"
    );

    // Restored: returns inviter-typed name again.
    let restored_rel =
        read_related_record_names_for_held_entry(&entry, &owner_props, Some(&pool)).await;
    assert_eq!(
        restored_rel["fields"]["userId"][pending_user],
        json!({ "state": "Named", "name": "Name typed by the inviter" })
    );

    Ok(())
}
