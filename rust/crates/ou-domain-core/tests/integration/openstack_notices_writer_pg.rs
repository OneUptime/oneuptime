//! Live PostgreSQL tests of the writing down of OpenStack project notices (#15407), through the
//! records' own hooks:
//! - an incident on a hypervisor: who is told (the project that runs instances there and has an
//!   address turned on, once however many times it is configured), what each notice says of what
//!   the project holds there, and the feed line saying who is and is not told; written by the job
//!   that the incident is made with, and only once however often that runs;
//! - a private incident, one only of disabled workers, and one on no cloud tell nobody;
//! - a maintenance event on a zone: its parts kept as Node kept them, one notice for a project
//!   however many hosts it names, and its feed line;
//! - what could not be read when the incident or the event was made is read by a later run, which
//!   tells the same people the same.
//!
//! Who is told, case by case, is held to Node's own decision in `ou-openstack`'s
//! `tests/node_notices_parity.rs`. That a monitor hands its incident's notices over is
//! `ou-monitor`'s `tests/records.rs`.

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    testing::fresh_pool, CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_core::openstack_notice_writer::{
    prepare_for_incident, register_notice_hooks, IncidentOnAPart,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::openstack_notice_deliveries::record_prepared_for_incident;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "openstack-notices-test-secret";

/// The service records are written through, with their hooks.
fn service_for(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret(SECRET),
    )?;
    register_notice_hooks(&mut hooks)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )))
}

/// Runs what the records made so far owe the projects: what failed.
async fn run_what_is_owed(service: &Arc<PgService>, pool: &PgPool) -> TestResult<Vec<String>> {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(service), cache);
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut jobs, &deps);
    Ok(run_owed_notices(&jobs, pool).await?)
}

/// Has `table` be there, or away, as it is in a moment in which it cannot be read.
async fn set_away(pool: &PgPool, table: &str, is_away: bool) -> TestResult {
    let (from, to) = if is_away {
        (table.to_string(), format!("{table}Away"))
    } else {
        (format!("{table}Away"), table.to_string())
    };
    let rename = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    sqlx::query(sqlx::AssertSqlSafe(rename))
        .execute(pool)
        .await?;
    Ok(())
}

/// An incident of `notices`, as a monitor opens it: its id.
async fn open_incident(service: &PgService, cloud: &Cloud, notices: &Value) -> TestResult<Uuid> {
    let mut create = CreateBy::new(Map::new(), InteractionProps::root());
    for (column, value) in [
        ("projectId", cloud.project_id.to_string()),
        ("title", "compute-1 is down".to_string()),
        ("incidentSeverityId", cloud.severity.to_string()),
    ] {
        create.data.insert(column.to_string(), json!(value));
    }
    create.misc_data_props.insert(
        "monitorCreateAdditions".to_string(),
        json!({ "monitorName": "Hypervisors", "openStackNotices": notices }),
    );
    let table = find_table("Incident").ok_or("the incident table")?;
    let created = service.create_with(table, create).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("the incident's id")?)?)
}

/// A project with an OpenStack cloud and what it holds.
#[derive(Debug, Clone, Copy)]
struct Cloud {
    project_id: Uuid,
    id: Uuid,
    severity: Uuid,
    scheduled: Uuid,
    web_notice: Uuid,
}

async fn state(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    flag: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let (column, value) = if flag.is_empty() {
        (String::new(), "")
    } else {
        (format!(r#", "{flag}""#), ", TRUE")
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order"{column})
           VALUES ($1, 1, $2, $3, $4, '#3b82f6', 1{value})"#
    )))
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("s-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn resource(
    pool: &PgPool,
    cloud: &Cloud,
    kind: &str,
    external_id: &str,
    row: Value,
) -> TestResult {
    let text = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_string);
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "availabilityZone", "hypervisorName", "openStackProjectId", "status",
            "facts", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'RegionOne', $7, $8, $9, $10, $11, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(kind)
    .bind(external_id)
    .bind(text("name").unwrap_or_else(|| external_id.to_string()))
    .bind(text("zone"))
    .bind(text("hypervisor"))
    .bind(text("project"))
    .bind(text("status"))
    .bind(row.get("facts").cloned().unwrap_or_else(|| json!({})))
    .execute(pool)
    .await?;
    Ok(())
}

async fn notice(
    pool: &PgPool,
    cloud: &Cloud,
    project: &str,
    email: &str,
    is_armed: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "email",
            "isEnabled", "previewedRecipient", "previewSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(project)
    .bind(email)
    .bind(is_armed)
    .bind(is_armed.then(|| format!("email:{}", email.trim().to_lowercase())))
    .bind(is_armed.then(Utc::now))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Zone `nova` has two hosts. On compute-1, web (p1) runs two instances and batch (p2) one, and
/// one names no project; on compute-2, p3 runs one, a project the inventory no longer holds. web
/// has its address turned on twice, in two cases (the newer, `web_notice`, is the one read first,
/// as Node reads them); batch's is off; p3's is on.
async fn seed(pool: &PgPool) -> TestResult<Cloud> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Clouds', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p-{}", project_id.simple()))
    .execute(pool)
    .await?;
    state(
        pool,
        "IncidentState",
        project_id,
        "Created",
        "isCreatedState",
    )
    .await?;
    state(
        pool,
        "IncidentState",
        project_id,
        "Resolved",
        "isResolvedState",
    )
    .await?;
    let scheduled = state(
        pool,
        "ScheduledMaintenanceState",
        project_id,
        "Scheduled",
        "isScheduledState",
    )
    .await?;
    state(
        pool,
        "ScheduledMaintenanceState",
        project_id,
        "Ended",
        "isEndedState",
    )
    .await?;
    let severity = state(pool, "IncidentSeverity", project_id, "Sev 1", "").await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "version")
           VALUES ($1, $2, 'east', $3, 'connected', 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("c-{}", id.simple()))
    .execute(pool)
    .await?;
    let mut cloud = Cloud {
        project_id,
        id,
        severity,
        scheduled,
        web_notice: Uuid::nil(),
    };
    for host in ["compute-1", "compute-2"] {
        resource(
            pool,
            &cloud,
            "Hypervisor",
            &format!("RegionOne/{host}"),
            json!({ "name": host, "hypervisor": host, "zone": "nova", "status": "up" }),
        )
        .await?;
    }
    for (index, host, project) in [
        (0, "compute-1", Some("p1")),
        (1, "compute-1", Some("p1")),
        (2, "compute-1", Some("p2")),
        (3, "compute-1", None),
        (4, "compute-2", Some("p3")),
    ] {
        resource(
            pool,
            &cloud,
            "Instance",
            &format!("vm-{index}"),
            json!({ "hypervisor": host, "project": project, "status": "ACTIVE" }),
        )
        .await?;
    }
    for (project, name) in [("p1", "web"), ("p2", "batch")] {
        resource(
            pool,
            &cloud,
            "Project",
            project,
            json!({ "name": name, "facts": { "domainId": "d1" } }),
        )
        .await?;
    }
    notice(pool, &cloud, "p1", "ops@example.com", true).await?;
    cloud.web_notice = notice(pool, &cloud, "p1", "OPS@Example.com", true).await?;
    notice(pool, &cloud, "p2", "batch@example.com", false).await?;
    notice(pool, &cloud, "p3", "gone@example.com", true).await?;
    Ok(cloud)
}

fn labels_on(host: &str) -> Map<String, Value> {
    json!({
        "resource.openstack.cloud.name": "east",
        "openstack.region.name": "RegionOne",
        "hostname": host,
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// The deliveries written, oldest first.
async fn deliveries(pool: &PgPool, cloud: &Cloud) -> TestResult<Vec<Map<String, Value>>> {
    let rows = sqlx::query(
        r#"SELECT "openStackProjectNoticeId"::text AS "notice", "openStackProjectId", "event",
                  "dedupeKey", "partKey", "incidentId"::text AS "incidentId",
                  "scheduledMaintenanceId"::text AS "scheduledMaintenanceId", "facts", "status",
                  "attempts"
           FROM "OpenStackProjectNoticeDelivery" WHERE "openStackCloudId" = $1
           ORDER BY "createdAt", "_id""#,
    )
    .bind(cloud.id)
    .fetch_all(pool)
    .await?;
    let mut written = Vec::new();
    for row in rows {
        let mut delivery = Map::new();
        for column in [
            "notice",
            "openStackProjectId",
            "event",
            "dedupeKey",
            "partKey",
            "incidentId",
            "scheduledMaintenanceId",
            "status",
        ] {
            delivery.insert(
                column.to_string(),
                json!(row.try_get::<Option<String>, _>(column)?),
            );
        }
        delivery.insert("facts".to_string(), row.try_get::<Value, _>("facts")?);
        delivery.insert(
            "attempts".to_string(),
            json!(row.try_get::<i32, _>("attempts")?),
        );
        written.push(delivery);
    }
    Ok(written)
}

async fn feed_lines(
    pool: &PgPool,
    table: &str,
    column: &str,
    event_column: &str,
    id: Uuid,
) -> TestResult<Vec<String>> {
    let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{table}"
           WHERE "{column}" = $1 AND "{event_column}" = 'SubscriberNotificationSent'
           ORDER BY "createdAt""#
    )))
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

#[tokio::test]
async fn an_incident_on_a_hypervisor_writes_down_who_its_notices_tell() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let service = service_for(&pool)?;
    let cloud = seed(&pool).await?;
    let labels = labels_on("compute-1");
    let incident = IncidentOnAPart {
        project_id: cloud.project_id,
        cloud_id: Some(cloud.id),
        is_private: false,
        series_labels: Some(&labels),
        monitor_steps: None,
        now: at(),
    };
    let notices = prepare_for_incident(&service, &pool, &incident)
        .await
        .ok_or("the incident's notices")?;
    assert_eq!(notices["openStackCloudId"], json!(cloud.id.to_string()));
    assert_eq!(notices["partKey"], json!("host:RegionOne/compute-1"));
    // web is told once, by its first address; batch's is off, and nobody can be told of the
    // instance of no project.
    assert_eq!(
        notices["told"],
        json!([{
            "openStackProjectNoticeId": cloud.web_notice.to_string(),
            "openStackProjectId": "p1",
            "facts": {
                "event": "Incident Opened",
                "projectId": "p1",
                "projectName": "web",
                "partKind": "Hypervisor",
                "service": "Compute",
                "partWords": "A compute host",
                "regionName": "RegionOne",
                "zoneName": null,
                "holdings": { "instanceCount": 2 },
                "occurredAt": "2026-12-18T12:00:00.000Z",
                "startsAt": null,
                "endsAt": null,
            },
        }])
    );
    assert_eq!(
        notices["line"],
        json!("**OpenStack project notices:**\n\n- Will tell web: 1 recipient.\n- Will not tell 1 project: Notices Off.")
    );

    // Nobody is told of a private incident, of one that only asks which workers are disabled, or
    // of one on no cloud.
    let disabled = json!({ "data": { "monitorStepsInstanceArray": [{ "data": { "openstackMonitor": {
        "metricViewConfig": { "queryConfigs": [{ "metricQueryData": { "filterData": {
            "metricName": "openstack_nova_agent_state", "attributes": { "adminState": "disabled" }
        } } }] }
    } } }] } });
    for asked in [
        IncidentOnAPart {
            is_private: true,
            ..incident
        },
        IncidentOnAPart {
            monitor_steps: Some(&disabled),
            ..incident
        },
        IncidentOnAPart {
            cloud_id: None,
            ..incident
        },
    ] {
        assert_eq!(prepare_for_incident(&service, &pool, &asked).await, None);
    }

    // The job the incident is made with writes them down: one delivery, Pending, and its feed line.
    let incident_uuid = open_incident(&service, &cloud, &notices).await?;
    let incident_id = incident_uuid.to_string();
    assert!(run_what_is_owed(&service, &pool).await?.is_empty());
    let written = deliveries(&pool, &cloud).await?;
    assert_eq!(written.len(), 1, "{written:?}");
    let delivery = &written[0];
    assert_eq!(delivery["notice"], json!(cloud.web_notice.to_string()));
    assert_eq!(delivery["openStackProjectId"], json!("p1"));
    assert_eq!(delivery["event"], json!("Incident Opened"));
    assert_eq!(
        delivery["dedupeKey"],
        json!(format!("incident:{incident_id}:opened"))
    );
    assert_eq!(delivery["partKey"], json!("host:RegionOne/compute-1"));
    assert_eq!(delivery["incidentId"], json!(incident_id));
    assert_eq!(delivery["status"], json!("Pending"));
    assert_eq!(delivery["attempts"], json!(0));
    assert_eq!(delivery["facts"], notices["told"][0]["facts"]);
    let lines = feed_lines(
        &pool,
        "IncidentFeed",
        "incidentId",
        "incidentFeedEventType",
        incident_uuid,
    )
    .await?;
    assert_eq!(
        lines,
        vec![notices["line"].as_str().unwrap_or_default().to_string()]
    );

    // Run again, as after a stop: nothing is written twice.
    let handed = notices.as_object().cloned().unwrap_or_default();
    record_prepared_for_incident(&service, &pool, cloud.project_id, incident_uuid, &handed).await?;
    assert_eq!(deliveries(&pool, &cloud).await?.len(), 1);
    assert_eq!(
        feed_lines(
            &pool,
            "IncidentFeed",
            "incidentId",
            "incidentFeedEventType",
            incident_uuid
        )
        .await?
        .len(),
        1
    );

    Ok(())
}

#[tokio::test]
async fn a_maintenance_event_on_a_zone_writes_down_one_notice_a_project() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let service = service_for(&pool)?;
    let cloud = seed(&pool).await?;
    let starts = at() + Duration::days(1);
    let ends = starts + Duration::hours(2);
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(cloud.project_id.to_string()));
    data.insert("title".to_string(), json!("Drain zone nova"));
    data.insert(
        "currentScheduledMaintenanceStateId".to_string(),
        json!(cloud.scheduled.to_string()),
    );
    data.insert("startsAt".to_string(), json!(starts.to_rfc3339()));
    data.insert("endsAt".to_string(), json!(ends.to_rfc3339()));
    data.insert(
        "openStackParts".to_string(),
        json!([
            { "openStackCloudId": format!(" {} ", cloud.id.to_string().to_uppercase()), "kind": "AvailabilityZone", "name": " nova ", "regionName": "RegionOne" },
            { "openStackCloudId": cloud.id.to_string(), "kind": "Rack", "name": "r1" },
            "not a part",
        ]),
    );
    let table = find_table("ScheduledMaintenance").ok_or("the maintenance table")?;
    let created = service
        .create_with(table, CreateBy::new(data, InteractionProps::root()))
        .await?;
    let maintenance_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the event's id")?
        .to_string();

    assert!(run_what_is_owed(&service, &pool).await?.is_empty());

    // Its parts are kept as Node read them.
    let kept: Option<Value> = sqlx::query_scalar(
        r#"SELECT "openStackParts" FROM "ScheduledMaintenance" WHERE "_id" = $1::uuid"#,
    )
    .bind(&maintenance_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        kept,
        Some(
            json!([{ "openStackCloudId": cloud.id.to_string(), "kind": "AvailabilityZone", "name": "nova", "regionName": "RegionOne" }])
        )
    );

    // web is told once of the zone; batch's is off and p3 is gone.
    let written = deliveries(&pool, &cloud).await?;
    assert_eq!(written.len(), 1, "{written:?}");
    let delivery = &written[0];
    assert_eq!(delivery["notice"], json!(cloud.web_notice.to_string()));
    assert_eq!(delivery["event"], json!("Maintenance Planned"));
    assert_eq!(
        delivery["dedupeKey"],
        json!(format!("maintenance:{maintenance_id}:planned"))
    );
    assert_eq!(
        delivery["partKey"],
        json!(format!("maintenance:{maintenance_id}"))
    );
    assert_eq!(delivery["scheduledMaintenanceId"], json!(maintenance_id));
    assert_eq!(delivery["status"], json!("Pending"));
    let facts = &delivery["facts"];
    assert_eq!(facts["event"], json!("Maintenance Planned"));
    assert_eq!(facts["partKind"], json!("AvailabilityZone"));
    assert_eq!(facts["service"], json!("Compute"));
    assert_eq!(facts["partWords"], json!("An availability zone"));
    assert_eq!(facts["zoneName"], json!("nova"));
    assert_eq!(facts["regionName"], json!("RegionOne"));
    assert_eq!(facts["holdings"], json!({ "instanceCount": 2 }));
    assert_eq!(
        facts["startsAt"],
        json!(starts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );
    assert_eq!(
        facts["endsAt"],
        json!(ends.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );

    let lines = feed_lines(
        &pool,
        "ScheduledMaintenanceFeed",
        "scheduledMaintenanceId",
        "scheduledMaintenanceFeedEventType",
        Uuid::parse_str(&maintenance_id)?,
    )
    .await?;
    assert_eq!(
        lines,
        vec!["**OpenStack project notices:**\n\n- Will tell web: 1 recipient.\n- Will not tell 1 project: Notices Off.\n- Will not tell 1 project: Project Gone.".to_string()]
    );

    // OpenStackMaintenanceReach.nameInFeed also writes a ScheduledMaintenanceUpdated (Indigo 500)
    // feed item saying what the event affects, with project & domain markers.
    let reach_feed: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "displayColor"
           FROM "ScheduledMaintenanceFeed"
           WHERE "scheduledMaintenanceId" = $1::uuid
             AND "scheduledMaintenanceFeedEventType" = 'ScheduledMaintenanceUpdated'
           ORDER BY "createdAt""#,
    )
    .bind(&maintenance_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(reach_feed.len(), 1, "{reach_feed:?}");
    assert_eq!(reach_feed[0].1, "#6366f1");
    assert!(
        reach_feed[0]
            .0
            .contains("**What this affects:** 5 instances in 3 projects."),
        "{}",
        reach_feed[0].0
    );
    assert!(
        reach_feed[0]
            .0
            .contains("web: 2 instances (OpenStack project `p1`, OpenStack domain `d1`)"),
        "{}",
        reach_feed[0].0
    );
    assert!(
        reach_feed[0]
            .0
            .contains("batch: 1 instance (OpenStack project `p2`, OpenStack domain `d1`)"),
        "{}",
        reach_feed[0].0
    );

    // A maintenance event on an empty hypervisor writes the explicit empty-parts sentence.
    resource(
        &pool,
        &cloud,
        "Hypervisor",
        "RegionOne/compute-empty",
        json!({ "name": "compute-empty", "hypervisor": "compute-empty", "zone": "empty-zone", "status": "up" }),
    )
    .await?;
    let mut empty_data = Map::new();
    empty_data.insert("projectId".to_string(), json!(cloud.project_id.to_string()));
    empty_data.insert("title".to_string(), json!("Patch compute-empty"));
    empty_data.insert(
        "currentScheduledMaintenanceStateId".to_string(),
        json!(cloud.scheduled.to_string()),
    );
    empty_data.insert("startsAt".to_string(), json!(starts.to_rfc3339()));
    empty_data.insert("endsAt".to_string(), json!(ends.to_rfc3339()));
    empty_data.insert(
        "openStackParts".to_string(),
        json!([{
            "openStackCloudId": cloud.id.to_string(),
            "kind": "Hypervisor",
            "name": "compute-empty",
            "regionName": "RegionOne",
        }]),
    );
    let empty_created = service
        .create_with(table, CreateBy::new(empty_data, InteractionProps::root()))
        .await?;
    let empty_id = empty_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the empty maintenance id")?;
    let empty_reach_feed: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "displayColor"
           FROM "ScheduledMaintenanceFeed"
           WHERE "scheduledMaintenanceId" = $1::uuid
             AND "scheduledMaintenanceFeedEventType" = 'ScheduledMaintenanceUpdated'
           ORDER BY "createdAt""#,
    )
    .bind(empty_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        empty_reach_feed,
        vec![(
            "**What this affects:** OpenStack holds nothing of any project on these parts now."
                .to_string(),
            "#6366f1".to_string(),
        )]
    );
    Ok(())
}

/// Neither the recipients nor what is on the cloud can be read when the incident and the event are
/// made. Both are made, and a later run tells the same people the same.
#[tokio::test]
async fn what_could_not_be_read_is_read_by_a_later_run() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let service = service_for(&pool)?;
    let cloud = seed(&pool).await?;
    let labels = labels_on("compute-1");
    let incident = IncidentOnAPart {
        project_id: cloud.project_id,
        cloud_id: Some(cloud.id),
        is_private: false,
        series_labels: Some(&labels),
        monitor_steps: None,
        now: at(),
    };
    let decided = prepare_for_incident(&service, &pool, &incident).await;
    let decided = decided.ok_or("the incident's notices")?;

    let mut told = Vec::new();
    for unread in ["OpenStackProjectNotice", "OpenStackResource"] {
        set_away(&pool, unread, true).await?;
        let handed = prepare_for_incident(&service, &pool, &incident).await;
        let handed = handed.ok_or("what the incident is decided from")?;
        assert_eq!(handed.get("told"), None, "{handed}");
        let id = open_incident(&service, &cloud, &handed).await?;
        let failures = run_what_is_owed(&service, &pool).await?;
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(deliveries(&pool, &cloud).await?.len(), told.len());

        set_away(&pool, unread, false).await?;
        assert!(run_what_is_owed(&service, &pool).await?.is_empty());
        told.push(id.to_string());
        let written = deliveries(&pool, &cloud).await?;
        assert_eq!(
            written
                .iter()
                .map(|delivery| delivery["incidentId"].clone())
                .collect::<Vec<_>>(),
            told.iter().map(|id| json!(id)).collect::<Vec<_>>()
        );
        for delivery in &written {
            assert_eq!(delivery["facts"], decided["told"][0]["facts"]);
        }
        let (feed, event) = ("IncidentFeed", "incidentFeedEventType");
        let lines = feed_lines(&pool, feed, "incidentId", event, id).await?;
        assert_eq!(json!(lines), json!([decided["line"]]));
    }

    let mut data = Map::new();
    for (column, value) in [
        ("projectId", json!(cloud.project_id.to_string())),
        ("title", json!("Drain zone nova")),
        (
            "currentScheduledMaintenanceStateId",
            json!(cloud.scheduled.to_string()),
        ),
        ("startsAt", json!((at() + Duration::days(1)).to_rfc3339())),
        ("endsAt", json!((at() + Duration::days(2)).to_rfc3339())),
        (
            "openStackParts",
            json!([{ "openStackCloudId": cloud.id, "kind": "AvailabilityZone", "name": "nova", "regionName": "RegionOne" }]),
        ),
    ] {
        data.insert(column.to_string(), value);
    }
    let table = find_table("ScheduledMaintenance").ok_or("the maintenance table")?;
    let create = CreateBy::new(data, InteractionProps::root());
    service.create_with(table, create).await?;
    set_away(&pool, "OpenStackResource", true).await?;
    assert_eq!(run_what_is_owed(&service, &pool).await?.len(), 1);
    set_away(&pool, "OpenStackResource", false).await?;
    assert!(run_what_is_owed(&service, &pool).await?.is_empty());
    let written = deliveries(&pool, &cloud).await?;
    let events: Vec<&Value> = written.iter().map(|delivery| &delivery["event"]).collect();
    assert_eq!(
        events,
        ["Incident Opened", "Incident Opened", "Maintenance Planned"]
    );
    assert!(run_what_is_owed(&service, &pool).await?.is_empty());
    assert_eq!(deliveries(&pool, &cloud).await?.len(), 3);

    // An incident that is private by the time it is told of stays between its people.
    let private = open_incident(&service, &cloud, &decided).await?;
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1"#)
        .bind(private)
        .execute(&pool)
        .await?;
    assert!(run_what_is_owed(&service, &pool).await?.is_empty());
    assert_eq!(deliveries(&pool, &cloud).await?.len(), 3);
    Ok(())
}
