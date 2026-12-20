//! Incidents' and alerts' own records and their state timelines: a create starts the record in
//! its project's state, numbered among its records, with the first row of its timeline, and
//! each row its timeline gains moves it on, as Node's services do.

use crate::common::{member, row, service, service_with, TestResult, PROJECT, USER_A, USER_B};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    PermissionScope, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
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

/// `IncidentService`'s and `AlertService`'s `onCreateSuccess`: each record that notifies people
/// is counted for whoever runs OneUptime (`notification.trigger.count`): one a person created as
/// `manual`, and one OneUptime created as `automatic`, with the type of the monitor that raised
/// it. The counts are this process's, and nextest runs each test in a process of its own.
#[tokio::test]
async fn each_incident_and_alert_created_is_counted_by_who_created_it() -> TestResult {
    use ou_runtime::app_metrics::notification::TRIGGER_COUNT;
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version")
           VALUES ($1, $2::uuid, 'Operational', 'operational-trigger', '#16a34a', 1, true, 1)"#,
    )
    .bind(status)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
           VALUES ($1, $2::uuid, 'Checkout API', 'checkout-api-trigger', 'Incoming Request', $3, 1)"#,
    )
    .bind(monitor)
    .bind(PROJECT)
    .bind(status)
    .execute(&pool)
    .await?;

    create(
        &service,
        "Incident",
        json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY}),
        &member(USER_A),
    )
    .await?;
    create(
        &service,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "Checkout is slow",
            "alertSeverityId": ALERT_SEVERITY,
            "monitorId": monitor.to_string(),
            "isCreatedAutomatically": true,
        }),
        &InteractionProps::root(),
    )
    .await?;

    assert_eq!(
        TRIGGER_COUNT.sum_of(&[
            ("notification.trigger.type", "incident"),
            ("notification.trigger.source", "manual"),
        ]),
        1.0
    );
    assert_eq!(
        TRIGGER_COUNT.sum_of(&[
            ("notification.trigger.type", "alert"),
            ("notification.trigger.source", "automatic"),
            ("monitor.type", "Incoming Request"),
        ]),
        1.0
    );
    Ok(())
}

/// `IncidentService.onBeforeCreate` and `onCreateSuccess`: a new incident starts in its
/// project's created state, numbered among the project's incidents from where they start - one
/// number each, however many are created at once - with its first state timeline row, its
/// owners' "Created" notification let go once the owners are in.
#[tokio::test]
async fn an_incident_starts_in_its_projects_created_state_with_the_next_number() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);

    let created = create(
        &service,
        "Incident",
        json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY}),
        &ada,
    )
    .await?;
    let incident = id(&created);
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["incidentNumber"], json!(40));
    assert_eq!(created["incidentNumberWithPrefix"], json!("INC-40"));
    assert_eq!(created["holdsMonitors"], json!(true));
    assert_eq!(created["isScopedToStatusPages"], json!(false));
    assert_eq!(created["postmortemStatusId"], json!(NOT_STARTED));
    assert_eq!(
        created.get("subscriberNotificationStatusOnIncidentCreated"),
        None
    );
    let declared_at = at(created["declaredAt"].as_str().unwrap_or_default())?;

    // The owners are in, so the "Created" notification is theirs to be sent.
    let told = column(
        &pool,
        "Incident",
        "isOwnerNotifiedOfResourceCreation",
        &incident,
    );
    assert_eq!(told.await?.as_deref(), Some("false"));
    let held = column(&pool, "Incident", "createdNotificationHeldAt", &incident);
    assert_eq!(held.await?, None);

    // Its first state, from when it was declared, its owners told already.
    let timeline = incident_timeline(&pool, &incident).await?;
    assert_eq!(
        timeline,
        [(
            CREATED.to_string(),
            Some(true),
            Some("Pending".to_string()),
            None,
            declared_at,
            None
        )]
    );

    // One number each, however many are created at once.
    let third = json!({"title": "Search is slow", "incidentSeverityId": SEVERITY});
    let (second, third, fourth) = tokio::try_join!(
        create(&service, "Incident", third.clone(), &ada),
        create(&service, "Incident", third.clone(), &ada),
        create(&service, "Incident", third, &ada),
    )?;
    let mut numbers: Vec<i64> = [second, third, fourth]
        .iter()
        .filter_map(|incident| incident["incidentNumber"].as_i64())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [41, 42, 43]);
    Ok(())
}

/// `AlertService.onBeforeCreate` and `onCreateSuccess`: a new alert starts in the state its
/// create names, else its project's created state, numbered among the project's alerts, with
/// its first state timeline row.
#[tokio::test]
async fn an_alert_starts_in_the_state_it_names_or_its_projects_created_state() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let alert = |state: Option<&str>| {
        let mut data = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
        if let Some(state) = state {
            data["currentAlertStateId"] = json!(state);
        }
        data
    };

    let first = create(&service, "Alert", alert(None), &ada).await?;
    assert_eq!(first["currentAlertStateId"], json!(ALERT_CREATED));
    assert_eq!(first["alertNumber"], json!(1));
    assert_eq!(first["alertNumberWithPrefix"], json!("#1"));
    let second = create(&service, "Alert", alert(Some(ALERT_ACKNOWLEDGED)), &ada).await?;
    assert_eq!(second["currentAlertStateId"], json!(ALERT_ACKNOWLEDGED));
    assert_eq!(second["alertNumberWithPrefix"], json!("#2"));

    for (alert, state) in [
        (id(&first), ALERT_CREATED),
        (id(&second), ALERT_ACKNOWLEDGED),
    ] {
        let timeline = alert_timeline(&pool, &alert).await?;
        let states: Vec<(&str, Option<bool>, bool)> = timeline
            .iter()
            .map(|(state, told, _, ends_at)| (state.as_str(), *told, ends_at.is_none()))
            .collect();
        assert_eq!(states, [(state, Some(true), true)]);
        let told = column(&pool, "Alert", "isOwnerNotifiedOfAlertCreation", &alert);
        assert_eq!(told.await?.as_deref(), Some("false"));
        let current = column(&pool, "Alert", "currentAlertStateId", &alert);
        assert_eq!(current.await?.as_deref(), Some(state));
    }
    Ok(())
}

/// `IncidentStateTimelineService`: a row moves its incident on to its state - never to the
/// state it is in, nor back up its project's list - and fits between the rows either side of
/// when it starts, telling status page subscribers as it says.
#[tokio::test]
async fn a_timeline_row_moves_its_incident_on_never_back_or_to_where_it_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let declared = json!({
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "declaredAt": "2026-01-01T10:00:00.000Z",
    });
    let incident = id(&create(&service, "Incident", declared, &ada).await?);
    let state_of = || column(&pool, "Incident", "currentIncidentStateId", &incident);
    let row_at = |state: &str, starts_at: &str| json!({"incidentId": incident, "incidentStateId": state, "startsAt": starts_at});
    let timelines = "IncidentStateTimeline";

    // Acknowledged: the incident moves on, and its first state ends.
    let acknowledged = row_at(ACKNOWLEDGED, "2026-01-01T12:00:00.000Z");
    create(&service, timelines, acknowledged, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(ACKNOWLEDGED));

    // Never to the state it is in, nor back up the list.
    let again = row_at(ACKNOWLEDGED, "2026-01-01T13:00:00.000Z");
    assert_eq!(
        refusal(create(&service, timelines, again, &ada).await),
        "Incident state cannot be same as previous state."
    );
    let back = row_at(INVESTIGATING, "2026-01-01T13:00:00.000Z");
    assert_eq!(
        refusal(create(&service, timelines, back, &ada).await),
        "Incident cannot transition to Investigating state from Acknowledged state because Investigating is before Acknowledged in the order of incident states."
    );

    // A row from before the last fits between the two either side; the incident stays where
    // the last row has it.
    let between = row_at(INVESTIGATING, "2026-01-01T11:00:00.000Z");
    create(&service, timelines, between, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(ACKNOWLEDGED));
    let next_is_the_same = row_at(INVESTIGATING, "2026-01-01T10:30:00.000Z");
    assert_eq!(
        refusal(create(&service, timelines, next_is_the_same, &ada).await),
        "Incident state cannot be same as next state."
    );

    // Resolved, telling no status page subscriber.
    let mut resolved = row_at(RESOLVED, "2026-01-01T14:00:00.000Z");
    resolved["shouldStatusPageSubscribersBeNotified"] = json!(false);
    create(&service, timelines, resolved, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(RESOLVED));

    let skipped = "Notifications skipped as subscribers are not to be notified for this incident state change.";
    let pending = Some("Pending".to_string());
    let timeline = incident_timeline(&pool, &incident).await?;
    assert_eq!(
        timeline,
        [
            (
                CREATED.to_string(),
                Some(true),
                pending.clone(),
                None,
                at("2026-01-01T10:00:00Z")?,
                Some(at("2026-01-01T11:00:00Z")?)
            ),
            (
                INVESTIGATING.to_string(),
                Some(false),
                pending.clone(),
                None,
                at("2026-01-01T11:00:00Z")?,
                Some(at("2026-01-01T12:00:00Z")?)
            ),
            (
                ACKNOWLEDGED.to_string(),
                Some(false),
                pending,
                None,
                at("2026-01-01T12:00:00Z")?,
                Some(at("2026-01-01T14:00:00Z")?)
            ),
            (
                RESOLVED.to_string(),
                Some(false),
                Some("Skipped".to_string()),
                Some(skipped.to_string()),
                at("2026-01-01T14:00:00Z")?,
                None
            ),
        ]
    );

    // A row names its incident and its state.
    let no_incident = json!({"incidentStateId": RESOLVED});
    assert_eq!(
        refusal(create(&service, timelines, no_incident, &ada).await),
        "incidentId is null"
    );
    let no_state = json!({"incidentId": incident});
    assert_eq!(
        refusal(create(&service, timelines, no_state, &ada).await),
        "incidentStateId is null"
    );
    Ok(())
}

/// `AlertStateTimelineService`: a row moves its alert on, never to the state it is in nor back.
#[tokio::test]
async fn a_timeline_row_moves_its_alert_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let data = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
    let alert = id(&create(&service, "Alert", data, &ada).await?);
    let timelines = "AlertStateTimeline";
    let row_in = |state: &str| json!({"alertId": alert, "alertStateId": state});

    create(&service, timelines, row_in(ALERT_ACKNOWLEDGED), &ada).await?;
    let current = column(&pool, "Alert", "currentAlertStateId", &alert);
    assert_eq!(current.await?.as_deref(), Some(ALERT_ACKNOWLEDGED));
    let timeline = alert_timeline(&pool, &alert).await?;
    let ends: Vec<(&str, Option<DateTime<Utc>>)> = timeline
        .iter()
        .map(|(state, _, _, ends_at)| (state.as_str(), *ends_at))
        .collect();
    let acknowledged_at = timeline.get(1).map(|(_, _, starts_at, _)| *starts_at);
    assert_eq!(
        ends,
        [(ALERT_CREATED, acknowledged_at), (ALERT_ACKNOWLEDGED, None)]
    );

    assert_eq!(
        refusal(create(&service, timelines, row_in(ALERT_ACKNOWLEDGED), &ada).await),
        "Alert state cannot be same as previous state."
    );
    assert_eq!(
        refusal(create(&service, timelines, row_in(ALERT_CREATED), &ada).await),
        "Alert cannot transition to Identified state from Acknowledged state because Identified is before Acknowledged in the order of alert states."
    );
    let no_alert = json!({"alertStateId": ALERT_CREATED});
    assert_eq!(
        refusal(create(&service, timelines, no_alert, &ada).await),
        "alertId is null"
    );
    assert_eq!(
        refusal(create(&service, timelines, json!({"alertId": alert}), &ada).await),
        "alertStateId is null"
    );
    Ok(())
}

/// `IncidentService.onBeforeCreate`: an incident created from a template starts in the
/// template's state, with what the template fills in where the create says nothing itself;
/// a template the project has no such state for, or no template at all, gives no state.
#[tokio::test]
async fn a_template_fills_in_what_the_incident_does_not_say() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let root = InteractionProps::root();
    let from = |template: &str, data: Value| {
        let mut data = data;
        data["projectId"] = json!(PROJECT);
        data["createdIncidentTemplateId"] = json!(template);
        data
    };

    let own = json!({"title": "Replica lag", "customFields": {"tier": "2"}});
    let created = create(&service, "Incident", from(TEMPLATE, own), &root).await?;
    let incident = id(&created);
    assert_eq!(created["currentIncidentStateId"], json!(INVESTIGATING));
    assert_eq!(created["incidentSeverityId"], json!(SEVERITY));
    assert_eq!(created["title"], json!("Replica lag"));
    assert_eq!(created["description"], json!("Primary is unreachable"));
    assert_eq!(
        created["customFields"],
        json!({"region": "eu", "tier": "2"})
    );
    // Scoped to its template's status pages, which are none.
    assert_eq!(created["isScopedToStatusPages"], json!(true));
    for (join_table, list_column, listed) in [
        ("IncidentLabel", "labelId", LABEL),
        ("IncidentOnCallDutyPolicy", "onCallDutyPolicyId", POLICY),
    ] {
        let sql = format!(
            r#"SELECT "{list_column}"::text FROM "{join_table}" WHERE "incidentId" = $1::uuid"#
        );
        let ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&incident)
            .fetch_all(&pool)
            .await?;
        assert_eq!(ids, [listed]);
    }
    let timeline = incident_timeline(&pool, &incident).await?;
    let states: Vec<&str> = timeline.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(states, [INVESTIGATING]);

    // The template's title and severity, where the create has none: a severity sent blank is
    // none.
    let blank = json!({"incidentSeverityId": {"_type": "ObjectID", "value": ""}});
    let titled = create(&service, "Incident", from(TEMPLATE, blank), &root).await?;
    assert_eq!(titled["title"], json!("Database down"));
    assert_eq!(titled["incidentSeverityId"], json!(SEVERITY));

    // A state of another project, or no template, starts nowhere but the created state.
    let odd = json!({"incidentSeverityId": SEVERITY});
    let created = create(&service, "Incident", from(ODD_TEMPLATE, odd), &root).await?;
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["title"], json!("Odd start"));
    let missing = json!({"title": "Unknown", "incidentSeverityId": SEVERITY});
    let created = create(&service, "Incident", from(MISSING_TEMPLATE, missing), &root).await?;
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["isScopedToStatusPages"], json!(false));
    // A monitor's criteria name their incident by an id of their own, which names no
    // template.
    let criteria = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let created = create(&service, "Incident", from("t-loop", criteria), &root).await?;
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["createdIncidentTemplateId"], json!("t-loop"));
    Ok(())
}

/// `IncidentDeclaredByHandStart`: an open incident a person declares names an on-call policy
/// where the project requires one, and starts acknowledged where the project says so.
#[tokio::test]
async fn an_incident_declared_by_hand_starts_as_its_project_says() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let declare = |data: Value, declared_by_hand: Value| {
        let mut data = data;
        data["title"] = json!("Checkout is down");
        data["incidentSeverityId"] = json!(SEVERITY);
        create_with_misc(
            &service,
            "Incident",
            data,
            json!({ "declaredByHand": declared_by_hand }),
            member(USER_A),
        )
    };
    let switch = |column: &str, on: bool| {
        let sql = format!(r#"UPDATE "Project" SET "{column}" = $1 WHERE "_id" = $2::uuid"#);
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(on)
                .bind(PROJECT)
                .execute(&pool)
                .await
        }
    };

    switch("requireOnCallPolicyWhenDeclaringIncident", true).await?;
    assert_eq!(
        refusal(declare(json!({}), json!(true)).await),
        MISSING_ON_CALL_POLICY_MESSAGE
    );
    let with_policy = declare(
        json!({"onCallDutyPolicies": [{"_id": POLICY}]}),
        json!(true),
    );
    assert_eq!(with_policy.await?["currentIncidentStateId"], json!(CREATED));
    let acknowledged = declare(json!({"currentIncidentStateId": ACKNOWLEDGED}), json!(true));
    assert_eq!(
        acknowledged.await?["currentIncidentStateId"],
        json!(ACKNOWLEDGED)
    );
    let by_a_monitor = declare(json!({}), Value::Null);
    assert_eq!(
        by_a_monitor.await?["currentIncidentStateId"],
        json!(CREATED)
    );
    assert_eq!(
        refusal(declare(json!({}), json!("yes")).await),
        "declaredByHand must be true or false."
    );

    switch("requireOnCallPolicyWhenDeclaringIncident", false).await?;
    switch("startIncidentsDeclaredByHandAcknowledged", true).await?;
    let created = declare(json!({}), json!(true)).await?;
    assert_eq!(created["currentIncidentStateId"], json!(ACKNOWLEDGED));
    let timeline = incident_timeline(&pool, &id(&created)).await?;
    let states: Vec<&str> = timeline.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(states, [ACKNOWLEDGED]);
    let with_policy = declare(
        json!({"onCallDutyPolicies": [{"_id": POLICY}]}),
        json!(true),
    );
    assert_eq!(with_policy.await?["currentIncidentStateId"], json!(CREATED));
    // Resolved from the start, it holds none of its monitors.
    let resolved = declare(json!({"currentIncidentStateId": RESOLVED}), json!(false)).await?;
    assert_eq!(resolved["holdsMonitors"], json!(false));
    Ok(())
}

/// `IncidentService.onBeforeCreate`: a private incident is on no status page and tells no
/// subscriber, and an incident is scoped to each status page it names once.
#[tokio::test]
async fn a_private_incident_tells_no_status_page_subscriber() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);

    let private = json!({
        "title": "Payroll leak",
        "incidentSeverityId": SEVERITY,
        "isPrivate": true,
        "isVisibleOnStatusPage": true,
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
        "statusPages": [{"_id": STATUS_PAGE}, STATUS_PAGE.to_uppercase()],
    });
    let created = create(&service, "Incident", private, &ada).await?;
    let incident = id(&created);
    assert_eq!(created["isVisibleOnStatusPage"], json!(false));
    assert_eq!(
        created["shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"],
        json!(false)
    );
    assert_eq!(
        created["subscriberNotificationStatusOnIncidentCreated"],
        json!("Skipped")
    );
    assert_eq!(
        created["subscriberNotificationStatusMessage"],
        json!("Notifications skipped as subscribers are not to be notified for this incident.")
    );
    assert_eq!(created["isScopedToStatusPages"], json!(true));
    let pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_all(&pool)
    .await?;
    assert_eq!(pages, [STATUS_PAGE]);
    let timeline = incident_timeline(&pool, &incident).await?;
    let first = timeline.first().map(|row| (row.2.clone(), row.3.clone()));
    assert_eq!(
        first,
        Some((
            Some("Skipped".to_string()),
            Some("Notifications skipped as subscribers are not to be notified for this incident state change.".to_string())
        ))
    );

    let public = json!({
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "isPrivate": "no",
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
    });
    let created = create(&service, "Incident", public, &ada).await?;
    assert_eq!(created.get("isVisibleOnStatusPage"), None);
    assert_eq!(
        created["subscriberNotificationStatusOnIncidentCreated"],
        json!("Pending")
    );
    Ok(())
}

/// `IncidentService.getStartingPostmortemStatusId`: an incident's postmortem starts completed
/// once it is published, a draft once it has a note, else not started - unless the create
/// picks a status.
#[tokio::test]
async fn an_incidents_postmortem_starts_where_its_note_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    for (postmortem, status) in [
        (json!({}), NOT_STARTED),
        (json!({"postmortemNote": "Disk filled up"}), DRAFT),
        (
            json!({"postmortemNote": "Disk filled up", "showPostmortemOnStatusPage": true}),
            COMPLETED,
        ),
        (
            json!({"postmortemNote": " \r\n ", "showPostmortemOnStatusPage": true}),
            NOT_STARTED,
        ),
        (json!({"postmortemStatusId": DRAFT}), DRAFT),
    ] {
        let mut data = postmortem.clone();
        data["title"] = json!("Checkout is down");
        data["incidentSeverityId"] = json!(SEVERITY);
        let created = create(&service, "Incident", data, &ada).await?;
        assert_eq!(created["postmortemStatusId"], json!(status), "{postmortem}");
    }
    Ok(())
}

/// `IncidentService.onCreateSuccess`: the roles a monitor's criteria give, and the owners a
/// create names, are added - each once, to members of the project, of the project's teams -
/// and told of it as OneUptime's own write asks.
#[tokio::test]
async fn a_monitor_hands_over_roles_and_owners_with_the_incident_it_opens() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let role = |user: &str, role: &str| json!({"userId": user, "roleId": role});
    let misc = json!({
        "monitorCreateAdditions": {
            "monitorName": "Checkout",
            "memberRoles": [
                role(USER_A, ROLE),
                role(USER_A, ROLE),
                role(USER_B, ROLE),
                role("not-an-id", ROLE),
                role(USER_A, ELSEWHERE_ROLE),
            ],
        },
        "ownerUsers": [{"_type": "ObjectID", "value": USER_A}, USER_B, USER_A],
        "ownerTeams": [{"_type": "ObjectID", "value": TEAM}, ELSEWHERE_TEAM],
        "notifyOwners": true,
    });
    let data = json!({
        "projectId": PROJECT,
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "isOwnerNotifiedOfResourceCreation": true,
    });
    let root = InteractionProps::root();
    let created = create_with_misc(&service, "Incident", data, misc, root).await?;
    let incident = id(&created);

    let members: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, [(USER_A.to_string(), ROLE.to_string())]);
    for (owner_table, owner_column, owner) in [
        ("IncidentOwnerUser", "userId", USER_A),
        ("IncidentOwnerTeam", "teamId", TEAM),
    ] {
        let sql = format!(
            r#"SELECT "{owner_column}"::text, "isOwnerNotified" FROM "{owner_table}" WHERE "incidentId" = $1::uuid"#
        );
        let owners: Vec<(String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&incident)
            .fetch_all(&pool)
            .await?;
        // Told of it by the notification job, as OneUptime's write asked.
        assert_eq!(owners, [(owner.to_string(), false)], "{owner_table}");
    }
    // Told already, it held no "Created" notification to let go.
    let told = column(
        &pool,
        "Incident",
        "isOwnerNotifiedOfResourceCreation",
        &incident,
    );
    assert_eq!(told.await?.as_deref(), Some("true"));

    // A monitor with no name hands over its roles all the same.
    let misc = json!({"monitorCreateAdditions": {"memberRoles": [role(USER_A, ROLE)]}});
    let data =
        json!({"projectId": PROJECT, "title": "Checkout is slow", "incidentSeverityId": SEVERITY});
    let root = InteractionProps::root();
    let created = create_with_misc(&service, "Incident", data, misc, root).await?;
    let members: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(id(&created))
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, [(USER_A.to_string(), ROLE.to_string())]);
    Ok(())
}

/// `OwnerRuleAssignment.addOwners` for a person's create: the owners they pick are added -
/// told of the incident by its "Created" notification, not as owners added - each once, and a
/// person may not hand over a monitor's roles.
#[tokio::test]
async fn the_owners_a_person_picks_are_added_once_the_incident_is_saved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let data = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let misc = json!({
        "ownerUsers": [USER_A, USER_B],
        // One team in two cases: its second row is refused by the owners' unique index.
        "ownerTeams": [TEAM, TEAM.to_uppercase(), ELSEWHERE_TEAM],
        "notifyOwners": true,
        "monitorCreateAdditions": {"memberRoles": [{"userId": USER_A, "roleId": ROLE}]},
    });
    let created = create_with_misc(&service, "Incident", data, misc, member(USER_A)).await?;
    let incident = id(&created);
    for (owner_table, owner_column, owner) in [
        ("IncidentOwnerUser", "userId", USER_A),
        ("IncidentOwnerTeam", "teamId", TEAM),
    ] {
        let sql = format!(
            r#"SELECT "{owner_column}"::text, "isOwnerNotified" FROM "{owner_table}" WHERE "incidentId" = $1::uuid"#
        );
        let owners: Vec<(String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&incident)
            .fetch_all(&pool)
            .await?;
        assert_eq!(owners, [(owner.to_string(), true)], "{owner_table}");
    }
    let roles: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "IncidentMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&pool)
    .await?;
    assert_eq!(roles, 0);
    Ok(())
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

/// How many incidents and alerts the project has, and the numbers it has handed out.
async fn records_and_numbers(pool: &PgPool) -> Result<(i64, i64, i64, i64), sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT (SELECT count(*) FROM "Incident"), (SELECT count(*) FROM "Alert"),
            COALESCE("incidentCounter", 0)::bigint, COALESCE("alertCounter", 0)::bigint
            FROM "Project" WHERE "_id" = '{PROJECT}'"#
    )))
    .fetch_one(pool)
    .await
}

/// `OwnerRuleAssignment.checkOwnersPickedOnCreate`, from `IncidentService.onBeforeCreate` and
/// `AlertService.onBeforeCreate`: an owner picked that the caller may not add refuses the
/// create before anything is saved or numbered - for want of the permission to add owners, or
/// where that permission reaches only the records the caller owns and the record is not one
/// its creator will own.
#[tokio::test]
async fn owners_a_caller_may_not_add_refuse_the_create() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let incident = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let alert = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
    let picked = json!({"ownerUsers": [USER_A]});
    let cases = [
        (
            "Incident",
            &incident,
            "CreateProjectIncident",
            "Incident",
            "You do not have permission to create incident user owners. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident User Owner.",
        ),
        (
            "Alert",
            &alert,
            "CreateAlert",
            "Alert",
            "You do not have permission to create alert user owners. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Alert Admin, Alert Member, Create Alert User Owner.",
        ),
    ];

    for (table_name, data, create, owner, expected_refusal) in cases {
        let before = records_and_numbers(&pool).await?;
        // One who may create the record but not add owners to it.
        let declarer = allowed(USER_A, create);
        assert_eq!(
            create_with_misc(&service, table_name, data.clone(), picked.clone(), declarer)
                .await
                .map(|_| ()),
            Err(DbError::NotAuthorized(expected_refusal.to_string())),
            "{table_name}"
        );

        // A key whose permission to add owners reaches only what it owns: it owns nothing it
        // creates.
        let mut add_owners = UserPermission::allow(format!("Create{owner}OwnerUser"))
            .with_scope(PermissionScope::Owned);
        add_owners.team_id = Some(TEAM.to_string());
        let grants = vec![UserPermission::allow(create), add_owners];
        let key = holding(None, grants.clone());
        assert_eq!(
            create_with_misc(&service, table_name, data.clone(), picked.clone(), key)
                .await
                .map(|_| ()),
            Err(DbError::NotAuthorized(format!(
                "Your access lets you add owners only to the {owner}s you or your teams own."
            ))),
            "{table_name}"
        );
        assert_eq!(records_and_numbers(&pool).await?, before, "{table_name}");

        // A person with the same grants is let through: what they create is one its creator
        // will own.
        let person = holding(Some(USER_A), grants);
        create_with_misc(&service, table_name, data.clone(), picked.clone(), person).await?;
    }
    Ok(())
}

/// The same, for a permission to add owners limited to labels: the record, not saved yet when its
/// owners are asked about, carries the labels it is created with. So the owners of one that
/// carries the label are added, and those of one that does not refuse its create.
#[tokio::test]
async fn owners_are_picked_by_the_labels_a_record_is_created_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1::uuid, 1, $2::uuid, 'Search', 'search', '#00FF00')"#,
    )
    .bind(UNUSED_LABEL)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let service = records(&pool)?;
    let picked = json!({"ownerUsers": [USER_A], "ownerTeams": [TEAM]});
    for (table_name, create, read, severity) in [
        (
            "Incident",
            "CreateProjectIncident",
            "ReadProjectIncident",
            json!({"incidentSeverityId": SEVERITY}),
        ),
        (
            "Alert",
            "CreateAlert",
            "ReadAlert",
            json!({"alertSeverityId": ALERT_SEVERITY}),
        ),
    ] {
        let labelled = |label: &str| {
            let mut data = severity.clone();
            data["title"] = json!("Checkout is down");
            data["labels"] = json!([label]);
            data
        };
        let declarer = || {
            let add = |kind: &str| {
                UserPermission::allow(format!("Create{table_name}Owner{kind}")).with_labels([LABEL])
            };
            let grants = vec![
                UserPermission::allow(create),
                UserPermission::allow(read),
                add("User"),
                add("Team"),
            ];
            // Not the person picked: the picked owners below are there because they were, and
            // the creator as the one who made it (Node's `autoOwnerOnCreate`, #14705).
            holding(Some(USER_B), grants)
        };
        let before = records_and_numbers(&pool).await?;
        let other = labelled(UNUSED_LABEL);
        assert_eq!(
            create_with_misc(&service, table_name, other, picked.clone(), declarer())
                .await
                .map(|_| ()),
            Err(DbError::NotAuthorized(format!(
                "Your access lets you create {table_name} User Owners only for records with one of these labels: Shop."
            ))),
            "{table_name}"
        );
        assert_eq!(records_and_numbers(&pool).await?, before, "{table_name}");

        let data = labelled(LABEL);
        let created =
            create_with_misc(&service, table_name, data, picked.clone(), declarer()).await?;
        let record = id(&created);
        let mut users = vec![USER_A.to_string(), USER_B.to_string()];
        users.sort();
        for (kind, owner_column, owners) in [
            ("User", "userId", users),
            ("Team", "teamId", vec![TEAM.to_string()]),
        ] {
            let owner_table = format!("{table_name}Owner{kind}");
            let record_column = format!("{}Id", table_name.to_lowercase());
            let sql = format!(
                r#"SELECT "{owner_column}"::text FROM "{owner_table}" WHERE "{record_column}" = $1::uuid ORDER BY 1"#
            );
            let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(&record)
                .fetch_all(&pool)
                .await?;
            assert_eq!(found, owners, "{owner_table}");
        }
    }
    Ok(())
}

/// What a create of an incident or an alert is refused with: no database to number it from, no
/// created state in its project, an episode written directly, no project at all.
#[tokio::test]
async fn incidents_and_alerts_are_refused_as_node_refuses_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let ada = member(USER_A);
    let incident = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let alert = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});

    let unnumbered = service(&pool)?;
    for (table_name, data) in [("Incident", incident.clone()), ("Alert", alert)] {
        match create(&unnumbered, table_name, data, &ada).await {
            Err(DbError::Database(message)) => assert_eq!(message, NO_POSTGRES_MESSAGE),
            other => return Err(format!("{table_name}: {other:?}").into()),
        }
    }

    let service = records(&pool)?;
    let root = InteractionProps::root();
    let elsewhere =
        json!({"projectId": ELSEWHERE, "title": "Down", "incidentSeverityId": ELSEWHERE_SEVERITY});
    assert_eq!(
        refusal(create(&service, "Incident", elsewhere, &root).await),
        "Created incident state not found for this project. Please add created incident state from settings."
    );
    let elsewhere = json!({"projectId": ELSEWHERE, "title": "Full", "alertSeverityId": ELSEWHERE_ALERT_SEVERITY});
    assert_eq!(
        refusal(create(&service, "Alert", elsewhere, &root).await),
        "Created alert state not found for this project. Please add created alert state from settings."
    );

    // A state of another project, as any record of another project.
    let mut elsewhere_state = incident.clone();
    elsewhere_state["currentIncidentStateId"] = json!(ELSEWHERE_STATE);
    let refused = refusal(create(&service, "Incident", elsewhere_state, &ada).await);
    assert!(
        refused.contains("references records that are not in this project"),
        "{refused}"
    );

    let mut in_episode = incident.clone();
    in_episode["incidentEpisodeId"] = json!(EPISODE);
    assert_eq!(
        refusal(create(&service, "Incident", in_episode, &root_in_project()).await),
        "incidentEpisodeId cannot be set directly. Add the incident to an episode, or remove it from one, through the episode's members (Incident Episode Member, /incident-episode-member): OneUptime sets the incident's episode from them."
    );
    assert_eq!(
        refusal(create(&service, "Incident", incident, &root).await),
        "ProjectId required to create incident."
    );
    Ok(())
}

/// The hooks of another crate that run before an alert's own: they give the alert its first
/// state, and make Ada an owner of it, before the alert's hooks get to either.
#[derive(Debug)]
struct WritesFirst;

#[async_trait]
impl ModelHooks for WritesFirst {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let root = root_in_project();
        let alert = id(&created);
        let state = created.get("currentAlertStateId").cloned();
        let row = json!({"alertId": alert, "alertStateId": state, "projectId": PROJECT});
        create(ctx.service, "AlertStateTimeline", row, &root).await?;
        let owner = json!({"alertId": alert, "userId": USER_A, "projectId": PROJECT});
        create(ctx.service, "AlertOwnerUser", owner, &root).await?;
        Ok(created)
    }
}

/// What a hook that ran first wrote is not written again: the alert's first state, and an
/// owner its create names.
#[tokio::test]
async fn what_a_hook_that_ran_first_wrote_is_not_written_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records_beneath(&pool, "Alert", Arc::new(WritesFirst))?;
    let data =
        json!({"projectId": PROJECT, "title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
    let misc = json!({"ownerUsers": [USER_A], "notifyOwners": true});
    let root = InteractionProps::root();
    let created = create_with_misc(&service, "Alert", data, misc, root).await?;
    let alert = id(&created);

    let timeline = alert_timeline(&pool, &alert).await?;
    let states: Vec<&str> = timeline.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(states, [ALERT_CREATED]);
    let owners: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "AlertOwnerUser" WHERE "alertId" = $1::uuid"#,
    )
    .bind(&alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(owners, [USER_A]);
    Ok(())
}

/// `IncidentService.assertCallerCanPickStatusPagesOnCreate`: the status pages a signed-in
/// declarer picks must be pages they can read, but for the pages of an incident template they
/// can read. A refused pick saves and numbers nothing; OneUptime picks any page. One who reads
/// status pages on some labels names no other page at all - a template's included: it is
/// refused like a page that does not exist before the hooks run, as every record a write names
/// that its writer may not read is (Node's `checkNamedLists`). The template's pages are for one
/// who reads no status page, whose pick is held to the project there.
#[tokio::test]
async fn the_status_pages_a_declarer_picks_are_pages_they_can_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let statements = [
        format!(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ('{LABELLED_PAGE}', 1, '{PROJECT}', 'Shop', 'shop'), ('{TEMPLATE_PAGE}', 1, '{PROJECT}', 'Database', 'database')"#
        ),
        format!(
            r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ('{LABELLED_PAGE}', '{LABEL}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentTemplateStatusPage" ("incidentTemplateId", "statusPageId") VALUES ('{TEMPLATE}', '{TEMPLATE_PAGE}')"#
        ),
        format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ('{UNUSED_LABEL}', 1, '{PROJECT}', 'Unused', 'unused', '#000000')"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = records(&pool)?;
    let picking = |pages: Value| json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY, "statusPages": pages});
    // One who declares incidents, reads the status pages labelled `LABEL` when `shop_pages`, and
    // holds `templates`.
    let declarer = |shop_pages: bool, templates: Option<UserPermission>| {
        let mut grants = vec![UserPermission::allow("CreateProjectIncident")];
        if shop_pages {
            let mut read = UserPermission::allow("ReadProjectStatusPage");
            read.label_ids = vec![LABEL.to_string()];
            grants.push(read);
        }
        grants.extend(templates);
        holding(Some(USER_A), grants)
    };
    let reads_templates = || Some(UserPermission::allow("ReadIncidentTemplate"));
    let reads_shop_pages = declarer(true, reads_templates());
    let reads_no_page = declarer(false, reads_templates());
    let mut unused_label = UserPermission::allow("ReadIncidentTemplate");
    unused_label.label_ids = vec![UNUSED_LABEL.to_string()];
    let unreadable = Err(DbError::NotAuthorized(unreadable_status_pages_message(
        "incident",
    )));

    // Pages they can read and none at all; for one who reads no status page, a template's page.
    for (pages, props) in [
        (json!([{"_id": LABELLED_PAGE}]), &reads_shop_pages),
        (json!([]), &reads_shop_pages),
        (json!([{"_id": TEMPLATE_PAGE}]), &reads_no_page),
    ] {
        create(&service, "Incident", picking(pages), props).await?;
    }
    let before = records_and_numbers(&pool).await?;
    // One who reads the pages of some labels names no other, a template's page included.
    for page in [STATUS_PAGE, TEMPLATE_PAGE] {
        let refused = create(
            &service,
            "Incident",
            picking(json!([{"_id": page}])),
            &reads_shop_pages,
        )
        .await;
        let not_theirs = format!("This incident references records that are not in this project: Status Pages \"{page}\". Please pick values from this project and try again.");
        assert_eq!(refused.map(drop), Err(DbError::BadData(not_theirs)));
    }
    // One who reads no status page picks no page but a template's they can read: refused, whether
    // they read the template it is on or not, or read templates at all.
    let cases = [
        (STATUS_PAGE, reads_no_page.clone()),
        (TEMPLATE_PAGE, declarer(false, Some(unused_label))),
        (TEMPLATE_PAGE, declarer(false, None)),
    ];
    for (page, props) in cases {
        let refused = create(
            &service,
            "Incident",
            picking(json!([{"_id": page}])),
            &props,
        )
        .await;
        assert_eq!(refused.map(drop), unreadable);
    }
    assert_eq!(records_and_numbers(&pool).await?, before);
    // OneUptime picks any page.
    let any = picking(json!([{"_id": STATUS_PAGE}]));
    create(&service, "Incident", any, &root_in_project()).await?;
    Ok(())
}

/// Wave 1 handoff (#14245): `Incident`'s record hook takes over the base hook's
/// `on_before_create` step so template defaults are applied first and then validated by
/// `ou_model_hooks::service_references::check_create_for_table` before burning an incident
/// number. A template referencing another project's severity is refused without incrementing
/// `incidentCounter`.
#[tokio::test]
async fn incident_template_cross_project_reference_is_refused_before_numbering() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let bad_template = "c9c9c9c9-0009-4000-8000-000000000009";
    sqlx::query(
        r#"INSERT INTO "IncidentTemplate" ("_id", "version", "projectId", "templateName", "templateDescription", "slug", "title", "incidentSeverityId")
           VALUES ($1::uuid, 1, $2::uuid, 'Bad template', 'Template with foreign severity', 'bad-template', 'From template', $3::uuid)"#,
    )
    .bind(bad_template)
    .bind(PROJECT)
    .bind(ELSEWHERE_SEVERITY)
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_service_reference_hooks(&mut hooks)?;
    let mut deps = IncidentsHookDeps::default();
    deps.postgres = Some(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );

    let before = records_and_numbers(&pool).await?;
    let payload = json!({
        "projectId": PROJECT,
        "createdIncidentTemplateId": bad_template,
    });
    let err = create(&service, "Incident", payload, &root_in_project())
        .await
        .err()
        .ok_or("expected template cross-project severity to be rejected")?;
    assert!(
        matches!(err, DbError::BadData(ref msg) if msg.contains("not in this project")),
        "expected cross-project reference error, got: {err:?}"
    );
    assert_eq!(
        records_and_numbers(&pool).await?,
        before,
        "refused create must not burn an incident number"
    );

    // Same layered hook registry succeeds when template references belong to the project.
    let ok_payload = json!({
        "projectId": PROJECT,
        "createdIncidentTemplateId": TEMPLATE,
    });
    let created = create(&service, "Incident", ok_payload, &root_in_project()).await?;
    assert_eq!(created.get("incidentNumber"), Some(&json!(40)));
    Ok(())
}

/// `#14332`: Incident creation validates `alertIdsToLink` / `acknowledgeAlertsToLink` /
/// `carryOverAlertOwners` in `on_before_create` (without burning incident numbers on
/// refusal) and executes alert linking, owner carry-over, and alert acknowledgement in
/// `on_create_success`.
#[test]
fn incident_create_alert_links_validation_and_ack_carry_over() -> TestResult {
    crate::common::on_a_deep_stack(incident_create_alert_links)
}

async fn incident_create_alert_links() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;

    // Seed an unacknowledged Alert with a user owner and team owner.
    let alert_row = create(
        &service,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "High error rate on checkout",
            "alertSeverityId": ALERT_SEVERITY,
        }),
        &root_in_project(),
    )
    .await?;
    let alert_id = id(&alert_row);
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("_id", "version", "projectId", "alertId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(&alert_id)
    .bind(USER_A)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerTeam" ("_id", "version", "projectId", "alertId", "teamId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(&alert_id)
    .bind(TEAM)
    .execute(&pool)
    .await?;

    let base_incident = || {
        json!({
            "projectId": PROJECT,
            "title": "Checkout incident from alert",
            "incidentSeverityId": SEVERITY,
        })
    };
    let before = records_and_numbers(&pool).await?;

    // Validation refusals must not burn an incident number.
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "alertIdsToLink": "not-an-array" }),
                root_in_project(),
            )
            .await
        ),
        "alertIdsToLink must be an array of alert ids."
    );
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "alertIdsToLink": [] }),
                root_in_project(),
            )
            .await
        ),
        "Please select at least one alert to link to the incident."
    );
    let too_many: Vec<String> = (0..51).map(|_| Uuid::new_v4().to_string()).collect();
    let cap_msg = refusal(
        create_with_misc(
            &service,
            "Incident",
            base_incident(),
            json!({ "alertIdsToLink": too_many }),
            root_in_project(),
        )
        .await,
    );
    assert!(
        cap_msg.contains("at most 50 alerts"),
        "expected 50-alert cap refusal, got: {cap_msg}"
    );
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "alertIdsToLink": ["not-a-uuid"] }),
                root_in_project(),
            )
            .await
        ),
        "alertIdsToLink must only contain alert ids."
    );
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "acknowledgeAlertsToLink": true }),
                root_in_project(),
            )
            .await
        ),
        "acknowledgeAlertsToLink requires alertIdsToLink."
    );

    // Caller without CreateAlertStateTimeline permission cannot acknowledge alerts on declare.
    let no_ack_props = holding(
        Some(USER_A),
        vec![
            UserPermission::allow("CreateProjectIncident"),
            UserPermission::allow("ReadProjectAlert"),
        ],
    );
    let denied = create_with_misc(
        &service,
        "Incident",
        base_incident(),
        json!({
            "alertIdsToLink": [&alert_id],
            "acknowledgeAlertsToLink": true,
        }),
        no_ack_props,
    )
    .await;
    assert!(
        matches!(denied, Err(DbError::NotAuthorized(_))),
        "expected NotAuthorized when caller lacks CreateAlertStateTimeline, got: {denied:?}"
    );
    assert_eq!(
        records_and_numbers(&pool).await?,
        before,
        "refused creates must not burn an incident number"
    );

    // Happy path: link alert, carry over user & team owners, and acknowledge alert.
    let created = create_with_misc(
        &service,
        "Incident",
        base_incident(),
        json!({
            "alertIdsToLink": [&alert_id],
            "acknowledgeAlertsToLink": true,
            "carryOverAlertOwners": true,
        }),
        root_in_project(),
    )
    .await?;
    let incident_id = id(&created);
    assert_eq!(created.get("incidentNumber"), Some(&json!(40)));

    let link_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentAlert" WHERE "incidentId" = $1::uuid AND "alertId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident_id)
    .bind(&alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(link_count, 1, "IncidentAlert link row must be created");

    let user_owner_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerUser" WHERE "incidentId" = $1::uuid AND "userId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident_id)
    .bind(USER_A)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        user_owner_count, 1,
        "AlertOwnerUser must carry over to IncidentOwnerUser"
    );

    let team_owner_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid AND "teamId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident_id)
    .bind(TEAM)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        team_owner_count, 1,
        "AlertOwnerTeam must carry over to IncidentOwnerTeam"
    );

    let alert_state = column(&pool, "Alert", "currentAlertStateId", &alert_id).await?;
    assert_eq!(
        alert_state.as_deref(),
        Some(ALERT_ACKNOWLEDGED),
        "linked alert must be moved to Acknowledged state"
    );

    let ack_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid AND "alertStateId" = $2::uuid AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(&alert_id)
    .bind(ALERT_ACKNOWLEDGED)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(
        ack_cause.as_deref(),
        Some("Acknowledged because Incident INC-40 was declared from this alert."),
        "expected declaration cause on AlertStateTimeline"
    );
    Ok(())
}

/// `ScheduledMaintenanceStateTimelineHooks`: forward-only transitions, neighbor stitching,
/// `ScheduledMaintenance.currentScheduledMaintenanceStateId` updates, skipped subscriber
/// notification status, sole-row delete refusal, and delete re-stitching + state restoration.
#[tokio::test]
async fn scheduled_maintenance_state_timeline_transitions_stitching_and_deletes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let svc = service(&pool)?;
    let ada = member(USER_A);

    let sm_scheduled = "d1d1d1d1-0001-4000-8000-000000000001";
    let sm_ongoing = "d1d1d1d1-0002-4000-8000-000000000002";
    let sm_ended = "d1d1d1d1-0003-4000-8000-000000000003";
    let sm_event = "d2d2d2d2-0001-4000-8000-000000000001";

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState")
           VALUES
           ($1::uuid, 1, $4::uuid, 'Scheduled', 'scheduled', '#000000', 1, true, false, false),
           ($2::uuid, 1, $4::uuid, 'Ongoing', 'ongoing', '#f59e0b', 2, false, true, false),
           ($3::uuid, 1, $4::uuid, 'Ended', 'ended', '#22c55e', 3, false, false, true)"#,
    )
    .bind(sm_scheduled)
    .bind(sm_ongoing)
    .bind(sm_ended)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "startsAt", "endsAt", "currentScheduledMaintenanceStateId")
           VALUES
           ($1::uuid, 1, $2::uuid, 'Database Migration', 'database-migration', '2026-12-20T00:00:00Z', '2026-12-20T02:00:00Z', $3::uuid)"#,
    )
    .bind(sm_event)
    .bind(PROJECT)
    .bind(sm_scheduled)
    .execute(&pool)
    .await?;

    let tl_table = find_table("ScheduledMaintenanceStateTimeline")
        .ok_or("ScheduledMaintenanceStateTimeline table")?;

    let t1 = "2026-12-20T00:00:00.000Z";
    let t2 = "2026-12-20T00:30:00.000Z";
    let t3 = "2026-12-20T01:00:00.000Z";
    let t4 = "2026-12-20T02:00:00.000Z";

    // 1. First row: sets isOwnerNotified = true and Skipped status when notify = false.
    let first = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_scheduled,
            "startsAt": t1,
            "shouldStatusPageSubscribersBeNotified": false,
        }),
        &ada,
    )
    .await?;
    let first_id = Uuid::parse_str(&id(&first))?;
    assert_eq!(first["isOwnerNotified"], json!(true));
    assert_eq!(first["subscriberNotificationStatus"], json!("Skipped"));
    assert_eq!(
        first["subscriberNotificationStatusMessage"],
        json!(
            "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change."
        )
    );

    // 2. Deleting the sole remaining state row is refused.
    let sole_del = svc
        .delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
        .await;
    assert_eq!(
        sole_del.err(),
        Some(DbError::BadData(
            "The event's only state can't be deleted: a maintenance event always has a state. To change it, add a new state."
                .to_string()
        ))
    );

    // 3. Repeating the same state is refused.
    let same_state = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_scheduled,
            "startsAt": t2,
        }),
        &ada,
    )
    .await;
    assert_eq!(
        refusal(same_state),
        "Scheduled Maintenance state cannot be same as previous state."
    );

    // 4. Transition to Ended at T3 stitches first.endsAt = T3 and updates event's current state.
    let ended = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_ended,
            "startsAt": t3,
        }),
        &ada,
    )
    .await?;
    let ended_id = Uuid::parse_str(&id(&ended))?;
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_ended)
    );

    // 5. Backward transition from Ended -> Ongoing at T4 > T3 is refused.
    let backward = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_ongoing,
            "startsAt": t4,
        }),
        &ada,
    )
    .await;
    assert_eq!(
        refusal(backward),
        "Scheduled Maintenance cannot transition to Ongoing state from Ended state because Ongoing is before Ended in the order of scheduled maintenance states."
    );

    // 6. Backdated middle insert (Ongoing at T2) stitches first.endsAt = T2, ongoing.endsAt = T3,
    //    and leaves ScheduledMaintenance.currentScheduledMaintenanceStateId at Ended.
    let ongoing = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceState": { "_id": sm_ongoing },
            "startsAt": t2,
        }),
        &ada,
    )
    .await?;
    let ongoing_id = Uuid::parse_str(&id(&ongoing))?;
    assert_eq!(
        ongoing["endsAt"].as_str().map(at).transpose()?,
        Some(at(t3)?)
    );

    let load_timeline = || {
        let pool = &pool;
        async move {
            sqlx::query_as::<_, (String, DateTime<Utc>, Option<DateTime<Utc>>)>(
                r#"SELECT "scheduledMaintenanceStateId"::text, "startsAt", "endsAt"
                   FROM "ScheduledMaintenanceStateTimeline"
                   WHERE "scheduledMaintenanceId" = $1::uuid AND "deletedAt" IS NULL
                   ORDER BY "startsAt""#,
            )
            .bind(sm_event)
            .fetch_all(pool)
            .await
        }
    };

    assert_eq!(
        load_timeline().await?,
        vec![
            (sm_scheduled.to_string(), at(t1)?, Some(at(t2)?)),
            (sm_ongoing.to_string(), at(t2)?, Some(at(t3)?)),
            (sm_ended.to_string(), at(t3)?, None),
        ]
    );
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_ended)
    );

    // 7. Deleting the middle row (Ongoing) re-stitches first.endsAt = T3; Ended remains current.
    assert_eq!(
        svc.delete_by(tl_table, DeleteBy::by_id(ongoing_id, ada.clone()))
            .await?,
        1
    );
    assert_eq!(
        load_timeline().await?,
        vec![
            (sm_scheduled.to_string(), at(t1)?, Some(at(t3)?)),
            (sm_ended.to_string(), at(t3)?, None),
        ]
    );
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_ended)
    );

    // 8. Deleting the latest row (Ended) clears first.endsAt to NULL and restores current state
    //    to Scheduled.
    assert_eq!(
        svc.delete_by(tl_table, DeleteBy::by_id(ended_id, ada))
            .await?,
        1
    );
    assert_eq!(
        load_timeline().await?,
        vec![(sm_scheduled.to_string(), at(t1)?, None)]
    );
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_scheduled)
    );

    Ok(())
}

/// `#14413`: Creating an `Incident`, `Alert`, `IncidentEpisode`, or `AlertEpisode` with an
/// on-call duty policy (directly attached OR matched by a project on-call rule) stamps
/// `onCallPoliciesStartedAt`, creates a real (`is_test_page = false`) `OnCallDutyPolicyExecutionLog`
/// row, and kicks off real Level 1 paging through `execute_pending_runs`.
#[tokio::test]
async fn creating_incidents_alerts_and_episodes_schedules_and_pages_real_on_call_policies(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;

    let policy_rule = "c7c7c7c7-0002-4000-8000-000000000002";
    let policy_observer = "c7c7c7c7-0003-4000-8000-000000000003";
    let esc_1 = Uuid::new_v4();
    let esc_2 = Uuid::new_v4();
    let esc_3 = Uuid::new_v4();
    let esc_u1 = Uuid::new_v4();
    let esc_u2 = Uuid::new_v4();
    let esc_u3 = Uuid::new_v4();

    // Seed two additional policies and a Level 1 escalation rule targeting USER_A on each policy.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug") VALUES
               ('{policy_rule}', 1, '{PROJECT}', 'Rule Policy', 'rule-policy'),
               ('{policy_observer}', 1, '{PROJECT}', 'Observer Policy', 'observer-policy');
           INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes") VALUES
               ('{esc_1}', 1, '{PROJECT}', '{POLICY}', 'Level 1', 1, 15),
               ('{esc_2}', 1, '{PROJECT}', '{policy_rule}', 'Level 1', 1, 15),
               ('{esc_3}', 1, '{PROJECT}', '{policy_observer}', 'Level 1', 1, 15);
           INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId") VALUES
               ('{esc_u1}', 1, '{PROJECT}', '{POLICY}', '{esc_1}', '{USER_A}'),
               ('{esc_u2}', 1, '{PROJECT}', '{policy_rule}', '{esc_2}', '{USER_A}'),
               ('{esc_u3}', 1, '{PROJECT}', '{policy_observer}', '{esc_3}', '{USER_A}');"#
    )))
    .execute(&pool)
    .await?;

    // Seed catch-all / filtered project On-Call Rules (including an Observers rule for Incidents).
    let inc_rule_id = Uuid::new_v4();
    let inc_obs_rule_id = Uuid::new_v4();
    let alert_rule_id = Uuid::new_v4();
    let inc_ep_rule_id = Uuid::new_v4();
    let alert_ep_rule_id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{inc_rule_id}', 1, '{PROJECT}', 'All Incidents', true, 'Right Away', 'Responders'),
                  ('{inc_obs_rule_id}', 1, '{PROJECT}', 'Observe Checkout', true, 'Right Away', 'Observers');
           UPDATE "IncidentOnCallRule" SET "incidentTitlePattern" = 'Checkout' WHERE "_id" = '{inc_obs_rule_id}';
           INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{inc_rule_id}', '{policy_rule}'),
                  ('{inc_obs_rule_id}', '{policy_observer}');

           INSERT INTO "AlertOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{alert_rule_id}', 1, '{PROJECT}', 'All Alerts', true, 'Right Away', 'Responders');
           INSERT INTO "AlertOnCallRuleOnCallDutyPolicy" ("alertOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{alert_rule_id}', '{policy_rule}');

           INSERT INTO "IncidentEpisodeOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{inc_ep_rule_id}', 1, '{PROJECT}', 'All Incident Episodes', true, 'Right Away', 'Responders');
           INSERT INTO "IncidentEpisodeOnCallRuleOnCallDutyPolicy" ("incidentEpisodeOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{inc_ep_rule_id}', '{policy_rule}');

           INSERT INTO "AlertEpisodeOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{alert_ep_rule_id}', 1, '{PROJECT}', 'All Alert Episodes', true, 'Right Away', 'Responders');
           INSERT INTO "AlertEpisodeOnCallRuleOnCallDutyPolicy" ("alertEpisodeOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{alert_ep_rule_id}', '{policy_rule}');"#
    )))
    .execute(&pool)
    .await?;

    let svc = records(&pool)?;
    let root = root_in_project();

    // 1. Open Incident with direct POLICY -> schedules POLICY (direct), policy_rule (rule), and policy_observer (observer).
    let inc = create(
        &svc,
        "Incident",
        json!({
            "projectId": PROJECT,
            "title": "Checkout DB unreachable",
            "incidentSeverityId": SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let inc_id = id(&inc);
    assert!(
        column(&pool, "Incident", "onCallPoliciesStartedAt", &inc_id)
            .await?
            .is_some(),
        "Incident.onCallPoliciesStartedAt must be stamped"
    );

    let inc_runs: Vec<(String, String, String, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType",
                  "testPageRecordKind", "isObserverPage"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(inc_runs.len(), 3);
    assert_eq!(
        inc_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                false
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                false
            ),
            (
                policy_observer.to_string(),
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                true
            ),
        ]
    );
    // Observer policy must NOT be attached to IncidentOnCallDutyPolicy; responder rule policy MUST be attached.
    let inc_attached: Vec<String> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId"::text FROM "IncidentOnCallDutyPolicy"
           WHERE "incidentId" = $1::uuid ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(inc_attached, vec![POLICY, policy_rule]);

    // 1b. Incident created ALREADY Acknowledged must NOT page on call.
    let ack_inc = create(
        &svc,
        "Incident",
        json!({
            "projectId": PROJECT,
            "title": "Already acknowledged incident",
            "incidentSeverityId": SEVERITY,
            "currentIncidentStateId": ACKNOWLEDGED,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let ack_inc_id = id(&ack_inc);
    let ack_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1::uuid"#,
    )
    .bind(&ack_inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ack_runs, 0, "acknowledged-at-create incident must not page");

    // 2. Open Alert with direct POLICY -> schedules POLICY + policy_rule.
    let alert = create(
        &svc,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "High CPU alert",
            "alertSeverityId": ALERT_SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let alert_id = id(&alert);
    assert!(column(&pool, "Alert", "onCallPoliciesStartedAt", &alert_id)
        .await?
        .is_some());
    let alert_runs: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType", "testPageRecordKind"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByAlertId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&alert_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        alert_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Alert Created".to_string(),
                None
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Alert Created".to_string(),
                None
            ),
        ]
    );

    // 3. Open IncidentEpisode with direct POLICY -> schedules POLICY + policy_rule.
    let inc_ep = create(
        &svc,
        "IncidentEpisode",
        json!({
            "projectId": PROJECT,
            "title": "Checkout Outage Episode",
            "incidentSeverityId": SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let inc_ep_id = id(&inc_ep);
    assert!(column(
        &pool,
        "IncidentEpisode",
        "onCallPoliciesStartedAt",
        &inc_ep_id
    )
    .await?
    .is_some());
    assert_eq!(
        column(
            &pool,
            "IncidentEpisode",
            "isOnCallPolicyExecuted",
            &inc_ep_id
        )
        .await?
        .as_deref(),
        Some("true")
    );
    let inc_ep_runs: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType", "testPageRecordKind"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&inc_ep_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        inc_ep_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Incident Episode Created".to_string(),
                None
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Incident Episode Created".to_string(),
                None
            ),
        ]
    );

    // 4. Open AlertEpisode with direct POLICY -> schedules POLICY + policy_rule.
    let alert_ep = create(
        &svc,
        "AlertEpisode",
        json!({
            "projectId": PROJECT,
            "title": "CPU Spike Episode",
            "alertSeverityId": ALERT_SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let alert_ep_id = id(&alert_ep);
    assert!(column(
        &pool,
        "AlertEpisode",
        "onCallPoliciesStartedAt",
        &alert_ep_id
    )
    .await?
    .is_some());
    assert_eq!(
        column(
            &pool,
            "AlertEpisode",
            "isOnCallPolicyExecuted",
            &alert_ep_id
        )
        .await?
        .as_deref(),
        Some("true")
    );
    let alert_ep_runs: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType", "testPageRecordKind"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByAlertEpisodeId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&alert_ep_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        alert_ep_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Alert Episode Created".to_string(),
                None
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Alert Episode Created".to_string(),
                None
            ),
        ]
    );

    // 5. Run `execute_pending_runs` (the worker job) -> promotes every Scheduled run and pages USER_A!
    let cache = LocalCacheBackend::new(128);
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None));
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(Arc::clone(
        &oncall_store,
    )));
    let msg_cfg = RunMessageConfig::default();
    let report = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: dispatcher.clone(),
            run_message_config: &msg_cfg,
        },
        Utc::now() + chrono::Duration::seconds(5),
        &|| false,
    )
    .await?;
    assert_eq!(
        report.advanced, 9,
        "all 9 scheduled runs (3 incident + 2 alert + 2 inc ep + 2 alert ep) must advance"
    );
    let sent = dispatcher.sent();
    assert!(
        sent.len() >= 4,
        "at least one real page dispatched per created record (incident, alert, inc ep, alert ep), got: {}",
        sent.len()
    );
    assert!(sent.iter().all(|msg| msg.target_id == USER_A));
    Ok(())
}

/// `#14406`: State timeline delete hooks for `IncidentStateTimeline`, `AlertStateTimeline`,
/// `IncidentEpisodeStateTimeline`, and `AlertEpisodeStateTimeline`: refuse deleting the sole
/// remaining row, re-stitch neighbor `endsAt`, restore `current*StateId`, and clear/restore
/// episode `resolvedAt`.
#[test]
fn state_timeline_delete_hooks_protect_sole_row_restitch_and_restore_all_four_tables() -> TestResult
{
    crate::common::on_a_deep_stack(state_timeline_delete_hooks)
}

async fn state_timeline_delete_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;

    let alert_resolved = "c2c2c2c2-0003-4000-8000-000000000003";
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1::uuid, 1, $2::uuid, 'Resolved', '#00FF00', 3, false, false, true)"#,
    )
    .bind(alert_resolved)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let svc = records(&pool)?;
    let ada = member(USER_A);
    let root = root_in_project();
    let t1 = "2026-12-20T00:00:00.000Z";
    let t2 = "2026-12-20T00:30:00.000Z";
    let t3 = "2026-12-20T01:00:00.000Z";

    // 1. IncidentStateTimeline
    {
        let inc = create(
            &svc,
            "Incident",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete incident",
                "incidentSeverityId": SEVERITY,
                "declaredAt": t1,
            }),
            &root,
        )
        .await?;
        let inc_id = id(&inc);
        let tl_table = find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid"#,
        )
        .bind(&inc_id)
        .fetch_one(&pool)
        .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::Incident).to_string()
            ))
        );

        let ack = create(
            &svc,
            "IncidentStateTimeline",
            json!({"projectId": PROJECT, "incidentId": inc_id, "incidentStateId": ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "IncidentStateTimeline",
            json!({"projectId": PROJECT, "incidentId": inc_id, "incidentStateId": RESOLVED, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;

        // Delete middle row (Acknowledged) -> re-stitches first.endsAt = t3, keeps Resolved.
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId"::text, "startsAt", "endsAt"
               FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&inc_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            vec![
                (CREATED.to_string(), at(t1)?, Some(at(t3)?)),
                (RESOLVED.to_string(), at(t3)?, None),
            ]
        );
        assert_eq!(
            column(&pool, "Incident", "currentIncidentStateId", &inc_id)
                .await?
                .as_deref(),
            Some(RESOLVED)
        );

        // Delete latest row (Resolved) -> clears first.endsAt and restores current state to CREATED.
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId"::text, "startsAt", "endsAt"
               FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&inc_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "Incident", "currentIncidentStateId", &inc_id)
                .await?
                .as_deref(),
            Some(CREATED)
        );
    }

    // 2. AlertStateTimeline
    {
        let alert = create(
            &svc,
            "Alert",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete alert",
                "alertSeverityId": ALERT_SEVERITY,
            }),
            &root,
        )
        .await?;
        let alert_id = id(&alert);
        let tl_table = find_table("AlertStateTimeline").ok_or("AlertStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid"#,
        )
        .bind(&alert_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(r#"UPDATE "AlertStateTimeline" SET "startsAt" = $2 WHERE "_id" = $1"#)
            .bind(first_id)
            .bind(at(t1)?)
            .execute(&pool)
            .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::Alert).to_string()
            ))
        );

        let ack = create(
            &svc,
            "AlertStateTimeline",
            json!({"projectId": PROJECT, "alertId": alert_id, "alertStateId": ALERT_ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "AlertStateTimeline",
            json!({"projectId": PROJECT, "alertId": alert_id, "alertStateId": alert_resolved, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "alertStateId"::text, "startsAt", "endsAt"
               FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&alert_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(ALERT_CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "Alert", "currentAlertStateId", &alert_id)
                .await?
                .as_deref(),
            Some(ALERT_CREATED)
        );
    }

    // 3. IncidentEpisodeStateTimeline
    {
        let ep = create(
            &svc,
            "IncidentEpisode",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete incident episode",
                "incidentSeverityId": SEVERITY,
                "declaredAt": t1,
            }),
            &root,
        )
        .await?;
        let ep_id = id(&ep);
        let tl_table =
            find_table("IncidentEpisodeStateTimeline").ok_or("IncidentEpisodeStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid"#,
        )
        .bind(&ep_id)
        .fetch_one(&pool)
        .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::IncidentEpisode).to_string()
            ))
        );

        let ack = create(
            &svc,
            "IncidentEpisodeStateTimeline",
            json!({"projectId": PROJECT, "incidentEpisodeId": ep_id, "incidentStateId": ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "IncidentEpisodeStateTimeline",
            json!({"projectId": PROJECT, "incidentEpisodeId": ep_id, "incidentStateId": RESOLVED, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;
        assert!(
            column(&pool, "IncidentEpisode", "resolvedAt", &ep_id)
                .await?
                .is_some(),
            "resolving episode must set resolvedAt"
        );

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId"::text, "startsAt", "endsAt"
               FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&ep_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "IncidentEpisode", "currentIncidentStateId", &ep_id)
                .await?
                .as_deref(),
            Some(CREATED)
        );
        assert_eq!(
            column(&pool, "IncidentEpisode", "resolvedAt", &ep_id).await?,
            None,
            "deleting resolved state row must clear episode resolvedAt"
        );
    }

    // 4. AlertEpisodeStateTimeline
    {
        let ep = create(
            &svc,
            "AlertEpisode",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete alert episode",
                "alertSeverityId": ALERT_SEVERITY,
            }),
            &root,
        )
        .await?;
        let ep_id = id(&ep);
        let tl_table =
            find_table("AlertEpisodeStateTimeline").ok_or("AlertEpisodeStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertEpisodeStateTimeline" WHERE "alertEpisodeId" = $1::uuid"#,
        )
        .bind(&ep_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(r#"UPDATE "AlertEpisodeStateTimeline" SET "startsAt" = $2 WHERE "_id" = $1"#)
            .bind(first_id)
            .bind(at(t1)?)
            .execute(&pool)
            .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::AlertEpisode).to_string()
            ))
        );

        let ack = create(
            &svc,
            "AlertEpisodeStateTimeline",
            json!({"projectId": PROJECT, "alertEpisodeId": ep_id, "alertStateId": ALERT_ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "AlertEpisodeStateTimeline",
            json!({"projectId": PROJECT, "alertEpisodeId": ep_id, "alertStateId": alert_resolved, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;
        assert!(
            column(&pool, "AlertEpisode", "resolvedAt", &ep_id)
                .await?
                .is_some(),
            "resolving alert episode must set resolvedAt"
        );

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "alertStateId"::text, "startsAt", "endsAt"
               FROM "AlertEpisodeStateTimeline" WHERE "alertEpisodeId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&ep_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(ALERT_CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "AlertEpisode", "currentAlertStateId", &ep_id)
                .await?
                .as_deref(),
            Some(ALERT_CREATED)
        );
        assert_eq!(
            column(&pool, "AlertEpisode", "resolvedAt", &ep_id).await?,
            None,
            "deleting resolved state row must clear alert episode resolvedAt"
        );
    }

    Ok(())
}

/// `#14443` Finding 8: updating `Incident.statusPages` recomputes `isScopedToStatusPages`,
/// strips direct client writes to `isScopedToStatusPages`, refuses adding status pages the
/// caller cannot read, and preserves hidden status pages already on the incident.
#[tokio::test]
async fn incident_update_recomputes_status_page_scope_and_enforces_read_access() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{LABELLED_PAGE}', 1, '{PROJECT}', 'Shop Page', 'shop-page');
           INSERT INTO "StatusPageLabel" ("statusPageId", "labelId")
           VALUES ('{LABELLED_PAGE}', '{LABEL}');"#
    )))
    .execute(&pool)
    .await?;

    let svc = records(&pool)?;
    let root = root_in_project();
    let incident_table = find_table("Incident").ok_or("Incident")?;

    // Editor who can edit incidents and read ONLY status pages carrying `LABEL` (`LABELLED_PAGE`).
    let mut read_shop_pages = UserPermission::allow("ReadProjectStatusPage");
    read_shop_pages.label_ids = vec![LABEL.to_string()];
    let editor = holding(
        Some(USER_A),
        vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("EditProjectIncident"),
            read_shop_pages,
        ],
    );

    // 1. Start with an unscoped incident (`isScopedToStatusPages == false`).
    let created = create(
        &svc,
        "Incident",
        json!({"projectId": PROJECT, "title": "API slowdown", "incidentSeverityId": SEVERITY}),
        &root,
    )
    .await?;
    let inc_id = id(&created);
    let inc_uuid = Uuid::parse_str(&inc_id)?;
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("false")
    );

    // 2. Trying to flip `isScopedToStatusPages` directly without writing `statusPages` is ignored.
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"isScopedToStatusPages": true, "title": "API slowdown updated"})),
        None,
        &editor,
    )
    .await?;
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("false")
    );

    // 3. Editor adds `LABELLED_PAGE` (readable) -> sets `isScopedToStatusPages = true`.
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": [{"_id": LABELLED_PAGE}]})),
        None,
        &editor,
    )
    .await?;
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("true")
    );

    // 4. Editor tries to add `STATUS_PAGE` (outside the labels they read status pages on) ->
    //    refused like a page that does not exist, as every record a write names that its writer
    //    may not read is (Node's `checkNamedLists`, before the hooks).
    let denied = svc
        .update_one_by_id(
            incident_table,
            inc_uuid,
            row(json!({"statusPages": [{"_id": LABELLED_PAGE}, {"_id": STATUS_PAGE}]})),
            None,
            &editor,
        )
        .await;
    assert_eq!(
        denied.err(),
        Some(DbError::BadData(format!(
            "This incident references records that are not in this project: Status Pages \"{STATUS_PAGE}\". Please pick values from this project and try again."
        )))
    );

    // 5. Root scopes the incident to BOTH `LABELLED_PAGE` and `STATUS_PAGE` (hidden from editor).
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": [{"_id": LABELLED_PAGE}, {"_id": STATUS_PAGE}]})),
        None,
        &root,
    )
    .await?;

    // 6. Editor sends `statusPages: []` (clearing what they can see) -> `STATUS_PAGE` is preserved
    //    and `isScopedToStatusPages` stays `true`!
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": []})),
        None,
        &editor,
    )
    .await?;
    let remaining_pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(remaining_pages, vec![STATUS_PAGE]);
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("true")
    );

    // 7. Root clears all status pages -> `IncidentStatusPage` is empty and `isScopedToStatusPages` becomes `false`.
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": []})),
        None,
        &root,
    )
    .await?;
    let cleared_pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(cleared_pages.is_empty());
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("false")
    );

    Ok(())
}

/// The on-call entries of the feed `table` keeps for its record `record_id`, oldest first:
/// what each says, and its colour.
async fn on_call_feed(
    pool: &PgPool,
    table: &str,
    record_column: &str,
    record_id: &str,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let event_column = format!("{}FeedEventType", &record_column[..record_column.len() - 2]);
    let sql = format!(
        r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "{table}"
           WHERE "{record_column}" = $1::uuid AND "{event_column}" = 'OnCallPolicy'
           ORDER BY "postedAt", "createdAt", "_id""#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await
}

/// `#15908`, Node's `OnCallDutyPolicyExecutionLogService.onCreateSuccess` and
/// `onUpdateSuccess`: an incident's and an alert's policy run says in the record's feed that it
/// started paging as it is created, and how it ended once its record is handled - once each, in
/// Node's words and colours - while paging in between is no news of its own.
#[test]
fn an_on_call_runs_start_and_ending_are_told_once_each_in_its_records_feed() -> TestResult {
    crate::common::on_a_deep_stack(runs_tell_their_records_feed)
}

async fn runs_tell_their_records_feed() -> TestResult {
    const YELLOW: &str = "#ffbf53";
    const GREEN: &str = "#22c55e";
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let (level, level_user) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ('{level}', 1, '{PROJECT}', '{POLICY}', 'Level 1', 1, 15);
           INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ('{level_user}', 1, '{PROJECT}', '{POLICY}', '{level}', '{USER_A}');"#
    )))
    .execute(&pool)
    .await?;
    let svc = records(&pool)?;
    let root = root_in_project();
    let policy =
        format!("[Primary](http://localhost/dashboard/{PROJECT}/on-call-duty/policies/{POLICY})");
    let started = (
        format!("On-call policy **{policy}** started paging."),
        YELLOW.to_string(),
    );

    // Each record starts its policy as it is created: the run says it started paging.
    let incident = id(&create(
        &svc,
        "Incident",
        json!({
            "projectId": PROJECT,
            "title": "Checkout down",
            "incidentSeverityId": SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?);
    let alert = id(&create(
        &svc,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "High CPU",
            "alertSeverityId": ALERT_SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?);
    assert_eq!(
        on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?,
        vec![started.clone()]
    );
    assert_eq!(
        on_call_feed(&pool, "AlertFeed", "alertId", &alert).await?,
        vec![started.clone()]
    );

    // The worker pages both runs, through a store that tells the record's feed of each run it
    // writes: paging says nothing more of the run itself.
    let cache = LocalCacheBackend::new(128);
    let oncall_store: Arc<dyn OnCallStore> = Arc::new(
        PgOnCallStore::new(pool.clone(), String::new(), None).with_paging_feed(PagingFeed::new(
            pool.clone(),
            Arc::new(records(&pool)?),
            DashboardUrl::default(),
        )),
    );
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(Arc::clone(
        &oncall_store,
    )));
    let msg_cfg = RunMessageConfig::default();
    let tick = || async {
        execute_pending_runs(
            ExecutePendingDeps {
                pool: &pool,
                cache: &cache,
                oncall_store: Arc::clone(&oncall_store),
                dispatcher: dispatcher.clone(),
                run_message_config: &msg_cfg,
            },
            Utc::now() + chrono::Duration::seconds(5),
            &|| false,
        )
        .await
    };
    assert_eq!(tick().await?.advanced, 2);
    let runs: Vec<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1::uuid OR "triggeredByAlertId" = $2::uuid"#,
    )
    .bind(&incident)
    .bind(&alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(runs, vec!["Executing".to_string(), "Executing".to_string()]);
    let paging_entries = |feed: Vec<(String, String)>| {
        feed.into_iter()
            .filter(|(markdown, _)| !markdown.contains(" is paging "))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        paging_entries(on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?),
        vec![started.clone()]
    );

    // The incident is resolved and the alert acknowledged, through their timelines: each run
    // stops, and says why.
    create(
        &svc,
        "IncidentStateTimeline",
        json!({"projectId": PROJECT, "incidentId": incident, "incidentStateId": RESOLVED}),
        &root,
    )
    .await?;
    create(
        &svc,
        "AlertStateTimeline",
        json!({"projectId": PROJECT, "alertId": alert, "alertStateId": ALERT_ACKNOWLEDGED}),
        &root,
    )
    .await?;
    let stopped = |noun: &str| {
        (
            format!(
                "On-call policy **{policy}** stopped paging because the {noun} is acknowledged or resolved."
            ),
            GREEN.to_string(),
        )
    };
    assert_eq!(
        paging_entries(on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?),
        vec![started.clone(), stopped("incident")]
    );
    assert_eq!(
        paging_entries(on_call_feed(&pool, "AlertFeed", "alertId", &alert).await?),
        vec![started.clone(), stopped("alert")]
    );

    // The worker's next minute finds nothing left to end: each was told once.
    assert_eq!(tick().await?.ended, 0);
    assert_eq!(
        paging_entries(on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?),
        vec![started.clone(), stopped("incident")]
    );
    assert_eq!(
        paging_entries(on_call_feed(&pool, "AlertFeed", "alertId", &alert).await?),
        vec![started, stopped("alert")]
    );
    Ok(())
}
