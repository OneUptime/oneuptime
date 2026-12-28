//! A resource its telemetry adds takes its project's label and owner rules (#14664): ingest
//! writes the row with its own SQL, where no hook runs, so the store applies them itself, as
//! Node's services did when ingest made one through them (`applyRulesTo<Resource>` in each
//! `onCreateSuccess`) - once, as it is made, never again when it is found. It takes the labels its
//! telemetry sends as well (#18709). Over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{find_column, find_table};
use ou_model_hooks::resource_rules::testing::{link, ruled, rules_for_every_new, seed, took};
use ou_telemetry::discovery::{database_report, Batch, DiscoveredResource};
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::service_resolution::{
    NonServiceResourceKind, PgTelemetryServiceStore, TelemetryPillar, TelemetryServiceStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

/// Every kind telemetry can add beside a service, with the table it is kept in.
const KINDS: [(NonServiceResourceKind, &str); 16] = [
    (NonServiceResourceKind::Host, "Host"),
    (NonServiceResourceKind::DockerHost, "DockerHost"),
    (NonServiceResourceKind::PodmanHost, "PodmanHost"),
    (
        NonServiceResourceKind::KubernetesCluster,
        "KubernetesCluster",
    ),
    (NonServiceResourceKind::RumApplication, "RumApplication"),
    (NonServiceResourceKind::ProxmoxCluster, "ProxmoxCluster"),
    (NonServiceResourceKind::OpenStackCloud, "OpenStackCloud"),
    (NonServiceResourceKind::VMwareVCenter, "VMwareVCenter"),
    (NonServiceResourceKind::CephCluster, "CephCluster"),
    (NonServiceResourceKind::StorageArray, "StorageArray"),
    (NonServiceResourceKind::XcpNgPool, "XcpNgPool"),
    (
        NonServiceResourceKind::DockerSwarmCluster,
        "DockerSwarmCluster",
    ),
    (
        NonServiceResourceKind::ServerlessFunction,
        "ServerlessFunction",
    ),
    (NonServiceResourceKind::CloudResource, "CloudResource"),
    (NonServiceResourceKind::IoTFleet, "IoTFleet"),
    (NonServiceResourceKind::DatabaseServer, "DatabaseServer"),
];

async fn project(pool: &PgPool) -> TestResult {
    let row = json!({ "_id": PROJECT, "name": "Telemetry", "slug": "telemetry" });
    seed(pool, PROJECT, "Project", row).await?;
    Ok(())
}

/// The id of the one resource of `kind`, kept in `table`, which the store makes the first time.
async fn found(
    store: &PgTelemetryServiceStore,
    kind: NonServiceResourceKind,
    table: &str,
) -> TestResult<String> {
    let resolution = if kind == NonServiceResourceKind::DatabaseServer {
        // A database is made from what its own telemetry reports of it: its engine and the
        // address its collector reads.
        let attributes = [
            ("db.system.name", "postgresql"),
            ("server.address", "orders-db.example.com"),
        ]
        .map(|(key, value)| KeyValue {
            key: key.to_string(),
            value: AnyValue::String(value.to_string()),
        });
        let report = database_report(&attributes, Batch::of(TelemetryPillar::Metrics))
            .ok_or("a collector's database")?;
        let database = store.find_or_create_database(PROJECT, &report).await?;
        database.map(|database| database.resolution)
    } else {
        let resource = DiscoveredResource::new(kind, format!("{table}-one"));
        store.find_or_create_resource(PROJECT, &resource).await?
    };
    Ok(resolution.ok_or(format!("no {table} was made"))?.service_id)
}

/// Every kind of resource telemetry adds, and a service, takes the labels and the owners of
/// its project's rules as the store makes it - the owners told, as the rules say.
#[tokio::test]
async fn every_resource_telemetry_adds_takes_its_projects_rules() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let store = PgTelemetryServiceStore::new(pool.clone());
    for (kind, table) in KINDS {
        let rules = rules_for_every_new(&pool, PROJECT, table).await?;
        let id = found(&store, kind, table).await?;
        assert_eq!(ruled(&pool, table, &id).await?, took(&rules), "{table}");
    }
    let rules = rules_for_every_new(&pool, PROJECT, "Service").await?;
    let told = ToldWorkflows::install(&pool);
    let service = store.create_service(PROJECT, "checkout").await?.service_id;
    assert_eq!(ruled(&pool, "Service", &service).await?, took(&rules));
    // The workflows that wait for a new service start on it.
    assert_eq!(told.created("Service"), [service]);
    Ok(())
}

/// The rules are applied as a resource is made: a rule written once it is there does not reach
/// it when its telemetry names it again.
#[tokio::test]
async fn a_resource_found_again_is_not_ruled_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let store = PgTelemetryServiceStore::new(pool.clone());
    let host = store
        .find_or_create_resource(
            PROJECT,
            &DiscoveredResource::new(NonServiceResourceKind::Host, "web-01"),
        )
        .await?
        .ok_or("no host was made")?
        .service_id;
    rules_for_every_new(&pool, PROJECT, "Host").await?;
    let again = store
        .find_or_create_resource(
            PROJECT,
            &DiscoveredResource::new(NonServiceResourceKind::Host, " WEB-01 "),
        )
        .await?
        .ok_or("the host was not found")?
        .service_id;
    assert_eq!(again, host);
    assert_eq!(ruled(&pool, "Host", &host).await?, (vec![], vec![]));
    Ok(())
}

/// The labels of the `table` row `id`, and those it says nobody gave it, both by name.
async fn labels_of(pool: &PgPool, table: &str, id: &str) -> TestResult<(Value, Value)> {
    let (labels, _) = ruled(pool, table, id).await?;
    let names = "SELECT COALESCE(jsonb_agg(name ORDER BY name), '[]') FROM \"Label\"
                 WHERE _id::text = ANY($1)";
    let named = async |ids: Vec<String>| -> TestResult<Value> {
        let names = sqlx::query_scalar(names).bind(ids).fetch_one(pool).await?;
        Ok(names)
    };
    let noted = format!(
        r#"SELECT ARRAY(SELECT jsonb_array_elements_text(
               to_jsonb(r) -> 'automaticAssignments' -> 'labelIds'))
           FROM "{table}" r WHERE "_id" = $1::uuid"#
    );
    let noted: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(noted))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((named(labels).await?, named(noted).await?))
}

/// Every resource, and a service, takes the labels its telemetry sends. A kind that keeps which
/// labels nobody gave it notes them, for a clean-up that leaves alone what somebody looked after:
/// all but one it had already, which may be a person's.
#[tokio::test]
async fn every_resource_takes_the_labels_its_telemetry_sends() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let store = PgTelemetryServiceStore::new(pool.clone());
    let payments = json!({ "name": "team:payments", "color": "#000000" });
    let payments = seed(&pool, PROJECT, "Label", payments).await?;
    let sent = ["team:payments", "tier:critical"].map(String::from);
    let has = json!(sent);

    let mut notes_them = Vec::new();
    for (kind, table) in KINDS {
        let id = found(&store, kind, table).await?;
        link(&pool, (table, &id), "labels", &payments).await?;
        // The second time changes nothing.
        for _ in 0..2 {
            store
                .attach_resource_labels(PROJECT, kind, &id, &sent)
                .await;
        }
        let columns = find_table(table).ok_or("there is no such table")?;
        let noted = if find_column(columns, "automaticAssignments").is_some() {
            notes_them.push(table);
            json!(["tier:critical"])
        } else {
            json!([])
        };
        let expected = (has.clone(), noted);
        assert_eq!(labels_of(&pool, table, &id).await?, expected, "{table}");
    }
    assert_eq!(notes_them, ["DatabaseServer"]);

    let service = store.create_service(PROJECT, "checkout").await?.service_id;
    store
        .touch_service_maintenance(PROJECT, &service, &[], &sent)
        .await;
    let expected = (has, json!([]));
    assert_eq!(labels_of(&pool, "Service", &service).await?, expected);
    Ok(())
}
