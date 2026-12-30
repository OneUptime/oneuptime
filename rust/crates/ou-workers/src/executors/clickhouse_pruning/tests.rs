use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_db_ch::ClickHouseConfig;
use parking_lot::Mutex;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::*;
use crate::execution::DeadlineReason;
use crate::test_helpers::test_deps;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn disk(host: &str, name: &str, total: u64, used: u64) -> Disk {
    Disk {
        shard_num: 1,
        host: host.to_string(),
        disk_name: name.to_string(),
        path: "/var/lib/clickhouse".to_string(),
        free_in_bytes: total - used,
        unreserved_in_bytes: total - used,
        total_in_bytes: total,
        used_in_bytes: used,
        utilization_percent: percent_used(total, used),
    }
}

fn day(host: &str, disk: &str, table: &str, partition_id: &str, bytes: u64) -> DayOnDisk {
    DayOnDisk {
        host: host.to_string(),
        disk_name: disk.to_string(),
        table: table.to_string(),
        partition_id: partition_id.to_string(),
        bytes,
    }
}

/// The days a plan deletes, each as `table partition`.
fn planned(plan: &PruningPlan) -> Vec<String> {
    plan.partitions
        .iter()
        .map(|partition| format!("{} {}", partition.table_name, partition.partition_id))
        .collect()
}

#[test]
fn only_whole_days_of_telemetry_are_deleted() {
    for (table, is_telemetry) in [
        ("LogItemV3Local", true),
        ("SpanItemV3Local", true),
        ("MonitorLogV4Local", true),
        ("ProfileSampleItemV3Local", true),
        // The table every node reads through, audit logs and other tables.
        ("LogItemV3", false),
        ("AuditLogLocal", false),
        ("AuditLog", false),
    ] {
        assert_eq!(is_prunable_local_table(table), is_telemetry, "{table}");
    }
    for (partition_id, is_a_day) in [
        ("20260401", true),
        ("202604", false),
        ("2026071a", false),
        ("20260401; DROP", false),
        ("", false),
    ] {
        assert_eq!(
            is_daily_partition_id(partition_id),
            is_a_day,
            "{partition_id}"
        );
    }
}

#[test]
fn the_newest_day_of_each_table_stays_and_the_oldest_comes_first() {
    let days = [
        day("ch-1", "default", "LogItemV3Local", "20260402", 10),
        day("ch-1", "default", "LogItemV3Local", "20260403", 10),
        day("ch-1", "default", "LogItemV3Local", "20260401", 10),
        // The same day on another replica: one deletion frees both.
        day("ch-2", "default", "LogItemV3Local", "20260401", 7),
        // Its only day, also when the table takes no more telemetry.
        day("ch-1", "default", "SpanItemV3Local", "20260301", 15),
        day("ch-1", "default", "MetricItemV3Local", "20260401", 5),
        day("ch-1", "default", "MetricItemV3Local", "20260404", 5),
        // Neither a day nor a table of telemetry.
        day("ch-1", "default", "LogItemV3Local", "202603", 20),
        day("ch-1", "default", "AuditLogLocal", "20260301", 20),
    ];
    let candidates: Vec<(String, String, u64, usize)> = prunable_days(&days)
        .into_iter()
        .map(|candidate| {
            (
                candidate.table_name,
                candidate.partition_id,
                candidate.bytes,
                candidate.on_disks.len(),
            )
        })
        .collect();
    let expected = [
        ("LogItemV3Local", "20260401", 17, 2),
        ("MetricItemV3Local", "20260401", 5, 1),
        ("LogItemV3Local", "20260402", 10, 1),
    ]
    .map(|(table, day, bytes, disks)| (table.to_string(), day.to_string(), bytes, disks));
    assert_eq!(candidates, expected);
}

#[test]
fn telemetry_is_added_up_for_one_disk_the_newest_day_too() {
    let days = [
        day("ch-1", "default", "LogItemV3Local", "20260401", 10),
        day("ch-1", "default", "LogItemV3Local", "20260402", 20),
        day("ch-1", "default", "SpanItemV3Local", "20260402", 30),
        day("ch-1", "cold", "LogItemV3Local", "20260301", 100),
        day("ch-2", "default", "LogItemV3Local", "20260402", 1_000),
    ];
    for (host, name, bytes) in [
        ("ch-1", "default", 60),
        ("ch-1", "cold", 100),
        ("ch-2", "default", 1_000),
        ("ch-2", "cold", 0),
        ("ch-3", "default", 0),
    ] {
        let of_disk = telemetry_on(&disk(host, name, 5_000, 4_000), &days);
        assert_eq!(of_disk, bytes, "{host} {name}");
    }
    let whole = [
        day("ch-1", "default", "LogItemV3Local", "20260401", u64::MAX),
        day("ch-1", "default", "LogItemV3Local", "20260402", 1),
    ];
    assert_eq!(
        telemetry_on(&disk("ch-1", "default", 10, 5), &whole),
        u64::MAX
    );
}

#[test]
fn a_batch_stops_as_soon_as_every_disk_is_at_the_target() {
    let days: Vec<DayOnDisk> = (1..=9)
        .map(|n| {
            day(
                "ch-1",
                "default",
                "LogItemV3Local",
                &format!("2026040{n}"),
                100,
            )
        })
        .collect();
    let candidates = prunable_days(&days);
    // The disk's use of 1,000, the most a batch deletes, what it deletes and where that ends.
    for (used, at_most, deleted, ends_at, is_reachable) in [
        (800, 25, 0, 80.0, true),
        (801, 25, 1, 70.1, true),
        (900, 25, 1, 80.0, true),
        (950, 25, 2, 75.0, true),
        (950, 1, 1, 85.0, false),
        (1_000, 25, 2, 80.0, true),
    ] {
        let plan = plan_pruning(
            &[disk("ch-1", "default", 1_000, used)],
            &candidates,
            80.0,
            at_most,
        );
        assert_eq!(plan.partitions.len(), deleted, "{used}");
        assert_eq!(plan.estimated_freed_bytes, 100 * deleted as u64, "{used}");
        assert!(
            (plan.projected_max_utilization_percent - ends_at).abs() < 0.001,
            "{used}"
        );
        assert_eq!(plan.target_reachable, is_reachable, "{used}");
    }
    // Everything but the newest day, and the disk is still too full.
    let plan = plan_pruning(
        &[disk("ch-1", "default", 10_000, 9_900)],
        &candidates,
        80.0,
        25,
    );
    assert_eq!(plan.partitions.len(), 8);
    assert!(!plan.target_reachable);
}

#[test]
fn a_day_that_relieves_no_full_disk_stays() {
    let days = [
        // ch-2 is not full: its older day stays.
        day("ch-2", "default", "LogItemV3Local", "20260401", 100),
        day("ch-1", "default", "LogItemV3Local", "20260402", 100),
        day("ch-1", "default", "LogItemV3Local", "20260403", 100),
        // On a disk that system.disks does not list.
        day("ch-1", "gone", "SpanItemV3Local", "20260401", 100),
        day("ch-1", "gone", "SpanItemV3Local", "20260402", 100),
    ];
    let disks = [
        disk("ch-1", "default", 1_000, 950),
        disk("ch-2", "default", 1_000, 300),
        disk("ch-3", "default", 0, 0),
    ];
    let plan = plan_pruning(&disks, &prunable_days(&days), 90.0, 25);
    assert_eq!(planned(&plan), ["LogItemV3Local 20260402"]);
    assert!(plan.target_reachable);
}

#[test]
fn a_day_is_deleted_on_every_node_of_a_cluster() -> TestResult {
    let sql = |table: &str, day: &str, cluster: Option<&str>| {
        build_drop_partition_sql("oneuptime", table, day, cluster)
    };
    let on_one = "ALTER TABLE `oneuptime`.`LogItemV3Local` DROP PARTITION ID '20260401' SETTINGS max_partition_size_to_drop = 0";
    assert_eq!(sql("LogItemV3Local", "20260401", None)?, on_one);
    assert_eq!(sql("LogItemV3Local", "20260401", Some(" "))?, on_one);
    assert_eq!(
        sql("LogItemV3Local", "20260401", Some("prod"))?,
        "ALTER TABLE `oneuptime`.`LogItemV3Local` ON CLUSTER 'prod' DROP PARTITION ID '20260401' SETTINGS max_partition_size_to_drop = 0"
    );
    assert!(sql("LogItemV3", "20260401", Some("prod")).is_err());
    assert!(sql("LogItemV3Local", "bad", Some("prod")).is_err());
    Ok(())
}

#[test]
fn what_was_deleted_is_read_from_the_row() {
    let named = |days: &[(&str, &str)]| -> Vec<(String, String)> {
        days.iter()
            .map(|(table, day)| (table.to_string(), day.to_string()))
            .collect()
    };
    let one = json!({ "tableName": "LogItemV3Local", "partitionId": "20260401", "estimatedFreedBytes": 5 });
    let two = json!({ "tableName": "SpanItemV3Local", "partitionId": "20260402" });
    for (metadata, days) in [
        // What was deleted, and what ClickHouse answered with an error.
        (
            json!({ "droppedPartitions": [one], "unconfirmedPartitions": [two], "partitions": [one, two] }),
            named(&[
                ("LogItemV3Local", "20260401"),
                ("SpanItemV3Local", "20260402"),
            ]),
        ),
        // The process stopped before it wrote that down: all it was about to delete.
        (
            json!({ "partitions": [one, two] }),
            named(&[
                ("LogItemV3Local", "20260401"),
                ("SpanItemV3Local", "20260402"),
            ]),
        ),
        (
            json!({ "droppedPartitions": [], "partitions": [two] }),
            named(&[("SpanItemV3Local", "20260402")]),
        ),
        (
            json!({ "droppedPartitions": [{ "tableName": "LogItemV3Local" }, 7] }),
            Vec::new(),
        ),
        (json!({}), Vec::new()),
        (Value::Null, Vec::new()),
    ] {
        assert_eq!(deleted_days(&metadata), days, "{metadata}");
    }
}

/// Each step has its status and a sentence the Admin Dashboard can write in its reader's
/// language, and its English is the row's message.
#[test]
fn each_step_is_said_in_a_sentence_of_the_catalogue() {
    let error = "Code: 341. DB::Exception";
    for (step, status, is_over, names_the_error) in [
        (Step::Deleting, "Running", false, false),
        (Step::Deleted, "WaitingForReclaim", false, false),
        (Step::Refused(error), "WaitingForReclaim", false, true),
        (Step::Interrupted, "WaitingForReclaim", false, false),
        (Step::NotFreedYet, "WaitingForReclaim", false, false),
        (Step::NotChecked, "WaitingForReclaim", false, false),
        (Step::TurnedOffMidway, "WaitingForReclaim", false, false),
        (Step::AtTarget, "Succeeded", true, false),
        (Step::AboveTarget, "Partial", true, false),
        (Step::NothingLeft, "TargetUnreachable", true, false),
        (Step::NotRead(error), "Failed", true, true),
        (Step::TurnedOff, "Resolved", true, false),
    ] {
        assert_eq!(step.status_and_word().0, status, "{step:?}");
        assert_eq!(step.is_over(), is_over, "{step:?}");
        let (template, values) = step.words();
        assert!(template.ends_with(['.', '}']), "{step:?}: {template}");
        assert_eq!(template.contains("{{error}}"), names_the_error, "{step:?}");
        let message = english(template, &values);
        assert!(!message.contains("{{"), "{step:?}: {message}");
        assert_eq!(message.contains(error), names_the_error, "{step:?}");
    }
}

/// A ClickHouse that answers what the job asks, over HTTP.
#[derive(Debug, Default)]
struct Answers {
    is_cluster: bool,
    disks: Vec<Value>,
    parts: Vec<Value>,
    /// What it still holds of what was deleted: parts and bytes.
    not_freed: (u64, u64),
    refuses_disks: bool,
    refuses_parts: bool,
    refuses_not_freed: bool,
    /// How many deletions it takes before it answers one with an error.
    refuses_deletions_after: Option<usize>,
    deletions: Vec<String>,
}

impl Answers {
    fn answer(&mut self, sql: &str) -> (StatusCode, String) {
        let refuse = |what: &str| (StatusCode::INTERNAL_SERVER_ERROR, format!("{what} refused"));
        let rows = |rows: &[Value]| {
            let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
            (StatusCode::OK, lines.join("\n"))
        };
        if sql.contains("clusterAllReplicas") != self.is_cluster && !sql.contains("DROP PARTITION")
        {
            return refuse("Code: 170. DB::Exception: UNKNOWN_CLUSTER: that");
        }
        if sql.contains("system.disks") {
            return if self.refuses_disks {
                refuse("disks")
            } else {
                rows(&self.disks)
            };
        }
        if sql.contains("active = 0") {
            let (parts, bytes) = self.not_freed;
            return if self.refuses_not_freed {
                refuse("parts not freed")
            } else {
                rows(&[json!({ "part_count": parts.to_string(), "bytes": bytes })])
            };
        }
        if sql.contains("system.parts") {
            return if self.refuses_parts {
                refuse("parts")
            } else {
                rows(&self.parts)
            };
        }
        if self
            .refuses_deletions_after
            .is_some_and(|taken| self.deletions.len() >= taken)
        {
            return refuse("deletion");
        }
        self.deletions.push(sql.to_string());
        (StatusCode::OK, String::new())
    }

    /// Its disks: each a node, its name, and how much of 1,000 bytes is used.
    fn holds(&mut self, disks: &[(&str, &str, u64)]) {
        self.disks = disks
            .iter()
            .map(|(host, name, used)| {
                json!({
                    "shard_num": "1", "host": host, "disk_name": name, "path": "/var/lib/clickhouse",
                    "free_space": (1_000 - used).to_string(), "unreserved_space": 1_000 - used,
                    "total_space": 1_000
                })
            })
            .collect();
    }

    /// Telemetry on its disks: each a node, a disk, a day of logs and its bytes.
    fn keeps(&mut self, days: &[(&str, &str, &str, u64)]) {
        self.parts = days
            .iter()
            .map(|(host, name, day, bytes)| {
                json!({
                    "host": host, "disk_name": name, "table": "LogItemV3Local",
                    "partition_id": day, "bytes": bytes.to_string()
                })
            })
            .collect();
    }
}

/// The job against a real PostgreSQL and a ClickHouse that answers as told.
struct Server {
    deps: ExecutorDeps,
    clickhouse: Arc<Mutex<Answers>>,
    listens: JoinHandle<()>,
}

/// The newest row about pruning, as the Admin Dashboard reads it.
#[derive(Debug)]
struct Said {
    status: String,
    message: String,
    template: Option<String>,
    values: Option<Value>,
    metadata: Value,
    capacity: (Option<f64>, Option<f64>),
    is_over: bool,
    minutes_to_next_check: Option<i64>,
}

impl Server {
    async fn start(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let clickhouse = Arc::new(Mutex::new(Answers::default()));
        let answers = Arc::clone(&clickhouse);
        let app = Router::new().route(
            "/",
            post(move |sql: String| {
                let answer = answers.lock().answer(&sql);
                async move { answer }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let listens = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{address}")))?;
        let server = Self {
            deps: test_deps(pool).with_clickhouse(client),
            clickhouse,
            listens,
        };
        server.set(true, 90, 80).await?;
        Ok(server)
    }

    async fn set(&self, enabled: bool, trigger: i32, target: i32) -> TestResult {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "clickhouseDataPruningEnabled" = $2, "clickhouseDataPruningThresholdPercent" = $3,
                   "clickhouseDataPruningTargetPercent" = $4
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(enabled)
        .bind(trigger)
        .bind(target)
        .execute(&self.deps.pool)
        .await?;
        Ok(())
    }

    async fn run(&self) -> Result<u64, HandlerError> {
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
        evaluate_clickhouse_pruning(&self.deps, &deadline).await
    }

    /// Runs once the time to the next check has gone by.
    async fn run_at_the_next_check(&self) -> Result<u64, Box<dyn std::error::Error>> {
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "nextCheckAt" = NOW() - INTERVAL '1 second'"#,
        )
        .execute(&self.deps.pool)
        .await?;
        Ok(self.run().await?)
    }

    async fn rows(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "InstanceHealthLog" WHERE "eventType" = 'ClickHouseDataPruning'"#,
        )
        .fetch_one(&self.deps.pool)
        .await
    }

    async fn forget(&self) -> TestResult {
        sqlx::query(r#"DELETE FROM "InstanceHealthLog""#)
            .execute(&self.deps.pool)
            .await?;
        self.clickhouse.lock().deletions.clear();
        Ok(())
    }

    /// A row as an earlier run left it.
    async fn left(&self, status: &str, metadata: Value) -> TestResult {
        self.forget().await?;
        sqlx::query(
            r#"INSERT INTO "InstanceHealthLog"
               ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message", "metadata")
               VALUES ($1, NOW(), NOW(), 1, 'ClickHouseDataPruning', $2, 'An earlier sentence.', $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(status)
        .bind(metadata)
        .execute(&self.deps.pool)
        .await?;
        Ok(())
    }

    async fn said(&self) -> Result<Said, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "status", "message", "messageTemplate", "messageValues", "metadata",
                      "capacityBeforePercent"::float8 AS "before", "capacityAfterPercent"::float8 AS "after",
                      "completedAt" IS NOT NULL AS "isOver",
                      ROUND(EXTRACT(EPOCH FROM "nextCheckAt" - NOW()) / 60)::int8 AS "minutes"
               FROM "InstanceHealthLog"
               WHERE "eventType" = 'ClickHouseDataPruning'
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .fetch_one(&self.deps.pool)
        .await?;
        Ok(Said {
            status: row.try_get("status")?,
            message: row.try_get("message")?,
            template: row.try_get("messageTemplate")?,
            values: row.try_get("messageValues")?,
            metadata: row.try_get("metadata")?,
            capacity: (row.try_get("before")?, row.try_get("after")?),
            is_over: row.try_get("isOver")?,
            minutes_to_next_check: row.try_get("minutes")?,
        })
    }

    /// The newest row says `step`: its status, its sentence, and whether the batch is over.
    async fn says(&self, step: Step<'_>) -> Result<Said, sqlx::Error> {
        let said = self.said().await?;
        let (template, values) = step.words();
        assert_eq!(said.status, step.status_and_word().0, "{step:?}");
        assert_eq!(said.template.as_deref(), Some(template), "{step:?}");
        let names_an_error = values.contains_key("error");
        let error = said.values.as_ref().and_then(|values| values.get("error"));
        assert_eq!(error.is_some(), names_an_error, "{step:?}");
        if !names_an_error {
            assert_eq!(said.message, template, "{step:?}");
        }
        assert_eq!(said.is_over, step.is_over(), "{step:?}");
        Ok(said)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.listens.abort();
    }
}

#[tokio::test]
async fn a_batch_is_followed_until_the_disk_is_at_its_target() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::start(pool).await?;
    {
        let mut clickhouse = server.clickhouse.lock();
        clickhouse.holds(&[("ch-1", "default", 950)]);
        clickhouse.keeps(&[
            ("ch-1", "default", "20260401", 100),
            ("ch-1", "default", "20260402", 100),
            ("ch-1", "default", "20260403", 100),
            ("ch-1", "default", "20260404", 80),
        ]);
    }

    // The two oldest days bring 95% down to 75%.
    assert_eq!(server.run().await?, 2);
    assert_eq!(server.clickhouse.lock().deletions.len(), 2);
    let said = server.says(Step::Deleted).await?;
    assert_eq!(said.capacity, (Some(95.0), None));
    assert_eq!(said.minutes_to_next_check, Some(10));
    // What filled the disk: 380 bytes of telemetry of the 950 that are used.
    assert_eq!(said.metadata["telemetryInBytes"], 380);
    assert_eq!(said.metadata["worstDisk"]["usedInBytes"], 950);
    assert_eq!(said.metadata["droppedPartitionCount"], 2);

    // Nothing before the time of the next check, and no second batch while it holds parts.
    assert_eq!(server.run().await?, 0);
    server.clickhouse.lock().not_freed = (2, 512);
    assert_eq!(server.run_at_the_next_check().await?, 0);
    let said = server.says(Step::NotFreedYet).await?;
    assert_eq!(said.metadata["remainingInactivePartCount"], 2);
    assert_eq!(said.metadata["remainingInactiveBytes"], 512);
    assert_eq!(said.minutes_to_next_check, Some(10));
    server.clickhouse.lock().refuses_not_freed = true;
    assert_eq!(server.run_at_the_next_check().await?, 0);
    let said = server.says(Step::NotChecked).await?;
    assert_eq!(said.minutes_to_next_check, Some(60));
    assert!(said.metadata["reclaimReconciliationError"].is_string());

    // It has freed them: the same row says so, and still what filled the disk before.
    {
        let mut clickhouse = server.clickhouse.lock();
        clickhouse.refuses_not_freed = false;
        clickhouse.not_freed = (0, 0);
        clickhouse.holds(&[("ch-1", "default", 750)]);
    }
    assert_eq!(server.run_at_the_next_check().await?, 0);
    let said = server.says(Step::AtTarget).await?;
    assert_eq!(said.capacity, (Some(95.0), Some(75.0)));
    assert_eq!(said.metadata["telemetryInBytes"], 380);
    assert_eq!(server.rows().await?, 1);
    assert_eq!(server.clickhouse.lock().deletions.len(), 2);

    // Below the trigger nothing is deleted, above the target or not.
    for used in [750, 850, 899] {
        server.clickhouse.lock().holds(&[("ch-1", "default", used)]);
        assert_eq!(server.run().await?, 0, "{used}");
    }
    assert_eq!(server.rows().await?, 1);
    Ok(())
}

/// A batch that did not get the disk down to its target goes on below the trigger, until
/// pruning is turned off.
#[tokio::test]
async fn a_batch_above_the_target_is_followed_by_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::start(pool).await?;
    let begin = |server: &Server| {
        let mut clickhouse = server.clickhouse.lock();
        clickhouse.holds(&[("ch-1", "default", 900)]);
        clickhouse.keeps(&[
            ("ch-1", "default", "20260401", 100),
            ("ch-1", "default", "20260402", 100),
            ("ch-1", "default", "20260403", 100),
        ]);
    };
    begin(&server);
    assert_eq!(server.run().await?, 1);
    // Something else has taken most of the room meanwhile.
    server.clickhouse.lock().holds(&[("ch-1", "default", 880)]);
    assert_eq!(server.run_at_the_next_check().await?, 1);
    assert_eq!(server.rows().await?, 2);
    server.says(Step::Deleted).await?;
    let first: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "InstanceHealthLog" ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .fetch_one(&server.deps.pool)
    .await?;
    assert_eq!(first, "Partial");

    // Turned off while ClickHouse frees it: it says so, follows it, and deletes no more.
    server.forget().await?;
    begin(&server);
    assert_eq!(server.run().await?, 1);
    server.set(false, 90, 80).await?;
    assert_eq!(server.run().await?, 0);
    let said = server.says(Step::TurnedOffMidway).await?;
    assert_eq!(said.minutes_to_next_check, Some(10));
    assert_eq!(server.run_at_the_next_check().await?, 0);
    let said = server.says(Step::TurnedOff).await?;
    assert_eq!(said.capacity, (None, Some(90.0)));
    assert_eq!(server.rows().await?, 2);
    assert_eq!(server.clickhouse.lock().deletions.len(), 1);
    assert_eq!(server.run().await?, 0);
    assert_eq!(server.rows().await?, 2);

    // A batch above its target, and pruning turned off before the next.
    server.left("Partial", json!({})).await?;
    assert_eq!(server.run().await?, 0);
    server.says(Step::TurnedOff).await?;
    // Turned on again, with the disk at its target by itself.
    server.set(true, 90, 80).await?;
    server.left("Partial", json!({})).await?;
    server.clickhouse.lock().holds(&[("ch-1", "default", 800)]);
    assert_eq!(server.run().await?, 0);
    let said = server.says(Step::AtTarget).await?;
    assert_eq!(said.capacity.1, Some(80.0));
    Ok(())
}

#[tokio::test]
async fn what_goes_wrong_is_said_and_deletes_nothing_more() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::start(pool).await?;
    let days = [
        ("ch-1", "default", "20260401", 100),
        ("ch-1", "default", "20260402", 100),
        ("ch-1", "default", "20260403", 100),
    ];
    {
        let mut clickhouse = server.clickhouse.lock();
        clickhouse.holds(&[("ch-1", "default", 950)]);
        clickhouse.keeps(&days);
    }

    // Its disks could not be read, or the target is not below the trigger: no row.
    server.clickhouse.lock().refuses_disks = true;
    assert_eq!(server.run().await?, 0);
    server.clickhouse.lock().refuses_disks = false;
    for target in [90, 95] {
        server.set(true, 90, target).await?;
        assert_eq!(server.run().await?, 0);
    }
    server.set(true, 90, 80).await?;
    assert_eq!(server.rows().await?, 0);

    // What telemetry it holds could not be read: tried again after an hour.
    server.clickhouse.lock().refuses_parts = true;
    assert_eq!(server.run().await?, 0);
    let said = server.said().await?;
    assert_eq!(said.status, "Failed");
    assert!(said.message.contains("parts refused"), "{}", said.message);
    assert_eq!(said.minutes_to_next_check, Some(60));
    assert_eq!(said.metadata.get("telemetryInBytes"), None);
    server.clickhouse.lock().refuses_parts = false;
    assert_eq!(server.run().await?, 0);
    assert_eq!(server.rows().await?, 1);

    // Only the newest day is left: it stays, with what telemetry takes beside it.
    server.forget().await?;
    server.clickhouse.lock().keeps(&days[2..]);
    assert_eq!(server.run().await?, 0);
    let said = server.says(Step::NothingLeft).await?;
    assert_eq!(said.metadata["telemetryInBytes"], 100);
    assert_eq!(said.metadata["worstDisk"]["usedInBytes"], 950);
    assert_eq!(said.minutes_to_next_check, Some(60));
    server.clickhouse.lock().keeps(&days);

    // ClickHouse answers a deletion with an error: whether that day is gone is asked first.
    for (taken, minutes) in [(0, 60), (1, 10)] {
        server.forget().await?;
        server.clickhouse.lock().refuses_deletions_after = Some(taken);
        assert_eq!(server.run().await?, taken as u64);
        let said = server.said().await?;
        assert_eq!(said.status, "WaitingForReclaim");
        assert!(
            said.message.contains("deletion refused"),
            "{}",
            said.message
        );
        assert_eq!(said.minutes_to_next_check, Some(minutes), "{taken}");
        assert_eq!(said.metadata["droppedPartitionCount"], taken);
        assert_eq!(said.metadata["unconfirmedPartitionCount"], 1);
        assert_eq!(said.metadata["telemetryInBytes"], 300);
    }
    server.clickhouse.lock().refuses_deletions_after = None;

    // The process stopped within a batch: what it was about to delete is asked for.
    let partitions = json!([{ "tableName": "LogItemV3Local", "partitionId": "20260401" }]);
    server
        .left("Running", json!({ "partitions": partitions }))
        .await?;
    assert_eq!(server.run().await?, 0);
    let said = server.says(Step::Interrupted).await?;
    assert_eq!(said.minutes_to_next_check, Some(10));
    assert_eq!(said.metadata["partitions"], partitions);
    server.clickhouse.lock().not_freed = (1, 0);
    assert_eq!(server.run_at_the_next_check().await?, 0);
    server.says(Step::NotFreedYet).await?;
    server.clickhouse.lock().not_freed = (0, 0);

    // A row that does not say what was deleted, or names something else: nothing is deleted.
    for metadata in [
        json!({}),
        json!({ "partitions": [{ "tableName": "User", "partitionId": "20260401" }] }),
    ] {
        server.left("WaitingForReclaim", metadata).await?;
        assert_eq!(server.run().await?, 0);
        server.says(Step::NotChecked).await?;
    }
    assert!(server.clickhouse.lock().deletions.is_empty());
    Ok(())
}

/// On a cluster the fullest disk of any node counts, and the telemetry said is that disk's.
#[tokio::test]
async fn the_telemetry_said_is_the_fullest_disk_s() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::start(pool).await?;
    {
        let mut clickhouse = server.clickhouse.lock();
        clickhouse.is_cluster = true;
        clickhouse.holds(&[
            ("ch-1", "default", 600),
            ("ch-2", "default", 940),
            ("ch-2", "cold", 200),
        ]);
        clickhouse.keeps(&[
            ("ch-1", "default", "20260401", 500),
            ("ch-2", "default", "20260402", 150),
            ("ch-2", "default", "20260403", 50),
            ("ch-2", "cold", "20260301", 190),
        ]);
    }
    assert_eq!(server.run().await?, 1);
    let deletions = server.clickhouse.lock().deletions.clone();
    assert!(
        deletions[0].contains("ON CLUSTER 'oneuptime' DROP PARTITION ID '20260402'"),
        "{deletions:?}"
    );
    let said = server.says(Step::Deleted).await?;
    assert_eq!(said.metadata["worstDisk"]["host"], "ch-2");
    assert_eq!(said.metadata["worstDisk"]["usedInBytes"], 940);
    assert_eq!(said.metadata["telemetryInBytes"], 200);
    Ok(())
}

#[tokio::test]
async fn nothing_runs_when_it_is_off_without_clickhouse_or_after_its_time() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let without = test_deps(pool.clone());
    let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
    assert_eq!(evaluate_clickhouse_pruning(&without, &deadline).await?, 0);

    let server = Server::start(pool).await?;
    {
        let mut clickhouse = server.clickhouse.lock();
        clickhouse.holds(&[("ch-1", "default", 990)]);
        clickhouse.keeps(&[
            ("ch-1", "default", "20260401", 400),
            ("ch-1", "default", "20260402", 100),
        ]);
    }
    server.set(false, 90, 80).await?;
    assert_eq!(server.run().await?, 0);
    server.set(true, 90, 80).await?;
    deadline.end(DeadlineReason::Timeout("its time is over".to_string()));
    assert_eq!(
        evaluate_clickhouse_pruning(&server.deps, &deadline).await?,
        0
    );
    assert_eq!(server.rows().await?, 0);
    assert!(server.clickhouse.lock().deletions.is_empty());
    Ok(())
}
