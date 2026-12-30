//! ClickHouse databases for tests, this crate's and those of the crates
//! above it (enable the `testing` feature in `[dev-dependencies]`).
//!
//! `fresh_clickhouse` hands a test a database of its own on the cluster of
//! `OU_TEST_CLICKHOUSE_URL`'s server, holding the baseline, as `oneuptime
//! migrate` leaves a new installation's. It is dropped with the fixture.
//! Without the variable the helper returns `None` and the test skips, unless
//! `OU_TEST_REQUIRE_SERVICES=1`.

use crate::schema::{apply_clickhouse_baseline, ClickHouseBaseline, ClusterTarget};
use crate::{ClickHouseClient, ClickHouseConfig, ClickHouseError, LocalDiskWal, WalConfig};
use ou_testkit::{TestClickHouseDatabase, TestkitError};
use serde::Deserialize;
use std::fs::File;

/// The cluster every OneUptime ClickHouse runs (`Clickhouse/config.d/cluster.xml`).
pub const TEST_CLUSTER: &str = "oneuptime";

/// Why a fixture could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum TestingError {
    /// The test server could not be found or used.
    #[error("test server: {0}")]
    Testkit(#[from] TestkitError),
    /// The baseline could not be applied.
    #[error("clickhouse: {0}")]
    ClickHouse(#[from] ClickHouseError),
}

/// A client of the database `db` on its server.
pub fn client_for(db: &TestClickHouseDatabase) -> Result<ClickHouseClient, ClickHouseError> {
    let mut config = ClickHouseConfig::new(db.server().base_url.clone());
    config.database = db.database().to_string();
    config.username = db.server().username.clone();
    config.password = db.server().password.clone();
    ClickHouseClient::new(config)
}

/// A write-ahead log on a disk of the test's own making, a slow one or one that fails: `sync`
/// makes what was written to a file survive a crash.
pub fn wal_synced_with(
    config: WalConfig,
    sync: impl Fn(&File) -> std::io::Result<()> + Send + Sync + 'static,
) -> Result<LocalDiskWal, ClickHouseError> {
    LocalDiskWal::open_with_sync(config, Box::new(sync))
}

/// A database of the test's own holding the embedded baseline; `None` to skip.
pub async fn fresh_clickhouse(
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, TestingError> {
    with_baseline(TestClickHouseDatabase::reserve()?).await
}

/// A database of the test's own holding only `tables` of the embedded baseline, each with the
/// storage table behind it, and a client of it; `None` to skip. For a test that reads and writes
/// a few tables: made in a moment, where the whole baseline takes a loaded server minutes.
pub async fn fresh_clickhouse_tables(
    tables: &[&str],
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, TestingError> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = client_for(&db)?;
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
    client
        .execute_on_server(&format!(
            "CREATE DATABASE IF NOT EXISTS {} ON CLUSTER '{TEST_CLUSTER}'",
            db.database()
        ))
        .await?;
    let baseline = ClickHouseBaseline::embedded()?;
    for table in tables {
        // The storage table first: the Distributed one reads its columns.
        let storage = format!("{table}Local");
        let mut objects: Vec<_> = baseline
            .objects()
            .iter()
            .filter(|object| object.name() == storage || object.name() == *table)
            .collect();
        objects.sort_by_key(|object| object.name() != storage);
        if objects.is_empty() {
            return Err(
                ClickHouseError::Schema(format!("the baseline has no table {table}")).into(),
            );
        }
        for object in objects {
            client.execute_on_server(&target.render(object)).await?;
        }
    }
    Ok(Some((db, client)))
}

/// `db`, if there is one, holding the embedded baseline, and a client of it.
pub async fn with_baseline(
    db: Option<TestClickHouseDatabase>,
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, TestingError> {
    match db {
        Some(db) => {
            let client = client_for(&db)?;
            let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
            let report =
                apply_clickhouse_baseline(&client, ClickHouseBaseline::embedded()?, &target)
                    .await?;
            // A test that finds a view missing later would not say why.
            if let Some(undone) = report.undone() {
                return Err(ClickHouseError::Schema(undone).into());
            }
            Ok(Some((db, client)))
        }
        None => Ok(None),
    }
}

/// A query ClickHouse ran, as its own log keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LoggedQuery {
    /// Its text, with the values it was sent filled in.
    pub query: String,
    /// How many rows it read.
    pub rows: u32,
}

/// Every query that was run on the database of `client`, as `system.query_log` keeps it.
pub async fn logged_queries(client: &ClickHouseClient) -> Result<Vec<LoggedQuery>, TestingError> {
    client.execute("SYSTEM FLUSH LOGS query_log").await?;
    let database = client.database();
    let log = client
        .execute(&format!(
            "SELECT query, toUInt32(read_rows) AS rows FROM system.query_log \
             WHERE event_date >= yesterday() AND type != 'QueryStart' \
             AND (current_database = '{database}' OR has(databases, '{database}')) \
             FORMAT JSONEachRow"
        ))
        .await?;
    let queries = log.lines().map(|line| {
        serde_json::from_str(line)
            .map_err(|error| ClickHouseError::Protocol(format!("query log: {error}")).into())
    });
    queries.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_errors_say_where_they_come_from() {
        assert_eq!(
            TestingError::from(TestkitError::ClickHouse("x".into())).to_string(),
            "test server: clickhouse: x"
        );
        assert_eq!(
            TestingError::from(ClickHouseError::Schema("y".into())).to_string(),
            "clickhouse: ClickHouse schema: y"
        );
    }

    #[tokio::test]
    async fn without_a_server_there_is_no_database() -> Result<(), TestingError> {
        assert!(with_baseline(None).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_test_gets_the_tables_it_names_and_no_other() -> Result<(), TestingError> {
        let (db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
        let tables = client
            .execute(&format!(
                "SELECT name FROM system.tables WHERE database = '{}' ORDER BY name",
                db.database()
            ))
            .await?;
        assert_eq!(
            tables.split_whitespace().collect::<Vec<_>>(),
            ["LogItemV3", "LogItemV3Local"]
        );
        let missing = fresh_clickhouse_tables(&["NoSuchTable"]).await;
        assert!(missing.is_err_and(|e| e.to_string().contains("NoSuchTable")));
        Ok(())
    }

    #[tokio::test]
    async fn a_fresh_database_has_the_baseline() -> Result<(), TestingError> {
        let (db, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
        let tables = client
            .execute(&format!(
                "SELECT count() FROM system.tables WHERE database = '{}'",
                db.database()
            ))
            .await?;
        assert_ne!(tables.trim(), "0", "no tables in {}", db.database());
        Ok(())
    }
}
