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

/// The attributes a scrub rule names, which an earlier build stored as the text the Dashboard sent,
/// are a list with every one of them. What is a list, or nothing, stays (#18156).
#[tokio::test]
async fn the_attributes_scrub_rules_name_become_lists() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Rules', 'rules')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let sixty: Vec<String> = (0..60).map(|number| format!("key_{number:02}")).collect();
    let stored = [
        ("a list", json!(["User", "user"])),
        ("a list as JSON", json!(r#"["customer_name"]"#)),
        ("many", json!(sixty.join("\n"))),
        ("nothing", Value::Null),
        ("typed", json!("customer_name\r\n request.headers,\n")),
    ];
    for table in ["LogScrubRule", "TraceScrubRule"] {
        for (name, keys) in &stored {
            let keys = (!keys.is_null()).then_some(keys);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("version", "projectId", "name", "patternType", "attributeKeys")
                   VALUES (1, $1, $2, 'email', $3)"#
            )))
            .bind(project)
            .bind(name)
            .bind(keys)
            .execute(&pool)
            .await?;
        }
    }

    let env = services.env(&[]);
    let secret = ENCRYPTION_SECRET.to_string();
    let runner = AppDomainDataMigrationRunner::new(pool.clone(), None, None, &env, secret, None);
    for _ in 0..2 {
        let name = "Repair:ScrubRulesListTheAttributesTheyName";
        runner.run_domain_migration(name).await?;
    }
    for table in ["LogScrubRule", "TraceScrubRule"] {
        let rules: Vec<(String, Option<Value>, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(
            format!(r#"SELECT "name", "attributeKeys", "version" FROM "{table}" ORDER BY "name""#),
        ))
        .fetch_all(&pool)
        .await?;
        let expected = [
            ("a list", Some(json!(["User", "user"])), 1),
            ("a list as JSON", Some(json!(["customer_name"])), 2),
            ("many", Some(json!(sixty)), 2),
            ("nothing", None, 1),
            (
                "typed",
                Some(json!(["customer_name", "request.headers"])),
                2,
            ),
        ];
        assert_eq!(
            rules,
            expected.map(|(name, keys, version)| (name.to_string(), keys, version)),
            "{table}"
        );
    }
    pool.close().await;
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
