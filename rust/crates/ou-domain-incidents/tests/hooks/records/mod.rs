//! Incidents' and alerts' own records and their state timelines: a create starts the record in
//! its project's state, numbered among its records, with the first row of its timeline, and
//! each row its timeline gains moves it on, as Node's services do.

mod create_and_timelines;
mod maintenance_oncall_and_deletes;
mod owners_and_validation;

use crate::common::{member, row, service, service_with, TestResult, PROJECT, USER_A, USER_B};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ListChange, ListChanges,
    ModelHooks, OnCreate, PermissionScope, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, unreadable_status_pages_message, IncidentsHookDeps,
    MISSING_ON_CALL_POLICY_MESSAGE, NO_POSTGRES_MESSAGE,
};
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::state::{
    OnCallStore, RecordingNotificationDispatcher, StateTimelineRecordKind,
};
use ou_domain_incidents::state_timeline::only_state_delete_message;
use ou_model_hooks::service_references::register_service_reference_hooks;
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const ELSEWHERE: &str = "c0c0c0c0-0000-4000-8000-000000000001";
const CREATED: &str = "c1c1c1c1-0001-4000-8000-000000000001";
const INVESTIGATING: &str = "c1c1c1c1-0002-4000-8000-000000000002";
const ACKNOWLEDGED: &str = "c1c1c1c1-0003-4000-8000-000000000003";
const RESOLVED: &str = "c1c1c1c1-0004-4000-8000-000000000004";
const ELSEWHERE_STATE: &str = "c1c1c1c1-0005-4000-8000-000000000005";
const ALERT_CREATED: &str = "c2c2c2c2-0001-4000-8000-000000000001";
const ALERT_ACKNOWLEDGED: &str = "c2c2c2c2-0002-4000-8000-000000000002";
const SEVERITY: &str = "c3c3c3c3-0001-4000-8000-000000000001";
const ELSEWHERE_SEVERITY: &str = "c3c3c3c3-0002-4000-8000-000000000002";
const ALERT_SEVERITY: &str = "c3c3c3c3-0003-4000-8000-000000000003";
const ELSEWHERE_ALERT_SEVERITY: &str = "c3c3c3c3-0004-4000-8000-000000000004";
const NOT_STARTED: &str = "c4c4c4c4-0001-4000-8000-000000000001";
const DRAFT: &str = "c4c4c4c4-0002-4000-8000-000000000002";
const COMPLETED: &str = "c4c4c4c4-0003-4000-8000-000000000003";
const ROLE: &str = "c5c5c5c5-0001-4000-8000-000000000001";
const ELSEWHERE_ROLE: &str = "c5c5c5c5-0002-4000-8000-000000000002";
const TEAM: &str = "c6c6c6c6-0001-4000-8000-000000000001";
const ELSEWHERE_TEAM: &str = "c6c6c6c6-0002-4000-8000-000000000002";
const POLICY: &str = "c7c7c7c7-0001-4000-8000-000000000001";
const LABEL: &str = "c8c8c8c8-0001-4000-8000-000000000001";
const TEMPLATE: &str = "c9c9c9c9-0001-4000-8000-000000000001";
const ODD_TEMPLATE: &str = "c9c9c9c9-0002-4000-8000-000000000002";
const MISSING_TEMPLATE: &str = "c9c9c9c9-0003-4000-8000-000000000003";
const STATUS_PAGE: &str = "cacacaca-0001-4000-8000-000000000001";
const EPISODE: &str = "cbcbcbcb-0001-4000-8000-000000000001";
const KEY: &str = "cccccccc-0001-4000-8000-000000000001";
/// A status page with the label `LABEL`.
const LABELLED_PAGE: &str = "cacacaca-0002-4000-8000-000000000002";
/// A status page `TEMPLATE` is limited to.
const TEMPLATE_PAGE: &str = "cacacaca-0003-4000-8000-000000000003";
/// A label no template has.
const UNUSED_LABEL: &str = "c8c8c8c8-0002-4000-8000-000000000002";

/// The project's incident and alert states, severities, postmortem statuses, people, teams,
/// roles, an on-call policy, a label, templates, a status page and an episode; and another
/// project, with a severity, a role and a team of its own, and no created state.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{ELSEWHERE}', 1, 'Elsewhere', 'elsewhere')"#
        ),
        format!(
            r#"UPDATE "Project" SET "incidentNumberPrefix" = 'INC-', "incidentNumbersStartAt" = 40 WHERE "_id" = '{PROJECT}'"#
        ),
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
                ('{CREATED}', 1, '{PROJECT}', 'Identified', 'identified', '#FF0000', 1, true, false, false),
                ('{INVESTIGATING}', 1, '{PROJECT}', 'Investigating', 'investigating', '#FF8800', 2, false, false, false),
                ('{ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', 'acknowledged', '#FFFF00', 3, false, true, false),
                ('{RESOLVED}', 1, '{PROJECT}', 'Resolved', 'resolved', '#00FF00', 4, false, false, true),
                ('{ELSEWHERE_STATE}', 1, '{ELSEWHERE}', 'Elsewhere', 'elsewhere', '#000000', 1, false, false, false)"#
        ),
        format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
                ('{ALERT_CREATED}', 1, '{PROJECT}', 'Identified', '#FF0000', 1, true, false, false),
                ('{ALERT_ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', '#FFFF00', 2, false, true, false)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
                ('{SEVERITY}', 1, '{PROJECT}', 'Sev 1', 'sev-1', '#FF0000', 1),
                ('{ELSEWHERE_SEVERITY}', 1, '{ELSEWHERE}', 'Sev 1', 'sev-1-elsewhere', '#FF0000', 1)"#
        ),
        format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
                ('{ALERT_SEVERITY}', 1, '{PROJECT}', 'High', 'high', '#FF0000', 1),
                ('{ELSEWHERE_ALERT_SEVERITY}', 1, '{ELSEWHERE}', 'High', 'high-elsewhere', '#FF0000', 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentPostmortemStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNotStartedStatus", "isDraftStatus", "isCompletedStatus") VALUES
                ('{NOT_STARTED}', 1, '{PROJECT}', 'Not started', 'not-started', '#999999', 1, true, false, false),
                ('{DRAFT}', 1, '{PROJECT}', 'Draft', 'draft', '#999999', 2, false, true, false),
                ('{COMPLETED}', 1, '{PROJECT}', 'Completed', 'completed', '#999999', 3, false, false, true)"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" ("projectId", "userId", "hasAcceptedInvitation", "version") VALUES ('{PROJECT}', '{USER_A}', true, 1), ('{PROJECT}', '{USER_B}', false, 1)"#
        ),
        format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ('{TEAM}', 1, '{PROJECT}', 'Ops', 'ops'), ('{ELSEWHERE_TEAM}', 1, '{ELSEWHERE}', 'Ops', 'ops-elsewhere')"#
        ),
        format!(
            r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "isPrimaryRole") VALUES
                ('{ROLE}', 1, '{PROJECT}', 'Scribe', 'scribe', '#0000FF', false),
                ('{ELSEWHERE_ROLE}', 1, '{ELSEWHERE}', 'Scribe', 'scribe-elsewhere', '#0000FF', false)"#
        ),
        format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug") VALUES ('{POLICY}', 1, '{PROJECT}', 'Primary', 'primary')"#
        ),
        format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ('{LABEL}', 1, '{PROJECT}', 'Shop', 'shop', '#FF0000')"#
        ),
        format!(
            r#"INSERT INTO "IncidentTemplate" ("_id", "version", "projectId", "templateName", "templateDescription", "slug", "title", "description", "initialIncidentStateId", "incidentSeverityId", "isScopedToStatusPages", "customFields") VALUES
                ('{TEMPLATE}', 1, '{PROJECT}', 'Database', 'For database outages', 'database', 'Database down', 'Primary is unreachable', '{INVESTIGATING}', '{SEVERITY}', true, '{{"region": "eu", "tier": "1"}}'),
                ('{ODD_TEMPLATE}', 1, '{PROJECT}', 'Odd', 'Starts elsewhere', 'odd', 'Odd start', NULL, '{ELSEWHERE_STATE}', '{SEVERITY}', false, NULL)"#
        ),
        format!(
            r#"INSERT INTO "IncidentTemplateLabel" ("incidentTemplateId", "labelId") VALUES ('{TEMPLATE}', '{LABEL}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentTemplateOnCallDutyPolicy" ("incidentTemplateId", "onCallDutyPolicyId") VALUES ('{TEMPLATE}', '{POLICY}')"#
        ),
        format!(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ('{STATUS_PAGE}', 1, '{PROJECT}', 'Public', 'public')"#
        ),
        format!(
            r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId") VALUES ('{EPISODE}', 1, '{PROJECT}', 'Checkout', '{CREATED}')"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A `PgService` on `pool` that runs this crate's hooks with the database they take numbers
/// from.
fn records(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    service_with(
        pool,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )
}

/// A `PgService` on `pool` that runs this crate's hooks beneath `base`, the hooks of another
/// crate that run first on `table_name`, as a Node base class's do (`register_base`).
fn records_beneath(
    pool: &PgPool,
    table_name: &str,
    base: Arc<dyn ModelHooks>,
) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    hooks.register_base(table_name, base)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// `user`, signed in to the project with `permission` alone.
fn allowed(user: &str, permission: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// OneUptime's own write, in the project.
fn root_in_project() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(PROJECT.to_string());
    props
}

/// Creates a record of `table_name` by `props`, answering it.
async fn create(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<PgRow, DbError> {
    let table = find_table(table_name).ok_or_else(|| DbError::Database(table_name.into()))?;
    Ok(service
        .create(table, row(data), props, vec![])
        .await?
        .record)
}

/// Creates a record of `table_name` with `misc` beside it.
async fn create_with_misc(
    service: &PgService,
    table_name: &str,
    data: Value,
    misc: Value,
    props: InteractionProps,
) -> Result<PgRow, DbError> {
    let table = find_table(table_name).ok_or_else(|| DbError::Database(table_name.into()))?;
    let mut create_by = CreateBy::new(row(data), props);
    create_by.misc_data_props = row(misc);
    Ok(service.create_with(table, create_by).await?.record)
}

/// The id of `record`.
fn id(record: &PgRow) -> String {
    record["_id"].as_str().unwrap_or_default().to_string()
}

/// What a write refused with is told.
fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not a refusal: {other:?}"),
    }
}

/// `column` of the record of `table_name` with `id`, as text.
async fn column(
    pool: &PgPool,
    table_name: &str,
    column: &str,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let sql = format!(r#"SELECT "{column}"::text FROM "{table_name}" WHERE "_id" = $1::uuid"#);
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await
}

/// A row of a state timeline: its state, whether its owners are told, its subscribers'
/// notification and why, and when it starts and ends.
type TimelineRow = (
    String,
    Option<bool>,
    Option<String>,
    Option<String>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

/// The incident `incident_id`'s state timeline, in order.
async fn incident_timeline(
    pool: &PgPool,
    incident_id: &str,
) -> Result<Vec<TimelineRow>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "incidentStateId"::text, "isOwnerNotified", "subscriberNotificationStatus", "subscriberNotificationStatusMessage", "startsAt", "endsAt"
           FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid ORDER BY "startsAt""#,
    )
    .bind(incident_id)
    .fetch_all(pool)
    .await
}

/// The alert `alert_id`'s state timeline, in order: each row's state, whether its owners are
/// told, and when it starts and ends.
async fn alert_timeline(
    pool: &PgPool,
    alert_id: &str,
) -> Result<Vec<(String, Option<bool>, DateTime<Utc>, Option<DateTime<Utc>>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "alertStateId"::text, "isOwnerNotified", "startsAt", "endsAt"
           FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid ORDER BY "startsAt""#,
    )
    .bind(alert_id)
    .fetch_all(pool)
    .await
}

/// The moment `text` says.
fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// `user` signed in to the project, or a key of it when `user` is `None`, holding `grants`.
fn holding(user: Option<&str>, grants: Vec<UserPermission>) -> InteractionProps {
    let mut props = match user {
        Some(user) => InteractionProps::for_user(user, Some(PROJECT)),
        None => InteractionProps::for_api_key(PROJECT, KEY, Some("Deploys")),
    };
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: grants,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}
