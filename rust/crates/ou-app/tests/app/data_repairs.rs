//! What an earlier build of this server stored wrongly, put right once
//! (`ou_setup::data_migrations::REPAIRS`).

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseClient};
use ou_setup::data_migrations::{
    run_data_migrations, DataMigrationStep, GlobalConfigUpdate, DATA_MIGRATION_LOCK_WAIT, REPAIRS,
};
use ou_setup::global_config::CapacitySeed;
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_setup::run_record::RunRecorder;
use ou_telemetry::correlation::{entity_key, EntityType};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::support::{rows_once, Services, TestResult};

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

/// A server that starts while ClickHouse is away runs every repair that does not read it, and
/// leaves the others until it answers (#17777).
#[tokio::test]
async fn a_start_without_clickhouse_runs_the_repairs_that_do_not_read_it() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let names = REPAIRS.map(str::to_string);
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = ANY($1)"#)
        .bind(&names)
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
    // One that reads ClickHouse fails here if the list of those that wait for it lacks it.
    let report = run_data_migrations(&pool, &RunRecorder::begin_job(version), &step).await?;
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
