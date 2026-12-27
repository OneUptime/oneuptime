//! `DataObservability:CompareReconciliations`: two sides reconciled, their row
//! and their checks' next runs, as Node's `DataReconciliation.test.ts` holds
//! the rules.

use crate::support::{
    at, data_asset, data_check, data_store, database, id, project, run, Logged, RecordingWriter,
    TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_domain_platform::data_observability::reconciliation::{
    compare_reconciliation_values, reconcile_sides, ReconciliationComparison,
    ReconciliationOutcome, ReconciliationSide, ReconciliationStatus, ToleranceType,
};
use ou_domain_platform::data_observability::reconciliation_compare::{
    compare_all_reconciliations, compare_for_reconciliations, find_reconciliations_by_ids,
    read_side, reconciliation_metric_row, ReconciliationRow, SideCheckRow,
    DATA_RECONCILIATION_METRICS, DELETED_CHECK_MESSAGE, RECONCILIATIONS_PER_PAGE,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    at("2026-11-04T10:00:00.000Z")
}

fn minutes_ago(minutes: i64) -> DateTime<Utc> {
    now() - Duration::minutes(minutes)
}

fn side(value: Option<f64>, minutes: Option<i64>, failed: bool) -> ReconciliationSide {
    ReconciliationSide {
        value,
        read_at: minutes.map(minutes_ago),
        failed,
        message: failed.then(|| "relation \"orders\" does not exist".to_string()),
    }
}

#[test]
fn two_values_are_compared_within_a_percentage_or_an_amount() {
    assert_eq!(
        compare_reconciliation_values(1000.0, 996.0, ToleranceType::Percent, 0.5),
        ReconciliationComparison {
            difference: -4.0,
            difference_percent: 0.4,
            is_drifted: false
        }
    );
    assert!(compare_reconciliation_values(1000.0, 990.0, ToleranceType::Percent, 0.5).is_drifted);
    assert!(
        !compare_reconciliation_values(1000.0, 1003.0, ToleranceType::Absolute, 3.0).is_drifted
    );
    assert!(compare_reconciliation_values(1000.0, 996.0, ToleranceType::Absolute, 3.0).is_drifted);
    assert!(!compare_reconciliation_values(5.0, 5.0, ToleranceType::Absolute, 0.0).is_drifted);
    assert_eq!(
        compare_reconciliation_values(0.0, 0.0, ToleranceType::Percent, 0.0).difference_percent,
        0.0
    );
    assert_eq!(
        compare_reconciliation_values(0.0, 12.0, ToleranceType::Percent, 50.0),
        ReconciliationComparison {
            difference: 12.0,
            difference_percent: 100.0,
            is_drifted: true
        }
    );
    // A tolerance below 0 is 0; Math.max of NaN is NaN, beyond which nothing drifts.
    assert!(compare_reconciliation_values(5.0, 6.0, ToleranceType::Absolute, -3.0).is_drifted);
    assert!(!compare_reconciliation_values(5.0, 6.0, ToleranceType::Absolute, f64::NAN).is_drifted);
    assert_eq!(
        [
            ToleranceType::read("Percent"),
            ToleranceType::read("Relative")
        ],
        [ToleranceType::Percent, ToleranceType::Absolute]
    );
}

#[test]
fn two_sides_read_together_are_compared_as_of_the_later() -> TestResult {
    let outcome = reconcile_sides(
        &side(Some(1000.0), Some(6), false),
        &side(Some(980.0), Some(2), false),
        ToleranceType::Percent,
        1.0,
    );
    assert_eq!(outcome.status(), ReconciliationStatus::Drifted);
    let ReconciliationOutcome::Compared { compared_at, .. } = outcome else {
        return Err(format!("not compared: {outcome:?}").into());
    };
    assert_eq!(compared_at, minutes_ago(2));
    let in_step = reconcile_sides(
        &side(Some(1000.0), Some(2), false),
        &side(Some(1000.0), Some(6), false),
        ToleranceType::Percent,
        1.0,
    );
    assert_eq!(in_step.status(), ReconciliationStatus::InStep);
    Ok(())
}

#[test]
fn a_side_read_too_far_from_the_other_or_not_yet_or_failed_does_not_compare() {
    assert_eq!(
        reconcile_sides(
            &side(Some(1000.0), Some(60), false),
            &side(Some(1000.0), Some(2), false),
            ToleranceType::Percent,
            1.0
        ),
        ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Waiting,
            message:
                "The sides were last read 58 minutes apart: waiting for both to be read together."
                    .to_string(),
        }
    );
    // Math.round's halves go up: 16.5 minutes apart is 17.
    let apart = ReconciliationSide {
        read_at: Some(now() - Duration::seconds(16 * 60 + 30)),
        ..side(Some(1.0), None, false)
    };
    assert_eq!(
        reconcile_sides(
            &apart,
            &side(Some(1.0), Some(0), false),
            ToleranceType::Percent,
            1.0
        ),
        ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Waiting,
            message:
                "The sides were last read 17 minutes apart: waiting for both to be read together."
                    .to_string(),
        }
    );
    assert_eq!(
        reconcile_sides(
            &side(None, None, false),
            &side(Some(1000.0), Some(2), false),
            ToleranceType::Percent,
            1.0
        ),
        ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Waiting,
            message: "Waiting for both sides to be read.".to_string()
        }
    );
    assert_eq!(
        reconcile_sides(
            &side(Some(1000.0), Some(2), false),
            &side(None, Some(1), true),
            ToleranceType::Percent,
            1.0
        ),
        ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Failed,
            message: "The target's check could not run: relation \"orders\" does not exist"
                .to_string(),
        }
    );
    let silent = ReconciliationSide {
        message: None,
        ..side(None, None, true)
    };
    assert_eq!(
        reconcile_sides(
            &silent,
            &side(Some(1.0), Some(1), false),
            ToleranceType::Percent,
            1.0
        ),
        ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Failed,
            message: "The source's check could not run: no reason given".to_string()
        }
    );
    assert_eq!(
        [
            ReconciliationStatus::InStep,
            ReconciliationStatus::Drifted,
            ReconciliationStatus::Waiting,
            ReconciliationStatus::Failed
        ]
        .map(ReconciliationStatus::as_str),
        ["In Step", "Drifted", "Waiting", "Failed"]
    );
}

#[test]
fn a_side_is_its_checks_last_run_and_a_deleted_check_fails_it() {
    assert_eq!(
        read_side(None),
        ReconciliationSide {
            value: None,
            read_at: None,
            failed: true,
            message: Some(DELETED_CHECK_MESSAGE.to_string())
        }
    );
    let check = SideCheckRow {
        id: Uuid::new_v4(),
        last_value: Some(12.0),
        last_run_at: Some(minutes_ago(3)),
        last_run_status: Some("Failed".to_string()),
        last_run_message: Some(String::new()),
        next_run_at: None,
    };
    assert_eq!(
        read_side(Some(&check)),
        ReconciliationSide {
            value: Some(12.0),
            read_at: Some(minutes_ago(3)),
            failed: true,
            message: None
        }
    );
}

#[test]
fn a_reconciliations_rows_are_tagged_with_it() {
    let reconciliation = ReconciliationRow {
        id: id("11111111-1111-4111-8111-111111111111"),
        project_id: id("22222222-2222-4222-8222-222222222222"),
        name: "Orders: app vs warehouse".to_string(),
        interval_in_minutes: None,
        tolerance_type: "Absolute".to_string(),
        tolerance: Some(0.0),
        source_data_check_id: None,
        target_data_check_id: None,
        status: None,
        status_message: None,
        compared_at: None,
    };
    let row = reconciliation_metric_row(
        &reconciliation,
        "oneuptime.data.reconciliation.difference",
        -4.0,
        now(),
        15,
    );
    assert_eq!(row["name"], "oneuptime.data.reconciliation.difference");
    assert_eq!(row["primaryEntityType"], "DataReconciliation");
    assert_eq!(row["value"], -4);
    assert_eq!(
        row["attributes"]["oneuptime.data.reconciliation.name"],
        "Orders: app vs warehouse"
    );
    assert_eq!(
        DATA_RECONCILIATION_METRICS.map(|metric| metric.unit),
        ["", "", "%"]
    );
}

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const STORE: &str = "a2000000-0000-4000-8000-000000000001";
const ASSET: &str = "a3000000-0000-4000-8000-000000000001";

/// A check's last run, as its collection left it.
async fn last_run(
    pool: &PgPool,
    check_id: Uuid,
    value: &str,
    run_at: Option<DateTime<Utc>>,
    status: &str,
    message: Option<&str>,
    next_run_at: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "DataCheck" SET "lastValue" = $2::numeric, "lastRunAt" = $3, "lastRunStatus" = $4,
               "lastRunMessage" = $5, "nextRunAt" = $6 WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .bind(value)
    .bind(run_at)
    .bind(status)
    .bind(message)
    .bind(next_run_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A reconciliation of the two checks, created at `created_at`, named by
/// its id (a project's reconciliations have names of their own).
async fn reconciliation(
    pool: &PgPool,
    reconciliation_id: Uuid,
    checks: (Option<Uuid>, Option<Uuid>),
    tolerance: &str,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataReconciliation" (_id, version, "projectId", name, "toleranceType", tolerance,
               "sourceMeasure", "targetMeasure", "sourceDataCheckId", "targetDataCheckId", "intervalInMinutes", "createdAt")
           VALUES ($1, 2, $2, 'Orders ' || $1::text, 'Percent', $3::numeric, 'Row Count', 'Row Count', $4, $5, 15, $6)"#,
    )
    .bind(reconciliation_id)
    .bind(id(PROJECT))
    .bind(tolerance)
    .bind(checks.0)
    .bind(checks.1)
    .bind(at(created_at))
    .execute(pool)
    .await?;
    Ok(())
}

/// Two checks of the project's table.
async fn checks(pool: &PgPool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let (source, target) = (Uuid::new_v4(), Uuid::new_v4());
    data_check(pool, id(PROJECT), id(ASSET), source).await?;
    data_check(pool, id(PROJECT), id(ASSET), target).await?;
    Ok((source, target))
}

async fn setup(pool: &PgPool) -> Result<(), sqlx::Error> {
    project(pool, id(PROJECT)).await?;
    data_store(pool, id(PROJECT), id(STORE)).await?;
    data_asset(pool, id(PROJECT), id(STORE), id(ASSET), None).await
}

/// What a reconciliation's row keeps.
async fn kept(pool: &PgPool, reconciliation_id: Uuid) -> Result<Vec<Option<String>>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "status", "statusMessage", "sourceValue"::text AS "sourceValue", "targetValue"::text AS "targetValue",
                  "difference"::text AS "difference", "differencePercent"::text AS "differencePercent",
                  to_char("comparedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.MS') AS "comparedAt",
                  to_char("statusChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.MS') AS "statusChangedAt",
                  version::text AS version
           FROM "DataReconciliation" WHERE "_id" = $1"#,
    )
    .bind(reconciliation_id)
    .fetch_one(pool)
    .await?;
    [
        "status",
        "statusMessage",
        "sourceValue",
        "targetValue",
        "difference",
        "differencePercent",
        "comparedAt",
        "statusChangedAt",
        "version",
    ]
    .iter()
    .map(|column| row.try_get::<Option<String>, _>(*column))
    .collect()
}

async fn next_run(pool: &PgPool, check_id: Uuid) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "nextRunAt" FROM "DataCheck" WHERE "_id" = $1"#)
        .bind(check_id)
        .fetch_one(pool)
        .await
}

fn text(values: &[Option<&str>]) -> Vec<Option<String>> {
    values
        .iter()
        .map(|value| value.map(str::to_string))
        .collect()
}

#[tokio::test]
async fn two_sides_read_together_are_compared_once_and_their_checks_run_together() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    let (source, target) = checks(&pool).await?;
    last_run(
        &pool,
        source,
        "1000",
        Some(minutes_ago(6)),
        "Ran",
        None,
        Some(minutes_ago(-50)),
    )
    .await?;
    last_run(
        &pool,
        target,
        "980.5",
        Some(minutes_ago(2)),
        "Ran",
        None,
        Some(minutes_ago(-55)),
    )
    .await?;
    let drifted = Uuid::new_v4();
    reconciliation(
        &pool,
        drifted,
        (Some(source), Some(target)),
        "1",
        "2026-10-01T00:00:00Z",
    )
    .await?;
    let writer = RecordingWriter::default();
    let compared =
        compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    assert_eq!(compared, 1);
    assert_eq!(
        kept(&pool, drifted).await?,
        text(&[
            Some("Drifted"),
            None,
            Some("1000"),
            Some("980.5"),
            Some("-19.5"),
            Some("1.95"),
            Some("2026-11-04 09:58:00.000"),
            Some("2026-11-04 10:00:00.000"),
            Some("2"),
        ])
    );
    // The next pair is read together: the comparison's moment plus the interval.
    assert_eq!(
        next_run(&pool, source).await?,
        Some(minutes_ago(2) + Duration::minutes(15))
    );
    assert_eq!(
        next_run(&pool, target).await?,
        Some(minutes_ago(2) + Duration::minutes(15))
    );
    assert_eq!(
        writer.summary(),
        [
            format!("{drifted} oneuptime.data.reconciliation.drifted = 1"),
            format!("{drifted} oneuptime.data.reconciliation.difference = -19.5"),
            format!("{drifted} oneuptime.data.reconciliation.difference_percent = 1.95"),
        ]
    );
    assert_eq!(writer.rows()[0]["time"], "2026-11-04 09:58:00");
    // The same pair again: nothing new.
    let again = RecordingWriter::default();
    compare_all_reconciliations(
        &pool,
        &again,
        &MonitorMetricRetention::new(),
        now() + Duration::minutes(1),
    )
    .await?;
    assert!(again.rows().is_empty());
    Ok(())
}

#[tokio::test]
async fn sides_read_far_apart_wait_and_their_checks_are_set_to_run_together() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    let (source, target) = checks(&pool).await?;
    last_run(
        &pool,
        source,
        "1000",
        Some(minutes_ago(60)),
        "Ran",
        None,
        Some(minutes_ago(-30)),
    )
    .await?;
    last_run(
        &pool,
        target,
        "1000",
        Some(minutes_ago(2)),
        "Ran",
        None,
        Some(minutes_ago(-45)),
    )
    .await?;
    let waiting = Uuid::new_v4();
    reconciliation(
        &pool,
        waiting,
        (Some(source), Some(target)),
        "1",
        "2026-10-01T00:00:00Z",
    )
    .await?;
    let writer = RecordingWriter::default();
    compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    let row = kept(&pool, waiting).await?;
    assert_eq!(row[0].as_deref(), Some("Waiting"));
    assert_eq!(
        row[1].as_deref(),
        Some("The sides were last read 58 minutes apart: waiting for both to be read together.")
    );
    assert_eq!(row[7].as_deref(), Some("2026-11-04 10:00:00.000"));
    assert_eq!(next_run(&pool, source).await?, Some(minutes_ago(-45)));
    assert_eq!(next_run(&pool, target).await?, Some(minutes_ago(-45)));
    assert!(writer.rows().is_empty());
    // Said again in the same words, the row is left as it was.
    run(
        &pool,
        &format!(
            r#"UPDATE "DataReconciliation" SET "statusChangedAt" = NULL WHERE "_id" = '{waiting}'"#
        ),
    )
    .await?;
    compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    assert_eq!(kept(&pool, waiting).await?[7], None);
    Ok(())
}

#[tokio::test]
async fn a_failed_or_deleted_check_fails_the_reconciliation_saying_why() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    let (source, target) = checks(&pool).await?;
    let long_reason = "x".repeat(480);
    last_run(
        &pool,
        source,
        "1000",
        Some(minutes_ago(2)),
        "Failed",
        Some(&long_reason),
        None,
    )
    .await?;
    last_run(
        &pool,
        target,
        "1000",
        Some(minutes_ago(2)),
        "Ran",
        None,
        Some(minutes_ago(-10)),
    )
    .await?;
    let failed = Uuid::new_v4();
    reconciliation(
        &pool,
        failed,
        (Some(source), Some(target)),
        "1",
        "2026-10-01T00:00:00Z",
    )
    .await?;
    let (deleted_source, live_target) = checks(&pool).await?;
    run(
        &pool,
        &format!(r#"UPDATE "DataCheck" SET "deletedAt" = now() WHERE "_id" = '{deleted_source}'"#),
    )
    .await?;
    let orphaned = Uuid::new_v4();
    reconciliation(
        &pool,
        orphaned,
        (Some(deleted_source), Some(live_target)),
        "1",
        "2026-10-02T00:00:00Z",
    )
    .await?;
    let unset = Uuid::new_v4();
    reconciliation(&pool, unset, (None, None), "1", "2026-10-03T00:00:00Z").await?;
    let writer = RecordingWriter::default();
    let compared =
        compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    // One not set up yet is counted, and left alone.
    assert_eq!(compared, 3);
    let message = kept(&pool, failed).await?[1].clone().unwrap_or_default();
    // Cut to the column's 500, as a hook-free write cuts it.
    assert_eq!(message.len(), 500);
    assert!(message.starts_with("The source's check could not run: xxx"));
    assert_eq!(
        kept(&pool, orphaned).await?[1].as_deref(),
        Some("The source's check could not run: its check was deleted. Save the reconciliation to make it again.")
    );
    assert_eq!(kept(&pool, unset).await?[0], None);
    Ok(())
}

#[tokio::test]
async fn values_the_columns_hold_as_no_number_read_as_node_reads_them() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    // A tolerance that is no number is 0, a side whose value is none waits,
    // and a difference beyond what a number holds is written as nothing.
    let (source, target) = checks(&pool).await?;
    let huge = format!("1{}", "0".repeat(308));
    last_run(
        &pool,
        source,
        &huge,
        Some(minutes_ago(2)),
        "Ran",
        None,
        None,
    )
    .await?;
    last_run(
        &pool,
        target,
        &format!("-{huge}"),
        Some(minutes_ago(2)),
        "Ran",
        None,
        None,
    )
    .await?;
    let overflowing = Uuid::new_v4();
    reconciliation(
        &pool,
        overflowing,
        (Some(source), Some(target)),
        "NaN",
        "2026-10-01T00:00:00Z",
    )
    .await?;
    let (nan_source, nan_target) = checks(&pool).await?;
    last_run(
        &pool,
        nan_source,
        "NaN",
        Some(minutes_ago(2)),
        "Ran",
        None,
        None,
    )
    .await?;
    last_run(
        &pool,
        nan_target,
        "5",
        Some(minutes_ago(2)),
        "Ran",
        None,
        None,
    )
    .await?;
    let unread = Uuid::new_v4();
    reconciliation(
        &pool,
        unread,
        (Some(nan_source), Some(nan_target)),
        "1",
        "2026-10-02T00:00:00Z",
    )
    .await?;
    let writer = RecordingWriter::default();
    compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    let row = kept(&pool, overflowing).await?;
    assert_eq!(row[0].as_deref(), Some("Drifted"));
    assert_eq!((row[4].clone(), row[5].clone()), (None, None));
    assert_eq!(
        writer.summary()[1],
        format!("{overflowing} oneuptime.data.reconciliation.difference = null")
    );
    assert_eq!(kept(&pool, unread).await?[0].as_deref(), Some("Waiting"));
    Ok(())
}

#[tokio::test]
async fn a_reconciliation_that_cannot_be_written_is_logged_and_a_failed_write_of_rows_fails_the_run(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    let (source, target) = checks(&pool).await?;
    last_run(
        &pool,
        source,
        "1000",
        Some(minutes_ago(60)),
        "Ran",
        None,
        None,
    )
    .await?;
    last_run(
        &pool,
        target,
        "1000",
        Some(minutes_ago(2)),
        "Ran",
        None,
        None,
    )
    .await?;
    let refused = Uuid::new_v4();
    reconciliation(
        &pool,
        refused,
        (Some(source), Some(target)),
        "1",
        "2026-10-01T00:00:00Z",
    )
    .await?;
    let (in_step_source, in_step_target) = checks(&pool).await?;
    last_run(
        &pool,
        in_step_source,
        "7",
        Some(minutes_ago(3)),
        "Ran",
        None,
        None,
    )
    .await?;
    last_run(
        &pool,
        in_step_target,
        "7",
        Some(minutes_ago(2)),
        "Ran",
        None,
        None,
    )
    .await?;
    let in_step = Uuid::new_v4();
    reconciliation(
        &pool,
        in_step,
        (Some(in_step_source), Some(in_step_target)),
        "1",
        "2026-10-02T00:00:00Z",
    )
    .await?;
    run(&pool, r#"ALTER TABLE "DataReconciliation" ADD CONSTRAINT never_waiting CHECK ("status" <> 'Waiting')"#).await?;
    let writer = RecordingWriter::default();
    let (logged, guard) = Logged::start();
    let compared =
        compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    drop(guard);
    assert_eq!(compared, 1);
    assert_eq!(kept(&pool, in_step).await?[0].as_deref(), Some("In Step"));
    let errors = logged.at("ERROR");
    assert_eq!(errors.len(), 2, "logged errors: {errors:?}");
    assert_eq!(
        errors[0],
        format!("Data Observability: could not compare reconciliation {refused}")
    );
    assert!(
        errors[1].starts_with(
            r#"error returned from database: new row for relation "DataReconciliation" violates check constraint "never_waiting""#
        ),
        "unexpected db error: {}",
        errors[1]
    );
    // ClickHouse does not take the rows of a comparison: it is noted all the same, and the run
    // goes on.
    run(
        &pool,
        &format!(
            r#"UPDATE "DataReconciliation" SET "comparedAt" = NULL WHERE "_id" = '{in_step}'"#
        ),
    )
    .await?;
    let refusing = RecordingWriter::refusing(&[id(PROJECT)]);
    let (logged, guard) = Logged::start();
    let compared =
        compare_all_reconciliations(&pool, &refusing, &MonitorMetricRetention::new(), now())
            .await?;
    drop(guard);
    assert_eq!(compared, 1);
    assert!(kept(&pool, in_step).await?[6].is_some());
    assert_eq!(
        logged.at("ERROR")[0],
        format!("Data Observability: what the reconciliations of project {PROJECT} compared was not taken and is tried again: ClickHouse refused the insert")
    );
    Ok(())
}

#[tokio::test]
async fn reconciliations_are_read_two_hundred_at_a_time() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    let writer = RecordingWriter::default();
    // None at all: nothing read beyond the first page.
    assert_eq!(
        compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?,
        0
    );
    run(
        &pool,
        &format!(
            r#"INSERT INTO "DataReconciliation" (_id, version, "projectId", name, "toleranceType", tolerance,
                   "sourceMeasure", "targetMeasure")
               SELECT gen_random_uuid(), 1, '{PROJECT}', 'r' || n, 'Absolute', 0, 'Row Count', 'Row Count'
               FROM generate_series(1, {}) AS n"#,
            RECONCILIATIONS_PER_PAGE + 1
        ),
    )
    .await?;
    let compared =
        compare_all_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), now()).await?;
    assert_eq!(compared, RECONCILIATIONS_PER_PAGE as u64 + 1);
    Ok(())
}

#[tokio::test]
async fn compare_for_reconciliations_compares_only_named_live_ids() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    setup(&pool).await?;
    let (s1, t1) = checks(&pool).await?;
    last_run(&pool, s1, "100", Some(minutes_ago(3)), "Ran", None, None).await?;
    last_run(&pool, t1, "100", Some(minutes_ago(2)), "Ran", None, None).await?;
    let wanted = Uuid::new_v4();
    reconciliation(
        &pool,
        wanted,
        (Some(s1), Some(t1)),
        "1",
        "2026-10-01T00:00:00Z",
    )
    .await?;

    let (s2, t2) = checks(&pool).await?;
    last_run(&pool, s2, "100", Some(minutes_ago(3)), "Ran", None, None).await?;
    last_run(&pool, t2, "50", Some(minutes_ago(2)), "Ran", None, None).await?;
    let untouched = Uuid::new_v4();
    reconciliation(
        &pool,
        untouched,
        (Some(s2), Some(t2)),
        "1",
        "2026-10-02T00:00:00Z",
    )
    .await?;

    let deleted = Uuid::new_v4();
    reconciliation(
        &pool,
        deleted,
        (Some(s1), Some(t1)),
        "1",
        "2026-10-03T00:00:00Z",
    )
    .await?;
    run(
        &pool,
        &format!(
            r#"UPDATE "DataReconciliation" SET "deletedAt" = NOW() WHERE "_id" = '{deleted}'"#
        ),
    )
    .await?;

    let found = find_reconciliations_by_ids(&pool, &[wanted, deleted, Uuid::new_v4()]).await?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, wanted);

    let writer = RecordingWriter::default();
    assert_eq!(
        compare_for_reconciliations(&pool, &writer, &MonitorMetricRetention::new(), &[], now())
            .await?,
        0
    );
    let compared = compare_for_reconciliations(
        &pool,
        &writer,
        &MonitorMetricRetention::new(),
        &[wanted, deleted],
        now(),
    )
    .await?;
    assert_eq!(compared, 1);
    assert_eq!(kept(&pool, wanted).await?[0].as_deref(), Some("In Step"));
    assert_eq!(kept(&pool, untouched).await?[0].as_deref(), None);
    Ok(())
}
