//! Times on the ClickHouse that OneUptime runs (`OU_TEST_CLICKHOUSE_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`): each column of telemetry with a time to the nanosecond
//! keeps the moment a row is sent with, written as OneUptime writes one. A bare number is no way
//! to write one (#22080): ClickHouse reads it as seconds since 26.8, and read it as nanoseconds
//! before. A row that has one is refused, with its column named, and never kept at another moment.

use chrono::{DateTime, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime64, unreadable_value, ClickHouseClient};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The tables that telemetry is written to.
const TABLES: [&str; 7] = [
    "ExceptionItemV3",
    "LogItemV3",
    "MetricItemV3",
    "MonitorLogV4",
    "NetworkFlowV1",
    "ProfileItemV3",
    "SpanItemV3",
];

/// A row of `project` with `time` in each of `columns`, kept until 2099.
fn row(project: &str, columns: &[&str], time: &Value) -> Vec<u8> {
    let mut row = Map::from_iter([
        ("projectId".to_owned(), json!(project)),
        ("retentionDate".to_owned(), json!("2099-01-01 00:00:00")),
    ]);
    for column in columns {
        row.insert((*column).to_owned(), time.clone());
    }
    format!("{}\n", Value::Object(row)).into_bytes()
}

/// The nanoseconds since 1970 in `column` of each row of `project` in `table`.
async fn kept(
    client: &ClickHouseClient,
    table: &str,
    project: &str,
    column: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let read = format!(
        "SELECT toUnixTimestamp64Nano(assumeNotNull({column})) FROM {table} WHERE projectId = '{project}'"
    );
    Ok(client.execute(&read).await?.trim().to_owned())
}

#[tokio::test]
async fn each_time_column_keeps_the_moment_a_row_is_sent_with() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    // An hour ago: a flow is kept for 30 days from its own times.
    let sent =
        DateTime::from_timestamp(Utc::now().timestamp() - 3_600, 123_456_789).ok_or("a moment")?;
    let nanoseconds = sent.timestamp_nanos_opt().ok_or("in range")?;

    for table in TABLES {
        let names = client
            .execute(&format!(
                "SELECT name FROM system.columns WHERE database = currentDatabase() \
                 AND table = '{table}Local' AND type LIKE '%DateTime64(9)%'"
            ))
            .await?;
        let columns: Vec<&str> = names.lines().collect();
        assert!(!columns.is_empty(), "{table} has a time to the nanosecond");

        // As OneUptime writes a time.
        let written = json!(format_clickhouse_datetime64(sent));
        client
            .insert_json_each_row_bytes(table, &row("text", &columns, &written))
            .await?;
        for column in &columns {
            assert_eq!(
                kept(&client, table, "text", column).await?,
                nanoseconds.to_string(),
                "{table}.{column}"
            );
        }

        // A bare number, in one column at a time.
        for column in &columns {
            let bare = row(column, &[column], &json!(nanoseconds));
            match client.insert_json_each_row_bytes(table, &bare).await {
                Err(refused) => assert_eq!(
                    unreadable_value(&refused).and_then(|value| value.column),
                    Some(*column),
                    "{table}.{column}: {refused}"
                ),
                // 26.7, the oldest version OneUptime runs on.
                Ok(()) => assert_eq!(
                    kept(&client, table, column, column).await?,
                    nanoseconds.to_string(),
                    "{table}.{column}"
                ),
            }
        }
    }
    Ok(())
}
