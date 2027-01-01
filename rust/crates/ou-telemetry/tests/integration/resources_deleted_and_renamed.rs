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
    /// A server that remembers no resource, as after a restart of all that is shared.
    fn that_remembers_nothing(&self) -> TelemetryServiceResolver {
        let shared = Arc::new(Shared {
            kept: LocalCacheBackend::new(1_000),
            kept_for: Mutex::default(),
        });
        ingest(&self.pool, &shared, versions(&shared, &self.clock))
    }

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

/// PostgreSQL lower-cases an `İ`, and the `Σ` that ends a word, in another way than this process.
#[tokio::test]
async fn a_resource_is_found_again_however_its_name_is_written() -> TestResult {
    let h = ou_testkit::or_skip!(servers().await?);
    for named in NAMED {
        for name in ["İstanbul", "ΟΔΟΣ"] {
            let row = h.row_of(&h.here, named, name).await?;
            let found = h.row_of(&h.that_remembers_nothing(), named, name).await?;
            assert_eq!(found, row, "{named:?} {name}");
        }
    }

    // Two that are one to PostgreSQL, from before that was checked: what telemetry names is the
    // one that is spelled so, else the oldest.
    let mut clusters = Vec::new();
    for (name, minutes_ago) in [("prod-İndia", 10), ("prod-india", 5)] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesCluster" ("projectId", name, slug, "clusterIdentifier", version, "createdAt") VALUES ($1::uuid, $2, $2, $2, 1, now() - make_interval(mins => $3)) RETURNING "_id""#,
        )
        .bind(&h.project)
        .bind(name)
        .bind(minutes_ago)
        .fetch_one(&h.pool)
        .await?;
        clusters.push(id);
    }
    for (name, cluster) in [
        ("prod-india", clusters[1]),
        ("prod-İndia", clusters[0]),
        ("PROD-INDIA", clusters[0]),
    ] {
        let found = h.row_of(&h.here, CLUSTER, name).await?;
        assert_eq!(found, cluster, "{name}");
    }

    // A machine that was added by hand as it names itself is found, and called by small letters
    // from then on. One that only PostgreSQL takes for it is another one.
    for (added, named, is_it) in [
        ("İzmir-1", "İzmir-1", true),
        ("ΠΟΛΙΣ", "ΠΟΛΙΣ", true),
        ("izmir-2", "İzmir-2", false),
    ] {
        let host: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Host" ("projectId", name, slug, "hostIdentifier", version) VALUES ($1::uuid, $2, $2, $2, 1) RETURNING "_id""#,
        )
        .bind(&h.project)
        .bind(added)
        .fetch_one(&h.pool)
        .await?;
        let found = h.row_of(&h.here, HOST, named).await?;
        assert_eq!(found == host, is_it, "{named}");
        let called = h.name_of(HOST, found).await?;
        assert_eq!(called, Some(named.to_lowercase()));
        let again = h.row_of(&h.that_remembers_nothing(), HOST, named).await?;
        assert_eq!(again, found, "{named}");
        let keeps = if is_it {
            named.to_lowercase()
        } else {
            added.to_string()
        };
        assert_eq!(h.name_of(HOST, host).await?, Some(keeps));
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
