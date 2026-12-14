//! `DataObservability:CheckBiRefreshes`: each Power BI dataset kept failing
//! writes what it is now, as Node's `PowerBiRefreshAlerts.test.ts` holds it.

use crate::support::{at, database, id, project, run, Logged, RecordingWriter, TestResult};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_domain_platform::data_observability::bi_refresh::{
    data_bi_refresh_failed_value, read_data_bi_failed_refreshes, DataBiFailedRefresh,
    DataBiRefreshStatus, DATA_BI_REFRESH_RECOVERY_WINDOW_IN_MS, MAX_DATA_BI_FAILED_REFRESHES,
};
use ou_domain_platform::data_observability::bi_refresh_check::{
    bi_refresh_metric_row, bi_refresh_metric_rows, check_all_bi_refreshes, BiConnectionRow,
    CONNECTIONS_PER_PAGE, DATA_BI_METRICS,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const CONNECTION: &str = "11111111-1111-4111-8111-111111111111";

fn failing() -> DataBiFailedRefresh {
    DataBiFailedRefresh {
        dataset_id: "ds1".to_string(),
        dataset_name: "Sales".to_string(),
        workspace: Some("Finance".to_string()),
        status: DataBiRefreshStatus::Failed,
        failed_at: Some("2026-11-10T10:04:00.000Z".to_string()),
        error: Some("GatewayOffline".to_string()),
        recovered_at: None,
    }
}

/// A dataset as the hourly read keeps it.
fn kept(dataset_id: &str, name: &str, recovered_at: Option<&str>) -> Value {
    json!({
        "datasetId": dataset_id,
        "datasetName": name,
        "workspace": "Finance",
        "status": "Failed",
        "failedAt": "2026-11-10T10:04:00.000Z",
        "error": "GatewayOffline",
        "recoveredAt": recovered_at,
    })
}

fn connection(failed_refreshes: Value) -> BiConnectionRow {
    BiConnectionRow {
        id: id(CONNECTION),
        project_id: id(PROJECT),
        name: "Finance Power BI".to_string(),
        failed_refreshes: Some(failed_refreshes),
    }
}

#[test]
fn a_dataset_writes_one_while_it_fails_zero_for_the_hour_after_it_recovered_then_nothing() {
    let recovered = DataBiFailedRefresh {
        recovered_at: Some("2026-11-10T12:00:00.000Z".to_string()),
        ..failing()
    };
    assert_eq!(
        data_bi_refresh_failed_value(&failing(), at("2026-11-10T12:30:00Z")),
        Some(1.0)
    );
    assert_eq!(
        data_bi_refresh_failed_value(&recovered, at("2026-11-10T12:59:59Z")),
        Some(0.0)
    );
    let an_hour_on = at("2026-11-10T12:00:00Z")
        + chrono::Duration::milliseconds(DATA_BI_REFRESH_RECOVERY_WINDOW_IN_MS);
    assert_eq!(data_bi_refresh_failed_value(&recovered, an_hour_on), None);
    let unreadable = DataBiFailedRefresh {
        recovered_at: Some("not a time".to_string()),
        ..failing()
    };
    assert_eq!(data_bi_refresh_failed_value(&unreadable, an_hour_on), None);
}

#[test]
fn what_is_kept_is_read_strictly_anything_that_does_not_fit_is_left_out() {
    let read = read_data_bi_failed_refreshes(Some(&json!([
        {
            "datasetId": "DS1",
            "datasetName": "Sales",
            "workspace": "Finance",
            "status": "Failed",
            "failedAt": "2026-11-10T10:04:00.000Z",
            "error": "GatewayOffline",
            "recoveredAt": "not a time",
        },
        // The same dataset twice, a refresh that completed, no id, no status.
        { "datasetId": "ds1", "status": "Cancelled" },
        { "datasetId": "ds2", "status": "Completed" },
        { "status": "Failed" },
        { "datasetId": "ds3" },
        "a string",
        null,
    ])));
    assert_eq!(
        read,
        [DataBiFailedRefresh {
            recovered_at: None,
            ..failing()
        }]
    );
    assert!(read_data_bi_failed_refreshes(Some(&json!({ "datasetId": "ds1" }))).is_empty());
    assert!(read_data_bi_failed_refreshes(Some(&json!(null))).is_empty());
    assert!(read_data_bi_failed_refreshes(None).is_empty());
}

#[test]
fn text_is_trimmed_and_cut_and_a_dataset_named_by_its_id_when_it_has_no_name() {
    let long_id = format!(" {} ", "A".repeat(120));
    let read = read_data_bi_failed_refreshes(Some(&json!([
        // A completed refresh says nothing: the same dataset failing later is kept.
        { "datasetId": "ds9", "status": "Completed" },
        {
            "datasetId": " DS9 ",
            "datasetName": "   ",
            "workspace": 7,
            "status": "Cancelled",
            "failedAt": "Tue, 10 Nov 2026 10:04:00 GMT",
            "error": "x".repeat(600),
        },
        { "datasetId": long_id, "status": "Failed", "datasetName": "Big" },
        { "datasetId": "ds8", "status": "In Progress" },
        { "datasetId": "ds7", "status": "Disabled" },
        { "datasetId": "ds6", "status": "Unknown" },
        { "datasetId": "ds5", "status": "failed" },
        { "datasetId": 5, "status": "Failed" },
    ])));
    assert_eq!(
        read,
        [
            DataBiFailedRefresh {
                dataset_id: "ds9".to_string(),
                dataset_name: "ds9".to_string(),
                workspace: None,
                status: DataBiRefreshStatus::Cancelled,
                failed_at: Some("Tue, 10 Nov 2026 10:04:00 GMT".to_string()),
                error: Some("x".repeat(500)),
                recovered_at: None,
            },
            DataBiFailedRefresh {
                dataset_id: "a".repeat(100),
                dataset_name: "Big".to_string(),
                workspace: None,
                status: DataBiRefreshStatus::Failed,
                failed_at: None,
                error: None,
                recovered_at: None,
            },
        ]
    );
    assert_eq!(
        [
            DataBiRefreshStatus::Completed,
            DataBiRefreshStatus::Failed,
            DataBiRefreshStatus::Cancelled,
            DataBiRefreshStatus::Disabled,
            DataBiRefreshStatus::InProgress,
            DataBiRefreshStatus::Unknown,
        ]
        .map(DataBiRefreshStatus::as_str),
        [
            "Completed",
            "Failed",
            "Cancelled",
            "Disabled",
            "In Progress",
            "Unknown"
        ]
    );
}

#[test]
fn at_most_two_thousand_datasets_are_kept() {
    let many: Vec<Value> = (0..MAX_DATA_BI_FAILED_REFRESHES + 5)
        .map(|n| json!({ "datasetId": format!("ds{n}"), "status": "Failed" }))
        .collect();
    let read = read_data_bi_failed_refreshes(Some(&Value::Array(many)));
    assert_eq!(read.len(), MAX_DATA_BI_FAILED_REFRESHES);
    assert_eq!(
        read.last().map(|refresh| refresh.dataset_id.as_str()),
        Some("ds1999")
    );
}

#[test]
fn a_row_is_tagged_with_the_dataset_and_its_tool() {
    let row = bi_refresh_metric_row(
        &connection(json!([])),
        &failing(),
        1.0,
        at("2026-11-10T12:30:00Z"),
        15,
    );
    assert_eq!(row["name"], "oneuptime.data.bi.refresh_failed");
    assert_eq!(row["primaryEntityType"], "DataBiConnection");
    assert_eq!(row["primaryEntityId"], CONNECTION);
    assert_eq!(row["projectId"], PROJECT);
    assert_eq!(row["value"], 1);
    assert_eq!(
        row["attributes"],
        json!({
            "oneuptime.data.bi.connection.id": CONNECTION,
            "oneuptime.data.bi.connection.name": "Finance Power BI",
            "oneuptime.data.bi.dataset.id": "ds1",
            "oneuptime.data.bi.dataset.name": "Sales",
            "oneuptime.data.bi.workspace.name": "Finance",
        })
    );
    // No workspace is written as none.
    let no_workspace = DataBiFailedRefresh {
        workspace: None,
        ..failing()
    };
    let row = bi_refresh_metric_row(
        &connection(json!([])),
        &no_workspace,
        1.0,
        at("2026-11-10T12:30:00Z"),
        15,
    );
    assert_eq!(row["attributes"]["oneuptime.data.bi.workspace.name"], "");
}

#[test]
fn each_dataset_kept_writes_what_it_is_now() {
    let rows = bi_refresh_metric_rows(
        &connection(json!([
            kept("ds1", "Sales", None),
            kept("ds2", "Stock", Some("2026-11-10T12:00:00.000Z")),
            kept("ds3", "Old", Some("2026-11-10T11:00:00.000Z")),
        ])),
        at("2026-11-10T12:30:00Z"),
        15,
    );
    let said: Vec<String> = rows
        .iter()
        .map(|row| {
            format!(
                "{} {}",
                row["attributes"]["oneuptime.data.bi.dataset.name"]
                    .as_str()
                    .unwrap_or_default(),
                row["value"]
            )
        })
        .collect();
    assert_eq!(said, ["Sales 1", "Stock 0"]);
}

/// A BI tool of `project_id`, created at `created_at`, named by its id (a
/// project's BI tools have names of their own).
async fn bi_connection(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    tool: &str,
    is_enabled: Option<bool>,
    failed_refreshes: Option<Value>,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataBiConnection" (_id, version, "projectId", name, tool, "isEnabled", "failedRefreshes", "createdAt")
           VALUES ($1, 1, $2, 'Power BI ' || $1::text, $3, $4, $5, $6)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(tool)
    .bind(is_enabled)
    .bind(failed_refreshes)
    .bind(at(created_at))
    .execute(pool)
    .await?;
    Ok(())
}

const OTHER_PROJECT: &str = "33333333-3333-4333-8333-333333333333";
const SECOND: &str = "44444444-4444-4444-8444-444444444444";

/// Two Power BI tools with datasets failing, and those that are not read:
/// one turned off, one turned off by having no switch, one of another kind,
/// one keeping nothing, one keeping only what no longer writes, and one deleted.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    project(pool, id(PROJECT)).await?;
    project(pool, id(OTHER_PROJECT)).await?;
    let failing_now = json!([
        kept("ds1", "Sales", None),
        kept("ds2", "Stock", Some("2026-11-10T12:00:00.000Z"))
    ]);
    bi_connection(
        pool,
        id(PROJECT),
        id(CONNECTION),
        "Power BI",
        Some(true),
        Some(failing_now.clone()),
        "2026-10-01T00:00:00Z",
    )
    .await?;
    bi_connection(
        pool,
        id(OTHER_PROJECT),
        id(SECOND),
        "Power BI",
        Some(true),
        Some(json!([kept("ds4", "Ledger", None)])),
        "2026-10-02T00:00:00Z",
    )
    .await?;
    bi_connection(
        pool,
        id(PROJECT),
        Uuid::new_v4(),
        "Power BI",
        Some(false),
        Some(failing_now.clone()),
        "2026-10-03T00:00:00Z",
    )
    .await?;
    bi_connection(
        pool,
        id(PROJECT),
        Uuid::new_v4(),
        "Power BI",
        None,
        Some(failing_now.clone()),
        "2026-10-04T00:00:00Z",
    )
    .await?;
    bi_connection(
        pool,
        id(PROJECT),
        Uuid::new_v4(),
        "Tableau",
        Some(true),
        Some(failing_now.clone()),
        "2026-10-05T00:00:00Z",
    )
    .await?;
    bi_connection(
        pool,
        id(PROJECT),
        Uuid::new_v4(),
        "Power BI",
        Some(true),
        None,
        "2026-10-06T00:00:00Z",
    )
    .await?;
    bi_connection(
        pool,
        id(PROJECT),
        Uuid::new_v4(),
        "Power BI",
        Some(true),
        Some(json!([kept(
            "ds3",
            "Old",
            Some("2026-11-10T11:00:00.000Z")
        )])),
        "2026-10-07T00:00:00Z",
    )
    .await?;
    let deleted = Uuid::new_v4();
    bi_connection(
        pool,
        id(PROJECT),
        deleted,
        "Power BI",
        Some(true),
        Some(failing_now),
        "2026-10-08T00:00:00Z",
    )
    .await?;
    run(
        pool,
        &format!(r#"UPDATE "DataBiConnection" SET "deletedAt" = now() WHERE "_id" = '{deleted}'"#),
    )
    .await
}

#[tokio::test]
async fn the_enabled_power_bi_tools_with_datasets_kept_write_their_rows_stamped_now() -> TestResult
{
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let writer = RecordingWriter::default();
    let written = check_all_bi_refreshes(
        &pool,
        &writer,
        &MonitorMetricRetention::new(),
        at("2026-11-10T12:30:00Z"),
    )
    .await?;
    assert_eq!(written, 3);
    // One insert per tool, its project's catalog after each.
    let sizes: Vec<usize> = writer.inserts.lock().iter().map(Vec::len).collect();
    assert_eq!(sizes, [2, 1]);
    assert_eq!(
        writer.summary(),
        [
            format!("{CONNECTION} oneuptime.data.bi.refresh_failed = 1"),
            format!("{CONNECTION} oneuptime.data.bi.refresh_failed = 0"),
            format!("{SECOND} oneuptime.data.bi.refresh_failed = 1"),
        ]
    );
    let rows = writer.rows();
    assert_eq!(rows[0]["time"], "2026-11-10 12:30:00");
    assert_eq!(rows[0]["retentionDate"], "2026-12-10 12:30:00");
    assert_eq!(
        *writer.indexed.lock(),
        [
            (id(PROJECT), DATA_BI_METRICS.to_vec()),
            (id(OTHER_PROJECT), DATA_BI_METRICS.to_vec())
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_tool_whose_rows_cannot_be_written_is_logged_and_the_rest_go_on() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let writer = RecordingWriter::refusing(&[id(PROJECT)]);
    let (logged, _guard) = Logged::start();
    let written = check_all_bi_refreshes(
        &pool,
        &writer,
        &MonitorMetricRetention::new(),
        at("2026-11-10T12:30:00Z"),
    )
    .await?;
    assert_eq!(written, 1);
    assert_eq!(
        writer.summary(),
        [format!("{SECOND} oneuptime.data.bi.refresh_failed = 1")]
    );
    assert_eq!(
        logged.at("ERROR"),
        [
            format!(
                "Data Observability: could not write the failed refreshes of BI tool {CONNECTION}"
            ),
            "ClickHouse refused the insert".to_string(),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn tools_are_read_five_hundred_at_a_time() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    project(&pool, id(PROJECT)).await?;
    run(
        &pool,
        &format!(
            r#"INSERT INTO "DataBiConnection" (_id, version, "projectId", name, tool, "failedRefreshes")
               SELECT gen_random_uuid(), 1, '{PROJECT}', 'tool ' || n, 'Power BI',
                      '[{{"datasetId": "ds1", "status": "Failed"}}]'::jsonb
               FROM generate_series(1, {}) AS n"#,
            CONNECTIONS_PER_PAGE + 1
        ),
    )
    .await?;
    let writer = RecordingWriter::default();
    let written = check_all_bi_refreshes(
        &pool,
        &writer,
        &MonitorMetricRetention::new(),
        at("2026-11-10T12:30:00Z"),
    )
    .await?;
    assert_eq!(written, CONNECTIONS_PER_PAGE as u64 + 1);
    Ok(())
}
