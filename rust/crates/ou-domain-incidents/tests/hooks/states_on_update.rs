//! A record's current state written by an update (#14949): an incident's, an alert's, an
//! episode's or a maintenance event's, as Node's API took it from whoever may update the
//! record. The move is held to the rule of the record's state timeline before anything is
//! written, refused in the timeline's words, and once the update is saved it is recorded on the
//! timeline as any other change of state is: the record is in the state, its owners are to be
//! told, its feed says why, and writing the state it is in already records nothing.

use crate::common::{member, row, service_with, TestResult, PROJECT, USER_A};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgService, PlanType, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    IncidentsHookDeps, STATE_CHANGED_WITH_ALERT, STATE_CHANGED_WITH_EPISODE,
    STATE_CHANGED_WITH_INCIDENT,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const IDENTIFIED: &str = "e1e1e1e1-0001-4000-8000-000000000001";
const INVESTIGATING: &str = "e1e1e1e1-0002-4000-8000-000000000002";
const ACKNOWLEDGED: &str = "e1e1e1e1-0003-4000-8000-000000000003";
const RESOLVED: &str = "e1e1e1e1-0004-4000-8000-000000000004";
const ALERT_IDENTIFIED: &str = "e2e2e2e2-0001-4000-8000-000000000001";
const ALERT_ACKNOWLEDGED: &str = "e2e2e2e2-0002-4000-8000-000000000002";
const SEVERITY: &str = "e3e3e3e3-0001-4000-8000-000000000001";
const ALERT_SEVERITY: &str = "e3e3e3e3-0002-4000-8000-000000000002";
const SCHEDULED: &str = "e4e4e4e4-0001-4000-8000-000000000001";
const ONGOING: &str = "e4e4e4e4-0002-4000-8000-000000000002";
const EVENT: &str = "e5e5e5e5-0001-4000-8000-000000000001";
const KEY: &str = "e9e9e9e9-0001-4000-8000-000000000001";

/// The project's incident, alert and maintenance states, top of each list first, and a
/// severity of each kind.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
                ('{IDENTIFIED}', 1, '{PROJECT}', 'Identified', 'identified', '#FF0000', 1, true, false, false),
                ('{INVESTIGATING}', 1, '{PROJECT}', 'Investigating', 'investigating', '#FF8800', 2, false, false, false),
                ('{ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', 'acknowledged', '#FFFF00', 3, false, true, false),
                ('{RESOLVED}', 1, '{PROJECT}', 'Resolved', 'resolved', '#00FF00', 4, false, false, true)"#
        ),
        format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
                ('{ALERT_IDENTIFIED}', 1, '{PROJECT}', 'Identified', '#FF0000', 1, true, false, false),
                ('{ALERT_ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', '#FFFF00', 2, false, true, false)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
                ('{SEVERITY}', 1, '{PROJECT}', 'Sev 1', 'sev-1', '#FF0000', 1)"#
        ),
        format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
                ('{ALERT_SEVERITY}', 1, '{PROJECT}', 'High', 'high', '#FF0000', 1)"#
        ),
        format!(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState") VALUES
                ('{SCHEDULED}', 1, '{PROJECT}', 'Scheduled', 'scheduled', '#000000', 1, true, false, false),
                ('{ONGOING}', 1, '{PROJECT}', 'Ongoing', 'ongoing', '#f59e0b', 2, false, true, false)"#
        ),
        format!(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "startsAt", "endsAt", "currentScheduledMaintenanceStateId") VALUES
                ('{EVENT}', 1, '{PROJECT}', 'Database migration', 'database-migration', '2026-12-20T00:00:00Z', '2026-12-20T02:00:00Z', '{SCHEDULED}')"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" ("projectId", "userId", "hasAcceptedInvitation", "version") VALUES ('{PROJECT}', '{USER_A}', true, 1)"#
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

/// The project's API key "Deploy pipeline", holding `permissions` in it, as the API's
/// authentication hands it to the service.
fn api_key(permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_api_key(PROJECT, KEY, Some("Deploy pipeline"));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: ["Public", "User", "CurrentUser", "AuthenticatedRequest"]
            .map(String::from)
            .to_vec(),
    });
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|permission| UserPermission::allow(*permission))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Creates a record of `table_name` by `props`, answering its id.
async fn create(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<String, Box<dyn std::error::Error>> {
    let table = find_table(table_name).ok_or(table_name.to_string())?;
    let created = service.create(table, row(data), props, vec![]).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(id.unwrap_or_default().to_string())
}

/// Updates the record of `table_name` with `id` by `props`, as `PUT /api/<path>/<id>` does.
async fn update(
    service: &PgService,
    table_name: &str,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let table = find_table(table_name).ok_or_else(|| DbError::Database(table_name.into()))?;
    let query = row(json!({ "_id": id }));
    service
        .update_one_by(table, query, row(data), props)
        .await?;
    Ok(())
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

/// A row of a state timeline: its state, whether its owners are told, why it changed, when it
/// starts and when it ends.
type Row = (
    String,
    Option<bool>,
    Option<String>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

/// The state timeline `timeline` of the record `id` names in `record_column`, in order. A
/// maintenance event's timeline says no cause.
async fn timeline(
    pool: &PgPool,
    timeline: &str,
    (record_column, state_column): (&str, &str),
    id: &str,
) -> Result<Vec<Row>, sqlx::Error> {
    let cause = match timeline {
        "ScheduledMaintenanceStateTimeline" => "NULL::text",
        _ => r#""rootCause""#,
    };
    let sql = format!(
        r#"SELECT "{state_column}"::text, "isOwnerNotified", {cause}, "startsAt", "endsAt"
           FROM "{timeline}" WHERE "{record_column}" = $1::uuid ORDER BY "startsAt", "createdAt""#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_all(pool)
        .await
}

/// The states of `rows`, in order.
fn states(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|row| row.0.as_str()).collect()
}

/// `IncidentService.onBeforeUpdate` and `onUpdateSuccess`: an API key that may edit incidents
/// moves an incident on by writing its state. The move is a new row of its timeline, which
/// ends the row before it, says why, is to tell its owners and status page subscribers, and
/// names the key in the incident's feed. A move back up the list is refused in the timeline's
/// words before anything is written; the state the incident is in already records nothing.
#[tokio::test]
async fn an_update_that_writes_an_incidents_state_moves_it_through_its_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let declared = json!({
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "declaredAt": "2026-01-01T10:00:00.000Z",
    });
    let incident = create(&service, "Incident", declared, &ada).await?;
    let key = api_key(&["ReadProjectIncident", "EditProjectIncident"]);
    let state_of = || column(&pool, "Incident", "currentIncidentStateId", &incident);
    // The incident's feed entries of its changes of state, the first first: who made each, and
    // why.
    let told = || {
        sqlx::query_as::<_, (Option<String>, Option<String>)>(
            r#"SELECT "apiKeyName", "moreInformationInMarkdown" FROM "IncidentFeed"
               WHERE "incidentId" = $1::uuid AND "incidentFeedEventType" = 'IncidentStateChanged'
               ORDER BY "createdAt""#,
        )
        .bind(&incident)
        .fetch_all(&pool)
    };
    let told_before = told().await?.len();
    let rows = || {
        timeline(
            &pool,
            "IncidentStateTimeline",
            ("incidentId", "incidentStateId"),
            &incident,
        )
    };

    let acknowledged = json!({ "currentIncidentStateId": ACKNOWLEDGED });
    update(&service, "Incident", &incident, acknowledged, &key).await?;
    assert_eq!(state_of().await?.as_deref(), Some(ACKNOWLEDGED));
    let moved = rows().await?;
    assert_eq!(states(&moved), [IDENTIFIED, ACKNOWLEDGED]);
    assert_eq!(moved[0].4, Some(moved[1].3));
    assert_eq!(moved[1].1, Some(false));
    assert_eq!(moved[1].2.as_deref(), Some(STATE_CHANGED_WITH_INCIDENT));
    assert_eq!(moved[1].4, None);
    let subscribers: (Option<bool>, Option<String>) = sqlx::query_as(
        r#"SELECT "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus"
           FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid AND "incidentStateId" = $2::uuid"#,
    )
    .bind(&incident)
    .bind(ACKNOWLEDGED)
    .fetch_one(&pool)
    .await?;
    assert_eq!(subscribers, (Some(true), Some("Pending".to_string())));
    let entries = told().await?;
    assert_eq!(entries.len(), told_before + 1, "{entries:?}");
    let (by_key, why) = entries.last().cloned().unwrap_or_default();
    assert_eq!(by_key.as_deref(), Some("Deploy pipeline"), "{entries:?}");
    assert!(
        why.is_some_and(|more| more.contains(STATE_CHANGED_WITH_INCIDENT)),
        "{entries:?}"
    );

    // Back up the list: refused before anything is written.
    let back = json!({ "currentIncidentStateId": INVESTIGATING });
    assert_eq!(
        refusal(update(&service, "Incident", &incident, back, &key).await),
        "Incident cannot transition to Investigating state from Acknowledged state because Investigating is before Acknowledged in the order of incident states."
    );
    assert_eq!(state_of().await?.as_deref(), Some(ACKNOWLEDGED));
    assert_eq!(rows().await?.len(), 2);

    // The state it is in already, by its relation: nothing is recorded.
    let again = json!({ "currentIncidentState": { "_id": ACKNOWLEDGED } });
    update(&service, "Incident", &incident, again, &ada).await?;
    assert_eq!(rows().await?.len(), 2);

    // A person resolves it the same way.
    let resolved = json!({ "currentIncidentStateId": RESOLVED });
    update(&service, "Incident", &incident, resolved, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(RESOLVED));
    assert_eq!(states(&rows().await?), [IDENTIFIED, ACKNOWLEDGED, RESOLVED]);
    Ok(())
}

/// `AlertService.onBeforeUpdate` and `onUpdateSuccess`: an alert moved on by an update is
/// moved on its timeline, its owners to be told; never back up its list.
#[tokio::test]
async fn an_update_that_writes_an_alerts_state_moves_it_through_its_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let data = json!({ "title": "Disk full", "alertSeverityId": ALERT_SEVERITY });
    let alert = create(&service, "Alert", data, &ada).await?;
    let key = api_key(&["ReadAlert", "EditAlert"]);
    let rows = || {
        timeline(
            &pool,
            "AlertStateTimeline",
            ("alertId", "alertStateId"),
            &alert,
        )
    };

    let acknowledged = json!({ "currentAlertStateId": ALERT_ACKNOWLEDGED });
    update(&service, "Alert", &alert, acknowledged, &key).await?;
    let current = column(&pool, "Alert", "currentAlertStateId", &alert).await?;
    assert_eq!(current.as_deref(), Some(ALERT_ACKNOWLEDGED));
    let moved = rows().await?;
    assert_eq!(states(&moved), [ALERT_IDENTIFIED, ALERT_ACKNOWLEDGED]);
    assert_eq!(moved[0].4, Some(moved[1].3));
    assert_eq!(moved[1].1, Some(false));
    assert_eq!(moved[1].2.as_deref(), Some(STATE_CHANGED_WITH_ALERT));

    let back = json!({ "currentAlertStateId": ALERT_IDENTIFIED });
    assert_eq!(
        refusal(update(&service, "Alert", &alert, back, &key).await),
        "Alert cannot transition to Identified state from Acknowledged state because Identified is before Acknowledged in the order of alert states."
    );
    assert_eq!(rows().await?.len(), 2);
    Ok(())
}

/// `IncidentEpisodeService` and `AlertEpisodeService`: an episode's state written by an update
/// is a change of the episode's state on its timeline, saying why; never back up its list, in
/// the words of an episode's.
#[tokio::test]
async fn an_update_that_writes_an_episodes_state_moves_it_through_its_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let cases = [
        (
            "IncidentEpisode",
            "IncidentEpisodeStateTimeline",
            ("incidentEpisodeId", "incidentStateId"),
            "currentIncidentStateId",
            (IDENTIFIED, ACKNOWLEDGED),
            "Episode cannot transition to Identified state from Acknowledged state because Identified is before Acknowledged in the order of incident states.",
        ),
        (
            "AlertEpisode",
            "AlertEpisodeStateTimeline",
            ("alertEpisodeId", "alertStateId"),
            "currentAlertStateId",
            (ALERT_IDENTIFIED, ALERT_ACKNOWLEDGED),
            "Episode cannot transition to Identified state from Acknowledged state because Identified is before Acknowledged in the order of alert states.",
        ),
    ];
    for (table, timeline_table, columns, state_column, (first, next), back_refusal) in cases {
        let episode = create(&service, table, json!({ "title": "Checkout" }), &ada).await?;
        let rows = || timeline(&pool, timeline_table, columns, &episode);
        assert_eq!(states(&rows().await?), [first], "{table}");

        update(
            &service,
            table,
            &episode,
            json!({ state_column: next }),
            &ada,
        )
        .await?;
        let current = column(&pool, table, state_column, &episode).await?;
        assert_eq!(current.as_deref(), Some(next), "{table}");
        let moved = rows().await?;
        assert_eq!(states(&moved), [first, next], "{table}");
        assert_eq!(moved[1].1, Some(false), "{table}");
        assert_eq!(
            moved[1].2.as_deref(),
            Some(STATE_CHANGED_WITH_EPISODE),
            "{table}"
        );

        let back = json!({ state_column: first });
        assert_eq!(
            refusal(update(&service, table, &episode, back, &ada).await),
            back_refusal
        );
        assert_eq!(rows().await?.len(), 2, "{table}");
    }
    Ok(())
}

/// `ScheduledMaintenanceService.onBeforeUpdate` and `onUpdateSuccess`: a maintenance event's
/// state written by an update is a change of its state on its timeline, its owners and its
/// status pages' subscribers to be told; never back up its list.
#[tokio::test]
async fn an_update_that_writes_a_maintenance_events_state_moves_it_through_its_timeline(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let first = json!({
        "projectId": PROJECT,
        "scheduledMaintenanceId": EVENT,
        "scheduledMaintenanceStateId": SCHEDULED,
        "startsAt": "2026-12-01T00:00:00.000Z",
    });
    create(&service, "ScheduledMaintenanceStateTimeline", first, &ada).await?;
    let columns = ("scheduledMaintenanceId", "scheduledMaintenanceStateId");
    let rows = || timeline(&pool, "ScheduledMaintenanceStateTimeline", columns, EVENT);

    let ongoing = json!({ "currentScheduledMaintenanceStateId": ONGOING });
    update(&service, "ScheduledMaintenance", EVENT, ongoing, &ada).await?;
    let current = column(
        &pool,
        "ScheduledMaintenance",
        "currentScheduledMaintenanceStateId",
        EVENT,
    );
    assert_eq!(current.await?.as_deref(), Some(ONGOING));
    let moved = rows().await?;
    assert_eq!(states(&moved), [SCHEDULED, ONGOING]);
    assert_eq!(moved[0].4, Some(moved[1].3));
    assert_eq!(moved[1].1, Some(false));
    assert_eq!(moved[1].2, None);
    let subscribers: (Option<bool>, Option<String>) = sqlx::query_as(
        r#"SELECT "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus"
           FROM "ScheduledMaintenanceStateTimeline"
           WHERE "scheduledMaintenanceId" = $1::uuid AND "scheduledMaintenanceStateId" = $2::uuid"#,
    )
    .bind(EVENT)
    .bind(ONGOING)
    .fetch_one(&pool)
    .await?;
    assert_eq!(subscribers, (Some(true), Some("Pending".to_string())));
    // Its feed says that it moved, once.
    let told: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ScheduledMaintenanceFeed"
           WHERE "scheduledMaintenanceId" = $1::uuid
             AND "scheduledMaintenanceFeedEventType" = 'ScheduledMaintenanceStateChanged'
             AND "feedInfoInMarkdown" LIKE '%Ongoing%'"#,
    )
    .bind(EVENT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(told, 1);

    let back = json!({ "currentScheduledMaintenanceStateId": SCHEDULED });
    assert_eq!(
        refusal(update(&service, "ScheduledMaintenance", EVENT, back, &ada).await),
        "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states."
    );
    assert_eq!(rows().await?.len(), 2);
    Ok(())
}

/// What OneUptime writes itself is not asked, and records nothing of its own: the state its
/// timeline's latest row holds, which it puts back when the row a move made is deleted - back
/// up the list - and which the timeline holds already.
#[tokio::test]
async fn oneuptimes_own_write_of_a_state_is_not_asked_and_records_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let declared = json!({ "title": "Checkout is down", "incidentSeverityId": SEVERITY });
    let incident = create(&service, "Incident", declared, &ada).await?;
    let acknowledged = json!({ "currentIncidentStateId": ACKNOWLEDGED });
    update(&service, "Incident", &incident, acknowledged, &ada).await?;
    let made: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1::uuid AND "incidentStateId" = $2::uuid"#,
    )
    .bind(&incident)
    .bind(ACKNOWLEDGED)
    .fetch_one(&pool)
    .await?;
    let timelines = find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline")?;
    let delete = DeleteBy::by_id(Uuid::parse_str(&made)?, ada.clone());
    service.delete_by(timelines, delete).await?;

    let current = column(&pool, "Incident", "currentIncidentStateId", &incident).await?;
    assert_eq!(current.as_deref(), Some(IDENTIFIED));
    let rows = timeline(
        &pool,
        "IncidentStateTimeline",
        ("incidentId", "incidentStateId"),
        &incident,
    )
    .await?;
    assert_eq!(states(&rows), [IDENTIFIED]);
    assert_eq!(rows[0].4, None);
    Ok(())
}

/// #21653 (1): when a record already has a later-dated state timeline entry (`startsAt > now`),
/// an update trying to move its `current*StateId` past that future entry must be refused BEFORE
/// mutating the record's current state column.
#[tokio::test]
async fn update_refused_by_later_dated_timeline_entry_leaves_state_unchanged() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);

    // Add a 5th incident state (Closed, order 5) and 3rd/4th alert states (Resolved/Closed).
    let inc_closed = "e1e1e1e1-0005-4000-8000-000000000005";
    let alert_resolved = "e2e2e2e2-0003-4000-8000-000000000003";
    let alert_closed = "e2e2e2e2-0004-4000-8000-000000000004";
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1::uuid, 1, $2::uuid, 'Closed', 'closed', '#111111', 5, false, false, true)"#,
    )
    .bind(inc_closed)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES
             ($1::uuid, 1, $3::uuid, 'Resolved', '#00FF00', 3, false, false, true),
             ($2::uuid, 1, $3::uuid, 'Closed', '#111111', 4, false, false, true)"#,
    )
    .bind(alert_resolved)
    .bind(alert_closed)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let future = (Utc::now() + Duration::hours(20)).to_rfc3339();

    // 1. Incident: Identified -> future Resolved -> PUT Closed must refuse AND keep Resolved.
    let incident = create(
        &service,
        "Incident",
        json!({ "title": "Future timeline incident", "incidentSeverityId": SEVERITY }),
        &ada,
    )
    .await?;
    create(
        &service,
        "IncidentStateTimeline",
        json!({ "incidentId": incident, "incidentStateId": RESOLVED, "startsAt": future }),
        &ada,
    )
    .await?;
    assert_eq!(
        column(&pool, "Incident", "currentIncidentStateId", &incident)
            .await?
            .as_deref(),
        Some(RESOLVED)
    );
    let err = refusal(
        update(
            &service,
            "Incident",
            &incident,
            json!({ "currentIncidentStateId": inc_closed }),
            &ada,
        )
        .await,
    );
    assert!(
        err.contains("cannot transition to Resolved state from Closed state"),
        "unexpected refusal: {err}"
    );
    assert_eq!(
        column(&pool, "Incident", "currentIncidentStateId", &incident)
            .await?
            .as_deref(),
        Some(RESOLVED),
        "refused update must leave currentIncidentStateId unchanged"
    );
    let inc_rows = timeline(
        &pool,
        "IncidentStateTimeline",
        ("incidentId", "incidentStateId"),
        &incident,
    )
    .await?;
    assert_eq!(states(&inc_rows), [IDENTIFIED, RESOLVED]);

    // 2. Alert: Identified -> future Resolved -> PUT Closed must refuse AND keep Resolved.
    let alert = create(
        &service,
        "Alert",
        json!({ "title": "Future timeline alert", "alertSeverityId": ALERT_SEVERITY }),
        &ada,
    )
    .await?;
    create(
        &service,
        "AlertStateTimeline",
        json!({ "alertId": alert, "alertStateId": alert_resolved, "startsAt": future }),
        &ada,
    )
    .await?;
    assert_eq!(
        column(&pool, "Alert", "currentAlertStateId", &alert)
            .await?
            .as_deref(),
        Some(alert_resolved)
    );
    let err = refusal(
        update(
            &service,
            "Alert",
            &alert,
            json!({ "currentAlertStateId": alert_closed }),
            &ada,
        )
        .await,
    );
    assert!(
        err.contains("cannot transition to Resolved state from Closed state"),
        "unexpected refusal: {err}"
    );
    assert_eq!(
        column(&pool, "Alert", "currentAlertStateId", &alert)
            .await?
            .as_deref(),
        Some(alert_resolved),
        "refused update must leave currentAlertStateId unchanged"
    );
    let alert_rows = timeline(
        &pool,
        "AlertStateTimeline",
        ("alertId", "alertStateId"),
        &alert,
    )
    .await?;
    assert_eq!(states(&alert_rows), [ALERT_IDENTIFIED, alert_resolved]);
    Ok(())
}
