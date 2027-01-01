//! What an earlier build of this server stored wrongly, put right once
//! (`ou_setup::data_migrations::REPAIRS`).

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::workers;
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_auth::member_set_up::SET_UP_JOB;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseClient};
use ou_db_pg::testing::UnreadableRows;
use ou_jobs::PgJobQueue;
use ou_setup::data_migrations::{
    run_data_migrations, DataMigrationReport, DataMigrationStep, GlobalConfigUpdate,
    DATA_MIGRATION_LOCK_WAIT, REPAIRS,
};
use ou_setup::global_config::CapacitySeed;
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_setup::run_record::RunRecorder;
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::support::{composition, rows_once, Services, TestResult};

const ENCRYPTION_SECRET: &str = concat!("data-repairs-", "encryption-0123456789");

/// Runs the repair `name`, and once more, as an interrupted upgrade does.
async fn repair(
    services: &Services,
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    name: &str,
) -> TestResult {
    let env = services.env(&[]);
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        None,
        &env,
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    for _ in 0..2 {
        runner.run_domain_migration(name).await?;
        let open = "SELECT count() AS open FROM system.mutations WHERE database = currentDatabase() AND NOT is_done HAVING open = 0";
        rows_once(clickhouse, open, 1).await?;
    }
    Ok(())
}

async fn insert(clickhouse: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
    clickhouse
        .insert_json_each_row_bytes(&format!("{table}Local"), lines.join("\n").as_bytes())
        .await?;
    Ok(())
}

/// An hour of a cluster's costs that was sent again, and read again, is counted once: as the Node
/// release stored it, else as it was read last, under the key of the cluster (#17140).
#[tokio::test]
async fn an_hour_of_costs_that_was_stored_more_than_once_is_counted_once() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) =
        fresh_clickhouse_tables(&["KubernetesCostAllocationV1"]).await?
    else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let project = Uuid::new_v4().to_string();
    // One name has a character SQL gives a meaning.
    let clusters = ["Prod-EU", "it's staging"].map(|name| (Uuid::new_v4().to_string(), name));
    let key_of = |name: &str| {
        let name = BTreeMap::from([("k8s.cluster.name".to_string(), name.to_string())]);
        entity_key(&project, EntityType::KubernetesCluster, &name)
    };
    let hour = Utc::now() - Duration::hours(5);
    let mut rows = Vec::new();
    for (id, name) in &clusters {
        let mut deliver = |by_node: bool, minute: i64, shipment: &str, window: i64, costs: &[_]| {
            for (pod, cost) in costs {
                let begins = hour + Duration::hours(window);
                rows.push(json!({
                    "_id": Uuid::now_v7().to_string(),
                    "createdAt": format_clickhouse_datetime(hour + Duration::minutes(180 + minute)),
                    "projectId": project,
                    "kubernetesClusterId": id,
                    "clusterName": name,
                    "k8sClusterEntityKey": if by_node { key_of(name) } else { format!("k8s-cluster:{project}:{}", name.to_lowercase()) },
                    "windowStart": format_clickhouse_datetime(begins),
                    "windowEnd": format_clickhouse_datetime(begins + Duration::hours(1)),
                    "namespace": "shop",
                    "podName": pod,
                    "totalCost": cost,
                    "shipmentId": shipment,
                    "retentionDate": format_clickhouse_datetime(hour + Duration::days(30)),
                }));
            }
        };
        // The first hour came to the Node release; its agent sent it again to the new server.
        deliver(true, 0, "n1", 0, &[("web-0", 1.0), ("web-1", 2.0)]);
        deliver(false, 1, "s1", 0, &[("web-0", 1.0), ("web-1", 2.0)]);
        // The second came in two parts, the first of them twice, and was read again later: then
        // one pod is in it with two amounts, and another is not.
        deliver(false, 2, "s1", 1, &[("web-0", 4.0)]);
        deliver(false, 3, "s1", 1, &[("web-1", 8.0), ("web-2", 32.0)]);
        deliver(false, 4, "s1", 1, &[("web-0", 4.0)]);
        deliver(
            false,
            5,
            "c1",
            1,
            &[("web-0", 16.0), ("web-0", 0.5), ("web-1", 8.0)],
        );
    }
    insert(&clickhouse, "KubernetesCostAllocationV1", &rows).await?;

    repair(
        &services,
        &pool,
        &clickhouse,
        "Repair:KubernetesCostsCountedOnce",
    )
    .await?;
    let counted = rows_once(
        &clickhouse,
        "SELECT clusterName, k8sClusterEntityKey, sum(totalCost) AS cost, toUInt32(count()) AS rows
         FROM KubernetesCostAllocationV1 GROUP BY clusterName, k8sClusterEntityKey ORDER BY clusterName",
        2,
    )
    .await?;
    let expected: Vec<Value> = clusters
        .iter()
        .map(|(_, name)| {
            json!({ "clusterName": name, "k8sClusterEntityKey": key_of(name), "cost": 59.5, "rows": 6 })
        })
        .collect();
    assert_eq!(counted, expected);
    pool.close().await;
    Ok(())
}

/// An application whose recordings that build stored without saying when gets the time of its
/// newest chunk, and its settings count as unchanged; one that has a time keeps it (#17216).
#[tokio::test]
async fn an_application_that_recorded_says_when_it_last_did() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["RumSessionChunkV1"]).await?
    else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{project}"))
    .execute(&pool)
    .await?;
    let at = |minute: u32| Utc.with_ymd_and_hms(2026, 12, 20, 10, minute, 0).single();
    let at = |minute: u32| at(minute).ok_or("a time of that day");
    let mut chunks = Vec::new();
    for (name, told, stored) in [
        ("recorded", None, vec![at(5)?, at(20)?, at(10)?]),
        ("says so", Some(at(30)?), vec![at(20)?]),
        ("never recorded", None, vec![]),
    ] {
        let application = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumApplication"
               ("_id", "version", "projectId", "name", "slug", "appIdentifier", "updatedAt", "sessionReplayLastChunkReceivedAt")
               VALUES ($1, 1, $2, $3, $4, $3, $5, $6)"#,
        )
        .bind(application)
        .bind(project)
        .bind(name)
        .bind(application.to_string())
        .bind(at(1)?)
        .bind(told)
        .execute(&pool)
        .await?;
        for (index, stored) in stored.into_iter().enumerate() {
            chunks.push(json!({
                "projectId": project.to_string(),
                "rumApplicationId": application.to_string(),
                "sessionId": application.to_string(),
                "tabId": "tab",
                "chunkIndex": index,
                "version": 1,
                "createdAt": format_clickhouse_datetime(stored),
                "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(30)),
            }));
        }
    }
    insert(&clickhouse, "RumSessionChunkV1", &chunks).await?;

    let name = "Repair:RumApplicationsKnowTheirNewestRecording";
    repair(&services, &pool, &clickhouse, name).await?;
    let applications: Vec<(String, Option<DateTime<Utc>>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "name", "sessionReplayLastChunkReceivedAt", "updatedAt" FROM "RumApplication"
           WHERE "projectId" = $1 ORDER BY "name""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        applications,
        [
            ("never recorded".to_string(), None, at(1)?),
            ("recorded".to_string(), Some(at(20)?), at(1)?),
            ("says so".to_string(), Some(at(30)?), at(1)?),
        ]
    );
    pool.close().await;
    Ok(())
}

/// Whoever reads a project's metrics reads those of its incidents and alerts. What is
/// stored of a private one keeps what counts and times are read by, and none of the record's
/// fields; the others' metrics stay as they are (#18807).
#[tokio::test]
async fn the_stored_metrics_of_private_records_lose_their_fields() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["MutableMetricItem"]).await?
    else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{project}"))
    .execute(&pool)
    .await?;
    let mut lists = Vec::new();
    for list in [
        r#"INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, $1, 'Created', 'created', '#ef4444', 1) RETURNING "_id""#,
        r#"INSERT INTO "IncidentSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, $1, 'Major', 'major', '#ef4444', 1) RETURNING "_id""#,
        r#"INSERT INTO "AlertState" ("version", "projectId", "name", "color", "order")
           VALUES (1, $1, 'Created', '#ef4444', 1) RETURNING "_id""#,
        r#"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, $1, 'High', 'high', '#ef4444', 1) RETURNING "_id""#,
    ] {
        let entry: Uuid = sqlx::query_scalar(list)
            .bind(project)
            .fetch_one(&pool)
            .await?;
        lists.push(entry);
    }
    let of_a_measurement = "oneuptime.measurement.id";
    let told = |kind: &str| {
        BTreeMap::from([
            ("isResolvedState".to_string(), "true".to_string()),
            ("projectId".to_string(), project.to_string()),
            (format!("{kind}SeverityName"), "Major".to_string()),
            (of_a_measurement.to_string(), "detection".to_string()),
        ])
    };
    let mut written = Vec::new();
    let mut expected = Vec::new();
    for (table, is_private) in [
        ("Incident", true),
        ("Incident", false),
        ("Alert", true),
        ("Alert", false),
    ] {
        let id = Uuid::new_v4();
        let (sql, state, severity) = if table == "Incident" {
            let sql = r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                             "currentIncidentStateId", "incidentSeverityId", "isPrivate")
                         VALUES ($1, 1, $2, 'Down', md5(random()::text), $3, $4, $5)"#;
            (sql, lists[0], lists[1])
        } else {
            let sql = r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title",
                             "currentAlertStateId", "alertSeverityId", "isPrivate")
                         VALUES ($1, 1, $2, 'Slow', $3, $4, $5)"#;
            (sql, lists[2], lists[3])
        };
        sqlx::query(sql)
            .bind(id)
            .bind(project)
            .bind(state)
            .bind(severity)
            .bind(is_private)
            .execute(&pool)
            .await?;
        let kind = table.to_lowercase();
        let told = told(&kind);
        let mut all = told.clone();
        for field in [
            "monitorNames",
            "oneuptime.customField.customer",
            "oneuptime.label.team",
            "ownerTeamNames",
            "ownerUserIds",
        ] {
            all.insert(field.to_string(), "It is Ada's".to_string());
        }
        let name = format!("oneuptime.{kind}.time-to-resolve");
        written.push(json!({
            "projectId": project,
            "primaryEntityId": id,
            "primaryEntityType": table,
            "name": name,
            "metricPointId": "resolved",
            "time": "2026-12-20 10:00:00",
            "attributes": all,
            "attributeKeys": all.keys().collect::<Vec<_>>(),
            "value": 60.0,
            "version": 1,
            "isDeleted": false,
            "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(30)),
        }));
        expected.push((id.to_string(), if is_private { told } else { all }));
    }
    insert(&clickhouse, "MutableMetricItem", &written).await?;

    let name = "Repair:MetricsOfPrivateRecordsSayNoneOfTheirFields";
    repair(&services, &pool, &clickhouse, name).await?;
    let read = "SELECT primaryEntityId, attributes, attributeKeys, value FROM MutableMetricItem";
    let rows = rows_once(&clickhouse, read, expected.len()).await?;
    assert_eq!(rows.len(), expected.len());
    for (id, attributes) in expected {
        let row = rows
            .iter()
            .find(|row| row["primaryEntityId"] == json!(id))
            .ok_or("a metric is gone")?;
        assert_eq!(row["attributes"], json!(attributes));
        let mut keys: Vec<String> = serde_json::from_value(row["attributeKeys"].clone())?;
        keys.sort();
        assert_eq!(keys, attributes.into_keys().collect::<Vec<_>>());
        assert_eq!(row["value"].as_f64(), Some(60.0));
    }
    pool.close().await;
    Ok(())
}

/// The data migrations and repairs that did not run yet, as a server runs them that starts while
/// ClickHouse is away.
async fn start_without_clickhouse(
    services: &Services,
    pool: &PgPool,
) -> Result<DataMigrationReport, String> {
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &services.env(&[]),
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    let (version, messaging, capacity) = ("99.1.0", Map::new(), CapacitySeed::default());
    let step = DataMigrationStep {
        version,
        schema_migrations: &[],
        global_config: GlobalConfigUpdate {
            messaging: Ok(&messaging),
            capacity: &capacity,
        },
        encryption_secret: ENCRYPTION_SECRET,
        clickhouse: None,
        domain_runner: Some(&runner),
        without_clickhouse: true,
        lock_wait: DATA_MIGRATION_LOCK_WAIT,
    };
    run_data_migrations(pool, &RunRecorder::begin_job(version), &step).await
}

/// A server that starts while ClickHouse is away runs every repair that does not read it, and
/// leaves the others until it answers (#17777).
#[tokio::test]
async fn a_start_without_clickhouse_runs_the_repairs_that_do_not_read_it() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    workers::ensure_queue(&pool).await?;
    let names = REPAIRS.map(str::to_string);
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = ANY($1)"#)
        .bind(&names)
        .execute(&pool)
        .await?;
    // One that reads ClickHouse fails here if the list of those that wait for it lacks it.
    let report = start_without_clickhouse(&services, &pool).await?;
    let (mut ran, mut left) = (0, 0);
    for name in names {
        ran += usize::from(report.ran.contains(&name));
        left += usize::from(report.left.contains(&name));
    }
    assert!(ran > 0 && left > 0, "{ran} ran, {left} left");
    assert_eq!(ran + left, REPAIRS.len());
    pool.close().await;
    Ok(())
}

/// One project's monitors that cannot be read keep no server from its update: all of it runs, and
/// leaves them as they are.
#[tokio::test]
async fn an_update_runs_to_its_end_beside_monitors_that_cannot_be_read() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    workers::ensure_queue(&pool).await?;
    let [project, status] = [(); 2].map(|()| Uuid::new_v4());
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": { "id": "1", "requestHeaders": { "x-shop": "1" } } },
    ] } });
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme-{project}');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ('{status}', 1, '{project}', 'Up', 'up', '#22c55e', 1);
           INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps")
           SELECT 1, '{project}', "type", "type", "type", '{status}', '{steps}'
           FROM unnest(ARRAY['Website', 'OpenStack', 'Metrics']) AS "type";
           DELETE FROM "DataMigrations" WHERE "name" <> 'UpdateGlobalConfigFromEnv';"#
    )))
    .execute(&pool)
    .await?;
    let unreadable = UnreadableRows::beside(&pool).await?;

    let report = start_without_clickhouse(&services, &pool).await?;
    let repair = "Repair:OpenStackMonitorsWaitForTheCause".to_string();
    assert!(report.ran.contains(&repair), "{report:?}");
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());
    pool.close().await;
    Ok(())
}

/// A job moves what checks logged before 18.4.0, so that no start waits for a long log: the repair
/// queues it, once however often an upgrade is begun again (#12646).
#[tokio::test]
async fn the_logs_of_checks_from_before_are_left_to_a_job() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    workers::ensure_queue(&pool).await?;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &services.env(&[]),
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    for _ in 0..2 {
        runner
            .run_domain_migration("Repair:FormerMonitorLogsAreMoved")
            .await?;
    }
    let queued: Vec<String> =
        sqlx::query_scalar(r#"SELECT "payload" ->> 'jobName' FROM "ou_jobs""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(queued, ["MonitorLog:MoveLogsOfFormerTable"]);
    pool.close().await;
    Ok(())
}

/// A member of a project whom an earlier build left without a way to be paged is given what a
/// member starts with, by a job. Whoever has had it keeps what they made of it, and nobody gets it
/// who is only invited, or whose address is not verified (#18856).
#[tokio::test]
async fn members_whom_no_page_could_reach_get_a_way_to_be_paged() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let pool = composition.datastores.postgres.clone();
    workers::ensure_queue(&pool).await?;
    let [project, team, left_without, set_up, invited, unverified] =
        [(); 6].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme-{project}');
           INSERT INTO "IncidentSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, '{project}', 'Critical', 'critical', '#dc2626', 1);
           INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, '{project}', 'High', 'high', '#dc2626', 1);
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'SRE', 'sre-{team}');"#
    )))
    .execute(&pool)
    .await?;
    for (person, is_verified, is_member) in [
        (left_without, true, true),
        (set_up, true, true),
        (invited, true, false),
        (unverified, false, true),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ('{person}', 1, 'Somebody', '{person}@example.com', '{person}', {is_verified});
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{project}', '{team}', '{person}', {is_member});"#
        )))
        .execute(&pool)
        .await?;
    }
    // One of them took their email method and its rules away again.
    seed_default_notification_settings_for_user(&pool, project, set_up).await?;
    sqlx::raw_sql(r#"DELETE FROM "UserNotificationRule"; DELETE FROM "UserEmail";"#)
        .execute(&pool)
        .await?;

    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &services.env(&[]),
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    let mut executors = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::register_executors(
        &mut executors,
        &workers::executor_deps(&composition, false),
    );
    let queue = PgJobQueue::new(pool.clone());
    // Twice, as an interrupted upgrade does.
    for left in [vec![json!(left_without)], Vec::new()] {
        let name = "Repair:MembersWhomNoPageCouldReach";
        runner.run_domain_migration(name).await?;
        let mut people = Vec::new();
        while let Some(job) = queue
            .claim_next("Worker", "a-worker", std::time::Duration::from_secs(60))
            .await?
        {
            let name = job.payload["jobName"].as_str().ok_or("a job has a name")?;
            assert_eq!(name, SET_UP_JOB);
            people.push(job.payload["data"]["userId"].clone());
            let mut registered = executors.extra_jobs().iter().copied();
            let spec = registered
                .find(|spec| spec.name == name)
                .ok_or("no such job")?;
            let deadline = JobDeadline::new(Some(Utc::now() + Duration::minutes(5)));
            let context = WorkerJobContext::new(name, spec.queue, job.payload.clone(), deadline);
            executors.resolve(spec).execute(spec, &context).await?;
        }
        assert_eq!(people, left);

        let has: Vec<(Uuid, i64, i64, i64, i64)> = sqlx::query_as(
            r#"SELECT "userId",
                      (SELECT count(*) FROM "UserEmail" w WHERE w."userId" = m."userId"),
                      (SELECT count(*) FROM "UserNotificationRule" r WHERE r."userId" = m."userId"),
                      (SELECT count(*) FROM "UserOnCallShiftReminder" s WHERE s."userId" = m."userId"),
                      (SELECT count(*) FROM "UserNotificationSetting" s WHERE s."userId" = m."userId")
               FROM "TeamMember" m ORDER BY "createdAt", "_id""#,
        )
        .fetch_all(&pool)
        .await?;
        for (person, expected) in [
            // A rule for incidents, for alerts and for the episodes of each, and two of shifts.
            (left_without, (1, 6, 1, 56)),
            (set_up, (0, 0, 1, 56)),
            (invited, (0, 0, 0, 0)),
            (unverified, (0, 0, 0, 0)),
        ] {
            let of_person = has.iter().find(|row| row.0 == person).ok_or("no row")?;
            let found = (of_person.1, of_person.2, of_person.3, of_person.4);
            assert_eq!(found, expected, "{person}");
        }
    }
    pool.close().await;
    Ok(())
}

/// The latest request of a monitor whose Keep request content was changed since it came is shown as
/// the setting says now, and one that is shown so already is left as it is (#20606).
#[tokio::test]
async fn latest_requests_are_shown_as_their_monitors_say() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let [project, status] = [(); 2].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme-{project}');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ('{status}', 1, '{project}', 'Up', 'up', '#22c55e', 1);"#
    )))
    .execute(&pool)
    .await?;
    let came = json!({
        "requestMethod": "POST",
        "requestHeaders": { "authorization": "Bearer abc.def.ghi" },
        "requestBody": { "status": "down" },
    });
    let evaluation = json!({ "events": [] });
    let with_content = json!({
        "requestMethod": "POST",
        "requestHeaders": { "authorization": "[REDACTED]" },
        "requestBody": { "status": "down" },
        "evaluationSummary": evaluation,
    });
    let without_content = json!({
        "requestMethod": "POST",
        "isResponseContentOmitted": true,
        "evaluationSummary": evaluation,
    });
    let as_it_was = json!({ "requestMethod": "PUT" });
    let changed_at = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).single();
    let changed_at = changed_at.ok_or("a time")?;
    let mut monitors = Vec::new();
    for (keeps_content, seen, seen_then) in [
        (false, &with_content, &without_content),
        (true, &without_content, &with_content),
        (true, &as_it_was, &as_it_was),
    ] {
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor"
                 ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "updatedAt",
                  "keepResponseContent", "incomingMonitorRequest", "incomingMonitorRequestAsReceived")
               VALUES (1, $1, 'Backup', gen_random_uuid()::text, 'Incoming Request', $2, $3, $4, $5, $6)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(status)
        .bind(changed_at)
        .bind(keeps_content)
        .bind(seen)
        .bind(&came)
        .fetch_one(&pool)
        .await?;
        monitors.push((monitor, seen_then));
    }

    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &services.env(&[]),
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    // Twice, as an interrupted upgrade does.
    for _ in 0..2 {
        let name = "Repair:LatestRequestsFollowTheirSwitch";
        runner.run_domain_migration(name).await?;
        for (monitor, seen) in &monitors {
            let row: (Value, Value, DateTime<Utc>) = sqlx::query_as(
                r#"SELECT "incomingMonitorRequest", "incomingMonitorRequestAsReceived", "updatedAt"
                   FROM "Monitor" WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .fetch_one(&pool)
            .await?;
            assert_eq!(row, ((*seen).clone(), came.clone(), changed_at));
        }
    }
    pool.close().await;
    Ok(())
}

/// On a self-hosted server (`BILLING_ENABLED=false`), `Repair:InvitedMembersVerifiedWithoutBilling`
/// marks accepted passwordless members verified and queues default paging setup for them once,
/// leaving pending invitations and password-bearing unverified accounts untouched. When billing is
/// enabled, it makes no changes (#21690).
#[tokio::test]
async fn invited_members_without_billing_are_verified_and_set_up() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let pool = composition.datastores.postgres.clone();
    workers::ensure_queue(&pool).await?;

    let [project, team, affected, pending_invite, with_password] = [(); 5].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Acme', 'acme-{project}');
           INSERT INTO "IncidentSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, '{project}', 'Critical', 'critical', '#dc2626', 1);
           INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, '{project}', 'High', 'high', '#dc2626', 1);
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'SRE', 'sre-{team}');
           INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified", "password")
           VALUES
             ('{affected}', 1, 'Affected', '{affected}@example.com', '{affected}', false, NULL),
             ('{pending_invite}', 1, 'Pending', '{pending_invite}@example.com', '{pending_invite}', false, NULL),
             ('{with_password}', 1, 'SignedUp', '{with_password}@example.com', '{with_password}', false, 'hashed-pw');
           INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES
             (1, '{project}', '{team}', '{affected}', true),
             (1, '{project}', '{team}', '{pending_invite}', false),
             (1, '{project}', '{team}', '{with_password}', true);"#
    )))
    .execute(&pool)
    .await?;

    let repair_name = "Repair:InvitedMembersVerifiedWithoutBilling";

    // 1. With BILLING_ENABLED=true, the repair is a no-op.
    let cloud_runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &services.env(&[("BILLING_ENABLED", "true")]),
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    cloud_runner.run_domain_migration(repair_name).await?;
    let affected_verified: bool =
        sqlx::query_scalar(r#"SELECT "isEmailVerified" FROM "User" WHERE "_id" = $1"#)
            .bind(affected)
            .fetch_one(&pool)
            .await?;
    assert!(!affected_verified);
    let queued_cloud: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(queued_cloud, 0);

    // 2. With BILLING_ENABLED=false (self-hosted), run twice to prove idempotency.
    let self_hosted_runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &services.env(&[("BILLING_ENABLED", "false")]),
        ENCRYPTION_SECRET.to_string(),
        None,
    );
    let mut executors = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::register_executors(
        &mut executors,
        &workers::executor_deps(&composition, false),
    );
    let queue = PgJobQueue::new(pool.clone());

    for expected_people in [vec![json!(affected)], Vec::new()] {
        self_hosted_runner.run_domain_migration(repair_name).await?;
        let mut people = Vec::new();
        while let Some(job) = queue
            .claim_next("Worker", "a-worker", std::time::Duration::from_secs(60))
            .await?
        {
            let name = job.payload["jobName"].as_str().ok_or("a job has a name")?;
            assert_eq!(name, SET_UP_JOB);
            people.push(job.payload["data"]["userId"].clone());
            let mut registered = executors.extra_jobs().iter().copied();
            let spec = registered
                .find(|spec| spec.name == name)
                .ok_or("no such job")?;
            let deadline = JobDeadline::new(Some(Utc::now() + Duration::minutes(5)));
            let context = WorkerJobContext::new(name, spec.queue, job.payload.clone(), deadline);
            executors.resolve(spec).execute(spec, &context).await?;
        }
        assert_eq!(people, expected_people);
    }

    let verified_flags: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "_id", "isEmailVerified" FROM "User" WHERE "_id" = ANY($1::uuid[])"#,
    )
    .bind([affected, pending_invite, with_password].as_slice())
    .fetch_all(&pool)
    .await?;
    for (uid, expected_verified) in [
        (affected, true),
        (pending_invite, false),
        (with_password, false),
    ] {
        let actual = verified_flags
            .iter()
            .find(|(id, _)| *id == uid)
            .map(|(_, flag)| *flag)
            .ok_or("missing user row")?;
        assert_eq!(actual, expected_verified, "{uid}");
    }

    let setup_counts: (i64, i64, i64, i64) = sqlx::query_as(
        r#"SELECT
              (SELECT count(*) FROM "UserEmail" WHERE "userId" = $1),
              (SELECT count(*) FROM "UserNotificationRule" WHERE "userId" = $1),
              (SELECT count(*) FROM "UserOnCallShiftReminder" WHERE "userId" = $1),
              (SELECT count(*) FROM "UserNotificationSetting" WHERE "userId" = $1)"#,
    )
    .bind(affected)
    .fetch_one(&pool)
    .await?;
    assert_eq!(setup_counts, (1, 6, 1, 56));

    pool.close().await;
    Ok(())
}

/// A self-hosted server that cannot send email knows, after `Repair:AddressesNobodyProvedAreKnown`,
/// whose address nobody has proved: of the accounts that somebody chose a password for, all but
/// the master admins'. Where email is set up, and on the cloud, nothing changes. While nobody can
/// say whether it is, the repair fails and is left for the next start.
#[tokio::test]
async fn addresses_nobody_proved_are_known_where_no_email_is_sent() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let chosen = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "password",
               "isPasswordGenerated", "isMasterAdmin", "deletedAt")
           SELECT CASE WHEN a."of" = 'chosen' THEN $1 ELSE gen_random_uuid() END, 1,
               a."of" || '@example.com', a."of", a."isVerified", a."password", a."isGenerated",
               a."isAdmin", CASE WHEN a."of" = 'deleted' THEN now() END
           FROM (VALUES
               ('chosen', true, 'hashed', false, false),
               ('generated', true, 'hashed', true, false),
               ('invited', true, NULL, false, false),
               ('claimable', true, '', false, false),
               ('waiting', false, 'hashed', false, false),
               ('admin', true, 'hashed', false, true),
               ('deleted', true, 'hashed', false, false)
           ) AS a ("of", "isVerified", "password", "isGenerated", "isAdmin")"#,
    )
    .bind(chosen)
    .execute(&pool)
    .await?;

    let smtp = [
        ("GLOBAL_EMAIL_SERVER_TYPE", "Custom SMTP"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "oneuptime@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
    ];
    let cloud = [("BILLING_ENABLED", "true")];
    let repaired = async |env: &[(&str, &str)]| {
        let runner = AppDomainDataMigrationRunner::new(
            pool.clone(),
            None,
            None,
            &services.env(env),
            ENCRYPTION_SECRET.to_string(),
            None,
        );
        let ran = runner
            .run_domain_migration("Repair:AddressesNobodyProvedAreKnown")
            .await;
        let unproved: Vec<Uuid> =
            sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "isEmailUnproved""#)
                .fetch_all(&pool)
                .await?;
        Ok::<_, sqlx::Error>((ran.is_ok(), unproved))
    };
    assert_eq!(repaired(&smtp).await?, (true, vec![]));
    assert_eq!(repaired(&cloud).await?, (true, vec![]));

    // Set up, but for a secret that nobody can decrypt any more: no reason to hold up an update.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "sendgridApiKey",
               "sendgridFromEmail", "sendgridFromName")
           VALUES ($1, 1, 'Sendgrid', $2, 'oneuptime@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = EXCLUDED."emailServerType",
               "sendgridApiKey" = EXCLUDED."sendgridApiKey",
               "sendgridFromEmail" = EXCLUDED."sendgridFromEmail",
               "sendgridFromName" = EXCLUDED."sendgridFromName""#,
    )
    .bind(Uuid::nil())
    .bind(ou_crypto::encrypt("a-key", "a-secret-of-before"))
    .execute(&pool)
    .await?;
    assert_eq!(repaired(&[]).await?, (true, vec![]));

    let rename = |from: &str, to: &str| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"ALTER TABLE "{from}" RENAME TO "{to}""#
        )))
    };
    rename("GlobalConfig", "Away").execute(&pool).await?;
    assert_eq!(repaired(&[]).await?, (false, vec![]));
    rename("Away", "GlobalConfig").execute(&pool).await?;

    sqlx::query(r#"UPDATE "GlobalConfig" SET "emailServerType" = NULL, "sendgridApiKey" = NULL"#)
        .execute(&pool)
        .await?;
    // Twice, as an interrupted upgrade does.
    for _ in 0..2 {
        assert_eq!(repaired(&[]).await?, (true, vec![chosen]));
    }
    pool.close().await;
    Ok(())
}
