//! What the Clients page of a RUM application lists (#17955), on a live PostgreSQL: the browser's
//! platform or the phone's model a batch names, under the application the batch is filed under.

use std::sync::Arc;

use chrono::{DateTime, TimeDelta, Utc};
use ou_cache::LocalCacheBackend;
use ou_telemetry::discovery::Batch;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, PrimaryEntity, RequestFiling, RumClientKind, TelemetryPillar,
    TelemetryServiceResolver, TelemetryServiceStore, RUM_APPLICATION_ENTITY_TYPE,
};
use sqlx::PgPool;

use crate::logged::Logged;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const SHOP: [(&str, &str); 2] = [("service.name", "shop"), ("browser.platform", "macOS")];

async fn project() -> TestResult<Option<(ou_testkit::TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Shop', 'shop', 1)"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    Ok(Some((database, pool)))
}

/// A server of its own, which has seen nothing yet.
fn server(pool: &PgPool) -> TelemetryServiceResolver {
    TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(64)),
    )
}

/// What a batch of `signal` whose resource says `resource` is filed under.
async fn batch(
    server: &TelemetryServiceResolver,
    signal: TelemetryPillar,
    resource: &[(&str, &str)],
    filing: RequestFiling<'_>,
) -> TestResult<PrimaryEntity> {
    let attributes: Vec<KeyValue> = resource
        .iter()
        .map(|(key, value)| KeyValue {
            key: (*key).to_string(),
            value: AnyValue::String((*value).to_string()),
        })
        .collect();
    let resolved = server
        .resolve_primary_entity(PROJECT, &attributes, &filing, Batch::of(signal))
        .await?;
    Ok(resolved.entity)
}

async fn shop(server: &TelemetryServiceResolver) -> TestResult<PrimaryEntity> {
    let filing = RequestFiling::default();
    batch(server, TelemetryPillar::Traces, &SHOP, filing).await
}

/// The clients of each application: its name, the client's and the client's kind.
async fn clients(pool: &PgPool) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT a."appIdentifier", c."clientName", c."clientType"
           FROM "RumApplicationClient" c
           JOIN "RumApplication" a USING ("projectId")
           WHERE a."_id" = c."rumApplicationId" AND c."deletedAt" IS NULL
           ORDER BY c."createdAt""#,
    )
    .fetch_all(pool)
    .await
}

/// When each client was last seen, its version, and the row version PostgreSQL keeps, which
/// every write of the row moves on.
async fn written(pool: &PgPool) -> Result<Vec<(DateTime<Utc>, i32, String)>, sqlx::Error> {
    sqlx::query_as(r#"SELECT "lastSeenAt", "version", xmin::text FROM "RumApplicationClient""#)
        .fetch_all(pool)
        .await
}

async fn run(pool: &PgPool, sql: &'static str) -> TestResult {
    sqlx::raw_sql(sql).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn a_browser_and_a_phone_are_listed_under_their_application() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(project().await?);
    let server = server(&pool);
    let resource_says = RequestFiling::default();
    let of_key = |kind, pinned_service_name| RequestFiling {
        pinned_service_name,
        public_key_client: Some(kind),
        service_name_header: None,
    };
    let page = of_key(RumClientKind::Browser, Some("docs"));
    let app = of_key(RumClientKind::Mobile, None);
    let sent = [
        (TelemetryPillar::Traces, SHOP.to_vec(), resource_says),
        (
            TelemetryPillar::Logs,
            vec![
                ("service.name", "shop"),
                ("browser.platform", "  Windows "),
                ("device.model.identifier", "not looked at"),
            ],
            resource_says,
        ),
        (
            TelemetryPillar::Metrics,
            vec![
                ("service.name", "shop-app"),
                ("device.model.identifier", "iPhone15,2"),
            ],
            resource_says,
        ),
        // A public key says whose batch it is and of which kind.
        (
            TelemetryPillar::Traces,
            vec![("browser.platform", "Linux")],
            page,
        ),
        (
            TelemetryPillar::Logs,
            vec![
                ("service.name", "shop-app"),
                ("device.model.identifier", "SM-G991B"),
            ],
            app,
        ),
        // Neither a platform nor a model.
        (
            TelemetryPillar::Traces,
            vec![("service.name", "shop"), ("browser.language", "de")],
            resource_says,
        ),
    ];
    for (signal, resource, filing) in sent {
        let entity = batch(&server, signal, &resource, filing).await?;
        assert_eq!(entity.entity_type, RUM_APPLICATION_ENTITY_TYPE);
    }
    // A backend is no application's client, whatever it says of itself.
    let backend = [("service.name", "shop"), ("host.name", "macOS")];
    let entity = batch(&server, TelemetryPillar::Traces, &backend, resource_says).await?;
    assert_ne!(entity.entity_type, RUM_APPLICATION_ENTITY_TYPE);

    let expected = [
        ("shop", "macOS", "browser"),
        ("shop", "Windows", "browser"),
        ("shop-app", "iPhone15,2", "mobile"),
        ("docs", "Linux", "browser"),
        ("shop-app", "SM-G991B", "mobile"),
    ]
    .map(|(app, client, kind)| (app.to_string(), client.to_string(), kind.to_string()));
    assert_eq!(clients(&pool).await?, expected);
    for (last_seen_at, version, _) in written(&pool).await? {
        assert!(Utc::now() - last_seen_at < TimeDelta::minutes(1));
        assert_eq!(version, 1);
    }
    Ok(())
}

#[tokio::test]
async fn all_servers_together_write_a_client_once_a_window() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(project().await?);
    let first = server(&pool);
    shop(&first).await?;
    let once = written(&pool).await?;
    assert_eq!(once.len(), 1);
    shop(&first).await?;
    shop(&server(&pool)).await?;
    assert_eq!(written(&pool).await?, once);

    // Five minutes later it is seen again, now by an application's phone build of that name.
    run(
        &pool,
        r#"UPDATE "RumApplicationClient" SET "lastSeenAt" = NOW() - INTERVAL '5 minutes'"#,
    )
    .await?;
    let build = RequestFiling {
        public_key_client: Some(RumClientKind::Mobile),
        ..RequestFiling::default()
    };
    let later = server(&pool);
    batch(&later, TelemetryPillar::Logs, &SHOP, build).await?;
    let again = written(&pool).await?;
    assert_eq!(again.len(), 1);
    assert!(Utc::now() - again[0].0 < TimeDelta::minutes(1));
    assert_eq!(again[0].1, 2);
    assert_eq!(clients(&pool).await?[0].2, "mobile");
    Ok(())
}

#[tokio::test]
async fn a_client_that_could_not_be_written_is_with_the_next_batch() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(project().await?);
    let server = server(&pool);
    run(
        &pool,
        r#"ALTER TABLE "RumApplicationClient" RENAME TO "Away""#,
    )
    .await?;
    let (log, listening) = Logged::start();
    let filed_under = shop(&server).await?;
    drop(listening);
    assert_eq!(filed_under.entity_type, RUM_APPLICATION_ENTITY_TYPE);
    assert_eq!(log.with("the next batch tries again").len(), 1);

    run(
        &pool,
        r#"ALTER TABLE "Away" RENAME TO "RumApplicationClient""#,
    )
    .await?;
    assert_eq!(shop(&server).await?, filed_under);
    let once = written(&pool).await?;
    assert_eq!(once.len(), 1);
    shop(&server).await?;
    assert_eq!(written(&pool).await?, once);
    Ok(())
}

#[tokio::test]
async fn servers_that_see_a_new_client_at_once_leave_one_row() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(project().await?);
    let filing = RequestFiling::default();
    let known = [("service.name", "shop"), ("browser.language", "de")];
    let application = batch(&server(&pool), TelemetryPillar::Traces, &known, filing).await?;
    let store = PgTelemetryServiceStore::new(pool.clone());
    let record =
        || store.record_rum_client(PROJECT, &application.id, "macOS", RumClientKind::Browser);
    tokio::try_join!(record(), record(), record(), record())?;
    let rows = written(&pool).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, 1);

    // A name longer than its column is kept as far as it fits, and an application that was
    // deleted in the meantime gets no client.
    let long = "x".repeat(150);
    let name_it =
        || store.record_rum_client(PROJECT, &application.id, &long, RumClientKind::Browser);
    name_it().await?;
    assert_eq!(clients(&pool).await?[1].1, "x".repeat(100));
    run(
        &pool,
        r#"DELETE FROM "RumApplicationClient"; UPDATE "RumApplication" SET "deletedAt" = NOW()"#,
    )
    .await?;
    name_it().await?;
    assert!(written(&pool).await?.is_empty());
    Ok(())
}
