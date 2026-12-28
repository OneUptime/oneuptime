//! The catalog, a check and a freshness column, read from a real PostgreSQL database with the
//! statements and sessions OneUptime's workers and the Database Agent share.

use ou_database_agent::catalog::{is_busy, read_postgres_catalog, read_view_lineage_of};
use ou_database_agent::check_types::asset_kind;
use ou_database_agent::reader::run_check;
use ou_database_agent::rows::{
    assemble_tables, read_check_rows, read_freshness_age, Cell, CheckValue,
};
use ou_database_agent::session::{Param, ReadOnlySession, SessionError};
use ou_database_agent::statements::{build_check_statement, build_freshness_statement};
use ou_database_agent::work::{DatabaseAgentCheck, DatabaseAgentEngine};
use ou_testkit::{block_on_a_server_thread, or_skip, CancelledOrders, Deliveries, TestPgDatabase};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use std::collections::{HashMap, HashSet};
use std::io::Error;
use std::str::FromStr;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const REPLICA: &str = "a replica";

fn check(check_type: &str, column: Option<&str>) -> DatabaseAgentCheck {
    DatabaseAgentCheck {
        check_id: "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d".to_string(),
        check_type: check_type.to_string(),
        schema_name: "public".to_string(),
        table_name: "orders".to_string(),
        column_name: column.map(str::to_string),
        segment_column: None,
        accepted_values: None,
        pattern: None,
        reference_schema_name: None,
        reference_table_name: None,
        reference_column_name: None,
        custom_sql: None,
        sample_percent: None,
    }
}

async fn values_of(
    session: &mut ReadOnlySession,
    check: &DatabaseAgentCheck,
) -> Result<Vec<CheckValue>, Box<dyn std::error::Error + Send + Sync>> {
    let statement = build_check_statement(DatabaseAgentEngine::Postgresql, check, true)?;
    let params: Vec<Param> = statement.params.iter().cloned().map(Param::Text).collect();
    let rows = session.rows(&statement.sql, &params).await?;
    Ok(read_check_rows(
        &check.check_type,
        statement.is_segmented,
        &rows,
    ))
}

#[tokio::test]
async fn a_postgresql_database_is_read_as_node_read_it() -> TestResult {
    let Some(database) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let setup = database.connect().await?;
    for statement in [
        "CREATE TABLE customers (id INT PRIMARY KEY, email TEXT)",
        "CREATE TABLE orders (id SERIAL PRIMARY KEY, customer_id INT, status TEXT, amount NUMERIC(10, 2), region TEXT, updated_at TIMESTAMPTZ)",
        "CREATE VIEW paid_orders AS SELECT o.id, c.email FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.status = 'paid'",
        "CREATE TABLE events (id INT, at DATE) PARTITION BY RANGE (at)",
        "CREATE TABLE events_2026 PARTITION OF events FOR VALUES FROM ('2026-01-01') TO ('2027-01-01')",
        "INSERT INTO customers VALUES (1, 'a@example.com'), (2, NULL)",
        "INSERT INTO orders (customer_id, status, amount, region, updated_at) VALUES
           (1, 'paid', 10.50, 'eu', '2026-01-01T00:00:00Z'),
           (2, 'open', 20.00, 'eu', '2026-01-02T00:00:00Z'),
           (9, 'weird', NULL, NULL, '2026-01-03T00:00:00Z'),
           (1, NULL, 5.25, 'us', '2026-01-04T00:00:00Z')",
    ] {
        sqlx::query(statement).execute(&setup).await?;
    }
    setup.close().await;

    let options = PgConnectOptions::from_str(database.url())?;
    let mut session = ReadOnlySession::open_postgres(options, None, SessionError::from).await?;

    // The catalog: tables, the view and the partitioned table, with their columns.
    let read = read_postgres_catalog(&mut session, 5_000, 200_000, REPLICA).await?;
    assert!(read.warnings.is_empty(), "{:?}", read.warnings);
    let assembled = assemble_tables(
        read.tables,
        read.columns,
        5_000,
        200_000,
        &["public.customers".to_string()],
        &HashSet::new(),
    );
    let by_name = |name: &str| assembled.tables.iter().find(|t| t.name == name);
    let orders = by_name("orders").ok_or("orders was not read")?;
    assert_eq!(orders.kind, asset_kind::TABLE);
    // The statistics' estimate: PostgreSQL counts rows a moment after they are written.
    assert!(orders.estimated_rows.is_some(), "{orders:?}");
    assert!(orders.size_in_bytes.unwrap_or_default() > 0);
    assert!(orders.write_count.is_some());
    let columns: Vec<(&str, &str, bool)> = orders
        .columns
        .iter()
        .flatten()
        .map(|c| (c.name.as_str(), c.data_type.as_str(), c.is_nullable))
        .collect();
    assert_eq!(columns[0], ("id", "integer", false));
    assert_eq!(columns[3], ("amount", "numeric(10,2)", true));
    assert_eq!(
        by_name("paid_orders").map(|t| t.kind.as_str()),
        Some(asset_kind::VIEW)
    );
    assert_eq!(
        by_name("events").map(|t| t.kind.as_str()),
        Some(asset_kind::PARTITIONED_TABLE)
    );
    // A partition is folded into its table; an excluded table is left out.
    assert!(by_name("events_2026").is_none());
    assert!(by_name("customers").is_none());

    // Lineage: the view reads both tables.
    let lineage = read_view_lineage_of(&mut session).await;
    assert!(lineage.is_complete);
    let mut upstream: Vec<&str> = lineage
        .edges
        .iter()
        .filter(|e| e.downstream_table == "paid_orders")
        .map(|e| e.upstream_table.as_str())
        .collect();
    upstream.sort_unstable();
    assert_eq!(upstream, vec!["customers", "orders"]);
    assert!(!is_busy(&mut session).await);

    // Checks: a share of NULLs (a NUMERIC), a sum, a segmented count, an orphan count, a
    // format mismatch with its pattern bound, and a person's own query.
    assert_eq!(
        values_of(&mut session, &check("Null Percent", Some("status"))).await?,
        vec![CheckValue {
            segment: None,
            value: 25.0
        }]
    );
    assert_eq!(
        values_of(&mut session, &check("Sum", Some("amount"))).await?,
        vec![CheckValue {
            segment: None,
            value: 35.75
        }]
    );
    let mut by_region = check("Row Count", None);
    by_region.segment_column = Some("region".to_string());
    let mut regions = values_of(&mut session, &by_region).await?;
    // Ties between segments come in no set order.
    regions.sort_by(|a, b| a.segment.cmp(&b.segment));
    assert_eq!(
        regions,
        vec![
            CheckValue {
                segment: Some("(empty)".to_string()),
                value: 1.0
            },
            CheckValue {
                segment: Some("eu".to_string()),
                value: 2.0
            },
            CheckValue {
                segment: Some("us".to_string()),
                value: 1.0
            },
        ]
    );
    let mut orphans = check("Orphan Count", Some("customer_id"));
    orphans.reference_schema_name = Some("public".to_string());
    orphans.reference_table_name = Some("customers".to_string());
    orphans.reference_column_name = Some("id".to_string());
    assert_eq!(
        values_of(&mut session, &orphans).await?,
        vec![CheckValue {
            segment: None,
            value: 1.0
        }]
    );
    let mut format = check("Format Mismatch Percent", Some("status"));
    format.pattern = Some("^(paid|open)$".to_string());
    let mismatched = values_of(&mut session, &format).await?;
    assert_eq!(mismatched.len(), 1);
    assert!(
        (mismatched[0].value - 100.0 / 3.0).abs() < 1e-9,
        "{mismatched:?}"
    );
    let mut custom = check("Custom SQL", None);
    custom.custom_sql = Some("SELECT 'all' AS label, COUNT(*) AS n FROM orders".to_string());
    assert_eq!(
        values_of(&mut session, &custom).await?,
        vec![CheckValue {
            segment: None,
            value: 4.0
        }]
    );

    // A freshness column: its newest value.
    let sql = build_freshness_statement(
        DatabaseAgentEngine::Postgresql,
        "public",
        "orders",
        "updated_at",
    )?;
    let rows = session.rows(&sql, &[]).await?;
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-04T00:01:00Z")?.to_utc();
    assert_eq!(read_freshness_age(rows[0].get("value"), now), Some(60));

    // Nothing a statement runs can write.
    let refused = session
        .rows("INSERT INTO customers VALUES (3, 'c@example.com')", &[])
        .await;
    assert!(
        refused
            .as_ref()
            .err()
            .is_some_and(|e| e.0.contains("read-only transaction")),
        "{refused:?}"
    );
    session.close().await;
    Ok(())
}

/// A person's check counts minutes as the database's own client does with the login that runs it.
/// A time that names its zone is the same moment in each.
#[tokio::test]
async fn a_persons_check_counts_minutes_in_the_time_zone_of_its_login() -> TestResult {
    let orders = or_skip!(CancelledOrders::create().await?);
    let options = PgConnectOptions::from_str(orders.url().as_str())?;
    let mut session = ReadOnlySession::open_postgres(options, None, SessionError::from).await?;
    let mut custom = check("Custom SQL", None);
    custom.custom_sql = Some(CancelledOrders::QUERY.to_string());
    let read = run_check(&mut session, &custom, &HashMap::new(), true, &[]).await;
    assert_eq!(read.error, None);
    let values: Vec<f64> = read.values.iter().map(|value| value.value).collect();
    assert_eq!(values, [1.0]);

    let rows = session.rows("SELECT NOW() AS value", &[]).await?;
    let Cell::Time(moment) = rows[0].get("value") else {
        return Err("no time".into());
    };
    let apart = (chrono::Utc::now() - moment).num_seconds().abs();
    assert!(apart < 600, "{apart}");
    session.close().await;
    Ok(())
}

/// A person's query may give values of any type. A failing row shows each, and a segment is named
/// after it, as PostgreSQL writes it.
#[tokio::test]
async fn a_value_of_any_type_is_read_as_postgresql_writes_it() -> TestResult {
    let database = or_skip!(TestPgDatabase::create_empty().await?);
    Deliveries::create_in(&database).await?;
    let options = PgConnectOptions::from_str(database.url())?;
    let mut session = ReadOnlySession::open_postgres(options, None, SessionError::from).await?;

    let every_column = "SELECT * FROM deliveries";
    let rows = session.rows_of_check("Failing Rows", every_column, &[]);
    let rows = rows.await?;
    assert_eq!(rows.len(), 1);
    let read: Vec<(&str, Option<String>)> = rows[0]
        .cells
        .iter()
        .map(|(column, cell)| (column.as_str(), cell.as_text()))
        .collect();
    let written = Deliveries::WRITTEN.map(|(column, text)| (column, Some(text.to_string())));
    assert_eq!(read, written);

    // Numbers are still numbers, and dates and times are written as those of every other database.
    let sql =
        "SELECT 7 AS whole, 2.50 AS part, 0.1::real AS real, true AS paid, NULL::uuid AS none,
                      '2026-06-15 10:20:30+02'::timestamptz AS at, '2026-06-15'::date AS day";
    let rows = session.rows_of_check("Failing Rows", sql, &[]).await?;
    let cell = |column: &str| rows[0].get(column);
    assert_eq!(cell("whole"), &Cell::Int(7));
    assert_eq!(cell("part"), &Cell::Decimal("2.50".to_string()));
    assert_eq!(cell("real"), &Cell::Float(0.1));
    assert_eq!(cell("paid"), &Cell::Bool(true));
    assert_eq!(cell("none"), &Cell::Null);
    for (column, time) in [
        ("at", "2026-06-15T08:20:30.000Z"),
        ("day", "2026-06-15T00:00:00.000Z"),
    ] {
        assert_eq!(cell(column).as_text().as_deref(), Some(time));
    }

    let mut by_id = check("Custom SQL", None);
    by_id.custom_sql = Some("SELECT id, COUNT(*) FROM deliveries GROUP BY id".to_string());
    by_id.segment_column = Some("id".to_string());
    let counted = run_check(&mut session, &by_id, &HashMap::new(), true, &[]).await;
    assert_eq!(counted.error, None);
    let segments: Vec<(Option<&str>, f64)> = counted
        .values
        .iter()
        .map(|value| (value.segment.as_deref(), value.value))
        .collect();
    assert_eq!(segments, [(Some(Deliveries::WRITTEN[0].1), 1.0)]);

    // An answer in text is one to a plain query, which could hold a second statement.
    let two = session.rows_of_check("Custom SQL", "SELECT 1; SELECT 2", &[]);
    let refused = two.await.err().ok_or("two statements ran")?;
    assert!(refused.0.contains("multiple commands"), "{refused}");
    session.close().await;
    Ok(())
}

/// The driver keeps each type a server describes inside the one made of it, and lets go of them a
/// step of the stack for each. This many would end the whole process.
#[test]
fn a_database_that_describes_types_without_end_is_an_error() -> TestResult {
    let refused = block_on_a_server_thread(|| async {
        let port = ou_postgres_relay::testing::serve(100_000, None).await?;
        let options = PgConnectOptions::new_without_pgpass()
            .host("127.0.0.1")
            .port(port)
            .ssl_mode(PgSslMode::Disable);
        let opened = ReadOnlySession::open_postgres(options, None, SessionError::from).await;
        let mut session = opened.map_err(Error::other)?;
        let refused = session.rows("SELECT price FROM orders", &[]).await.err();
        session.close().await;
        Ok::<_, Error>(refused)
    })??;
    let refused = refused.ok_or("it was read")?.to_string();
    assert!(refused.contains("more than 100 levels deep"), "{refused}");
    Ok(())
}

/// After crash recovery, a failover, or a stats reset, `pg_stat_user_tables.n_live_tup` is 0 and
/// `last_analyze`/`last_vacuum` are NULL while `pg_class.reltuples` still holds the planner's row
/// estimate. Table health must report `reltuples` rather than 0, for both regular and partitioned
/// tables, while still reporting 0 once an analyzed table genuinely has all its rows deleted.
#[tokio::test]
async fn postgres_catalog_falls_back_to_reltuples_when_table_stats_reset() -> TestResult {
    let Some(database) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let setup = database.connect().await?;
    let mut conn = setup.acquire().await?;
    for statement in [
        "CREATE TABLE big_orders (id INT PRIMARY KEY)",
        "INSERT INTO big_orders SELECT generate_series(1, 500)",
        "CREATE TABLE part_events (id INT, bucket INT) PARTITION BY RANGE (bucket)",
        "CREATE TABLE part_events_1 PARTITION OF part_events FOR VALUES FROM (0) TO (100)",
        "INSERT INTO part_events SELECT g, 10 FROM generate_series(1, 250) AS g",
        "CREATE TABLE emptied (id INT PRIMARY KEY)",
        "INSERT INTO emptied SELECT generate_series(1, 50)",
        // Flush pending INSERT deltas on this backend before ANALYZE and stats reset so
        // ANALYZE does not leave unflushed +50 deltas that cancel out the subsequent DELETE.
        "SELECT pg_stat_force_next_flush()",
        "ANALYZE big_orders",
        "ANALYZE part_events",
        "ANALYZE emptied",
        "DELETE FROM emptied",
        "SELECT pg_stat_force_next_flush()",
        // Reset per-table stats on big_orders and part_events_1 (simulating failover/crash recovery).
        "SELECT pg_stat_reset_single_table_counters('public.big_orders'::regclass)",
        "SELECT pg_stat_reset_single_table_counters('public.part_events_1'::regclass)",
        "SELECT pg_stat_force_next_flush()",
    ] {
        sqlx::query(statement).execute(&mut *conn).await?;
    }
    drop(conn);
    setup.close().await;

    let options = PgConnectOptions::from_str(database.url())?;
    let mut session = ReadOnlySession::open_postgres(options, None, SessionError::from).await?;
    let read = read_postgres_catalog(&mut session, 5_000, 200_000, REPLICA).await?;
    let by_name = |name: &str| read.tables.iter().find(|t| t.name == name);

    let big = by_name("big_orders").ok_or("big_orders missing")?;
    assert_eq!(big.estimated_rows, Some(500));

    let part = by_name("part_events").ok_or("part_events missing")?;
    assert_eq!(part.estimated_rows, Some(250));

    // An analyzed table whose rows were genuinely deleted reports 0 rather than stale reltuples.
    let emptied = by_name("emptied").ok_or("emptied missing")?;
    assert_eq!(emptied.estimated_rows, Some(0));

    session.close().await;
    Ok(())
}
