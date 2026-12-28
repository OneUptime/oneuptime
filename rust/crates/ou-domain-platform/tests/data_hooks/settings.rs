//! `DataObservabilitySetting` and `DataSecuritySetting`: a project's settings are refused, in
//! Node's words, outside their ranges; failing-row capture turned off deletes the rows the
//! project's checks kept, also those of a check that runs at that moment (#20586), content
//! scanning turned on makes its stores due at once and tells the probes that scan some of them, and
//! scans asked for more often are due sooner (#20406).

use crate::support::{
    admin, new_id, object, oneuptime, refusal, text, Harness, TestResult, OTHER_PROJECT, PROJECT,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_database_agent::rows::CheckValue;
use ou_db_pg::testing::Outage;
use ou_domain_platform::data_observability::check_ingest::{record_check_results, IngestStore};
use ou_domain_platform::data_observability::metric_rows::{
    MetricDefinition, MetricRowsWriter, MetricWriteError,
};
use ou_domain_platform::data_observability::table_health::DataCheckRunResult;
use serde_json::{json, Value};
use std::fmt;
use uuid::Uuid;

fn moment(row: &ou_db_pg::PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// A store of `project`, a table of it, and a check of the table keeping failing rows, deleted
/// when `deleted`; the check's id.
async fn check_keeping_rows(h: &Harness, project: &str, deleted: bool) -> TestResult<String> {
    let (store, asset, check) = (new_id(), new_id(), new_id());
    h.exec(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1::uuid, 1, $2::uuid, 'Warehouse', $1, 'PostgreSQL')"#,
        &[&store, project],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'public.orders', 'orders')"#,
        &[&asset, project, &store],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "dataStoreId", "name", "checkType", "failingRowsSample", "updatedAt", "deletedAt")
           VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $5::uuid, 'No null ids', 'NotNull', '[{"id": null}]'::jsonb, '2026-01-05T10:00:00Z', CASE WHEN $4 = 'deleted' THEN NOW() END)"#,
        &[&check, project, &asset, if deleted { "deleted" } else { "live" }, &store],
    )
    .await?;
    Ok(check)
}

#[tokio::test]
async fn turning_failing_row_capture_off_deletes_what_the_projects_checks_kept() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TABLE: &str = "DataObservabilitySetting";
    assert_eq!(
        refusal(
            h.create(
                TABLE,
                json!({"projectId": PROJECT, "maxGigabytesScannedPerCheck": 0}),
                &oneuptime(),
            )
            .await
        ),
        "The most a check may read is a whole number of GB from 1 to 10000."
    );
    assert_eq!(h.count(TABLE).await?, 0);
    let setting = h
        .create(TABLE, json!({"projectId": PROJECT}), &oneuptime())
        .await?;
    let kept = check_keeping_rows(&h, PROJECT, false).await?;
    let deleted = check_keeping_rows(&h, PROJECT, true).await?;
    let other = check_keeping_rows(&h, OTHER_PROJECT, false).await?;
    assert_eq!(
        refusal(
            h.update(
                TABLE,
                &setting,
                json!({"maxGigabytesScannedPerCheck": 2.5}),
                &admin()
            )
            .await
        ),
        "The most a check may read is a whole number of GB from 1 to 10000."
    );
    // Another change keeps the rows.
    h.update(
        TABLE,
        &setting,
        json!({"maxGigabytesScannedPerCheck": 50}),
        &admin(),
    )
    .await?;
    assert!(h.row("DataCheck", &kept).await?["failingRowsSample"].is_array());
    h.update(TABLE, &setting, json!({"keepFailingRows": false}), &admin())
        .await?;
    let row = h.row(TABLE, &setting).await?;
    assert_eq!(row["keepFailingRows"], json!(false));
    assert_eq!(row["maxGigabytesScannedPerCheck"], json!(50));
    // The project's checks kept nothing - written as a run writes, its updatedAt as it was -
    // and a deleted check and another project's check keep theirs.
    let cleared = h.row("DataCheck", &kept).await?;
    assert_eq!(cleared["failingRowsSample"], Value::Null);
    assert_eq!(
        moment(&cleared, "updatedAt"),
        DateTime::parse_from_rfc3339("2026-01-05T10:00:00Z")
            .ok()
            .map(|at| at.with_timezone(&Utc))
    );
    assert!(h.row("DataCheck", &deleted).await?["failingRowsSample"].is_array());
    assert!(h.row("DataCheck", &other).await?["failingRowsSample"].is_array());
    Ok(())
}

/// ClickHouse, which takes the value a check read. Meanwhile somebody saves the project's settings
/// `setting` with **Keep Failing Rows** as `keeps`.
struct SavedMeanwhile<'a> {
    h: &'a Harness,
    setting: &'a str,
    keeps: bool,
}

impl fmt::Debug for SavedMeanwhile<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SavedMeanwhile({})", self.keeps)
    }
}

#[async_trait]
impl MetricRowsWriter for SavedMeanwhile<'_> {
    async fn insert_rows(&self, _rows: &[Value]) -> Result<(), MetricWriteError> {
        let data = json!({"keepFailingRows": self.keeps});
        let table = "DataObservabilitySetting";
        let saved = self.h.update(table, self.setting, data, &admin()).await;
        saved
            .map(drop)
            .map_err(|error| MetricWriteError(error.to_string()))
    }

    async fn index_metrics(&self, _project_id: Uuid, _metrics: &[MetricDefinition]) {}
}

#[tokio::test]
async fn a_check_that_runs_as_failing_rows_are_turned_off_keeps_none() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let settings = json!({"projectId": PROJECT, "keepFailingRows": true});
    let setting = &h
        .create("DataObservabilitySetting", settings, &oneuptime())
        .await?;
    let check = check_keeping_rows(&h, PROJECT, false).await?;
    let store = text(&h.row("DataCheck", &check).await?, "dataStoreId").map(Uuid::parse_str);
    let store = IngestStore {
        id: store.ok_or("a check of no store")??,
        project_id: Uuid::parse_str(PROJECT)?,
        name: "Warehouse".to_string(),
        kind: "PostgreSQL".to_string(),
    };
    for (order, keeps, rows) in [
        (7_i32, true, json!([{"order": "7"}])),
        (8, false, Value::Null),
        // Turned on again, the next run brings some.
        (9, true, json!([{"order": "9"}])),
    ] {
        let read = DataCheckRunResult {
            check_id: check.clone(),
            values: vec![CheckValue {
                segment: None,
                value: f64::from(order),
            }],
            error: None,
            failing_rows: Some(vec![object(json!({"order": order.to_string()}))]),
            restarted_after: None,
        };
        let h = &h;
        let clickhouse = SavedMeanwhile { h, setting, keeps };
        let told = record_check_results(&h.pool, &clickhouse, &store, &[read], Utc::now()).await?;
        assert_eq!(told, 1, "{order}");
        let ran = h.row("DataCheck", &check).await?;
        assert_eq!(ran["lastValue"], json!(order));
        assert_eq!(ran["failingRowsSample"], rows, "{order}");
    }
    Ok(())
}

#[tokio::test]
async fn failing_rows_are_off_once_none_is_left() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TABLE: &str = "DataObservabilitySetting";
    let settings = json!({"projectId": PROJECT, "keepFailingRows": true});
    let setting = h.create(TABLE, settings, &oneuptime()).await?;
    let check = check_keeping_rows(&h, PROJECT, false).await?;
    let (ada, off) = (admin(), json!({"keepFailingRows": false}));
    let turn_off = || h.update(TABLE, &setting, off.clone(), &ada);
    let stands = async || -> TestResult<[Value; 2]> {
        let setting = h.row(TABLE, &setting).await?;
        let check = h.row("DataCheck", &check).await?;
        Ok([
            setting["keepFailingRows"].clone(),
            check["failingRowsSample"].clone(),
        ])
    };

    // The rows cannot be deleted: whoever turned them off is told, and they are still on.
    let outage = Outage::of_writes(&h.pool, &["DataCheck"]).await?;
    let saved = turn_off().await;
    assert!(saved.is_err(), "{saved:?}");
    outage.end(&h.pool).await?;
    assert_eq!(stands().await?, [json!(true), json!([{"id": null}])]);
    turn_off().await?;
    assert_eq!(stands().await?, [json!(false), Value::Null]);
    Ok(())
}

/// A probe, by id.
async fn probe(h: &Harness) -> TestResult<String> {
    let id = new_id();
    h.exec(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion") VALUES ($1::uuid, 1, $1, $1, $1, '18.8.0')"#,
        &[&id],
    )
    .await?;
    Ok(id)
}

/// A store of `project`, its content scanned by `probe` and next due at `due`, deleted when
/// `deleted`; its id.
async fn store(
    h: &Harness,
    project: &str,
    probe: Option<&str>,
    due: DateTime<Utc>,
    deleted: bool,
) -> TestResult<String> {
    let id = new_id();
    let due = due.to_rfc3339();
    h.exec(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "scanProbeId", "nextContentScanAt", "deletedAt")
           VALUES ($1::uuid, 1, $2::uuid, 'Orders', $1, 'PostgreSQL', NULLIF($3, '')::uuid, $4::timestamptz, CASE WHEN $5 = 'deleted' THEN NOW() END)"#,
        &[&id, project, probe.unwrap_or(""), &due, if deleted { "deleted" } else { "live" }],
    )
    .await?;
    Ok(id)
}

#[tokio::test]
async fn turning_content_scanning_on_makes_the_projects_stores_due_now() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TABLE: &str = "DataSecuritySetting";
    for (data, expected) in [
        (
            json!({"projectId": PROJECT, "maxObjectsPerScan": 5}),
            "Objects per scan must be a whole number from 10 to 50000.",
        ),
        (
            json!({"projectId": PROJECT, "contentScanIntervalInHours": 0.5}),
            "Scan every (hours) must be a whole number from 1 to 720.",
        ),
    ] {
        assert_eq!(refusal(h.create(TABLE, data, &oneuptime()).await), expected);
    }
    assert_eq!(h.count(TABLE).await?, 0);
    let setting = h
        .create(
            TABLE,
            json!({"projectId": PROJECT, "isContentScanEnabled": false}),
            &oneuptime(),
        )
        .await?;
    let (ours, theirs) = (probe(&h).await?, probe(&h).await?);
    let later = Utc::now() + Duration::hours(10);
    let sooner = Utc::now() - Duration::hours(1);
    let due_later = store(&h, PROJECT, Some(&ours), later, false).await?;
    let due_sooner = store(&h, PROJECT, Some(&ours), sooner, false).await?;
    let unprobed = store(&h, PROJECT, None, later, false).await?;
    let elsewhere = store(&h, OTHER_PROJECT, Some(&theirs), later, false).await?;
    let gone = store(&h, PROJECT, Some(&theirs), later, true).await?;
    assert_eq!(
        refusal(
            h.update(TABLE, &setting, json!({"maxBytesPerScan": 1024}), &admin())
                .await
        ),
        "Bytes per scan must be a whole number from 65536 to 1073741824."
    );
    // Another change makes nothing due.
    h.update(TABLE, &setting, json!({"maxObjectsPerScan": 100}), &admin())
        .await?;
    let near = |at: Option<DateTime<Utc>>, expected: DateTime<Utc>| {
        at.is_some_and(|at| (at - expected).num_seconds().abs() <= 5)
    };
    assert!(near(
        moment(&h.row("DataStore", &due_later).await?, "nextContentScanAt"),
        later
    ));
    let started = Utc::now();
    h.update(
        TABLE,
        &setting,
        json!({"isContentScanEnabled": true}),
        &admin(),
    )
    .await?;
    for due_now in [&due_later, &unprobed] {
        assert!(near(
            moment(&h.row("DataStore", due_now).await?, "nextContentScanAt"),
            started
        ));
    }
    assert!(near(
        moment(&h.row("DataStore", &due_sooner).await?, "nextContentScanAt"),
        sooner
    ));
    for untouched in [&elsewhere, &gone] {
        assert!(near(
            moment(&h.row("DataStore", untouched).await?, "nextContentScanAt"),
            later
        ));
    }
    // The probe the project's stores are on is told it has Data Security work; no other is.
    let hint = h
        .cache
        .get(&format!("probe-pending-work:{ours}"))
        .await?
        .ok_or("no hint for the probe")?;
    let hint: Value = serde_json::from_str(&hint)?;
    assert_eq!(hint["flags"]["dataSecurity"], json!(true));
    assert_eq!(
        h.cache.get(&format!("probe-pending-work:{theirs}")).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn scans_asked_for_more_often_are_due_that_long_after_the_last_ones() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    const TABLE: &str = "DataSecuritySetting";
    let settings = json!({"projectId": PROJECT, "contentScanIntervalInHours": 720});
    let setting = h.create(TABLE, settings, &oneuptime()).await?;
    let now = Utc::now();
    let mut stores = Vec::new();
    for (scanned, due) in [(480, 240), (6, 714), (6, 2)] {
        let store = store(&h, PROJECT, None, now + Duration::hours(due), false).await?;
        let scanned = (now - Duration::hours(scanned)).to_rfc3339();
        h.exec(
            r#"UPDATE "DataStore" SET "contentScannedAt" = $2::timestamptz WHERE "_id" = $1::uuid"#,
            &[&store, &scanned],
        )
        .await?;
        stores.push(store);
    }
    for (interval, due_in_hours) in [(24, [0, 18, 2]), (240, [0, 18, 2])] {
        let data = json!({"contentScanIntervalInHours": interval});
        h.update(TABLE, &setting, data, &admin()).await?;
        for (store, hours) in stores.iter().zip(due_in_hours) {
            let due = moment(&h.row("DataStore", store).await?, "nextContentScanAt");
            let late = due.map(|due| (due - now - Duration::hours(hours)).num_seconds().abs());
            assert!(late.is_some_and(|late| late <= 60), "{due:?} of {hours}");
        }
    }
    Ok(())
}
