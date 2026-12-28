//! The ClickHouse baseline against a real ClickHouse cluster
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_ch::testing::{client_for, fresh_clickhouse, TEST_CLUSTER};
use ou_db_ch::{
    apply_clickhouse_baseline, apply_clickhouse_migrations, build_change_event_db_row,
    build_deployment_status_change_entry, build_release_change_entry,
    deserialize_clickhouse_json_row, parse_github_deployment_status, parse_github_release,
    plan_clickhouse_baseline, plan_clickhouse_migrations, write_change_event_to_clickhouse,
    ClickHouseBaseline, ClickHouseClient, ClickHouseConfig, ClickHouseError,
    ClickHouseSchemaMigration, ClusterTarget, GitHubChangeRepository, LocalDiskWal, ObjectKind,
    WalConfig, WalRecord, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS, SCHEMA_MIGRATIONS_TABLE,
};
use ou_schema_ir::ch_tables;
use ou_testkit::{schema_differences, TestClickHouseDatabase};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SAMPLE: &str = "-- ou:statement EventsLocal\nCREATE TABLE __OU_DATABASE__.EventsLocal\n(\n    `projectId` String,\n    `time` DateTime\n)\nENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\nORDER BY (projectId, time)\n\n-- ou:statement Events\nCREATE TABLE __OU_DATABASE__.Events\n(\n    `projectId` String,\n    `time` DateTime\n)\nENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'EventsLocal', cityHash64(projectId))\n\n-- ou:statement EventCounts\nCREATE TABLE __OU_DATABASE__.EventCounts\n(\n    `projectId` String,\n    `events` AggregateFunction(count)\n)\nENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\nORDER BY projectId\n\n-- ou:statement EventCounts_mv\nCREATE MATERIALIZED VIEW __OU_DATABASE__.EventCounts_mv TO __OU_DATABASE__.EventCounts\n(\n    `projectId` String,\n    `events` AggregateFunction(count)\n)\nAS SELECT projectId, countState() AS events\nFROM __OU_DATABASE__.EventsLocal\nGROUP BY projectId\n";

fn reserve(
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, Box<dyn std::error::Error>> {
    match TestClickHouseDatabase::reserve()? {
        Some(db) => {
            let client = client_for(&db)?;
            Ok(Some((db, client)))
        }
        None => Ok(None),
    }
}

/// How many of its background repairs of the severities ClickHouse has not finished.
async fn unfinished_repairs(client: &ClickHouseClient) -> Result<String, ClickHouseError> {
    let count = "SELECT count() FROM system.mutations WHERE database = currentDatabase() \
                 AND table = 'LogItemV3Local' AND command LIKE '%UPDATE severityText%' AND NOT is_done";
    Ok(client.execute(count).await?.trim().to_string())
}

async fn until_severities_are_right(client: &ClickHouseClient) -> TestResult {
    for _ in 0..600 {
        if unfinished_repairs(client).await? == "0" {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err("ClickHouse did not repair the severities within a minute".into())
}

#[tokio::test]
async fn a_new_database_gets_every_table_and_view_once() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(reserve()?);
    let baseline = ClickHouseBaseline::parse(SAMPLE)?;
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, Some("rand()"))?;

    let plan = plan_clickhouse_baseline(&client, &baseline, &target).await?;
    assert!(plan.cluster_found);
    assert!(!plan.database_exists);
    assert_eq!(plan.missing.len(), 4);

    let report = apply_clickhouse_baseline(&client, &baseline, &target).await?;
    assert!(report.database_created);
    assert_eq!(
        report.created,
        ["EventsLocal", "Events", "EventCounts", "EventCounts_mv"]
    );
    assert_eq!(report.existing, 0);

    // The view feeds its table, through the Distributed one.
    client
        .execute("INSERT INTO EventsLocal (projectId, time) VALUES ('p1', now()), ('p1', now())")
        .await?;
    let counted = client
        .execute("SELECT countMerge(events) FROM EventCounts WHERE projectId = 'p1'")
        .await?;
    assert_eq!(counted.trim(), "2");
    let engine = client
        .execute(&format!(
            "SELECT engine_full FROM system.tables WHERE database = '{}' AND name = 'Events'",
            db.database()
        ))
        .await?;
    assert!(engine.contains("rand()"), "{engine}");

    // Again: nothing to create.
    let again = apply_clickhouse_baseline(&client, &baseline, &target).await?;
    assert!(!again.database_created);
    assert!(again.created.is_empty());
    assert_eq!(again.existing, 4);

    // A table dropped by hand comes back; a column dropped by hand is reconciled via ALTER TABLE.
    client.execute("DROP TABLE EventCounts_mv SYNC").await?;
    let healed = apply_clickhouse_baseline(&client, &baseline, &target).await?;
    assert_eq!(healed.created, ["EventCounts_mv"]);
    client
        .execute(&format!(
            "ALTER TABLE {}.Events ON CLUSTER '{TEST_CLUSTER}' DROP COLUMN time",
            db.database()
        ))
        .await?;
    let plan = plan_clickhouse_baseline(&client, &baseline, &target).await?;
    assert_eq!(plan.missing_columns["Events"], ["time"]);
    let healed_col = apply_clickhouse_baseline(&client, &baseline, &target).await?;
    assert_eq!(healed_col.added_columns["Events"], ["time"]);
    let plan_after = plan_clickhouse_baseline(&client, &baseline, &target).await?;
    assert!(plan_after.missing_columns.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_server_without_the_cluster_is_refused() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(reserve()?);
    let baseline = ClickHouseBaseline::parse(SAMPLE)?;
    let target = ClusterTarget::new(db.database(), "no_such_cluster", None)?;
    let plan = plan_clickhouse_baseline(&client, &baseline, &target).await?;
    assert!(!plan.cluster_found);
    assert!(matches!(
        apply_clickhouse_baseline(&client, &baseline, &target).await,
        Err(ClickHouseError::Schema(reason)) if reason.contains("no cluster named 'no_such_cluster'")
    ));
    Ok(())
}

#[tokio::test]
async fn a_statement_clickhouse_refuses_is_named() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(reserve()?);
    let broken = ClickHouseBaseline::parse(
        "-- ou:statement Broken\nCREATE TABLE __OU_DATABASE__.Broken\n(\n    `x` NoSuchType\n)\nENGINE = MergeTree ORDER BY x\n",
    )?;
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
    assert!(matches!(
        apply_clickhouse_baseline(&client, &broken, &target).await,
        Err(ClickHouseError::Schema(reason)) if reason.starts_with("creating Broken failed")
    ));
    Ok(())
}

#[tokio::test]
async fn an_unreachable_server_is_reported() -> TestResult {
    let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let baseline = ClickHouseBaseline::parse(SAMPLE)?;
    let target = ClusterTarget::new("oneuptime", TEST_CLUSTER, None)?;
    assert!(plan_clickhouse_baseline(&client, &baseline, &target)
        .await
        .is_err());
    assert!(apply_clickhouse_baseline(&client, &baseline, &target)
        .await
        .is_err());
    // ClickHouse answers, but not to this user.
    let (db, _) = ou_testkit::or_skip!(reserve()?);
    let mut config = ClickHouseConfig::new(db.server().base_url.clone());
    config.username = "nobody".into();
    config.password = "wrong".into();
    let refused = ClickHouseClient::new(config)?;
    assert!(matches!(
        plan_clickhouse_baseline(&refused, &baseline, &target).await,
        Err(ClickHouseError::Http(_))
    ));
    Ok(())
}

/// Where the database is otherwise than the schema describes it (#18339). What is read through a
/// table `Name` is kept in `NameLocal`, which has the same columns.
async fn differences(client: &ClickHouseClient) -> Result<Vec<String>, ClickHouseError> {
    #[derive(Deserialize)]
    struct Stored {
        column: String,
        kind: String,
    }
    let columns = format!(
        "SELECT concat(table, '.', name) AS column, type AS kind FROM system.columns \
         WHERE database = currentDatabase() AND table != '{SCHEMA_MIGRATIONS_TABLE}' \
         AND table NOT IN (SELECT name FROM system.tables \
         WHERE database = currentDatabase() AND engine = 'MaterializedView')"
    );
    let stored: Vec<Stored> = client.query_readonly_json_rows(&columns, 60).await?;
    let stored = stored
        .into_iter()
        .map(|stored| (stored.column, stored.kind));

    let mut described = BTreeMap::new();
    for table in ch_tables() {
        for column in table.columns() {
            let (table, column, kind) = (table.table_name, column.key, column.clickhouse_type);
            described.insert(format!("{table}.{column}"), kind.to_string());
            described.insert(format!("{table}Local.{column}"), kind.to_string());
        }
    }
    Ok(schema_differences(&described, &stored.collect()))
}

#[tokio::test]
async fn the_real_baseline_creates_the_node_release_s_tables() -> TestResult {
    let started = std::time::Instant::now();
    let (db, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    eprintln!("baseline applied in {:?}", started.elapsed());
    let baseline = ClickHouseBaseline::embedded()?;
    let tables = client
        .execute(&format!(
            "SELECT count() FROM system.tables WHERE database = '{}' AND name != '{SCHEMA_MIGRATIONS_TABLE}'",
            db.database()
        ))
        .await?;
    assert_eq!(tables.trim(), baseline.objects().len().to_string());
    let found = differences(&client).await?;
    assert!(
        found.is_empty(),
        "rust/schema-ir/schema-ir.json.gz and rust/crates/ou-db-ch/baseline/schema.sql differ: \
         {found:#?}. A column stands in both, in the second one in two tables: `Name`, and \
         `NameLocal` that keeps its rows."
    );
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
    let plan = plan_clickhouse_baseline(&client, baseline, &target).await?;
    assert!(plan.missing.is_empty());
    assert!(plan.missing_columns.is_empty());
    assert!(plan.missing_indexes.is_empty());
    assert!(plan.missing_projections.is_empty());
    assert!(plan.pending_migrations.is_empty());

    // Dropping a skip index and projection on LogItemV3Local is detected and healed.
    client
        .execute(&format!(
            "ALTER TABLE {}.LogItemV3Local ON CLUSTER '{TEST_CLUSTER}' DROP INDEX idx_severity",
            db.database()
        ))
        .await?;
    client
        .execute(&format!(
            "ALTER TABLE {}.LogItemV3Local ON CLUSTER '{TEST_CLUSTER}' DROP PROJECTION proj_severity_histogram_v2",
            db.database()
        ))
        .await?;
    let drifted = plan_clickhouse_baseline(&client, baseline, &target).await?;
    assert!(drifted
        .missing_indexes
        .get("LogItemV3Local")
        .is_some_and(|v| v.contains(&"idx_severity".to_string())));
    assert!(drifted
        .missing_projections
        .get("LogItemV3Local")
        .is_some_and(|v| v.contains(&"proj_severity_histogram_v2".to_string())));
    let healed = apply_clickhouse_baseline(&client, baseline, &target).await?;
    assert_eq!(healed.undone(), None);
    assert!(healed
        .added_indexes
        .get("LogItemV3Local")
        .is_some_and(|v| v.contains(&"idx_severity".to_string())));
    assert!(healed
        .added_projections
        .get("LogItemV3Local")
        .is_some_and(|v| v.contains(&"proj_severity_histogram_v2".to_string())));

    // Each view of the release is made anew where another one has its name.
    let views = baseline.objects().iter();
    let views = views.filter(|object| object.kind() == ObjectKind::MaterializedView);
    let mut names = Vec::new();
    for view in views {
        let (name, fills) = (view.name(), view.fills_table().ok_or("a table to fill")?);
        client.execute(&format!("DROP VIEW {name} SYNC")).await?;
        client
            .execute(&format!(
                "CREATE MATERIALIZED VIEW {name} TO {fills} AS SELECT projectId FROM ChangeEventV1Local"
            ))
            .await?;
        names.push(name);
    }
    let anew = apply_clickhouse_baseline(&client, baseline, &target).await?;
    assert_eq!(anew.undone(), None);
    assert_eq!(anew.views_made_anew, names);

    // Custom ordered ClickHouse schema migration runs once and is idempotent on rerun.
    let custom = [ClickHouseSchemaMigration {
        name: "20261216_test_add_note_col",
        description: "Test migration adding a column on cluster",
        required_tables: &["ChangeEventV1Local"],
        statements: &[
            "ALTER TABLE __OU_DATABASE__.ChangeEventV1Local ON CLUSTER '__OU_CLUSTER__' \
             ADD COLUMN IF NOT EXISTS `migrationTestNote` Nullable(String)",
        ],
        background_update: None,
    }];
    let pending = plan_clickhouse_migrations(&client, &target, &custom).await?;
    assert_eq!(pending, ["20261216_test_add_note_col"]);
    let applied = apply_clickhouse_migrations(&client, &target, &custom).await?;
    assert_eq!(applied, ["20261216_test_add_note_col"]);
    let rerun = apply_clickhouse_migrations(&client, &target, &custom).await?;
    assert!(rerun.is_empty());
    // Its column is one that the schema does not have.
    assert_eq!(
        differences(&client).await?,
        ["the schema has no ChangeEventV1Local.migrationTestNote"]
    );

    // Built-in severity canonicalization migration repairs legacy non-canonical rows.
    let now_str = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let ret_str = (chrono::Utc::now() + chrono::Duration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let bad_rows = format!(
        "{}\n{}\n",
        json!({
            "_id": "01960000-0000-7000-8000-000000000001",
            "createdAt": now_str,
            "projectId": "proj-mig",
            "time": format!("{now_str}.000000000"),
            "timeUnixNano": 1_700_000_000_000_000_000i64,
            "severityText": "WARN",
            "severityNumber": 13,
            "body": "legacy warn",
            "retentionDate": ret_str,
        }),
        json!({
            "_id": "01960000-0000-7000-8000-000000000002",
            "createdAt": now_str,
            "projectId": "proj-mig",
            "time": format!("{now_str}.000000000"),
            "timeUnixNano": 1_700_000_000_000_000_001i64,
            "severityText": "CRIT",
            "severityNumber": 0,
            "body": "legacy crit",
            "retentionDate": ret_str,
        })
    );
    client
        .insert_json_each_row_bytes("LogItemV3", bad_rows.as_bytes())
        .await?;
    // ClickHouse, held up here, repairs them in its background: nothing waits for it.
    until_severities_are_right(&client).await?;
    client.execute("SYSTEM STOP MERGES LogItemV3Local").await?;
    let repair = ClickHouseSchemaMigration {
        name: "20261216_test_rerun_severity_repair",
        description: "Verify severity repair statement on legacy rows",
        ..ou_db_ch::BUILTIN_CLICKHOUSE_MIGRATIONS[0]
    };
    let applied = apply_clickhouse_migrations(&client, &target, &[repair]).await?;
    assert_eq!(applied, [repair.name]);
    assert_eq!(unfinished_repairs(&client).await?, "1");
    // While it does, a run that finds none recorded does not send it again, nor record it.
    let unrecorded = ClickHouseSchemaMigration {
        name: "20261216_test_severity_repair_not_recorded",
        ..repair
    };
    let applied = apply_clickhouse_migrations(&client, &target, &[unrecorded]).await?;
    assert!(applied.is_empty());
    assert_eq!(unfinished_repairs(&client).await?, "1");
    let pending = plan_clickhouse_migrations(&client, &target, &[unrecorded]).await?;
    assert_eq!(pending, [unrecorded.name]);
    client.execute("SYSTEM START MERGES LogItemV3Local").await?;
    until_severities_are_right(&client).await?;
    #[derive(Deserialize)]
    struct SevRow {
        #[serde(rename = "severityText")]
        severity_text: String,
        body: String,
    }
    let repaired: Vec<SevRow> = client
        .query_readonly_json_rows(
            "SELECT severityText, body FROM LogItemV3 WHERE projectId = 'proj-mig' ORDER BY body ASC",
            10,
        )
        .await?;
    assert_eq!(repaired.len(), 2);
    assert_eq!(repaired[0].body, "legacy crit");
    assert_eq!(repaired[0].severity_text, "Fatal");
    assert_eq!(repaired[1].body, "legacy warn");
    assert_eq!(repaired[1].severity_text, "Warning");

    // GitHub deployment_status & release ChangeEventV1 rows round-trip through live ClickHouse!
    let repo = GitHubChangeRepository {
        organization_name: "acme".to_string(),
        repository_name: "web".to_string(),
    };
    let ds = parse_github_deployment_status(&json!({
        "action": "created",
        "deployment": {
            "id": 101,
            "sha": "aabbccdd11223344",
            "ref": "main",
            "environment": "production"
        },
        "deployment_status": {
            "id": 202,
            "state": "success",
            "description": "Shipped #55"
        }
    }))
    .ok_or("expected parsed deployment_status")?;
    let ds_entry =
        build_deployment_status_change_entry(&repo, &ds, Some("deliv-gh-1"), chrono::Utc::now());
    let _ = build_change_event_db_row(
        &ds_entry,
        "proj-gh",
        None,
        DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
        None,
        chrono::Utc::now(),
    );
    write_change_event_to_clickhouse(
        &client,
        "proj-gh",
        &ds_entry,
        None,
        DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
        None,
    )
    .await?;

    let rel = parse_github_release(&json!({
        "action": "published",
        "release": {
            "id": 303,
            "tag_name": "v1.9.0",
            "name": "v1.9.0",
            "body": "Fixes #99",
            "draft": false
        }
    }))
    .ok_or("expected parsed release")?;
    let rel_entry = build_release_change_entry(&repo, &rel, Some("deliv-gh-2"), chrono::Utc::now());
    write_change_event_to_clickhouse(
        &client,
        "proj-gh",
        &rel_entry,
        None,
        DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
        None,
    )
    .await?;

    #[derive(Deserialize)]
    struct ChangeRow {
        #[serde(rename = "eventType")]
        event_type: String,
        title: String,
        cnt: Option<u64>,
    }
    let changes: Vec<ChangeRow> = client
        .query_readonly_json_rows(
            "SELECT eventType, title FROM ChangeEventV1 WHERE projectId = 'proj-gh' AND retentionDate >= now() ORDER BY title ASC",
            10,
        )
        .await?;
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].event_type, "deployment");
    assert!(changes[0].title.contains("Deployed web main in production"));
    assert!(changes[1].title.contains("Released web v1.9.0"));
    assert!(changes[0].cnt.is_none());

    // Quoted 64-bit integer deserialization (ClickHouse < 25.8 compatibility).
    #[derive(Deserialize)]
    struct CountRow {
        total: u64,
        signed: i64,
        label: String,
    }
    let parsed_quoted: CountRow = deserialize_clickhouse_json_row(
        r#"{"total":"9007199254740993","signed":"-42","label":"12345"}"#,
    )?;
    assert_eq!(parsed_quoted.total, 9_007_199_254_740_993);
    assert_eq!(parsed_quoted.signed, -42);
    assert_eq!(parsed_quoted.label, "12345");

    // Coalesced & concurrent multi-table WAL flush against live ClickHouse.
    let wal_dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(wal_dir.path().join("wal")))?;
    for i in 0..5 {
        let log_line = format!(
            "{}\n",
            json!({
                "_id": format!("01960000-0000-7000-8000-00000000010{i}"),
                "createdAt": now_str,
                "projectId": "proj-wal-merge",
                "time": format!("{now_str}.00000000{i}"),
                "timeUnixNano": 1_700_000_000_000_000_100i64 + i,
                "severityText": "Information",
                "severityNumber": 9,
                "body": format!("coalesced-{i}"),
                "retentionDate": ret_str,
            })
        );
        wal.append_sync(&WalRecord {
            table: "LogItemV3".to_string(),
            payload: log_line.into_bytes(),
        })?;
    }
    let flush_report = client.flush_wal_detailed(&wal).await?;
    assert_eq!(flush_report.flushed_records, 5);
    assert_eq!(
        flush_report.merged_inserts, 1,
        "5 small records for the same table should coalesce into 1 ClickHouse INSERT"
    );
    #[derive(Deserialize)]
    struct Cnt {
        c: u64,
    }
    let landed: Vec<Cnt> = client
        .query_readonly_json_rows(
            "SELECT count() AS c FROM LogItemV3 WHERE projectId = 'proj-wal-merge'",
            10,
        )
        .await?;
    assert_eq!(landed.first().map(|r| r.c), Some(5));
    Ok(())
}
