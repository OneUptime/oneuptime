//! The products this server switches off, pinned to Node's `ServerProducts`.
//!
//! `fixtures/node_server_products.json` is what Node's pure rules answered, printed by
//! running them with ts-node: every product key with its title and whether a server can
//! switch it off (`PRODUCT_KEYS`, `getProductTitle`, `isSwitchableProduct`), the products of
//! every table of `PRODUCT_RECORD_TABLES` (`getProductsOfRecordTable`), and what
//! `parseServerProductsStartingValue`, `parseServerProductsSettings`, `getServerProductsOff`
//! and `getProductOffMessage` answer for the values given with them. The reader itself runs
//! against a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_config::EnvSource;
use ou_db_pg::server_products::{
    is_product_off_message, off_from_on, off_product_of_record_table, off_reason_in,
    parse_server_products_settings, parse_server_products_starting_value, preset_of,
    product_off_message, products_of_record_table, server_products_off, switchable_products,
    OffProduct, ProductKey, ServerProductOffReason, ServerProducts, ServerProductsOff,
    ServerProductsPreset, ServerProductsSettings, ServerProductsSource, OFF_PRODUCTS_CACHE_TTL_MS,
    PRODUCT_RECORD_TABLES, TELEMETRY_INGESTION_PRODUCTS,
};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::io;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use tracing::subscriber::DefaultGuard;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

fn node() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/node_server_products.json"))
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("the fixture has no list {key}"))
}

fn keys(products: &[ProductKey]) -> Vec<&'static str> {
    products.iter().map(|product| product.as_str()).collect()
}

/// What is off, as Node's JSON names it.
fn off_json(off: &ServerProductsOff) -> Value {
    Value::Object(
        off.iter()
            .map(|(product, reason)| (product.as_str().to_string(), json!(reason.as_str())))
            .collect(),
    )
}

fn product(key: &Value) -> Result<ProductKey, String> {
    key.as_str()
        .and_then(ProductKey::parse)
        .ok_or_else(|| format!("{key} is no product"))
}

fn products(keys: &Value) -> Result<Vec<ProductKey>, String> {
    keys.as_array()
        .ok_or_else(|| format!("{keys} is no list"))?
        .iter()
        .map(product)
        .collect()
}

fn reason(value: &Value) -> Result<ServerProductOffReason, String> {
    match value.as_str() {
        Some("switched-off") => Ok(ServerProductOffReason::SwitchedOff),
        Some("telemetry-ingestion-stopped") => {
            Ok(ServerProductOffReason::TelemetryIngestionStopped)
        }
        _ => Err(format!("{value} is no reason")),
    }
}

#[test]
fn every_product_is_nodes_with_its_key_title_and_switch() -> TestResult {
    let node = node()?;
    let expected = list(&node, "products")?;
    assert_eq!(ProductKey::ALL.len(), expected.len());
    for (product, expected) in ProductKey::ALL.iter().zip(expected) {
        assert_eq!(json!(product.as_str()), expected["key"]);
        assert_eq!(json!(product.title()), expected["title"]);
        assert_eq!(json!(product.is_switchable()), expected["isSwitchable"]);
        assert_eq!(ProductKey::parse(product.as_str()), Some(*product));
        assert_eq!(product.to_string(), product.as_str());
    }
    assert_eq!(ProductKey::parse("Monitors"), None);
    assert_eq!(ProductKey::parse(""), None);
    assert_eq!(
        keys(&switchable_products().collect::<Vec<_>>()).len(),
        ProductKey::ALL.len() - 3
    );
    Ok(())
}

#[test]
fn every_table_serves_the_products_node_says() -> TestResult {
    let node = node()?;
    let expected = node
        .get("tables")
        .and_then(Value::as_object)
        .ok_or("the fixture has no tables")?;
    for (table, products) in expected {
        assert_eq!(
            json!(keys(products_of_record_table(table))),
            *products,
            "{table}"
        );
    }
    let listed: HashSet<&str> = PRODUCT_RECORD_TABLES
        .iter()
        .flat_map(|(_, tables)| tables.iter().copied())
        .collect();
    assert_eq!(listed.len(), expected.len());
    assert!(listed.iter().all(|table| expected.contains_key(*table)));
    // Tables of every product, and names no table has.
    for table in [
        "User",
        "Project",
        "Team",
        "Label",
        "",
        "monitor",
        "NotATable",
    ] {
        assert!(products_of_record_table(table).is_empty(), "{table}");
    }
    Ok(())
}

#[test]
fn a_table_is_refused_for_its_first_product_once_every_product_it_serves_is_off() {
    let all_off = |_: ProductKey| true;
    let security_on = |product: ProductKey| product != ProductKey::DataSecurity;
    assert_eq!(
        off_product_of_record_table("DataStore", all_off),
        Some(ProductKey::DataObservability)
    );
    assert_eq!(off_product_of_record_table("DataStore", security_on), None);
    assert_eq!(
        off_product_of_record_table("Runner", all_off),
        Some(ProductKey::Code)
    );
    assert_eq!(off_product_of_record_table("User", all_off), None);
    assert_eq!(off_product_of_record_table("Monitor", |_| false), None);
}

#[test]
fn starting_values_are_read_as_node_reads_them() -> TestResult {
    let node = node()?;
    for case in list(&node, "startingValues")? {
        let value = case["value"].as_str().ok_or("no value")?;
        let answer = parse_server_products_starting_value(value);
        let expected = &case["answer"];
        assert_eq!(
            keys(&answer.off),
            products(&expected["off"])?
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>(),
            "{value:?}"
        );
        assert_eq!(
            json!(answer.preset.map(ServerProductsPreset::as_str)),
            expected["preset"],
            "{value:?}"
        );
        assert_eq!(
            json!(answer.unknown_names),
            expected["unknownNames"],
            "{value:?}"
        );
    }
    Ok(())
}

#[test]
fn saved_settings_are_read_as_node_reads_them() -> TestResult {
    let node = node()?;
    for case in list(&node, "settings")? {
        let answer = parse_server_products_settings(Some(&case["value"]));
        let expected = &case["answer"];
        let answer = answer.map(|settings| {
            json!({
                "off": keys(&settings.off),
                "changedAt": settings.changed_at,
                "changedByUserId": settings.changed_by_user_id,
            })
        });
        assert_eq!(
            answer.unwrap_or(Value::Null),
            *expected,
            "{}",
            case["value"]
        );
    }
    assert_eq!(parse_server_products_settings(None), None);
    Ok(())
}

#[test]
fn what_is_off_is_what_node_says_is_off() -> TestResult {
    let node = node()?;
    for case in list(&node, "offCases")? {
        let settings = match &case["settings"] {
            Value::Null => None,
            settings => Some(ServerProductsSettings {
                off: products(&settings["off"])?,
                changed_at: None,
                changed_by_user_id: None,
            }),
        };
        let starting_value = products(&case["startingValue"])?;
        let stopped = case["isTelemetryIngestionStopped"] == json!(true);
        let off = server_products_off(settings.as_ref(), &starting_value, stopped);
        assert_eq!(off_json(&off), case["answer"], "{case}");
    }
    assert_eq!(TELEMETRY_INGESTION_PRODUCTS.len(), 5);
    Ok(())
}

#[test]
fn a_refusal_says_what_node_says() -> TestResult {
    let node = node()?;
    let expected = list(&node, "messages")?;
    assert_eq!(expected.len(), ProductKey::ALL.len() * 2);
    for case in expected {
        let off = OffProduct {
            product: product(&case["product"])?,
            reason: reason(&case["reason"])?,
        };
        let message = product_off_message(off);
        assert_eq!(json!(message), case["message"]);
        assert!(is_product_off_message(&message), "{message}");
    }
    // Words of something else, even about a product, are not taken for it.
    for other in [
        "",
        "Not Authorized",
        "Incidents is switched off on this server.",
    ] {
        assert!(!is_product_off_message(other), "{other}");
    }
    Ok(())
}

#[test]
fn presets_are_nodes() {
    for preset in ServerProductsPreset::ALL {
        assert_eq!(ServerProductsPreset::parse(preset.as_str()), Some(preset));
        assert_eq!(preset_of(&preset.off()), Some(preset));
    }
    assert_eq!(ServerProductsPreset::parse("Everything"), None);
    assert_eq!(
        ServerProductsPreset::Everything.off(),
        Vec::<ProductKey>::new()
    );
    // A product named twice, and one a server can never switch off, change nothing.
    let mut off = ServerProductsPreset::IncidentResponse.off();
    off.push(ProductKey::Logs);
    off.push(ProductKey::Users);
    assert_eq!(
        preset_of(&off),
        Some(ServerProductsPreset::IncidentResponse)
    );
    assert_eq!(preset_of(&[ProductKey::Logs]), None);
    assert_eq!(off_from_on(&[]).len(), ProductKey::ALL.len() - 3);
}

// ---------------------------------------------------------------------------
// The reader, on a real PostgreSQL.
// ---------------------------------------------------------------------------

/// What is logged on this thread while the guard lives.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logged {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logged {
    fn start() -> (Self, DefaultGuard) {
        let logged = Self::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        (logged, tracing::subscriber::set_default(subscriber))
    }

    fn with(&self, text: &str) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock())
            .lines()
            .filter(|line| line.contains(text))
            .map(str::to_string)
            .collect()
    }
}

/// A clock the test moves, counting how often it is read: once per question that reads
/// what is off.
#[derive(Clone, Default)]
struct Clock {
    now: Arc<AtomicI64>,
    reads: Arc<AtomicUsize>,
}

impl Clock {
    fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn of(&self) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let clock = self.clone();
        Arc::new(move || {
            clock.reads.fetch_add(1, Ordering::SeqCst);
            clock.now.load(Ordering::SeqCst)
        })
    }
}

fn service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

/// Saves `value` as what an admin saved on Admin Dashboard > Settings > Products.
async fn save(pool: &PgPool, value: Option<Value>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE \"GlobalConfig\" SET \"serverProducts\" = $1 WHERE _id = '00000000-0000-0000-0000-000000000000'",
    )
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

fn switched_off(products: &[ProductKey]) -> ServerProductsOff {
    products
        .iter()
        .map(|product| (*product, ServerProductOffReason::SwitchedOff))
        .collect()
}

/// Work that is handed the database and nothing else is told the same as the rest of the server,
/// each time anew: what an admin saved, and until then what the server was started with.
#[tokio::test]
async fn what_is_off_is_read_through_the_database_alone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let off = Some(ServerProductOffReason::SwitchedOff);
    assert_eq!(off_reason_in(&pool, ProductKey::Incidents).await, None);
    save(&pool, Some(json!({ "off": ["incidents"] }))).await?;
    assert_eq!(off_reason_in(&pool, ProductKey::Incidents).await, off);
    assert_eq!(off_reason_in(&pool, ProductKey::Alerts).await, None);

    assert!(ServerProductsSource::new("incidents", false).install());
    assert_eq!(off_reason_in(&pool, ProductKey::Incidents).await, off);
    save(&pool, None).await?;
    assert_eq!(off_reason_in(&pool, ProductKey::Incidents).await, None);
    assert_eq!(off_reason_in(&pool, ProductKey::Alerts).await, off);

    // Everything is on when it cannot be read.
    pool.close().await;
    assert_eq!(off_reason_in(&pool, ProductKey::Alerts).await, None);
    Ok(())
}

#[tokio::test]
async fn what_an_admin_saved_is_kept_for_ten_seconds_and_forgotten_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let clock = Clock::default();
    let products = ServerProducts::with_clock(service(&pool), "", false, clock.of());

    // Nobody saved anything, and the starting value keeps everything on.
    assert_eq!(products.saved_settings().await?, None);
    assert_eq!(products.off().await, ServerProductsOff::new());

    save(&pool, Some(json!({ "off": ["monitors", "users"] }))).await?;
    clock.advance(OFF_PRODUCTS_CACHE_TTL_MS - 1);
    assert_eq!(products.off().await, ServerProductsOff::new());
    clock.advance(1);
    assert_eq!(products.off().await, switched_off(&[ProductKey::Monitors]));
    assert_eq!(products.off_products().await, vec![ProductKey::Monitors]);

    save(
        &pool,
        Some(json!({ "off": ["incidents"], "changedAt": "2026-12-14T00:00:00.000Z" })),
    )
    .await?;
    assert_eq!(products.off().await, switched_off(&[ProductKey::Monitors]));
    products.forget();
    assert_eq!(products.off().await, switched_off(&[ProductKey::Incidents]));
    assert_eq!(
        products.saved_settings().await?,
        Some(ServerProductsSettings {
            off: vec![ProductKey::Incidents],
            changed_at: Some("2026-12-14T00:00:00.000Z".to_string()),
            changed_by_user_id: None,
        })
    );
    assert!(format!("{products:?}").contains("ServerProducts"));
    Ok(())
}

#[tokio::test]
async fn the_starting_value_applies_until_an_admin_saves_and_stopped_ingestion_wins() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (logged, _guard) = Logged::start();
    let products = ServerProducts::new(service(&pool), "monitors, incidents, typo", true);

    assert_eq!(products.off_reason(ProductKey::Monitors).await, None);
    assert_eq!(
        products.off_reason(ProductKey::Alerts).await,
        Some(ServerProductOffReason::SwitchedOff)
    );
    assert_eq!(
        products.off_reason(ProductKey::Logs).await,
        Some(ServerProductOffReason::TelemetryIngestionStopped)
    );
    // The name it did not know is said once, however often the starting value is read.
    products.starting_value();
    assert_eq!(
        logged.with("SERVER_PRODUCTS names something that is neither a preset nor a product, and it was left out: typo. Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages.").len(),
        1
    );

    save(&pool, Some(json!({ "off": [] }))).await?;
    products.forget();
    assert_eq!(products.off_reason(ProductKey::Alerts).await, None);
    assert_eq!(
        products.off().await,
        TELEMETRY_INGESTION_PRODUCTS
            .iter()
            .map(|product| (*product, ServerProductOffReason::TelemetryIngestionStopped))
            .collect::<BTreeMap<_, _>>()
    );
    Ok(())
}

#[tokio::test]
async fn refusals_and_the_server_work_held_back_follow_what_is_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let clock = Clock::default();
    let products = ServerProducts::with_clock(service(&pool), "", false, clock.of());
    save(
        &pool,
        Some(json!({ "off": ["data-observability", "monitors"] })),
    )
    .await?;

    assert_eq!(
        products.assert_product_is_on(ProductKey::Monitors).await,
        Err(DbError::Forbidden("Monitors is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.".to_string()))
    );
    assert_eq!(
        products.assert_product_is_on(ProductKey::Incidents).await,
        Ok(())
    );
    assert_eq!(
        products.assert_record_table_is_on("MonitorStatus").await,
        Err(DbError::Forbidden("Monitors is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.".to_string()))
    );
    assert_eq!(products.assert_record_table_is_on("Incident").await, Ok(()));
    assert_eq!(
        products
            .off_reason_of_server_work(ProductKey::DataObservability)
            .await,
        Some(ServerProductOffReason::SwitchedOff)
    );
    assert_eq!(
        products
            .off_reason_of_server_work(ProductKey::DataSecurity)
            .await,
        None
    );

    // A data store is told of while either of its products is on.
    assert_eq!(
        products.off_product_of_server_work_table("DataStore").await,
        None
    );
    let first = products
        .first_off_of_server_work(&[
            ProductKey::Incidents,
            ProductKey::Monitors,
            ProductKey::DataObservability,
        ])
        .await;
    assert_eq!(
        first,
        Some(OffProduct {
            product: ProductKey::Monitors,
            reason: ServerProductOffReason::SwitchedOff
        })
    );
    assert_eq!(products.first_off(&[ProductKey::Incidents]).await, None);

    // A table of no product, and no products at all, are answered without a read.
    let reads = clock.reads();
    assert_eq!(products.off_product_of_table("User").await, None);
    assert_eq!(products.first_off(&[]).await, None);
    assert_eq!(clock.reads(), reads);

    save(
        &pool,
        Some(json!({ "off": ["data-observability", "data-security"] })),
    )
    .await?;
    products.forget();
    assert_eq!(
        products.off_product_of_server_work_table("DataStore").await,
        Some(OffProduct {
            product: ProductKey::DataObservability,
            reason: ServerProductOffReason::SwitchedOff
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_keeps_nothing_and_answers_everything_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (logged, _guard) = Logged::start();
    let products = ServerProducts::new(service(&pool), "", false);
    save(&pool, Some(json!({ "off": ["monitors"] }))).await?;
    sqlx::query(
        "ALTER TABLE \"GlobalConfig\" RENAME COLUMN \"serverProducts\" TO \"serverProductsAway\"",
    )
    .execute(&pool)
    .await?;

    assert_eq!(products.off().await, ServerProductsOff::new());
    assert_eq!(
        logged
            .with("Could not read the products switched off on this server; every product is treated as on:")
            .len(),
        1
    );

    sqlx::query(
        "ALTER TABLE \"GlobalConfig\" RENAME COLUMN \"serverProductsAway\" TO \"serverProducts\"",
    )
    .execute(&pool)
    .await?;
    assert_eq!(products.off().await, switched_off(&[ProductKey::Monitors]));
    Ok(())
}

#[tokio::test]
async fn a_read_on_the_wire_when_the_products_change_answers_but_is_not_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let products = ServerProducts::new(service(&pool), "", false);

    // The read waits behind a lock on the table while the products change.
    let mut lock = pool.begin().await?;
    sqlx::query("LOCK TABLE \"GlobalConfig\" IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await?;
    let reader = products.clone();
    let read = tokio::spawn(async move { reader.off().await });
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = '\"GlobalConfig\"'::regclass",
        )
        .fetch_one(&pool)
        .await?;
        if waiting > 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    products.forget();
    lock.rollback().await?;
    assert_eq!(read.await?, ServerProductsOff::new());

    save(&pool, Some(json!({ "off": ["monitors"] }))).await?;
    assert_eq!(products.off().await, switched_off(&[ProductKey::Monitors]));
    Ok(())
}

#[tokio::test]
async fn the_environment_is_read_as_nodes_environment_config_reads_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = EnvSource::from_pairs([
        ("SERVER_PRODUCTS", "monitoring-and-status-pages"),
        ("DISABLE_TELEMETRY_INGESTION", " TRUE "),
    ]);
    let mut warnings = Vec::new();
    let products = ServerProducts::from_env(service(&pool), &env, &mut warnings);
    assert!(warnings.is_empty());
    assert_eq!(products.off_reason(ProductKey::StatusPages).await, None);
    assert_eq!(
        products.off_reason(ProductKey::Alerts).await,
        Some(ServerProductOffReason::SwitchedOff)
    );
    assert_eq!(
        products.off_reason(ProductKey::Traces).await,
        Some(ServerProductOffReason::TelemetryIngestionStopped)
    );

    let env = EnvSource::from_pairs([("DISABLE_TELEMETRY_INGESTION", "1")]);
    let products = ServerProducts::from_env(service(&pool), &env, &mut warnings);
    assert_eq!(products.off().await, ServerProductsOff::new());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].message.contains("DISABLE_TELEMETRY_INGESTION"));
    Ok(())
}

/// `A4-T8-01`: `PgService::with_server_products` refuses non-root create, update, delete, and
/// `move_in_list` on switched-off product tables (even for `is_master_admin`), while permitting
/// reads and `is_root` writes.
#[tokio::test]
async fn pg_service_enforces_product_write_refusal_on_switched_off_tables() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    save(&pool, Some(json!({ "off": ["monitors", "incidents"] }))).await?;

    let state_table = find_table("IncidentState").ok_or("IncidentState")?;
    let products = ServerProducts::new(service(&pool), "", false);
    let gated = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
    .with_server_products(products);

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'ProdGate', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("prodgate-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed two IncidentStates via root (root bypasses ProductWriteRefusal).
    let root = InteractionProps::root();
    let state1 = gated
        .create(
            state_table,
            json!({
                "projectId": project_id,
                "name": "Investigating",
                "color": "#ff0000",
                "order": 1
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &root,
            Vec::new(),
        )
        .await?;
    let state1_id: Uuid = state1.record["_id"].as_str().ok_or("state1 _id")?.parse()?;
    let state2 = gated
        .create(
            state_table,
            json!({
                "projectId": project_id,
                "name": "Identified",
                "color": "#ffaa00",
                "order": 2
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &root,
            Vec::new(),
        )
        .await?;
    let state2_id: Uuid = state2.record["_id"].as_str().ok_or("state2 _id")?.parse()?;

    let master_admin = InteractionProps {
        is_master_admin: true,
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::default()
    };

    // Reads still succeed when product is off.
    let found = gated
        .find_by(
            state_table,
            json!({ "projectId": project_id })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            None,
            0,
            10,
            &master_admin,
            false,
        )
        .await?;
    assert_eq!(found.rows.len(), 2);

    let expected_msg = product_off_message(OffProduct {
        product: ProductKey::Incidents,
        reason: ServerProductOffReason::SwitchedOff,
    });

    // Create refused even for master admin.
    let create_err = gated
        .create(
            state_table,
            json!({
                "projectId": project_id,
                "name": "Resolved",
                "color": "#00ff00",
                "order": 3
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &master_admin,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected create refusal")?;
    assert!(
        matches!(create_err, DbError::Forbidden(_)),
        "{create_err:?}"
    );
    assert_eq!(create_err.to_string(), expected_msg);

    // Update refused even for master admin.
    let update_err = gated
        .update_by(
            state_table,
            UpdateBy::new(
                json!({ "_id": state1_id })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                json!({ "name": "Changed" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                master_admin.clone(),
            ),
        )
        .await
        .err()
        .ok_or("expected update refusal")?;
    assert!(
        matches!(update_err, DbError::Forbidden(_)),
        "{update_err:?}"
    );
    assert_eq!(update_err.to_string(), expected_msg);

    // move_in_list refused even for master admin.
    let move_err = gated
        .move_in_list(state_table, state2_id, state1_id, &master_admin)
        .await
        .err()
        .ok_or("expected move_in_list refusal")?;
    assert!(matches!(move_err, DbError::Forbidden(_)), "{move_err:?}");
    assert_eq!(move_err.to_string(), expected_msg);

    // Delete refused even for master admin.
    let delete_err = gated
        .delete_by(
            state_table,
            DeleteBy::new(
                json!({ "_id": state1_id })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                master_admin.clone(),
            ),
        )
        .await
        .err()
        .ok_or("expected delete refusal")?;
    assert!(
        matches!(delete_err, DbError::Forbidden(_)),
        "{delete_err:?}"
    );
    assert_eq!(delete_err.to_string(), expected_msg);

    Ok(())
}
