//! A batch of telemetry is there once, however often a server sends it, and whatever ClickHouse
//! wrote together with it (#22080).

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_ch::testing::{fresh_clickhouse_tables, TEST_CLUSTER};
use ou_db_ch::wal::{LocalDiskWal, WalConfig, WalRecord};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_testkit::TestClickHouseDatabase;
use serde_json::json;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What a OneUptime server inserts into `db` with.
fn config_of(db: &TestClickHouseDatabase) -> ClickHouseConfig {
    let mut config = ClickHouseConfig::new(db.server().base_url.clone());
    config.database = db.database().to_string();
    config.cluster = Some(TEST_CLUSTER.to_string());
    config.username = db.server().username.clone();
    config.password = db.server().password.clone();
    config
}

/// A OneUptime server, whose write-ahead log holds a batch of log lines.
struct Server {
    config: ClickHouseConfig,
    log: LocalDiskWal,
    batch: Vec<u8>,
    _directory: tempfile::TempDir,
}

impl Server {
    fn new(db: &TestClickHouseDatabase, name: &str, lines: usize) -> TestResult<Self> {
        let now = Utc::now();
        let kept_until = now + ChronoDuration::days(30);
        let mut batch = Vec::new();
        for line in 0..lines {
            let row = json!({
                "_id": format!("{name}-{line}"),
                "projectId": name,
                "createdAt": now.format("%F %T").to_string(),
                "time": now.format("%F %T%.9f").to_string(),
                "retentionDate": kept_until.format("%F %T").to_string(),
                "body": "GET /",
            });
            serde_json::to_writer(&mut batch, &row)?;
            batch.push(b'\n');
        }
        let directory = tempfile::tempdir()?;
        let log = LocalDiskWal::open(WalConfig::new(directory.path()))?;
        log.append_sync(&WalRecord {
            table: "LogItemV3".to_string(),
            payload: batch.clone(),
        })?;
        Ok(Self {
            config: config_of(db),
            log,
            batch,
            _directory: directory,
        })
    }

    /// Sends the batch, and stops before ClickHouse answers, which has `waiting` batches to write
    /// then. It writes them when it is told to.
    async fn send_unanswered(&self, clickhouse: &ClickHouseClient, waiting: &str) -> TestResult {
        let mut config = self.config.clone();
        config.insert_settings.async_insert_busy_timeout_ms = 600_000;
        let settings = config.insert_settings;
        config.insert_settings =
            settings.with_additional("async_insert_use_adaptive_busy_timeout", "0");
        let client = ClickHouseClient::new(config)?;
        let is_waiting = async {
            let count = format!(
                "SELECT sum(length(entries.query_id)) FROM system.asynchronous_inserts WHERE database = '{}'",
                clickhouse.database()
            );
            while clickhouse.execute(&count).await?.trim() != waiting {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            TestResult::Ok(())
        };
        tokio::select! {
            answered = client.flush_wal(&self.log) => Err(format!("ClickHouse answered: {answered:?}").into()),
            waits = tokio::time::timeout(Duration::from_secs(60), is_waiting) => waits?,
        }
    }

    /// Sends what its log holds, and waits for the answer.
    async fn send(&self) -> TestResult<usize> {
        let client = ClickHouseClient::new(self.config.clone())?;
        Ok(client.flush_wal(&self.log).await?)
    }
}

/// How many lines there are, and how many different ones.
async fn stored(clickhouse: &ClickHouseClient) -> TestResult<String> {
    let count = "SELECT count(), uniqExact(_id) FROM LogItemV3 FORMAT TSV";
    Ok(clickhouse
        .execute(count)
        .await?
        .trim()
        .replace('\t', " of "))
}

#[tokio::test]
async fn a_batch_is_stored_once_when_no_answer_came_and_others_were_written_with_it() -> TestResult
{
    let (db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let one = Server::new(&db, "one", 2)?;
    let another = Server::new(&db, "another", 3)?;

    // One server loses the answer, and its connection a second time while the batch still waits
    // to be written. ClickHouse writes all of it together with another server's.
    one.send_unanswered(&clickhouse, "1").await?;
    one.send_unanswered(&clickhouse, "2").await?;
    another.send_unanswered(&clickhouse, "3").await?;
    clickhouse
        .execute("SYSTEM FLUSH ASYNC INSERT QUEUE")
        .await?;
    let parts = "SELECT count() FROM system.part_log WHERE database = currentDatabase() \
                 AND event_type = 'NewPart' AND table = 'LogItemV3Local'";
    clickhouse.execute("SYSTEM FLUSH LOGS part_log").await?;
    assert_eq!(clickhouse.execute(parts).await?.trim(), "1", "one write");
    assert_eq!(stored(&clickhouse).await?, "5 of 5");

    // Both send again what their logs still hold, each by itself.
    for server in [&one, &another] {
        assert_eq!(server.send().await?, 1);
        assert!(server.log.read_all_sync()?.is_empty());
        assert_eq!(stored(&clickhouse).await?, "5 of 5");
    }
    // So does a telemetry writer that is given a server's batch once more.
    ClickHouseClient::new(another.config.clone())?
        .insert_received_telemetry("LogItemV3", &another.batch)
        .await?;
    assert_eq!(stored(&clickhouse).await?, "5 of 5");
    Ok(())
}

#[tokio::test]
async fn two_requests_of_a_second_in_which_a_rule_changed_as_many_values_both_count() -> TestResult
{
    let (db, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ScrubRuleValueCountV1"]).await?);
    let now = Utc::now();
    let row = json!({
        "projectId": "project",
        "scrubRuleId": "rule",
        "signal": "Log",
        "serviceId": "service",
        "serviceVersion": "1.0.0",
        "hour": now.format("%F %H:00:00").to_string(),
        "valueCount": 3,
        "lastChangedAt": now.format("%F %T").to_string(),
    });
    let client = ClickHouseClient::new(config_of(&db))?;
    for _ in 0..2 {
        client
            .insert_json_each_row_bytes("ScrubRuleValueCountV1", row.to_string().as_bytes())
            .await?;
    }
    let changed = "SELECT sum(valueCount) FROM ScrubRuleValueCountV1";
    assert_eq!(clickhouse.execute(changed).await?.trim(), "6");
    Ok(())
}
