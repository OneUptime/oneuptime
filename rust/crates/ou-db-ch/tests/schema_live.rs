//! The ClickHouse baseline against a real ClickHouse cluster
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_ch::testing::{client_for, fresh_clickhouse, TEST_CLUSTER};
use ou_db_ch::{
    apply_clickhouse_baseline, plan_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient,
    ClickHouseConfig, ClickHouseError, ClusterTarget,
};
use ou_testkit::TestClickHouseDatabase;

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

#[tokio::test]
async fn a_new_database_gets_every_table_and_view_once() -> TestResult {
    let Some((db, client)) = reserve()? else {
        return Ok(());
    };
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

    // A table dropped by hand comes back; a column dropped by hand is refused.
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
    assert!(matches!(
        apply_clickhouse_baseline(&client, &baseline, &target).await,
        Err(ClickHouseError::Schema(reason)) if reason.contains("Events (time)")
    ));
    Ok(())
}

#[tokio::test]
async fn a_server_without_the_cluster_is_refused() -> TestResult {
    let Some((db, client)) = reserve()? else {
        return Ok(());
    };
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
    let Some((db, client)) = reserve()? else {
        return Ok(());
    };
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
    let Some((db, _)) = reserve()? else {
        return Ok(());
    };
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

#[tokio::test]
async fn the_real_baseline_creates_the_node_release_s_tables() -> TestResult {
    let started = std::time::Instant::now();
    let Some((db, client)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    eprintln!("baseline applied in {:?}", started.elapsed());
    let baseline = ClickHouseBaseline::embedded()?;
    let tables = client
        .execute(&format!(
            "SELECT count() FROM system.tables WHERE database = '{}'",
            db.database()
        ))
        .await?;
    assert_eq!(tables.trim(), baseline.objects().len().to_string());
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
    let plan = plan_clickhouse_baseline(&client, baseline, &target).await?;
    assert!(plan.missing.is_empty());
    assert!(plan.missing_columns.is_empty());
    Ok(())
}
