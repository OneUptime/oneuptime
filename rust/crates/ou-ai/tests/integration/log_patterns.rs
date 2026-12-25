//! The error pattern of a log line, on a real ClickHouse: what it is, what a read of patterns
//! costs, and when the scan asks for them (#17227).

use std::time::{Duration as Elapsed, Instant};

use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::fix_production::telemetry::{FixProductionTelemetry, FixTelemetryWindow};
use ou_ai::insight_scan::log_insight::LogInsightWindow;
use ou_ai::insight_scan::log_pattern::push_pattern_expression;
use ou_ai::insight_scan::logs::{ClickHouseLogReads, LogReads};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ParamOptions, QuerySettings, Statement};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Lines and what Node's `normalizeLogBodyToErrorPattern` makes of them.
const NODES_PATTERNS: &[(&str, &str)] = &[
    (
        "connection refused to 10.0.0.14:5432 after 1200ms (attempt 3)",
        "connection refused to <ip>:<num> after <num>ms (attempt <num>)",
    ),
    ("2026-08-21T10:15:30.123Z job failed", "<timestamp> job failed"),
    ("2026-08-21 10:15:30+05:30 job failed", "<timestamp> job failed"),
    ("user 3f2504e0-4f89-41d3-9a0c-0305e82c3301 not found", "user <uuid> not found"),
    ("bounce for alice.smith@example.co.uk", "bounce for <email>"),
    ("trace 4bf92f3577b34da6a3ce929d0e0e4736", "trace <hex>"),
    ("GET https://user@10.0.0.1:8080/api/v2/items?id=9 failed", "GET <url> failed"),
    ("can't reach 'db-primary'", "can't reach 'db-primary'"),
    (
        "unknown field \"customerRef\" in payload",
        "unknown field \"customerRef\" in payload",
    ),
    (
        "TypeError: Cannot read properties of undefined\n    at handler (/srv/app/routes/order.js:42:17)\n    at process (/srv/app/lib/queue.js:118:9)",
        "TypeError: Cannot read properties of undefined at handler (/srv/app/routes/order.js:<num>:<num>) at process (/srv/app/lib/queue.js:<num>:<num>)",
    ),
    ("接続に失敗しました: 10.0.0.12:5432 (試行 3)", "接続に失敗しました: <ip>:<num> (試行 <num>)"),
    (
        "quota 100% used: _all_ \\ tenants 'acme' \"beta\"",
        "quota <num>% used: _all_ \\ tenants 'acme' \"beta\"",
    ),
    // Where an address starts, and what stands around it.
    ("http://a.example.com", "<url>"),
    ("http://a.example.com http://b.example.com", "<url> <url>"),
    ("(http://a.example.com),[https://b.example.com]", "(<url>"),
    ("url=http://a.example.com next", "url=<url> next"),
    ("url:http://a.example.com next", "url:<url> next"),
    ("_http://a.example.com next", "_<url> next"),
    ("1http://a.example.com next", "<num><url> next"),
    ("+1-http://a.example.com next", "+<num>-<url> next"),
    ("..http://a.example.com next", "..<url> next"),
    ("git+ssh://git@example.com/acme/web.git refused", "<url> refused"),
    ("x.y-z+1://host/path refused", "<url> refused"),
    ("://no-scheme.example.com refused", "://no-scheme.example.com refused"),
    ("a://b://c d", "<url> d"),
    (
        "http://a.example.com\"https://b.example.com'ftp://c.example.com>file:///tmp/x<end",
        "<url>\"<url>'<url>><url><end",
    ),
    ("http:// nothing after it", "http:// nothing after it"),
    ("http:// https://b.example.com", "http:// <url>"),
    ("éhttp://a.example.com next", "é<url> next"),
    (
        "https://user:pass@example.com:8443/a?b=c#d, see mailto:ops@example.com",
        "<url> see mailto:<email>",
    ),
    (
        "redirected from http://a.example.com/x to https://b.example.com/y after 3 tries",
        "redirected from <url> to <url> after <num> tries",
    ),
    ("9.9.9.9http://a.example.com next", "<ip><url> next"),
    ("a1f0a1f0a1f0a1f0a1f0http://a.example.com next", "<url> next"),
    ("", ""),
    ("   \n\t ", ""),
];

/// The pattern ClickHouse makes of `line`.
async fn pattern_of(
    clickhouse: &ClickHouseClient,
    line: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut statement = Statement::from_sql("SELECT ");
    push_pattern_expression(&mut statement);
    statement
        .push_sql(" AS pattern FROM (SELECT ")
        .push_text_param(line, ParamOptions::plain())
        .push_sql(" AS body)");
    let rows = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    let pattern = rows.first().and_then(|row| row["pattern"].as_str());
    Ok(pattern.ok_or("no pattern")?.to_string())
}

#[tokio::test]
async fn a_lines_pattern_is_the_one_node_gave_it() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[]).await?);
    for (line, pattern) in NODES_PATTERNS {
        assert_eq!(
            pattern_of(&clickhouse, line).await?,
            *pattern,
            "of {line:?}"
        );
    }
    Ok(())
}

/// The first 10,000 characters of a line make its pattern, of which 300 are kept.
#[tokio::test]
async fn a_pattern_is_made_of_the_beginning_of_its_line() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[]).await?);
    let short = format!("dump {} failed", "a1f0".repeat(2_000));
    assert_eq!(pattern_of(&clickhouse, &short).await?, "dump <hex> failed");
    let long = format!("dump {} failed", "a1f0".repeat(3_000));
    assert_eq!(pattern_of(&clickhouse, &long).await?, "dump <hex>");
    let words = "接続に失敗 ".repeat(2_000);
    let kept: String = words.chars().take(300).collect();
    assert_eq!(pattern_of(&clickhouse, &words).await?, kept.trim());
    Ok(())
}

/// A service's log lines, on a ClickHouse of the test's own.
struct Lines {
    clickhouse: ClickHouseClient,
    pool: PgPool,
    project_id: Uuid,
    service_id: Uuid,
    now: DateTime<Utc>,
}

impl Lines {
    /// 300 errors of the service, `payment <n> failed`, and beside them `more`.
    async fn of(
        clickhouse: ClickHouseClient,
        more: &[&str],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let lines = Self {
            clickhouse,
            // The reads of patterns ask only ClickHouse.
            pool: PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?,
            project_id: Uuid::new_v4(),
            service_id: Uuid::new_v4(),
            now: Utc::now(),
        };
        let payments: Vec<String> = (0..300).map(|n| format!("payment {n} failed")).collect();
        let bodies = payments
            .iter()
            .map(String::as_str)
            .chain(more.iter().copied());
        let rows: String = bodies.map(|body| lines.row(body)).collect();
        lines
            .clickhouse
            .insert_json_each_row_bytes("LogItemV3Local", rows.as_bytes())
            .await?;
        Ok(lines)
    }

    fn row(&self, body: &str) -> String {
        let at = self.now - Duration::minutes(10);
        let mut row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project_id.to_string(),
            "primaryEntityId": self.service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "severityText": "Error",
            "severityNumber": 17,
            "body": body,
            "attributes": { "code.file.path": "src/payments.ts" },
            "attributeKeys": ["code.file.path"],
            "retentionDate": "2099-01-01 00:00:00",
        })
        .to_string();
        row.push('\n');
        row
    }

    fn reads(&self) -> ClickHouseLogReads<'_> {
        ClickHouseLogReads {
            pool: &self.pool,
            clickhouse: &self.clickhouse,
        }
    }

    fn hour(&self) -> LogInsightWindow {
        LogInsightWindow {
            start: self.now - Duration::hours(1),
            end: self.now,
        }
    }

    /// The service's error patterns and their counts, as the scan reads them.
    async fn errors(&self) -> Result<Vec<(String, f64)>, String> {
        let rows = self
            .reads()
            .top_error_patterns(
                self.project_id,
                &self.service_id.to_string(),
                self.hour(),
                50,
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.pattern, row.count))
            .collect())
    }
}

/// What a read answers. One of a few hundred lines takes far less than a second, however long
/// the lines are; the limit leaves room for a busy machine.
async fn at_once<T>(
    what: &str,
    read: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let answer = read.await?;
    let took = started.elapsed();
    assert!(took < Elapsed::from_secs(10), "{what} took {took:?}");
    Ok(answer)
}

#[tokio::test]
async fn a_long_line_costs_a_read_of_patterns_no_more_than_a_short_one() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let dump = format!("dump {} failed", "a1f0".repeat(100_000));
    let lines = Lines::of(clickhouse.clone(), &[&dump]).await?;
    let service = lines.service_id.to_string();
    let payments = ("payment <num> failed".to_string(), 300.0);
    let dumps = ("dump <hex>".to_string(), 1.0);

    // The scan's three reads.
    let errors = at_once("the scan's error logs", lines.errors()).await?;
    assert_eq!(errors, [payments.clone(), dumps.clone()]);
    let reads = lines.reads();
    let noise = reads.service_log_patterns(lines.project_id, &service, lines.hour());
    let noise = at_once("the scan's noisy logs", noise).await?;
    assert_eq!(noise.sampled_log_count, 301.0);
    let places =
        reads.error_pattern_code_locations(lines.project_id, &service, lines.hour(), "dump <hex>");
    let places = at_once("the scan's places in the code", places).await?;
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].file_path, "src/payments.ts");

    // What the check of a merged fix counts.
    let fix = FixProductionTelemetry::new(clickhouse);
    let window = FixTelemetryWindow {
        project_id: lines.project_id,
        service_id: Some(lines.service_id),
        version: None,
        from: lines.hour().start,
        to: lines.hour().end,
    };
    let errors = fix.measure_error_logs(&window, None, Some("dump <hex>"));
    let errors = at_once("the errors after a fix", errors).await?;
    assert_eq!(errors.matched_count, 1.0);
    let noise = fix.measure_noisy_log(
        &window,
        lines.service_id,
        None,
        Some("payment <num> failed"),
    );
    let noise = at_once("the noise after a fix", noise).await?;
    assert_eq!((noise.matched_count, noise.total_count), (300.0, 301.0));
    Ok(())
}

/// The scan comes back every few minutes with the same questions: one that ClickHouse still
/// works on is not started a second time.
#[tokio::test]
async fn the_scan_does_not_ask_again_what_is_still_being_answered() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let lines = Lines::of(clickhouse.clone(), &[]).await?;
    // The same lines, read slowly: two seconds in all.
    let database = clickhouse.database();
    for sql in [
        "RENAME TABLE LogItemV3 TO AllLines".to_string(),
        format!(
            "CREATE VIEW LogItemV3 AS SELECT * FROM {database}.AllLines \
             WHERE sleepEachRow(0.007) = 0"
        ),
    ] {
        clickhouse.execute(&sql).await?;
    }

    let first = async { lines.errors().await };
    let second = async {
        while !is_reading(&clickhouse).await? {
            tokio::time::sleep(Elapsed::from_millis(20)).await;
        }
        Ok::<_, Box<dyn std::error::Error>>(lines.errors().await)
    };
    let (first, second) = tokio::join!(first, second);
    assert_eq!(
        second?,
        Err("the last scan's read is still running, so it was not started again".to_string())
    );
    let found = vec![("payment <num> failed".to_string(), 300.0)];
    assert_eq!(first, Ok(found.clone()));
    // Once it has answered, the next scan asks again.
    assert_eq!(lines.errors().await, Ok(found));
    Ok(())
}

/// Whether ClickHouse is working on a read of the lines.
async fn is_reading(clickhouse: &ClickHouseClient) -> Result<bool, Box<dyn std::error::Error>> {
    let mut statement = Statement::from_sql(
        "SELECT count() > 0 AS isReading FROM system.processes WHERE query LIKE '%sampleBody%' \
         AND query NOT LIKE '%system.processes%' AND current_database = ",
    );
    statement.push_text_param(clickhouse.database(), ParamOptions::plain());
    let rows = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    Ok(rows.first().is_some_and(|row| row["isReading"] == 1))
}
