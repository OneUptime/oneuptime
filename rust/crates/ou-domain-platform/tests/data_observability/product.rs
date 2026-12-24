//! `DataObservability:CheckDataProducts`: a data product's tables against its
//! SLA, its row and its metrics, as Node's `DataProduct.test.ts` holds them.

use crate::support::{
    at, data_asset, data_store, database, id, project, run, Logged, RecordingWriter, TestResult,
};
use chrono::{DateTime, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_domain_platform::data_observability::product_check::{
    check_all_products, data_product_metric_row, plan_data_product_update, DataProductRow,
    DataProductUpdate, DATA_PRODUCT_METRICS, PRODUCTS_PER_PAGE,
};
use ou_domain_platform::data_observability::product_freshness::{
    data_product_freshness, is_table_late, late_at, parse_time_of_day, read_data_product_sla,
    DataProductFreshness, DataProductSla, DataProductStatus, DataProductTable,
};
use ou_domain_platform::data_observability::watched_tables::stop_judging_tables_nobody_reads;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const BY_SEVEN: DataProductSla = DataProductSla {
    fresh_by_minute_of_day: Some(7 * 60),
    max_data_age_in_minutes: None,
};
const WITHIN_TWO_HOURS: DataProductSla = DataProductSla {
    fresh_by_minute_of_day: None,
    max_data_age_in_minutes: Some(120),
};

#[test]
fn a_time_of_day_is_read_as_hh_mm() {
    assert_eq!(parse_time_of_day(Some("07:00")), Some(420));
    assert_eq!(parse_time_of_day(Some("7:05")), Some(425));
    assert_eq!(parse_time_of_day(Some(" 23:59 ")), Some(1439));
    assert_eq!(parse_time_of_day(Some("\u{FEFF}19:30")), Some(1170));
    assert_eq!(parse_time_of_day(Some("24:00")), None);
    assert_eq!(parse_time_of_day(Some("29:00")), None);
    assert_eq!(parse_time_of_day(Some("7am")), None);
    assert_eq!(parse_time_of_day(Some("07:5")), None);
    assert_eq!(parse_time_of_day(Some("007:00")), None);
    assert_eq!(parse_time_of_day(Some(":00")), None);
    assert_eq!(parse_time_of_day(Some("07:60")), None);
    assert_eq!(parse_time_of_day(Some("07:00\u{0085}")), None);
    assert_eq!(parse_time_of_day(None), None);
    assert_eq!(
        read_data_product_sla(Some("07:00"), None),
        DataProductSla {
            fresh_by_minute_of_day: Some(420),
            max_data_age_in_minutes: None
        }
    );
    assert_eq!(read_data_product_sla(None, Some(120)), WITHIN_TWO_HOURS);
}

#[test]
fn fresh_by_a_time_of_day_a_table_must_change_each_day_by_the_deadline() {
    let changed = at("2026-11-02T06:30:00Z");
    assert_eq!(
        late_at(changed, &BY_SEVEN),
        Some(at("2026-11-03T07:00:00Z"))
    );
    assert_eq!(
        is_table_late(Some(changed), at("2026-11-03T03:00:00Z"), &BY_SEVEN),
        Some(false)
    );
    assert_eq!(
        is_table_late(Some(changed), at("2026-11-03T07:00:00Z"), &BY_SEVEN),
        Some(true)
    );
    // A load always half an hour late is late every day for that half hour.
    let late_load = at("2026-11-02T07:30:00Z");
    assert_eq!(
        is_table_late(Some(late_load), at("2026-11-03T07:10:00Z"), &BY_SEVEN),
        Some(true)
    );
    assert_eq!(
        is_table_late(
            Some(at("2026-11-03T07:30:00Z")),
            at("2026-11-03T07:35:00Z"),
            &BY_SEVEN
        ),
        Some(false)
    );
}

#[test]
fn a_maximum_age_or_both_whichever_comes_first() {
    let changed = at("2026-11-03T10:00:00Z");
    assert_eq!(
        is_table_late(Some(changed), at("2026-11-03T11:59:00Z"), &WITHIN_TWO_HOURS),
        Some(false)
    );
    assert_eq!(
        is_table_late(Some(changed), at("2026-11-03T12:00:00Z"), &WITHIN_TWO_HOURS),
        Some(true)
    );
    let both = DataProductSla {
        fresh_by_minute_of_day: Some(420),
        max_data_age_in_minutes: Some(120),
    };
    assert_eq!(
        late_at(at("2026-11-03T06:00:00Z"), &both),
        Some(at("2026-11-03T08:00:00Z"))
    );
    // A table never seen changing says nothing either way.
    assert_eq!(
        is_table_late(None, at("2026-11-03T12:00:00Z"), &WITHIN_TWO_HOURS),
        None
    );
    // An SLA that promises nothing is never late.
    let none = DataProductSla {
        fresh_by_minute_of_day: None,
        max_data_age_in_minutes: None,
    };
    assert_eq!(late_at(changed, &none), None);
    assert_eq!(
        is_table_late(Some(changed), at("2030-01-01T00:00:00Z"), &none),
        Some(false)
    );
}

fn table(id: &str, last_changed_at: Option<&str>) -> DataProductTable {
    DataProductTable {
        data_asset_id: id.to_string(),
        last_changed_at: last_changed_at.map(at),
        is_watched: true,
    }
}

#[test]
fn a_product_is_late_when_any_table_is_its_data_as_of_the_oldest_change() {
    let now = at("2026-11-03T12:00:00Z");
    let freshness = data_product_freshness(
        &[
            table("orders", Some("2026-11-03T11:30:00Z")),
            table("refunds", Some("2026-11-03T09:00:00Z")),
            table("new_table", None),
        ],
        now,
        &WITHIN_TWO_HOURS,
    );
    assert_eq!(
        freshness,
        DataProductFreshness {
            status: DataProductStatus::Late,
            late_data_asset_ids: vec!["refunds".to_string()],
            data_as_of: Some(at("2026-11-03T09:00:00Z")),
            unknown_count: 1,
        }
    );
    let on_time = data_product_freshness(
        &[table("orders", Some("2026-11-03T11:30:00Z"))],
        now,
        &WITHIN_TWO_HOURS,
    );
    assert_eq!(on_time.status, DataProductStatus::OnTime);
    // The oldest change wins whichever table comes first; a tie keeps it.
    let oldest_first = data_product_freshness(
        &[
            table("refunds", Some("2026-11-03T10:30:00Z")),
            table("orders", Some("2026-11-03T11:30:00Z")),
            table("returns", Some("2026-11-03T10:30:00Z")),
        ],
        now,
        &WITHIN_TWO_HOURS,
    );
    assert_eq!(oldest_first.data_as_of, Some(at("2026-11-03T10:30:00Z")));
    assert_eq!(oldest_first.status, DataProductStatus::OnTime);
    let unknown = data_product_freshness(&[table("orders", None)], now, &WITHIN_TWO_HOURS);
    assert_eq!(unknown.status, DataProductStatus::Unknown);
    assert_eq!(
        data_product_freshness(&[], now, &WITHIN_TWO_HOURS).status,
        DataProductStatus::Unknown
    );
    assert_eq!(
        [
            DataProductStatus::OnTime,
            DataProductStatus::Late,
            DataProductStatus::Unknown
        ]
        .map(DataProductStatus::as_str),
        ["On Time", "Late", "Unknown"]
    );
}

#[test]
fn a_table_whose_database_is_not_watched_says_nothing_of_a_product() {
    let now = at("2026-11-03T12:00:00Z");
    let not_watched = |id: &str, last_changed_at: &str| DataProductTable {
        is_watched: false,
        ..table(id, Some(last_changed_at))
    };
    let judged =
        |tables: &[DataProductTable]| data_product_freshness(tables, now, &WITHIN_TWO_HOURS);
    // Judged by the others, and its data as of theirs.
    assert_eq!(
        judged(&[
            not_watched("refunds", "2026-10-01T00:00:00Z"),
            table("orders", Some("2026-11-03T11:30:00Z")),
        ]),
        DataProductFreshness {
            status: DataProductStatus::OnTime,
            late_data_asset_ids: Vec::new(),
            data_as_of: Some(at("2026-11-03T11:30:00Z")),
            unknown_count: 0,
        }
    );
    let nothing_known = judged(&[not_watched("refunds", "2026-10-01T00:00:00Z")]);
    assert_eq!(nothing_known.status, DataProductStatus::Unknown);
    assert_eq!(nothing_known.data_as_of, None);
}

fn product_row(
    status: DataProductStatus,
    late_ids: Value,
    data_as_of: &str,
    checked_at: &str,
) -> DataProductRow {
    DataProductRow {
        id: id("11111111-1111-4111-8111-111111111111"),
        project_id: id("22222222-2222-4222-8222-222222222222"),
        name: "Revenue dashboard".to_string(),
        fresh_by_time_of_day: None,
        max_data_age_in_minutes: Some(120),
        status: Some(status.as_str().to_string()),
        late_table_count: late_ids.as_array().map(|ids| ids.len() as i64),
        late_data_asset_ids: Some(late_ids),
        data_as_of: Some(at(data_as_of)),
        status_checked_at: Some(at(checked_at)),
        tables: Vec::new(),
    }
}

fn on_time() -> DataProductFreshness {
    DataProductFreshness {
        status: DataProductStatus::OnTime,
        late_data_asset_ids: Vec::new(),
        data_as_of: Some(at("2026-11-03T11:00:00Z")),
        unknown_count: 0,
    }
}

#[test]
fn a_products_row_is_written_when_its_status_changes_with_when() -> TestResult {
    let now = at("2026-11-03T12:00:00Z");
    let late = product_row(
        DataProductStatus::Late,
        json!(["orders"]),
        "2026-11-03T08:00:00Z",
        "2026-11-03T11:55:00Z",
    );
    assert_eq!(
        plan_data_product_update(&late, &on_time(), now)?,
        Some(DataProductUpdate {
            status: DataProductStatus::OnTime,
            late_table_count: 0,
            late_data_asset_ids: Vec::new(),
            data_as_of: Some(at("2026-11-03T11:00:00Z")),
            status_checked_at: now,
            status_changed_at: Some(now),
        })
    );
    Ok(())
}

#[test]
fn a_products_row_is_left_alone_until_an_hour_has_passed() -> TestResult {
    let now = at("2026-11-03T12:00:00Z");
    let unchanged = product_row(
        DataProductStatus::OnTime,
        json!([]),
        "2026-11-03T11:00:00Z",
        "2026-11-03T11:55:00Z",
    );
    assert_eq!(plan_data_product_update(&unchanged, &on_time(), now)?, None);
    let checked_long_ago = DataProductRow {
        status_checked_at: Some(at("2026-11-03T10:30:00Z")),
        ..unchanged.clone()
    };
    let update = plan_data_product_update(&checked_long_ago, &on_time(), now)?;
    assert_eq!(update.map(|update| update.status_changed_at), Some(None));
    let never_checked = DataProductRow {
        status_checked_at: None,
        ..unchanged.clone()
    };
    assert!(plan_data_product_update(&never_checked, &on_time(), now)?.is_some());
    // Each of what the row keeps, changed, writes it.
    let other_count = DataProductRow {
        late_table_count: Some(1),
        ..unchanged.clone()
    };
    assert!(plan_data_product_update(&other_count, &on_time(), now)?.is_some());
    let other_ids = DataProductRow {
        late_data_asset_ids: Some(json!(["orders"])),
        ..unchanged.clone()
    };
    assert!(plan_data_product_update(&other_ids, &on_time(), now)?.is_some());
    let other_as_of = DataProductRow {
        data_as_of: Some(at("2026-11-03T10:00:00Z")),
        ..unchanged.clone()
    };
    assert!(plan_data_product_update(&other_as_of, &on_time(), now)?.is_some());
    Ok(())
}

#[test]
fn the_ids_a_row_keeps_are_read_as_node_reads_them() -> TestResult {
    let now = at("2026-11-03T12:00:00Z");
    let late = DataProductFreshness {
        status: DataProductStatus::Late,
        late_data_asset_ids: vec!["orders".to_string()],
        data_as_of: Some(at("2026-11-03T11:00:00Z")),
        unknown_count: 0,
    };
    let keeping = |ids: Option<Value>| DataProductRow {
        late_data_asset_ids: ids,
        late_table_count: Some(1),
        ..product_row(
            DataProductStatus::Late,
            json!([]),
            "2026-11-03T11:00:00Z",
            "2026-11-03T11:55:00Z",
        )
    };
    // String(value) of each: a list of one id is the id.
    assert_eq!(
        plan_data_product_update(&keeping(Some(json!([["orders"]]))), &late, now)?,
        None
    );
    assert_eq!(
        plan_data_product_update(&keeping(Some(json!(["orders"]))), &late, now)?,
        None
    );
    assert!(plan_data_product_update(&keeping(Some(json!([1]))), &late, now)?.is_some());
    // Falsy is no list.
    for falsy in [
        None,
        Some(json!(null)),
        Some(json!(false)),
        Some(json!(0)),
        Some(json!("")),
    ] {
        assert!(plan_data_product_update(&keeping(falsy), &late, now)?.is_some());
    }
    // Anything else cannot be read: `.map` of it throws.
    for unreadable in [
        json!(true),
        json!("orders"),
        json!({ "0": "orders" }),
        json!(5),
    ] {
        assert!(plan_data_product_update(&keeping(Some(unreadable)), &late, now).is_err());
    }
    Ok(())
}

#[test]
fn a_products_metrics_are_tagged_with_the_product() {
    let product = product_row(
        DataProductStatus::Late,
        json!([]),
        "2026-11-03T08:00:00Z",
        "2026-11-03T11:55:00Z",
    );
    let row = data_product_metric_row(
        &product,
        "oneuptime.data.product.late_tables",
        2.0,
        at("2026-11-03T12:00:00Z"),
        15,
    );
    assert_eq!(row["name"], "oneuptime.data.product.late_tables");
    assert_eq!(row["primaryEntityType"], "DataProduct");
    assert_eq!(
        row["primaryEntityId"],
        "11111111-1111-4111-8111-111111111111"
    );
    assert_eq!(row["value"], 2);
    assert_eq!(
        row["attributes"],
        json!({
            "oneuptime.data.product.id": "11111111-1111-4111-8111-111111111111",
            "oneuptime.data.product.name": "Revenue dashboard",
        })
    );
    assert_eq!(
        DATA_PRODUCT_METRICS.map(|metric| (metric.name, metric.unit)),
        [
            ("oneuptime.data.product.late_tables", ""),
            ("oneuptime.data.product.data_age", "s")
        ]
    );
}

/// A product of `project_id`, created at `created_at`.
async fn product(
    pool: &PgPool,
    project_id: Uuid,
    product_id: Uuid,
    name: &str,
    max_age: Option<i32>,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataProduct" (_id, version, "projectId", name, "maxDataAgeInMinutes", "createdAt")
           VALUES ($1, 3, $2, $3, $4, $5)"#,
    )
    .bind(product_id)
    .bind(project_id)
    .bind(name)
    .bind(max_age)
    .bind(at(created_at))
    .execute(pool)
    .await?;
    Ok(())
}

async fn link(pool: &PgPool, product_id: Uuid, asset_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataProductDataAsset" ("dataProductId", "dataAssetId") VALUES ($1, $2)"#,
    )
    .bind(product_id)
    .bind(asset_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// What a product's row keeps after a check.
#[derive(Debug, PartialEq)]
struct Kept {
    status: Option<String>,
    late_table_count: Option<i32>,
    late_data_asset_ids: Option<Value>,
    data_as_of: Option<DateTime<Utc>>,
    status_checked_at: Option<DateTime<Utc>>,
    status_changed_at: Option<DateTime<Utc>>,
    version: i32,
}

async fn kept(pool: &PgPool, product_id: Uuid) -> Result<Kept, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "status", "lateTableCount", "lateDataAssetIds", "dataAsOf", "statusCheckedAt",
                  "statusChangedAt", version
           FROM "DataProduct" WHERE "_id" = $1"#,
    )
    .bind(product_id)
    .fetch_one(pool)
    .await?;
    Ok(Kept {
        status: row.try_get("status")?,
        late_table_count: row.try_get("lateTableCount")?,
        late_data_asset_ids: row.try_get("lateDataAssetIds")?,
        data_as_of: row.try_get("dataAsOf")?,
        status_checked_at: row.try_get("statusCheckedAt")?,
        status_changed_at: row.try_get("statusChangedAt")?,
        version: row.try_get("version")?,
    })
}

const ACME: &str = "a0000000-0000-4000-8000-000000000001";
const GLOBEX: &str = "a0000000-0000-4000-8000-000000000002";
const STORE: &str = "b0000000-0000-4000-8000-000000000001";
const GLOBEX_STORE: &str = "b0000000-0000-4000-8000-000000000002";
const ORDERS: &str = "c0000000-0000-4000-8000-000000000001";
const REFUNDS: &str = "c0000000-0000-4000-8000-000000000002";
const DROPPED: &str = "c0000000-0000-4000-8000-000000000003";
const INVOICES: &str = "c0000000-0000-4000-8000-000000000004";
const REVENUE: &str = "d0000000-0000-4000-8000-000000000001";
const EMPTY: &str = "d0000000-0000-4000-8000-000000000002";
const BILLING: &str = "d0000000-0000-4000-8000-000000000003";
const BROKEN: &str = "d0000000-0000-4000-8000-000000000004";
const GONE: &str = "d0000000-0000-4000-8000-000000000005";

/// Two projects: Acme's revenue product (one table late, one on time, one
/// deleted), an empty product, a product whose kept ids cannot be read, a
/// deleted product, and Globex's billing product.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    project(pool, id(ACME)).await?;
    project(pool, id(GLOBEX)).await?;
    data_store(pool, id(ACME), id(STORE)).await?;
    data_store(pool, id(GLOBEX), id(GLOBEX_STORE)).await?;
    data_asset(
        pool,
        id(ACME),
        id(STORE),
        id(ORDERS),
        Some(at("2026-11-03T11:30:00.123456Z")),
    )
    .await?;
    data_asset(
        pool,
        id(ACME),
        id(STORE),
        id(REFUNDS),
        Some(at("2026-11-03T09:00:00Z")),
    )
    .await?;
    data_asset(
        pool,
        id(ACME),
        id(STORE),
        id(DROPPED),
        Some(at("2026-11-01T00:00:00Z")),
    )
    .await?;
    run(
        pool,
        &format!(r#"UPDATE "DataAsset" SET "deletedAt" = now() WHERE "_id" = '{DROPPED}'"#),
    )
    .await?;
    data_asset(
        pool,
        id(GLOBEX),
        id(GLOBEX_STORE),
        id(INVOICES),
        Some(at("2026-11-03T11:00:00Z")),
    )
    .await?;
    product(
        pool,
        id(ACME),
        id(REVENUE),
        "Revenue dashboard",
        Some(120),
        "2026-10-01T00:00:00Z",
    )
    .await?;
    for asset in [ORDERS, REFUNDS, DROPPED] {
        link(pool, id(REVENUE), id(asset)).await?;
    }
    product(
        pool,
        id(ACME),
        id(EMPTY),
        "Nothing yet",
        Some(120),
        "2026-10-02T00:00:00Z",
    )
    .await?;
    product(
        pool,
        id(GLOBEX),
        id(BILLING),
        "Billing",
        Some(120),
        "2026-10-03T00:00:00Z",
    )
    .await?;
    link(pool, id(BILLING), id(INVOICES)).await?;
    product(
        pool,
        id(ACME),
        id(BROKEN),
        "Broken",
        Some(120),
        "2026-10-04T00:00:00Z",
    )
    .await?;
    // As it was last written, but for ids that are no list: read only once
    // nothing else changed, as Node's `||` reads it.
    run(
        pool,
        &format!(
            r#"UPDATE "DataProduct" SET "status" = 'Unknown', "lateTableCount" = 0,
                   "lateDataAssetIds" = '"orders"' WHERE "_id" = '{BROKEN}'"#
        ),
    )
    .await?;
    product(
        pool,
        id(ACME),
        id(GONE),
        "Gone",
        Some(120),
        "2026-10-05T00:00:00Z",
    )
    .await?;
    run(
        pool,
        &format!(r#"UPDATE "DataProduct" SET "deletedAt" = now() WHERE "_id" = '{GONE}'"#),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn every_product_is_checked_its_row_written_and_its_metrics_written_by_project() -> TestResult
{
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let now = at("2026-11-03T12:00:00Z");
    let writer = RecordingWriter::default();
    let (logged, _guard) = Logged::start();
    let checked = check_all_products(&pool, &writer, &MonitorMetricRetention::new(), now).await?;
    // The broken product is logged and left out; the deleted one is not read.
    assert_eq!(checked, 3);
    assert_eq!(
        logged.at("ERROR"),
        [
            format!("Data Observability: could not check data product {BROKEN}"),
            "TypeError: (a || []).map is not a function".to_string(),
        ]
    );
    assert_eq!(
        kept(&pool, id(REVENUE)).await?,
        Kept {
            status: Some("Late".to_string()),
            late_table_count: Some(1),
            late_data_asset_ids: Some(json!([REFUNDS])),
            data_as_of: Some(at("2026-11-03T09:00:00Z")),
            status_checked_at: Some(now),
            status_changed_at: Some(now),
            version: 3,
        }
    );
    assert_eq!(
        kept(&pool, id(EMPTY)).await?,
        Kept {
            status: Some("Unknown".to_string()),
            late_table_count: Some(0),
            late_data_asset_ids: Some(json!([])),
            data_as_of: None,
            status_checked_at: Some(now),
            status_changed_at: Some(now),
            version: 3,
        }
    );
    assert_eq!(kept(&pool, id(BROKEN)).await?.status_checked_at, None);
    // Each project's rows in one insert, Acme's first, then its catalog.
    let sizes: Vec<usize> = writer.inserts.lock().iter().map(Vec::len).collect();
    assert_eq!(sizes, [3, 2]);
    assert_eq!(
        writer.summary(),
        [
            format!("{REVENUE} oneuptime.data.product.late_tables = 1"),
            format!("{REVENUE} oneuptime.data.product.data_age = 10800"),
            format!("{EMPTY} oneuptime.data.product.late_tables = 0"),
            format!("{BILLING} oneuptime.data.product.late_tables = 0"),
            format!("{BILLING} oneuptime.data.product.data_age = 3600"),
        ]
    );
    let rows = writer.rows();
    assert_eq!(rows[0]["retentionDate"], "2026-12-03 12:00:00");
    assert_eq!(
        *writer.indexed.lock(),
        [
            (id(ACME), DATA_PRODUCT_METRICS.to_vec()),
            (id(GLOBEX), DATA_PRODUCT_METRICS.to_vec())
        ]
    );
    // Checked again within the hour, nothing changed: the rows are left alone.
    let later = at("2026-11-03T12:05:00Z");
    check_all_products(&pool, &writer, &MonitorMetricRetention::new(), later).await?;
    assert_eq!(kept(&pool, id(REVENUE)).await?.status_checked_at, Some(now));
    Ok(())
}

#[tokio::test]
async fn a_product_is_not_late_because_a_database_was_stopped() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let now = at("2026-11-03T12:00:00Z");
    let checked = |now| {
        let pool = &pool;
        async move {
            let writer = RecordingWriter::default();
            check_all_products(pool, &writer, &MonitorMetricRetention::new(), now).await?;
            let revenue = writer
                .summary()
                .into_iter()
                .filter(|row| row.starts_with(REVENUE))
                .collect::<Vec<_>>();
            TestResult::Ok((kept(pool, id(REVENUE)).await?, revenue))
        }
    };
    assert_eq!(checked(now).await?.0.status.as_deref(), Some("Late"));

    run(
        &pool,
        &format!(
            r#"UPDATE "DataStore" SET "isTableHealthEnabled" = false WHERE "_id" = '{STORE}'"#
        ),
    )
    .await?;
    assert_eq!(stop_judging_tables_nobody_reads(&pool).await?, 3);
    let (stopped, metrics) = checked(now).await?;
    assert_eq!(stopped.status.as_deref(), Some("Unknown"));
    assert_eq!(stopped.late_table_count, Some(0));
    assert_eq!(stopped.data_as_of, None);
    // What its monitor reads: no table is late.
    assert_eq!(
        metrics,
        [format!("{REVENUE} oneuptime.data.product.late_tables = 0")]
    );

    // Watched again: judged by the tables its database has read since.
    run(
        &pool,
        &format!(r#"UPDATE "DataStore" SET "isTableHealthEnabled" = true WHERE "_id" = '{STORE}'"#),
    )
    .await?;
    assert_eq!(checked(now).await?.0.status.as_deref(), Some("Unknown"));
    run(
        &pool,
        &format!(r#"UPDATE "DataAsset" SET "lastCollectedAt" = now() WHERE "_id" = '{ORDERS}'"#),
    )
    .await?;
    let again = checked(now).await?.0;
    assert_eq!(again.status.as_deref(), Some("On Time"));
    assert_eq!(again.data_as_of, Some(at("2026-11-03T11:30:00.123Z")));
    Ok(())
}

#[tokio::test]
async fn a_write_that_fails_fails_the_run() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let writer = RecordingWriter::refusing(&[id(GLOBEX)]);
    let failed = check_all_products(
        &pool,
        &writer,
        &MonitorMetricRetention::new(),
        at("2026-11-03T12:00:00Z"),
    )
    .await;
    assert_eq!(
        failed.map_err(|error| error.to_string()),
        Err("ClickHouse refused the insert".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn products_are_read_two_hundred_at_a_time() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    project(&pool, id(ACME)).await?;
    let writer = RecordingWriter::default();
    // None at all: nothing checked, nothing written.
    assert_eq!(
        check_all_products(
            &pool,
            &writer,
            &MonitorMetricRetention::new(),
            at("2026-11-03T12:00:00Z")
        )
        .await?,
        0
    );
    assert!(writer.inserts.lock().is_empty());
    run(
        &pool,
        &format!(
            r#"INSERT INTO "DataProduct" (_id, version, "projectId", name, "createdAt")
               SELECT gen_random_uuid(), 1, '{ACME}', 'p' || n, now() - n * interval '1 minute'
               FROM generate_series(1, {}) AS n"#,
            PRODUCTS_PER_PAGE + 1
        ),
    )
    .await?;
    let checked = check_all_products(
        &pool,
        &writer,
        &MonitorMetricRetention::new(),
        at("2026-11-03T12:00:00Z"),
    )
    .await?;
    assert_eq!(checked, PRODUCTS_PER_PAGE as u64 + 1);
    assert_eq!(writer.rows().len(), PRODUCTS_PER_PAGE as usize + 1);
    Ok(())
}
