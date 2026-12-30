//! A service, a host or another resource that somebody deleted, or gave another name, while its
//! telemetry goes on (#20399): on the server that was asked to, and on another one.

use async_trait::async_trait;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_telemetry::discovery::Batch;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, RequestFiling, TelemetryPillar, TelemetryServiceResolver,
};
use ou_telemetry::telemetry_config::{announce_writes, TelemetryConfigVersions};
use ou_telemetry::ttl_cache::ManualClock;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MINUTE: Duration = Duration::from_secs(60);

/// What telemetry names: its table, the column that has the name, and the attribute that says it.
type Named = (&'static str, &'static str, &'static str);

const SERVICE: Named = ("Service", "telemetryServiceName", "service.name");
const HOST: Named = ("Host", "hostIdentifier", "host.name");
const CLUSTER: Named = ("KubernetesCluster", "clusterIdentifier", "k8s.cluster.name");
const NAMED: [Named; 6] = [
    SERVICE,
    HOST,
    CLUSTER,
    ("CephCluster", "name", "ceph.cluster.name"),
    ("IoTFleet", "name", "iot.fleet.name"),
    ("ServerlessFunction", "functionIdentifier", "faas.name"),
];

/// The cache the servers share, and how long each value is kept in it.
struct Shared {
    kept: LocalCacheBackend,
    kept_for: Mutex<HashMap<String, Duration>>,
}

impl Shared {
    /// What is kept for a minute at most is over.
    async fn a_minute_goes_by(&self) -> Result<(), CacheError> {
        let mut over = self.kept_for.lock().clone();
        over.retain(|_, kept_for| *kept_for <= MINUTE);
        for key in over.keys() {
            self.kept.delete(key).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl CacheBackend for Shared {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.kept.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.kept_for.lock().insert(key.to_string(), ttl);
        self.kept.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.kept.delete(key).await
    }
}

/// Two servers of one installation: what the API of the first writes is told to its own ingest,
/// and the other hears of it through what they share.
struct Servers {
    _db: TestPgDatabase,
    pool: PgPool,
    project: String,
    shared: Arc<Shared>,
    clock: Arc<ManualClock>,
    api: PgService,
    here: TelemetryServiceResolver,
    elsewhere: TelemetryServiceResolver,
}

fn versions(shared: &Arc<Shared>, clock: &Arc<ManualClock>) -> Arc<TelemetryConfigVersions> {
    let versions = TelemetryConfigVersions::new(Some(shared.clone()), None, clock.clone());
    Arc::new(versions)
}

fn ingest(
    pool: &PgPool,
    shared: &Arc<Shared>,
    versions: Arc<TelemetryConfigVersions>,
) -> TelemetryServiceResolver {
    let store = PgTelemetryServiceStore::new(pool.clone());
    TelemetryServiceResolver::new(Arc::new(store), shared.clone()).with_names_told_by(versions)
}

async fn servers() -> TestResult<Option<Servers>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project: String = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Shop', 'shop') RETURNING _id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    let shared = Arc::new(Shared {
        kept: LocalCacheBackend::new(1_000),
        kept_for: Mutex::default(),
    });
    let clock = ManualClock::new();
    let told = versions(&shared, &clock);
    let mut hooks = PgHookRegistry::new();
    announce_writes(&mut hooks, &told)?;
    let api = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    Ok(Some(Servers {
        _db: db,
        project,
        api,
        here: ingest(&pool, &shared, told),
        elsewhere: ingest(&pool, &shared, versions(&shared, &clock)),
        pool,
        shared,
        clock,
    }))
}

impl Servers {
    /// The row that the telemetry `name` sends to `server` is filed under, or kept by.
    async fn row_of(
        &self,
        server: &TelemetryServiceResolver,
        (table, _, attribute): Named,
        name: &str,
    ) -> TestResult<Uuid> {
        let attributes = [(attribute, name), ("os.type", "linux")].map(|(key, value)| KeyValue {
            key: key.to_string(),
            value: AnyValue::String(value.to_string()),
        });
        // An IoT fleet is told of by metrics alone.
        let batch = Batch::of(TelemetryPillar::Metrics);
        let found = server
            .resolve_primary_entity(&self.project, &attributes, &RequestFiling::default(), batch)
            .await?;
        let id = if table == SERVICE.0 {
            Some(found.entity.id)
        } else {
            found.infra_ids.into_values().next()
        };
        Ok(Uuid::parse_str(&id.ok_or(table)?)?)
    }

    /// The name that the row `id` has; none when there is no such row.
    async fn name_of(&self, (table, column, _): Named, id: Uuid) -> TestResult<Option<String>> {
        let sql = format!(r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#);
        let name: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(name)
    }

    async fn delete(&self, (table, _, _): Named, id: Uuid) -> TestResult {
        let table = find_table(table).ok_or(table)?;
        let root = InteractionProps::root();
        let deleted = self.api.delete_one_by_id(table, id, false, &root).await?;
        assert_eq!(deleted, 1);
        Ok(())
    }

    /// Whether the service `id` was seen in the last minute.
    async fn was_just_seen(&self, id: Uuid) -> TestResult<bool> {
        let sql = r#"SELECT "lastSeenAt" > now() - interval '1 minute' FROM "Service"
                     WHERE "_id" = $1"#;
        let was_seen: bool = sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(was_seen)
    }
}

#[tokio::test]
async fn the_first_batch_after_a_resource_was_deleted_adds_it_back() -> TestResult {
    let h = ou_testkit::or_skip!(servers().await?);
    for named in NAMED {
        let first = h.row_of(&h.here, named, "checkout").await?;
        assert_eq!(h.row_of(&h.elsewhere, named, "checkout").await?, first);

        h.delete(named, first).await?;
        let second = h.row_of(&h.here, named, "checkout").await?;
        assert_ne!(second, first, "{named:?}");
        let name = h.name_of(named, second).await?;
        assert_eq!(name.as_deref(), Some("checkout"), "{named:?}");
        // The other server hears of it within a minute.
        h.clock.advance(MINUTE);
        let there = h.row_of(&h.elsewhere, named, "checkout").await?;
        assert_eq!(there, second, "{named:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_resource_that_got_another_name_is_found_by_it() -> TestResult {
    let h = ou_testkit::or_skip!(servers().await?);
    for named in NAMED {
        let (table, column, _) = named;
        let row = h.row_of(&h.here, named, "checkout").await?;
        assert_eq!(h.row_of(&h.elsewhere, named, "checkout").await?, row);

        let table = find_table(table).ok_or(table)?;
        let mut name = serde_json::Map::new();
        name.insert(column.to_string(), json!("orders"));
        let root = InteractionProps::root();
        let renamed = h.api.update_one_by_id(table, row, name, None, &root);
        assert_eq!(renamed.await?, 1);

        assert_eq!(h.row_of(&h.here, named, "orders").await?, row, "{named:?}");
        // What still sends the old name is another one now.
        let other = h.row_of(&h.here, named, "checkout").await?;
        assert_ne!(other, row, "{named:?}");
        h.clock.advance(MINUTE);
        for (name, expected) in [("orders", row), ("checkout", other)] {
            let there = h.row_of(&h.elsewhere, named, name).await?;
            assert_eq!(there, expected, "{named:?} {name}");
        }
    }
    Ok(())
}

/// A row may go without a server being told, as with a person's own SQL: the write that finds it
/// gone looks for it again.
#[tokio::test]
async fn a_row_that_is_found_gone_is_looked_for_again() -> TestResult {
    let h = ou_testkit::or_skip!(servers().await?);
    let project = &h.project;
    for (named, key) in [
        (SERVICE, format!("service-resolution-{project}:checkout")),
        (HOST, format!("resource-resolution-{project}:host:checkout")),
        (
            CLUSTER,
            format!("resource-resolution-{project}:k8s-cluster:checkout"),
        ),
    ] {
        let gone = Uuid::new_v4();
        let remembered = json!({
            "serviceId": gone, "retainTelemetryDataForDays": null, "telemetryRetentionConfig": null
        });
        h.shared.set(&key, remembered.to_string(), MINUTE).await?;
        let row = h.row_of(&h.here, named, "checkout").await?;
        assert_ne!(row, gone, "{named:?}");
        let name = h.name_of(named, row).await?;
        assert_eq!(name.as_deref(), Some("checkout"), "{named:?}");
        // And that is what every server goes by from now on.
        let remembered = h.shared.get(&key).await?.unwrap_or_default();
        assert!(remembered.contains(&row.to_string()), "{remembered}");
    }
    Ok(())
}

#[tokio::test]
async fn a_service_is_seen_once_a_minute_while_its_telemetry_arrives() -> TestResult {
    let h = ou_testkit::or_skip!(servers().await?);
    let service = h.row_of(&h.here, SERVICE, "checkout").await?;
    assert!(h.was_just_seen(service).await?);
    sqlx::query(r#"UPDATE "Service" SET "lastSeenAt" = now() - interval '10 minutes'"#)
        .execute(&h.pool)
        .await?;

    // Not with every batch, whichever server takes it.
    for server in [&h.here, &h.elsewhere] {
        h.row_of(server, SERVICE, "checkout").await?;
    }
    assert!(!h.was_just_seen(service).await?);

    h.shared.a_minute_goes_by().await?;
    let another = ingest(&h.pool, &h.shared, versions(&h.shared, &h.clock));
    h.row_of(&another, SERVICE, "checkout").await?;
    assert!(h.was_just_seen(service).await?);
    Ok(())
}
