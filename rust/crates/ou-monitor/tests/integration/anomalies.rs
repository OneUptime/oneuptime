//! Anomaly conditions of the telemetry monitors, end to end: the earlier weeks are written as
//! telemetry is, and a monitor opens an incident for what is far from the same hour of the two
//! weeks before, and for nothing while it has only one of them.

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
    SeededProject,
};
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::{fresh_clickhouse, fresh_clickhouse_tables};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::Evaluation;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// A project whose telemetry is judged now.
pub(super) struct Project {
    _databases: (TestPgDatabase, TestClickHouseDatabase),
    pub(super) pool: PgPool,
    pub(super) clickhouse: ClickHouseClient,
    pub(super) seeded: SeededProject,
    pub(super) store: Arc<InMemoryCoreStore>,
    pub(super) telemetry: TelemetryMonitorEvaluator,
    pub(super) now: DateTime<Utc>,
}

impl Project {
    pub(super) async fn open() -> Result<Option<Self>, TestError> {
        Self::on(fresh_clickhouse().await?).await
    }

    /// For a test that reads and writes only `tables` of ClickHouse.
    pub(super) async fn with_tables(tables: &[&str]) -> Result<Option<Self>, TestError> {
        Self::on(fresh_clickhouse_tables(tables).await?).await
    }

    async fn on(
        clickhouse: Option<(TestClickHouseDatabase, ClickHouseClient)>,
    ) -> Result<Option<Self>, TestError> {
        let Some((ch_database, clickhouse)) = clickhouse else {
            return Ok(None);
        };
        let Some((pg_database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        Ok(Some(Self {
            telemetry: TelemetryMonitorEvaluator::new(
                pool.clone(),
                clickhouse.clone(),
                evaluator.with_clickhouse(clickhouse.clone()),
            ),
            _databases: (pg_database, ch_database),
            pool,
            clickhouse,
            seeded,
            store,
            now: Utc::now(),
        }))
    }

    /// A row of one of the telemetry tables, with `fields` of its own.
    pub(super) fn row(
        &self,
        service: Uuid,
        time_column: &str,
        at: DateTime<Utc>,
        fields: Value,
    ) -> Value {
        let of_second = |time: DateTime<Utc>| time.format("%Y-%m-%d %H:%M:%S").to_string();
        let mut row = json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": of_second(at),
            "projectId": self.seeded.project_id.to_string(),
            "primaryEntityId": service.to_string(),
            "primaryEntityType": "Service",
            "retentionDate": of_second(at + ChronoDuration::days(30)),
        });
        row[time_column] = json!(at.format("%Y-%m-%d %H:%M:%S%.9f").to_string());
        if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
            row.extend(fields.clone());
        }
        row
    }

    pub(super) async fn insert(&self, table: &str, rows: &[Value]) -> TestResult {
        let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
        self.clickhouse
            .insert_json_each_row_bytes(table, lines.as_bytes())
            .await?;
        Ok(())
    }

    /// A new monitor that opens an incident by one condition on the step's `config`.
    pub(super) async fn monitor(
        &self,
        monitor_type: &str,
        config: (&str, Value),
        condition: Value,
    ) -> Result<Uuid, TestError> {
        let conditions = json!([condition]);
        let steps =
            single_criteria_steps("step", "unusual", &self.seeded, conditions, Some(config));
        self.monitor_with_steps(monitor_type, steps).await
    }

    pub(super) async fn monitor_with_steps(
        &self,
        monitor_type: &str,
        steps: Value,
    ) -> Result<Uuid, TestError> {
        let (pool, store, seeded) = (&self.pool, &self.store, &self.seeded);
        seed_monitor(pool, store, seeded, monitor_type, steps, None, true).await
    }

    /// What the check of the monitor due at a time makes of it.
    pub(super) async fn judge(
        &self,
        monitor: Uuid,
        at: DateTime<Utc>,
    ) -> Result<Evaluation, TestError> {
        Ok(self.telemetry.evaluate_monitor(monitor, at).await?)
    }

    /// What the log of the monitor says of its check at a time.
    pub(super) async fn events_of_check(
        &self,
        monitor: Uuid,
        at: DateTime<Utc>,
    ) -> Result<Vec<Value>, TestError> {
        let mut log = self.log_of_check(monitor, at).await?;
        let events = log["evaluationSummary"]["events"].take();
        Ok(serde_json::from_value(events)?)
    }

    /// The check of a monitor at a time, as its log has it. It is written beside the check, so it
    /// may be a moment behind.
    pub(super) async fn log_of_check(
        &self,
        monitor: Uuid,
        at: DateTime<Utc>,
    ) -> Result<Value, TestError> {
        // A check is made at a whole millisecond.
        let at = at.format("%Y-%m-%d %H:%M:%S%.3f");
        let query = format!(
            "SELECT logBody FROM MonitorLogV4
             WHERE monitorId = '{monitor}' AND time >= '{at}' ORDER BY time LIMIT 1"
        );
        for _ in 0..100 {
            let checks: Vec<Value> = self.clickhouse.query_json_rows(&query).await?;
            if let Some(log) = checks.first().and_then(|check| check["logBody"].as_str()) {
                return Ok(serde_json::from_str(log)?);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("the check is not in the log".into())
    }

    /// How many incidents the monitor opens at a time.
    pub(super) async fn incidents_opened(
        &self,
        monitor: Uuid,
        at: DateTime<Utc>,
    ) -> Result<usize, TestError> {
        Ok(self.judge(monitor, at).await?.incidents_opened.len())
    }

    /// How many incidents a new monitor opens now, by one condition on the step's `config`.
    pub(super) async fn incidents_of(
        &self,
        monitor_type: &str,
        config: (&str, Value),
        condition: Value,
    ) -> Result<usize, TestError> {
        let monitor = self.monitor(monitor_type, config, condition).await?;
        self.incidents_opened(monitor, self.now).await
    }
}

/// `count` times, evenly over the five minutes before `end`.
pub(super) fn over_five_minutes(
    end: DateTime<Utc>,
    count: i32,
) -> impl Iterator<Item = DateTime<Utc>> {
    let step = ChronoDuration::minutes(5) / count;
    (1..=count).map(move |number| end - step * number)
}

/// The hour and a half around the time `weeks` ago, five minutes at a time.
pub(super) fn around_weeks_ago(
    now: DateTime<Utc>,
    weeks: i64,
) -> impl Iterator<Item = DateTime<Utc>> {
    let last_end = now - ChronoDuration::weeks(weeks) + ChronoDuration::minutes(45);
    (0..18).map(move |number| last_end - ChronoDuration::minutes(5 * number))
}

pub(super) fn unusual(check_on: &str, filter_type: &str) -> Value {
    json!({
        "checkOn": check_on,
        "filterType": filter_type,
        "metricMonitorOptions": { "metricAlias": "a", "anomalyDetection": { "windowDays": 14 } }
    })
}

/// A metric step over the five minutes before now.
pub(super) fn averages_of(service: Uuid, metric: &str, group_by: &[&str]) -> (&'static str, Value) {
    let config = json!({
        "rollingTime": "Past 5 Minutes",
        "telemetryServiceIds": [service.to_string()],
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": { "metricName": metric, "aggegationType": "Avg" },
                    "groupByAttributeKeys": group_by
                }
            }]
        }
    });
    ("metricMonitor", config)
}

/// What is judged is compared with its own history: that of the metric, of the hour of the week
/// and of the series. One baseline for all series says that a queue of a thousand is normal
/// because another one always is that long.
#[tokio::test]
async fn a_metric_is_judged_by_its_own_hour_of_the_weeks_before() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let reading = project.now - ChronoDuration::seconds(90);
    let hour = reading
        - ChronoDuration::minutes(i64::from(reading.minute()))
        - ChronoDuration::seconds(i64::from(reading.second()));
    let gauge = |name: &str, queue: Option<&str>, value: f64, at: DateTime<Utc>| {
        let attributes = queue.map_or_else(|| json!({}), |queue| json!({ "queue": queue }));
        let gauge = json!({
            "name": name, "metricPointType": "Gauge", "value": value, "attributes": attributes,
        });
        project.row(service, "time", at, gauge)
    };
    let mut rows = Vec::new();
    for (weeks, minute) in [1, 2]
        .into_iter()
        .flat_map(|weeks| (0..12).map(move |n| (weeks, n * 5)))
    {
        let at = hour - ChronoDuration::weeks(weeks) + ChronoDuration::minutes(minute);
        // 98 to 102, and ten times as much in one of the queues.
        let moves = (minute / 5 % 5 - 2) as f64;
        rows.push(gauge("memory.used", None, 100.0 + moves, at));
        rows.push(gauge("memory.steady", None, 100.0 + moves, at));
        rows.push(gauge("queue.size", Some("orders"), 100.0 + moves, at));
        rows.push(gauge(
            "queue.size",
            Some("mail"),
            1_000.0 + 10.0 * moves,
            at,
        ));
        // Another hour of the same day held 400.
        rows.push(gauge(
            "memory.used",
            None,
            400.0,
            at - ChronoDuration::hours(3),
        ));
        if weeks == 1 {
            rows.push(gauge("memory.new", None, 100.0 + moves, at));
            rows.push(gauge("queue.size", Some("new"), 1.0, at));
        }
    }
    for (name, queue, value) in [
        ("memory.used", None, 400.0),
        ("memory.steady", None, 101.0),
        ("memory.new", None, 400.0),
        ("queue.size", Some("orders"), 1_000.0),
        ("queue.size", Some("mail"), 1_000.0),
        ("queue.size", Some("new"), 1_000.0),
    ] {
        rows.push(gauge(name, queue, value, reading));
    }
    project.insert("MetricItemV3", &rows).await?;

    for (metric, group_by, filter_type, incidents, case) in [
        (
            "memory.used",
            None,
            "Anomalously High",
            1,
            "four times as much",
        ),
        (
            "memory.used",
            None,
            "Anomalous",
            1,
            "four times as much, either way",
        ),
        ("memory.used", None, "Anomalously Low", 0, "not low"),
        ("memory.steady", None, "Anomalous", 0, "as every week"),
        ("memory.new", None, "Anomalous", 0, "one week is too few"),
        (
            "queue.size",
            Some("queue"),
            "Anomalously High",
            1,
            "of three queues, orders",
        ),
    ] {
        let step = averages_of(service, metric, group_by.as_slice());
        let condition = unusual("Metric Value", filter_type);
        let opened = project
            .incidents_of(monitor_type::METRICS, step, condition)
            .await?;
        assert_eq!(opened, incidents, "{metric}, {filter_type}: {case}");
    }
    let of_orders: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "seriesLabels" FROM "Incident" WHERE "seriesLabels" IS NOT NULL"#,
    )
    .fetch_all(&project.pool)
    .await?;
    assert!(
        of_orders.iter().any(|labels| labels["queue"] == "orders")
            && of_orders
                .iter()
                .all(|labels| labels["queue"] != "mail" && labels["queue"] != "new"),
        "{of_orders:?}"
    );
    Ok(())
}

/// Windows of the monitor's own length, around the same time of the weeks before, and of what the
/// monitor counts: errors that mention a timeout are not compared with everything that is logged.
#[tokio::test]
async fn a_count_of_logs_or_spans_is_judged_by_the_windows_of_the_weeks_before() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (known, new) = (Uuid::new_v4(), Uuid::new_v4());
    // A log and a span: `is_odd` ones mention a timeout and have failed.
    let log = |service: Uuid, is_odd: bool, at: DateTime<Utc>| {
        let body = if is_odd {
            "timeout of a request"
        } else {
            "a request"
        };
        let log = json!({ "severityText": "Information", "severityNumber": 9, "body": body });
        project.row(service, "time", at, log)
    };
    let span = |service: Uuid, is_odd: bool, at: DateTime<Utc>| {
        let name = if is_odd { "GET /slow" } else { "GET /" };
        let span = json!({
            "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "traceId": "t", "spanId": "s", "name": name, "statusCode": if is_odd { 2 } else { 1 },
            "durationUnixNano": 1_000_000,
        });
        project.row(service, "startTime", at, span)
    };
    let (mut logs, mut spans) = (Vec::new(), Vec::new());
    let mut add = |service: Uuid, is_odd: bool, at: DateTime<Utc>| {
        logs.push(log(service, is_odd, at));
        spans.push(span(service, is_odd, at));
    };
    // In five minutes there are 20 of a service, 4 of them odd.
    for (service, weeks) in [(known, 1), (known, 2), (new, 1)] {
        for end in around_weeks_ago(project.now, weeks) {
            for at in over_five_minutes(end, 16) {
                add(service, false, at);
            }
            for at in over_five_minutes(end, 4) {
                add(service, true, at);
            }
        }
    }
    // Now there are 22, 20 of them odd. Of the new service there are 200.
    for at in over_five_minutes(project.now, 2) {
        add(known, false, at);
    }
    for at in over_five_minutes(project.now, 20) {
        add(known, true, at);
    }
    for at in over_five_minutes(project.now, 200) {
        add(new, false, at);
    }
    project.insert("LogItemV3", &logs).await?;
    project.insert("SpanItemV3", &spans).await?;

    let silent = Uuid::new_v4();
    let counted = |service: Uuid, seconds: &str, filters: Value| {
        let mut config = json!({ "telemetryServiceIds": [service.to_string()] });
        config[seconds] = json!(300);
        if let (Some(config), Some(filters)) = (config.as_object_mut(), filters.as_object()) {
            config.extend(filters.clone());
        }
        config
    };
    for (service, filters, filter_type, incidents, case) in [
        (known, json!({}), "Anomalous", 0, "22 where there are 20"),
        (
            known,
            json!({ "body": "TIMEOUT" }),
            "Anomalously High",
            1,
            "20 where there are 4",
        ),
        (
            known,
            json!({ "body": "TIMEOUT" }),
            "Anomalously Low",
            0,
            "not low",
        ),
        (new, json!({}), "Anomalous", 0, "one week is too few"),
        (silent, json!({}), "Anomalous", 0, "never heard of"),
    ] {
        let step = (
            "logMonitor",
            counted(service, "lastXSecondsOfLogs", filters),
        );
        let condition = unusual("Log Count", filter_type);
        let opened = project
            .incidents_of(monitor_type::LOGS, step, condition)
            .await?;
        assert_eq!(opened, incidents, "logs, {filter_type}: {case}");
    }
    for (service, filters, filter_type, incidents, case) in [
        (known, json!({}), "Anomalous", 0, "22 where there are 20"),
        // The rollup knows the status, and not the name.
        (
            known,
            json!({ "spanStatuses": [2] }),
            "Anomalously High",
            1,
            "20 failed where 4 do",
        ),
        (
            known,
            json!({ "spanStatuses": [1] }),
            "Anomalously Low",
            1,
            "2 good where 16 are",
        ),
        (
            known,
            json!({ "spanName": "slow" }),
            "Anomalously High",
            1,
            "20 where there are 4",
        ),
        (new, json!({}), "Anomalous", 0, "one week is too few"),
    ] {
        let step = (
            "traceMonitor",
            counted(service, "lastXSecondsOfSpans", filters),
        );
        let condition = unusual("Span Count", filter_type);
        let opened = project
            .incidents_of(monitor_type::TRACES, step, condition)
            .await?;
        assert_eq!(opened, incidents, "spans, {filter_type}: {case}");
    }
    Ok(())
}

/// Issue #17251: what is usual is what is usual at this time of the week. Twenty in five minutes
/// is what the night shift does all day, and five times too much in this hour; one is next to
/// nothing in the evening rush, and usual before it; and a report that runs every week at this
/// time is no news.
#[tokio::test]
async fn the_other_hours_of_a_day_say_nothing_of_this_one() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let names = ["night shift", "evening rush", "weekly report"];
    let services = names.map(|name| (name, Uuid::new_v4()));
    let service_of = |name: &str| services.iter().find(|(own, _)| *own == name);
    for (name, service) in services {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(service)
        .bind(project.seeded.project_id)
        .bind(name)
        .bind(service.to_string())
        .bind(project.now - ChronoDuration::days(60))
        .execute(&project.pool)
        .await?;
    }
    // The same of each kind of telemetry: a log, a span and an exception.
    let rows = |service: Uuid, end: DateTime<Utc>, count: i32| {
        let at_a_time = over_five_minutes(end, count).map(|at| {
            let log = json!({ "severityText": "Information", "severityNumber": 9, "body": "." });
            let span = json!({
                "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "traceId": "t", "spanId": "s", "name": "GET /", "statusCode": 1,
                "durationUnixNano": 1_000_000,
            });
            let exception = json!({
                "fingerprint": "null", "exceptionType": "TypeError", "message": "it is null",
            });
            [
                project.row(service, "time", at, log),
                project.row(service, "startTime", at, span),
                project.row(service, "time", at, exception),
            ]
        });
        at_a_time.collect::<Vec<_>>()
    };
    let mut sent: Vec<[Value; 3]> = Vec::new();
    let minutes = |minutes: i64| ChronoDuration::minutes(minutes);
    for (name, in_other_hours, in_this_hour, now) in [
        ("night shift", 20, 4, 20),
        ("evening rush", 4, 20, 1),
        ("weekly report", 4, 40, 40),
    ] {
        let service = service_of(name).ok_or("the service")?.1;
        sent.extend(rows(service, project.now, now));
        for week in [1, 2].map(|weeks| project.now - ChronoDuration::weeks(weeks)) {
            for window in 0..36 {
                sent.extend(rows(service, week + minutes(90 - 5 * window), in_this_hour));
            }
            for window in 0..50 {
                let from_here = minutes(180 + 10 * window);
                sent.extend(rows(service, week - from_here, in_other_hours));
                sent.extend(rows(service, week + from_here, in_other_hours));
            }
        }
    }
    let tables = ["LogItemV3", "SpanItemV3", "ExceptionItemV3"];
    let by_table = |sent: Vec<[Value; 3]>| {
        let mut of_each: [Vec<Value>; 3] = Default::default();
        for one in sent {
            for (rows, row) in of_each.iter_mut().zip(one) {
                rows.push(row);
            }
        }
        of_each
    };
    for (table, rows) in tables.into_iter().zip(by_table(sent)) {
        project.insert(table, &rows).await?;
    }

    let kinds = [
        (
            monitor_type::LOGS,
            "logMonitor",
            "lastXSecondsOfLogs",
            "Log Count",
        ),
        (
            monitor_type::TRACES,
            "traceMonitor",
            "lastXSecondsOfSpans",
            "Span Count",
        ),
        (
            monitor_type::EXCEPTIONS,
            "exceptionMonitor",
            "lastXSecondsOfExceptions",
            "Exception Count",
        ),
    ];
    let opened = async |kind: (&str, &str, &str, &str), name: &str, filter_type: &str| {
        let (monitor_type, config, seconds, check_on) = kind;
        let service = service_of(name).ok_or("the service")?.1;
        let step = json!({ "telemetryServiceIds": [service.to_string()], seconds: 300 });
        let condition = unusual(check_on, filter_type);
        project
            .incidents_of(monitor_type, (config, step), condition)
            .await
    };
    for kind in kinds {
        for (name, filter_type, incidents) in [
            ("night shift", "Anomalously High", 1),
            ("evening rush", "Anomalously Low", 1),
            ("weekly report", "Anomalous", 0),
        ] {
            let opened = opened(kind, name, filter_type).await?;
            assert_eq!(opened, incidents, "{}, {name}: {filter_type}", kind.3);
        }
    }

    // The weeks before are read once in an hour, whichever monitor asks: what arrives of them
    // late would make twenty in five minutes usual.
    let night_shift = service_of("night shift").ok_or("the service")?.1;
    let late = [1, 2].into_iter().flat_map(|weeks| {
        let week = project.now - ChronoDuration::weeks(weeks);
        (0..36).flat_map(move |window| rows(night_shift, week + minutes(90 - 5 * window), 40))
    });
    for (table, rows) in tables.into_iter().zip(by_table(late.collect())) {
        project.insert(table, &rows).await?;
    }
    for kind in kinds {
        let opened = opened(kind, "night shift", "Anomalously High").await?;
        assert_eq!(opened, 1, "{}: the weeks before were read again", kind.3);
    }
    Ok(())
}

/// An hour without an exception is the usual case, so the windows that held none count too: ten
/// exceptions in a service that throws none are a spike. A resolved one is in neither count, and
/// a service that is new is learned first.
#[tokio::test]
async fn a_burst_of_exceptions_is_judged_by_the_quiet_weeks_before() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    // Saved before more than ten years were refused: kept for all the time that is asked about.
    sqlx::query(
        r#"UPDATE "Project" SET "telemetryRetentionConfig" = '{"traces": {"default": 1000000000}}'"#,
    )
    .execute(&project.pool)
    .await?;
    let (quiet, busy, new) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (service, days) in [(quiet, 60), (busy, 60), (new, 3)] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt")
               VALUES ($1, 1, $2, $3, $3, $4)"#,
        )
        .bind(service)
        .bind(project.seeded.project_id)
        .bind(service.to_string())
        .bind(project.now - ChronoDuration::days(days))
        .execute(&project.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "fingerprint", "exceptionType",
               "message", "isResolved", "isArchived", "unhandled", "occuranceCount", "errorClass",
               "errorClassSource", "firstSeenAt", "lastSeenAt"
           )
           VALUES ($1, 1, $2, $3, 'resolved', 'TypeError', 'known', true, false, true, 1,
                   'unknown', 'rule', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.seeded.project_id)
    .bind(quiet)
    .bind(project.now - ChronoDuration::days(20))
    .execute(&project.pool)
    .await?;

    let exception = |service: Uuid, fingerprint: &str, at: DateTime<Utc>| {
        let exception = json!({
            "fingerprint": fingerprint, "exceptionType": "TypeError", "message": "it is null",
        });
        project.row(service, "time", at, exception)
    };
    let mut rows = Vec::new();
    for end in [1, 2]
        .into_iter()
        .flat_map(|weeks| around_weeks_ago(project.now, weeks))
    {
        for at in over_five_minutes(end, 5) {
            rows.push(exception(busy, "daily", at));
            rows.push(exception(quiet, "resolved", at));
        }
    }
    for service in [quiet, busy, new] {
        for at in over_five_minutes(project.now, 12) {
            rows.push(exception(service, "null", at));
        }
    }
    project.insert("ExceptionItemV3", &rows).await?;

    for (service, is_met, case) in [
        (quiet, 1, "12 where only a resolved one was thrown"),
        (busy, 0, "12 in a quarter of an hour that had 15"),
        (new, 0, "three days say nothing of an hour of the week"),
    ] {
        let config = json!({
            "lastXSecondsOfExceptions": 900,
            "telemetryServiceIds": [service.to_string()],
        });
        let step = ("exceptionMonitor", config);
        let condition = unusual("Exception Count", "Anomalously High");
        let opened = project
            .incidents_of(monitor_type::EXCEPTIONS, step, condition)
            .await?;
        assert_eq!(opened, is_met, "{case}");
    }
    Ok(())
}
