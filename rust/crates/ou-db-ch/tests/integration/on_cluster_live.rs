//! A statement that every host of the cluster does, on a real ClickHouse
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): what
//! comes of a host that is late with it, and of one on which it fails.

use ou_db_ch::testing::{client_for, TEST_CLUSTER};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, QuerySettings, SettingValue, Statement};
use ou_testkit::TestClickHouseDatabase;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How long ClickHouse waits for a host here, in seconds.
const SHORT_WAIT: u64 = 1;

/// A client that lets ClickHouse wait `seconds` for the hosts.
fn client_waiting(
    db: &TestClickHouseDatabase,
    seconds: u64,
) -> Result<ClickHouseClient, Box<dyn std::error::Error>> {
    let mut config = ClickHouseConfig::new(db.server().base_url.clone());
    config.database = db.database().to_string();
    config.username = db.server().username.clone();
    config.password = db.server().password.clone();
    config.request_timeout = Duration::from_secs(600);
    config.statement_settings = vec![("distributed_ddl_task_timeout", seconds.to_string())];
    Ok(ClickHouseClient::new(config)?)
}

#[tokio::test]
async fn a_late_host_is_no_error_and_one_on_which_it_failed_is() -> TestResult {
    let db = ou_testkit::or_skip!(TestClickHouseDatabase::reserve()?);
    let patient = client_waiting(&db, 300)?;
    let table = format!("{}.t", db.database());
    for sql in [
        format!("CREATE DATABASE {} ON CLUSTER '{TEST_CLUSTER}'", db.database()),
        format!("CREATE TABLE {table} ON CLUSTER '{TEST_CLUSTER}' (a UInt8, b UInt8) ENGINE = ReplicatedMergeTree('/clickhouse/tables/{{uuid}}/{{shard}}', '{{replica}}') ORDER BY a"),
        format!("INSERT INTO {table} VALUES (1, 0), (2, 0)"),
    ] {
        patient.execute_on_server(&sql).await?;
    }

    // A host that failed is an error for a migration, which sends text, and for a job's statement.
    let impossible = format!("ALTER TABLE {table} ON CLUSTER '{TEST_CLUSTER}' DROP COLUMN nope");
    let failed = patient.execute_on_server(&impossible).await;
    assert!(failed.is_err_and(|error| error.to_string().contains("nope")));
    let wait = |seconds| {
        let settings = QuerySettings::default();
        settings.with_additional("distributed_ddl_task_timeout", SettingValue::Int(seconds))
    };
    let statement = Statement::from_sql(&impossible);
    let failed = patient.execute_statement(&statement, &wait(300)).await;
    assert!(failed.is_err_and(|error| error.to_string().contains("nope")));

    // The host needs two seconds, and is waited for one.
    let slow = format!(
        "ALTER TABLE {table} ON CLUSTER '{TEST_CLUSTER}' UPDATE b = b + 1 + sleepEachRow(1) WHERE 1 SETTINGS mutations_sync = 1"
    );
    let answer = client_waiting(&db, SHORT_WAIT)?
        .execute_on_server(&slow)
        .await?;
    assert!(answer.contains(r"\N"), "{answer}");
    let slow = slow.replace(" SETTINGS mutations_sync = 1", "");
    let settings = wait(SHORT_WAIT).with_additional("mutations_sync", SettingValue::Int(1));
    let answer = client_for(&db)?
        .execute_statement(&Statement::from_sql(&slow), &settings)
        .await?;
    assert!(answer.contains(r"\N"), "{answer}");

    // ClickHouse has kept both for it.
    let last = format!("ALTER TABLE {table} ON CLUSTER '{TEST_CLUSTER}' COMMENT COLUMN b 'done'");
    let answer = patient.execute_on_server(&last).await?;
    assert!(!answer.contains(r"\N"), "{answer}");
    let rows = patient
        .execute(&format!("SELECT sum(b) FROM {table}"))
        .await?;
    assert_eq!(rows.trim(), "4");
    Ok(())
}
