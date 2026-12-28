//! `MonitorLog:MoveLogsOfFormerTable` run as the worker runs it, on the tables an installation from
//! before 18.4.0 has: what is still kept of its checks is in the monitors' Logs once, and the
//! former table goes, whatever stopped the job on its way (#12646).

use super::fixtures::{deps, run_waiting_jobs, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::testing::{fresh_clickhouse_tables, TEST_CLUSTER};
use ou_db_ch::{ClickHouseBaseline, ClickHouseClient, ClickHouseConfig, ClusterTarget};
use ou_jobs::PgJobQueue;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::JobExecutionResult;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::former_monitor_logs::queue_move;
use ou_workers::{register_executors, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::error::Error;
use std::time::Duration as StdDuration;
use uuid::Uuid;

const JOB: &str = "MonitorLog:MoveLogsOfFormerTable";
/// The former table and today's, each with the one that holds its rows.
const FORMER: &str = "MonitorLogV3";
const FORMER_ROWS: &str = "MonitorLogV3Local";
const NOW: &str = "MonitorLogV4";
const NOW_ROWS: &str = "MonitorLogV4Local";
const TODAYS: [&str; 2] = [NOW, NOW_ROWS];
const A_MOMENT: StdDuration = StdDuration::from_secs(30);
const AN_HOUR: StdDuration = StdDuration::from_secs(60 * 60);

/// A ClickHouse with the tables of today, and those of before 18.4.0 as a test asks for them.
struct Installation {
    _database: TestClickHouseDatabase,
    clickhouse: ClickHouseClient,
    postgres: PgPool,
}

impl Installation {
    /// One with `tables` of today; `None` to skip.
    async fn with(tables: &[&str]) -> Result<Option<Self>, Box<dyn Error>> {
        let Some((database, clickhouse)) = fresh_clickhouse_tables(tables).await? else {
            return Ok(None);
        };
        let postgres = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
        Ok(Some(Self {
            _database: database,
            clickhouse,
            postgres,
        }))
    }

    /// Makes the former tables as the releases before 18.4.0 made them: today's, but for their
    /// names and the time before the monitor in their order.
    async fn make_former_tables(&self) -> TestResult {
        self.make_tables(&[NOW_ROWS, NOW], &|sql| {
            sql.replace(NOW, FORMER).replace(
                "(projectId, monitorId, time)",
                "(projectId, time, monitorId)",
            )
        })
        .await
    }

    /// Makes `tables` of the baseline, each as `changed` has it.
    async fn make_tables(&self, tables: &[&str], changed: &dyn Fn(String) -> String) -> TestResult {
        let target = ClusterTarget::new(self.clickhouse.database(), TEST_CLUSTER, None)?;
        let baseline = ClickHouseBaseline::embedded()?;
        for table in tables {
            let table = baseline
                .find_object(table)
                .ok_or("a table of the baseline")?;
            let sql = changed(target.render(table));
            self.clickhouse.execute_on_server(&sql).await?;
        }
        Ok(())
    }

    async fn insert(&self, table: &str, logs: &[&Value]) -> TestResult {
        let lines: Vec<String> = logs.iter().map(|log| log.to_string()).collect();
        self.clickhouse
            .insert_json_each_row_bytes(table, lines.join("\n").as_bytes())
            .await?;
        Ok(())
    }

    /// Every column of what `table` holds, by id.
    async fn logs(&self, table: &str) -> Result<Vec<Value>, Box<dyn Error>> {
        let sql = format!("SELECT * FROM {table} ORDER BY _id");
        Ok(self.clickhouse.query_json_rows(&sql).await?)
    }

    /// The days `table` holds a check of that is still kept. ClickHouse deletes the others by
    /// itself, sooner or later.
    async fn days(&self, table: &str) -> Result<String, Box<dyn Error>> {
        let sql = format!(
            "SELECT DISTINCT toYYYYMMDD(time) AS day FROM {table} WHERE retentionDate >= now() \
             ORDER BY day"
        );
        Ok(self.clickhouse.execute(&sql).await?)
    }

    /// The tables there are.
    async fn tables(&self) -> Result<Vec<String>, Box<dyn Error>> {
        let sql = format!(
            "SELECT name FROM system.tables WHERE database = '{}' ORDER BY name",
            self.clickhouse.database()
        );
        let names = self.clickhouse.execute(&sql).await?;
        Ok(names.lines().map(str::to_string).collect())
    }

    /// Runs the job as the worker does, on a server that ends `shutdown` as it stops.
    async fn run_until(&self, shutdown: JobDeadline) -> Result<JobExecutionResult, HandlerError> {
        run_with(&self.postgres, Some(self.clickhouse.clone()), shutdown).await
    }

    async fn run(&self) -> Result<JobExecutionResult, HandlerError> {
        self.run_until(JobDeadline::none()).await
    }
}

async fn run_with(
    postgres: &PgPool,
    clickhouse: Option<ClickHouseClient>,
    shutdown: JobDeadline,
) -> Result<JobExecutionResult, HandlerError> {
    let (mut deps, _cache) = deps(postgres, Vec::new());
    deps.clickhouse = clickhouse;
    let (_, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, &deps);
    let spec = (registry.extra_jobs().iter().copied())
        .find(|spec| spec.name == JOB)
        .ok_or_else(|| HandlerError::Failed("the worker does not know the job".to_string()))?;
    let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none())
        .with_shutdown(shutdown);
    registry.resolve(spec).execute(spec, &ctx).await
}

/// Until when the job waits, and why.
fn waits(
    run: Result<JobExecutionResult, HandlerError>,
) -> Result<(StdDuration, String), Box<dyn Error>> {
    match run {
        Err(HandlerError::NotItsTurn { wait, reason }) => Ok((wait, reason)),
        other => Err(format!("the job does not wait: {other:?}").into()),
    }
}

/// A check logged at `at` and kept until `until`, as its row holds it.
fn log(at: DateTime<Utc>, until: DateTime<Utc>, body: &str) -> Value {
    json!({
        "projectId": Uuid::new_v4().to_string(),
        "monitorId": Uuid::new_v4().to_string(),
        "time": format!("{}.123456789", at.format("%F %T")),
        "logBody": body,
        "retentionDate": until.format("%F %T").to_string(),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at.format("%F %T").to_string(),
    })
}

fn by_id(logs: &[&Value]) -> Vec<Value> {
    let mut logs: Vec<Value> = logs.iter().map(|log| (*log).clone()).collect();
    logs.sort_by_key(|log| log["_id"].to_string());
    logs
}

#[tokio::test]
async fn what_is_still_kept_is_moved_once_and_the_former_table_goes() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::with(&[NOW]).await?);
    installation.make_former_tables().await?;
    let now = Utc::now();
    let (later, gone) = (now + Duration::days(30), now - Duration::minutes(5));
    let kept = [
        log(now - Duration::days(9), later, r#"{"responseCode":200}"#),
        log(
            now - Duration::days(3),
            later,
            r#"{"rootCause":"Zeitüberschreitung ⏱ 'a\\b'"}"#,
        ),
        // Of the last minutes: the server from before the upgrade is still there.
        log(now - Duration::minutes(10), later, ""),
    ];
    let expired = [
        log(now - Duration::days(20), gone, "alone on its day"),
        log(now - Duration::days(3), gone, "beside one that is kept"),
    ];
    let of_today = log(now, later, "logged by the server after the upgrade");
    installation
        .insert(
            FORMER_ROWS,
            &kept.iter().chain(&expired).collect::<Vec<_>>(),
        )
        .await?;
    installation.insert(NOW_ROWS, &[&of_today]).await?;

    // Everything is there after the first run. The day that is still written to stays another hour.
    let (wait, reason) = waits(installation.run().await)?;
    assert_eq!(wait, AN_HOUR, "{reason}");
    let [first, second, third] = &kept;
    let moved = by_id(&[first, second, third, &of_today]);
    assert_eq!(installation.logs(NOW).await?, moved);
    let written = format!("{}\n", (now - Duration::minutes(10)).format("%Y%m%d"));
    assert_eq!(installation.days(FORMER).await?, written);

    // What that server logged meanwhile comes with the run that finds it gone.
    let last = log(now, later, "the last of the server from before");
    installation.insert(FORMER_ROWS, &[&last]).await?;
    installation
        .clickhouse
        .execute(&format!(
            "ALTER TABLE {FORMER_ROWS} ON CLUSTER '{TEST_CLUSTER}'
             UPDATE createdAt = createdAt - INTERVAL 1 HOUR WHERE 1 SETTINGS mutations_sync = 2"
        ))
        .await?;
    let mut an_hour_later = last.clone();
    an_hour_later["createdAt"] = json!((now - Duration::hours(1)).format("%F %T").to_string());
    let moved = by_id(&[first, second, third, &of_today, &an_hour_later]);
    // The second time as an upgrade that is begun again does.
    for _ in 0..2 {
        installation.run().await?;
        assert_eq!(installation.logs(NOW).await?, moved);
        assert_eq!(installation.tables().await?, TODAYS);
    }
    Ok(())
}

#[tokio::test]
async fn a_copy_that_broke_off_leaves_nothing_twice() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::with(&[NOW]).await?);
    installation.make_former_tables().await?;
    let now = Utc::now();
    let day = now - Duration::days(2);
    let logs = ["a", "b", "c"].map(|body| log(day, now + Duration::days(1), body));
    let [a, b, c] = &logs;
    installation.insert(FORMER_ROWS, &[a, b, c]).await?;
    // Two of the day had arrived.
    installation.insert(NOW_ROWS, &[a, c]).await?;
    installation.run().await?;
    assert_eq!(installation.logs(NOW).await?, by_id(&[a, b, c]));
    assert_eq!(installation.tables().await?, TODAYS);
    Ok(())
}

/// ClickHouse goes on with a copy whose server was stopped: a second one beside it would write
/// every check twice.
#[tokio::test]
async fn a_copy_that_clickhouse_still_works_on_is_waited_for() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::with(&[NOW]).await?);
    installation.make_former_tables().await?;
    let now = Utc::now();
    let kept = log(now - Duration::days(2), now + Duration::days(1), "kept");
    installation.insert(FORMER_ROWS, &[&kept]).await?;

    let clickhouse = installation.clickhouse.clone();
    let name = format!(
        "move-former-monitor-logs:{}:20260101",
        clickhouse.database()
    );
    let copying = {
        let (clickhouse, name) = (clickhouse.clone(), name.clone());
        tokio::spawn(async move {
            let slow = "SELECT sleepEachRow(1) FROM numbers(120) SETTINGS max_block_size = 1";
            let settings = [("query_id", name.as_str())];
            clickhouse.execute_with_settings(slow, &settings).await
        })
    };
    let runs = format!("SELECT count() FROM system.processes WHERE query_id = '{name}'");
    for _ in 0..100 {
        if clickhouse.execute(&runs).await?.trim() == "1" {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(100)).await;
    }
    let (wait, reason) = waits(installation.run().await)?;
    assert_eq!(
        (wait, reason.as_str()),
        (A_MOMENT, "ClickHouse still copies a day")
    );
    assert_eq!(installation.logs(NOW).await?, Vec::<Value>::new());

    clickhouse
        .execute(&format!("KILL QUERY WHERE query_id = '{name}' SYNC"))
        .await?;
    assert!(copying.await?.is_err());
    installation.run().await?;
    assert_eq!(installation.logs(NOW).await?, [kept]);
    Ok(())
}

/// Nothing goes before it has arrived.
#[tokio::test]
async fn a_copy_that_fails_drops_nothing_and_is_tried_again() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::with(&[]).await?);
    installation.make_former_tables().await?;
    let now = Utc::now();
    let kept = log(now - Duration::days(2), now + Duration::days(1), "kept");
    installation.insert(FORMER_ROWS, &[&kept]).await?;
    let (wait, reason) = waits(installation.run().await)?;
    assert_eq!(wait, AN_HOUR);
    assert!(reason.contains(NOW), "{reason}");
    assert_eq!(
        installation.logs(FORMER).await?,
        std::slice::from_ref(&kept)
    );

    installation
        .make_tables(&[NOW_ROWS, NOW], &|sql| sql)
        .await?;
    installation.run().await?;
    assert_eq!(installation.logs(NOW).await?, [kept]);
    assert_eq!(installation.tables().await?, TODAYS);
    Ok(())
}

#[tokio::test]
async fn a_server_that_stops_leaves_the_days_to_the_next_run() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::with(&[NOW]).await?);
    installation.make_former_tables().await?;
    let now = Utc::now();
    let kept = log(now - Duration::days(2), now + Duration::days(1), "kept");
    installation.insert(FORMER_ROWS, &[&kept]).await?;
    let stops = JobDeadline::none();
    stops.end(DeadlineReason::Shutdown("the server stops".to_string()));
    let (wait, _) = waits(installation.run_until(stops).await)?;
    assert_eq!(wait, StdDuration::ZERO);
    assert_eq!(
        installation.logs(FORMER).await?,
        std::slice::from_ref(&kept)
    );
    installation.run().await?;
    assert_eq!(installation.logs(NOW).await?, [kept]);
    Ok(())
}

/// The former tables as they can be found, and that none of them is left.
#[tokio::test]
async fn no_former_table_is_left_whatever_was_there() -> TestResult {
    let now = Utc::now();
    let kept = log(now - Duration::days(2), now + Duration::days(1), "kept");
    let wrapper = format!("DROP TABLE {FORMER} ON CLUSTER '{TEST_CLUSTER}'");
    let plain = format!(
        "CREATE TABLE {FORMER} AS {NOW_ROWS} ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) \
         PRIMARY KEY (projectId, time, monitorId) ORDER BY (projectId, time, monitorId)"
    );
    // What is done to them, whether today's shape of them is made first, and what arrives.
    let cases = [
        ("a new installation has none", None, false, None),
        ("nothing in them", None, true, None),
        (
            "a drop that stopped between the two",
            Some(wrapper),
            true,
            None,
        ),
        ("rows in the table itself", Some(plain), false, Some(&kept)),
    ];
    for (case, done, has_former, arrives) in cases {
        let installation = ou_testkit::or_skip!(Installation::with(&[NOW]).await?);
        if has_former {
            installation.make_former_tables().await?;
        }
        if let Some(sql) = done {
            installation.clickhouse.execute(&sql).await?;
        }
        if let Some(log) = arrives {
            installation.insert(FORMER, &[log]).await?;
        }
        installation.run().await?;
        let logs = installation.logs(NOW).await?;
        assert_eq!(
            logs,
            arrives.into_iter().cloned().collect::<Vec<_>>(),
            "{case}"
        );
        assert_eq!(installation.tables().await?, TODAYS, "{case}");
    }
    Ok(())
}

/// A ClickHouse that is away is no failed try of the job, which has five.
#[tokio::test]
async fn a_clickhouse_that_is_away_is_waited_for() -> TestResult {
    let postgres = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    // Nothing listens there.
    let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let run = run_with(&postgres, Some(away), JobDeadline::none()).await;
    assert_eq!(
        waits(run)?,
        (A_MOMENT, "ClickHouse does not answer".to_string())
    );
    let without = run_with(&postgres, None, JobDeadline::none()).await;
    assert!(matches!(without, Err(HandlerError::Failed(_))));
    Ok(())
}

/// An upgrade that is begun again queues no second move, and the queued one does it.
#[tokio::test]
async fn the_move_is_queued_once() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::with(&[NOW]).await?);
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    installation.make_former_tables().await?;
    let now = Utc::now();
    let kept = log(now - Duration::days(2), now + Duration::days(1), "kept");
    installation.insert(FORMER_ROWS, &[&kept]).await?;
    queue_move(&pool).await?;
    queue_move(&pool).await?;
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(installation.clickhouse.clone());
    assert_eq!(run_waiting_jobs(&deps, JOB).await?, (1, Vec::new()));
    assert_eq!(installation.logs(NOW).await?, [kept]);
    Ok(())
}
