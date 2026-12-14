//! `DataObservability:CheckPipelineSchedules`: each pipeline's lateness, its
//! running run, and its circuit breaker's answer, as Node's
//! `DataPipelineSchedule.test.ts` and `DataPipelineScheduleCheckCircuitBreaker.test.ts`
//! hold them.

use crate::support::{at, database, id, project, run, Logged, RecordingWriter, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_domain_platform::data_observability::pipeline_schedule::{
    data_pipeline_late_at, data_pipeline_lateness, duration_ratio, DataPipelineLateness,
    DataPipelineTimeliness, MAX_LATENESS_WATCH_IN_SECONDS, MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS,
};
use ou_domain_platform::data_observability::pipeline_schedule_check::{
    check_all_pipelines, circuit_breaker_value, is_running_state, pipeline_metric_row,
    pipeline_schedule_values, DataPipelineRow, PipelineScheduleValue, SchedulePass,
    DATA_PIPELINE_METRICS, PIPELINES_PER_PAGE,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;

fn now() -> DateTime<Utc> {
    at("2026-11-03T12:00:00.000Z")
}

fn seconds_ago(seconds: i64) -> DateTime<Utc> {
    now() - Duration::seconds(seconds)
}

#[test]
fn a_run_is_compared_with_the_typical_run_counted_as_at_least_a_minute() {
    assert_eq!(duration_ratio(1200, Some(600)), Some(2.0));
    assert_eq!(duration_ratio(900, Some(600)), Some(1.5));
    // 10 seconds against a typical 3: 10 / 60.
    assert_eq!(duration_ratio(10, Some(3)), Some(0.17));
    assert_eq!(duration_ratio(120, Some(3)), Some(2.0));
    assert_eq!(duration_ratio(60, None), None);
    assert_eq!(duration_ratio(-1, Some(600)), None);
    // Halves round up, as Math.round does: 45 / 60 = 0.75 exactly; 1 / 120 is 0.00833.
    assert_eq!(duration_ratio(45, Some(60)), Some(0.75));
    assert_eq!(duration_ratio(1, Some(120)), Some(0.01));
}

#[test]
fn an_hourly_job_is_late_seventy_five_minutes_after_its_last_start() {
    let last_start = seconds_ago(74 * 60);
    assert_eq!(
        data_pipeline_lateness(Some(last_start), Some(HOUR), now()),
        DataPipelineLateness {
            timeliness: DataPipelineTimeliness::OnTime,
            late_at: Some(last_start + Duration::minutes(75)),
            overdue_by_seconds: 0,
        }
    );
    let late = data_pipeline_lateness(Some(seconds_ago(80 * 60)), Some(HOUR), now());
    assert_eq!(
        (late.timeliness, late.overdue_by_seconds),
        (DataPipelineTimeliness::Late, 5 * 60)
    );
}

#[test]
fn a_nightly_job_has_a_quarter_of_a_day_of_slack_and_a_short_one_fifteen_minutes() {
    let on_time = data_pipeline_lateness(Some(seconds_ago(29 * HOUR)), Some(DAY), now());
    assert_eq!(on_time.timeliness, DataPipelineTimeliness::OnTime);
    let late = data_pipeline_lateness(Some(seconds_ago(31 * HOUR)), Some(DAY), now());
    assert_eq!(
        (late.timeliness, late.overdue_by_seconds),
        (DataPipelineTimeliness::Late, HOUR)
    );
    let last_start = seconds_ago(19 * 60);
    assert_eq!(
        data_pipeline_late_at(Some(last_start), Some(5 * 60)),
        Some(last_start + Duration::seconds(5 * 60 + MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS))
    );
    // A quarter of an odd interval is a whole number of milliseconds.
    assert_eq!(
        data_pipeline_late_at(Some(now()), Some(4 * HOUR + 1)),
        Some(now() + Duration::milliseconds((4 * HOUR + 1) * 1250))
    );
}

#[test]
fn without_a_schedule_or_after_thirty_days_without_a_run_it_cannot_be_said() {
    let unknown = DataPipelineLateness {
        timeliness: DataPipelineTimeliness::Unknown,
        late_at: None,
        overdue_by_seconds: 0,
    };
    assert_eq!(data_pipeline_lateness(Some(now()), None, now()), unknown);
    assert_eq!(data_pipeline_lateness(Some(now()), Some(0), now()), unknown);
    assert_eq!(data_pipeline_lateness(None, Some(HOUR), now()), unknown);
    let retired = data_pipeline_lateness(
        Some(seconds_ago(MAX_LATENESS_WATCH_IN_SECONDS + 60)),
        Some(HOUR),
        now(),
    );
    assert_eq!(retired.timeliness, DataPipelineTimeliness::Unknown);
}

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

fn pipeline() -> DataPipelineRow {
    DataPipelineRow {
        id: Uuid::new_v4(),
        project_id: id(PROJECT),
        job_name: "load_orders".to_string(),
        job_namespace: "airflow://prod".to_string(),
        last_run_state: None,
        last_run_started_at: None,
        typical_run_duration_in_seconds: None,
        expected_run_interval_in_seconds: None,
        circuit_breaker_checked_at: None,
        circuit_breaker_stopped_at: None,
    }
}

fn names_and_values(values: &[PipelineScheduleValue]) -> Vec<(&'static str, f64)> {
    values
        .iter()
        .map(|value| (value.metric_name, value.value))
        .collect()
}

#[test]
fn a_pipeline_writes_its_lateness_and_its_running_runs_ratio() {
    let running = DataPipelineRow {
        last_run_state: Some("RUNNING".to_string()),
        last_run_started_at: Some(seconds_ago(30 * 60)),
        typical_run_duration_in_seconds: Some(600),
        expected_run_interval_in_seconds: Some(HOUR),
        ..pipeline()
    };
    assert_eq!(
        names_and_values(&pipeline_schedule_values(&running, now())),
        [
            ("oneuptime.data.pipeline.overdue_seconds", 0.0),
            ("oneuptime.data.pipeline.run_duration_ratio", 3.0)
        ]
    );
    // A run that started is still going; one that completed is not.
    assert!(is_running_state(Some("START")) && is_running_state(Some("RUNNING")));
    assert!(!is_running_state(Some("COMPLETE")) && !is_running_state(None));
    let completed = DataPipelineRow {
        last_run_state: Some("COMPLETE".to_string()),
        ..running.clone()
    };
    assert_eq!(pipeline_schedule_values(&completed, now()).len(), 1);
    // A run going for over a week is abandoned, and one that starts later than now is not judged.
    let abandoned = DataPipelineRow {
        last_run_started_at: Some(seconds_ago(7 * DAY + 1)),
        expected_run_interval_in_seconds: None,
        ..running.clone()
    };
    assert!(pipeline_schedule_values(&abandoned, now()).is_empty());
    let ahead = DataPipelineRow {
        last_run_started_at: Some(now() + Duration::seconds(5)),
        ..abandoned.clone()
    };
    assert!(pipeline_schedule_values(&ahead, now()).is_empty());
    // Without a typical run there is no ratio.
    let untyped = DataPipelineRow {
        typical_run_duration_in_seconds: None,
        ..abandoned
    };
    assert!(pipeline_schedule_values(
        &DataPipelineRow {
            last_run_started_at: Some(seconds_ago(60)),
            ..untyped
        },
        now()
    )
    .is_empty());
}

#[test]
fn a_kept_stop_writes_one_a_go_zero_and_a_breaker_not_asked_lately_nothing() {
    let minutes_ago = |minutes: i64| Some(seconds_ago(minutes * 60));
    let watch = MAX_LATENESS_WATCH_IN_SECONDS / 60;
    let stopped = DataPipelineRow {
        circuit_breaker_checked_at: minutes_ago(10),
        circuit_breaker_stopped_at: minutes_ago(10),
        ..pipeline()
    };
    assert_eq!(
        circuit_breaker_value(&stopped, now()),
        Some(PipelineScheduleValue {
            metric_name: "oneuptime.data.pipeline.circuit_breaker_stopped",
            value: 1.0
        })
    );
    let kept_for_days = DataPipelineRow {
        circuit_breaker_checked_at: minutes_ago(5),
        circuit_breaker_stopped_at: minutes_ago(3 * 24 * 60),
        ..pipeline()
    };
    assert_eq!(
        circuit_breaker_value(&kept_for_days, now()).map(|value| value.value),
        Some(1.0)
    );
    let go = DataPipelineRow {
        circuit_breaker_checked_at: minutes_ago(10),
        ..pipeline()
    };
    assert_eq!(
        circuit_breaker_value(&go, now()).map(|value| value.value),
        Some(0.0)
    );
    let retired_stop = DataPipelineRow {
        circuit_breaker_checked_at: minutes_ago(1),
        circuit_breaker_stopped_at: minutes_ago(watch + 1),
        ..pipeline()
    };
    assert_eq!(
        circuit_breaker_value(&retired_stop, now()).map(|value| value.value),
        Some(0.0)
    );
    assert_eq!(circuit_breaker_value(&pipeline(), now()), None);
    let not_asked_lately = DataPipelineRow {
        circuit_breaker_checked_at: minutes_ago(watch + 1),
        circuit_breaker_stopped_at: minutes_ago(watch + 1),
        ..pipeline()
    };
    assert_eq!(circuit_breaker_value(&not_asked_lately, now()), None);
    assert_eq!(
        [
            SchedulePass::Schedules.what(),
            SchedulePass::CircuitBreakers.what()
        ],
        [
            "pipeline schedule metrics",
            "pipeline circuit breaker metrics"
        ]
    );
}

#[test]
fn a_pipelines_row_is_tagged_with_its_job() {
    let row = pipeline_metric_row(
        &pipeline(),
        &PipelineScheduleValue {
            metric_name: "oneuptime.data.pipeline.overdue_seconds",
            value: 300.0,
        },
        now(),
        15,
    );
    assert_eq!(row["primaryEntityType"], "DataPipeline");
    assert_eq!(row["value"], 300);
    assert_eq!(
        row["attributes"]["oneuptime.data.pipeline.name"],
        "load_orders"
    );
    assert_eq!(
        row["attributes"]["oneuptime.data.pipeline.namespace"],
        "airflow://prod"
    );
    assert_eq!(DATA_PIPELINE_METRICS.len(), 5);
    assert_eq!(
        json!(DATA_PIPELINE_METRICS.map(|metric| metric.unit)),
        json!(["", "s", "", "s", ""])
    );
}

/// A pipeline of `project_id`, as its runs left it.
#[allow(clippy::too_many_arguments)]
async fn pipeline_row(
    pool: &PgPool,
    project_id: Uuid,
    pipeline_id: Uuid,
    state: &str,
    started_at: DateTime<Utc>,
    interval: Option<i32>,
    breaker: Option<(DateTime<Utc>, Option<DateTime<Utc>>)>,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataPipeline" (_id, version, "projectId", "jobNamespace", "jobName", "pipelineKey",
               "lastRunState", "lastRunStartedAt", "expectedRunIntervalInSeconds",
               "circuitBreakerCheckedAt", "circuitBreakerStoppedAt", "createdAt")
           VALUES ($1, 1, $2, 'airflow://prod', 'load_orders', $3, $4, $5, $6, $7, $8, $9)"#,
    )
    .bind(pipeline_id)
    .bind(project_id)
    .bind(format!("airflow://prod/{pipeline_id}"))
    .bind(state)
    .bind(started_at)
    .bind(interval)
    .bind(breaker.map(|(checked, _)| checked))
    .bind(breaker.and_then(|(_, stopped)| stopped))
    .bind(at(created_at))
    .execute(pool)
    .await?;
    Ok(())
}

const ON_TIME: &str = "e0000000-0000-4000-8000-000000000001";
const STOPPED: &str = "e0000000-0000-4000-8000-000000000002";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const OTHER: &str = "e0000000-0000-4000-8000-000000000003";
const RETIRED: &str = "e0000000-0000-4000-8000-000000000004";

/// A pipeline that runs on time, one its circuit breaker keeps stopped, one
/// of another project, one not started in thirty days, and a deleted one.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    project(pool, id(PROJECT)).await?;
    project(pool, id(OTHER_PROJECT)).await?;
    pipeline_row(
        pool,
        id(PROJECT),
        id(ON_TIME),
        "COMPLETE",
        seconds_ago(30 * 60),
        Some(3600),
        None,
        "2026-10-01T00:00:00Z",
    )
    .await?;
    pipeline_row(
        pool,
        id(PROJECT),
        id(STOPPED),
        "COMPLETE",
        seconds_ago(26 * HOUR),
        None,
        Some((seconds_ago(20 * 60), Some(seconds_ago(20 * 60)))),
        "2026-10-02T00:00:00Z",
    )
    .await?;
    pipeline_row(
        pool,
        id(OTHER_PROJECT),
        id(OTHER),
        "COMPLETE",
        seconds_ago(80 * 60),
        Some(3600),
        None,
        "2026-10-03T00:00:00Z",
    )
    .await?;
    pipeline_row(
        pool,
        id(PROJECT),
        id(RETIRED),
        "COMPLETE",
        seconds_ago(31 * DAY),
        Some(3600),
        None,
        "2026-10-04T00:00:00Z",
    )
    .await?;
    let deleted = Uuid::new_v4();
    pipeline_row(
        pool,
        id(PROJECT),
        deleted,
        "COMPLETE",
        seconds_ago(80 * 60),
        Some(3600),
        None,
        "2026-10-05T00:00:00Z",
    )
    .await?;
    run(
        pool,
        &format!(r#"UPDATE "DataPipeline" SET "deletedAt" = now() WHERE "_id" = '{deleted}'"#),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn each_pass_writes_its_pipelines_rows_by_project() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let writer = RecordingWriter::default();
    let written =
        check_all_pipelines(&pool, &writer, &MonitorMetricRetention::new(), false, now()).await?;
    assert_eq!(written, 3);
    assert_eq!(
        writer.summary(),
        [
            format!("{ON_TIME} oneuptime.data.pipeline.overdue_seconds = 0"),
            format!("{OTHER} oneuptime.data.pipeline.overdue_seconds = 300"),
            format!("{STOPPED} oneuptime.data.pipeline.circuit_breaker_stopped = 1"),
        ]
    );
    assert_eq!(writer.indexed.lock().len(), 3);
    assert_eq!(
        writer.indexed.lock()[0],
        (id(PROJECT), DATA_PIPELINE_METRICS.to_vec())
    );
    Ok(())
}

#[tokio::test]
async fn nothing_of_the_circuit_breaker_is_written_while_data_observability_is_off() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let writer = RecordingWriter::default();
    let written =
        check_all_pipelines(&pool, &writer, &MonitorMetricRetention::new(), true, now()).await?;
    assert_eq!(written, 2);
    assert_eq!(
        writer.summary(),
        [
            format!("{ON_TIME} oneuptime.data.pipeline.overdue_seconds = 0"),
            format!("{OTHER} oneuptime.data.pipeline.overdue_seconds = 300"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_project_whose_rows_cannot_be_written_is_logged_and_the_rest_go_on() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let writer = RecordingWriter::refusing(&[id(PROJECT)]);
    let (logged, _guard) = Logged::start();
    let written =
        check_all_pipelines(&pool, &writer, &MonitorMetricRetention::new(), false, now()).await?;
    assert_eq!(written, 1);
    assert_eq!(
        writer.summary(),
        [format!(
            "{OTHER} oneuptime.data.pipeline.overdue_seconds = 300"
        )]
    );
    // Each pass logs what it could not write, then why.
    assert_eq!(
        logged.at("ERROR"),
        [
            format!(
                "Data Observability: could not write the pipeline schedule metrics of project {PROJECT}"
            ),
            "ClickHouse refused the insert".to_string(),
            format!(
                "Data Observability: could not write the pipeline circuit breaker metrics of project {PROJECT}"
            ),
            "ClickHouse refused the insert".to_string(),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn pipelines_are_read_a_thousand_at_a_time() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    project(&pool, id(PROJECT)).await?;
    run(
        &pool,
        &format!(
            r#"INSERT INTO "DataPipeline" (_id, version, "projectId", "jobNamespace", "jobName", "pipelineKey",
                   "lastRunStartedAt", "expectedRunIntervalInSeconds")
               SELECT gen_random_uuid(), 1, '{PROJECT}', 'ns', 'job' || n, 'ns/job' || n,
                      '2026-11-03T11:30:00Z', 3600
               FROM generate_series(1, {}) AS n"#,
            PIPELINES_PER_PAGE + 1
        ),
    )
    .await?;
    let writer = RecordingWriter::default();
    let written =
        check_all_pipelines(&pool, &writer, &MonitorMetricRetention::new(), false, now()).await?;
    assert_eq!(written, PIPELINES_PER_PAGE as u64 + 1);
    // A page's rows are one project's write: two pages, two writes.
    assert_eq!(writer.inserts.lock().len(), 2);
    Ok(())
}
