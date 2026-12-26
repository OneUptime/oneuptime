//! What ingest creates with SQL of its own takes its project's label and owner rules (#14664),
//! as Node's services applied them to what ingest created through them (`applyRulesTo<Resource>`
//! in each `onCreateSuccess`): a Kubernetes cluster its costs name first, the service a source
//! map is uploaded for, and the RUM application a session replay names first - once, as each is
//! made. Over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ingest::kubernetes_cost::{
    find_or_create_cluster, kubernetes_cost_retention, KubernetesCostRetention,
};
use ou_ingest::replay_policy::{PgSessionReplayPolicySource, SessionReplayPolicySource};
use ou_ingest::source_maps::{PgSourceMapsStore, SourceMapsStore};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, seed, took};
use ou_model_hooks::resource_rules::{apply_queued_rules, APPLY_RULES_JOB};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::discovery::DiscoveredResource;
use ou_telemetry::otlp_http::ProjectPipelineConfig;
use ou_telemetry::service_resolution::{
    NonServiceResourceKind, PgTelemetryServiceStore, TelemetryServiceStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

async fn project(pool: &PgPool) -> TestResult {
    let row = json!({ "_id": PROJECT, "name": "Ingest", "slug": "ingest" });
    seed(pool, PROJECT, "Project", row).await?;
    Ok(())
}

/// A cluster Kubernetes costs name first takes its project's rules as it is made, and not
/// again when its costs name it another time.
#[tokio::test]
async fn a_cluster_kubernetes_costs_add_takes_its_projects_rules() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let rules = rules_for_every_new(&pool, PROJECT, "KubernetesCluster").await?;
    let cluster = find_or_create_cluster(Some(&pool), PROJECT, "prod-eu")
        .await?
        .id;
    assert_eq!(
        ruled(&pool, "KubernetesCluster", &cluster).await?,
        took(&rules)
    );
    // Written later, a rule does not reach the cluster when its costs name it again.
    let later = rules_for_every_new(&pool, PROJECT, "KubernetesCluster").await?;
    let again = find_or_create_cluster(Some(&pool), PROJECT, "PROD-EU").await?;
    assert_eq!(again.id, cluster);
    let (labels, owners) = ruled(&pool, "KubernetesCluster", &cluster).await?;
    assert!(!labels
        .iter()
        .any(|label| Some(label) == later.label.as_ref()));
    assert!(!owners.iter().any(|(owner, _)| *owner == later.owner));
    Ok(())
}

/// The service a source map is uploaded for, made as it is named first, takes its project's
/// rules.
#[tokio::test]
async fn a_service_a_source_map_adds_takes_its_projects_rules() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let rules = rules_for_every_new(&pool, PROJECT, "Service").await?;
    let store = PgSourceMapsStore::new(pool.clone());
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
    let service = store
        .resolve_or_create_service(PROJECT, "web-frontend")
        .await?;
    assert_eq!(ruled(&pool, "Service", &service).await?, took(&rules));
    // It is in the project's inventory before it sends anything else (#20515).
    let items: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "entityType", "resourceId"::text FROM "InventoryItem"
           WHERE "projectId" = $1::uuid"#,
    )
    .bind(PROJECT)
    .fetch_all(&pool)
    .await?;
    assert_eq!(items, [("service".to_string(), Some(service.clone()))]);
    // The workflows that wait for a new service start on it.
    assert_eq!(told.created("Service"), [service]);
    Ok(())
}

/// A source map goes where its service's telemetry goes: to the service of that `service.name`,
/// and not to one that is only shown under it (#18829).
#[tokio::test]
async fn a_source_map_goes_to_the_service_its_telemetry_is_filed_under() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let shown_so = json!({ "name": "web-frontend", "telemetryServiceName": "shop" });
    let shown_so = seed(&pool, PROJECT, "Service", shown_so).await?;
    let store = PgSourceMapsStore::new(pool.clone());
    let uploaded = store
        .resolve_or_create_service(PROJECT, "web-frontend")
        .await?;
    assert_ne!(uploaded, shown_so);
    let telemetry = PgTelemetryServiceStore::new(pool.clone());
    for (name, service) in [("Web-Frontend", &uploaded), ("shop", &shown_so)] {
        let filed = telemetry.find_or_create_service(PROJECT, name).await?;
        assert_eq!(&filed.service_id, service, "{name}");
        let map = store.resolve_or_create_service(PROJECT, name).await?;
        assert_eq!(&map, service, "{name}");
    }
    let (name, is_seen): (String, bool) = sqlx::query_as(
        r#"SELECT "name", "lastSeenAt" IS NOT NULL FROM "Service" WHERE "_id" = $1::uuid"#,
    )
    .bind(&uploaded)
    .fetch_one(&pool)
    .await?;
    assert_eq!((name.as_str(), is_seen), ("web-frontend (2)", true));
    Ok(())
}

/// The RUM application a session replay names first takes its project's rules as it is made.
#[tokio::test]
async fn a_rum_application_replay_adds_takes_its_projects_rules() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let rules = rules_for_every_new(&pool, PROJECT, "RumApplication").await?;
    let source = PgSessionReplayPolicySource::new(pool.clone());
    source.create_application(PROJECT, "shop").await?;
    let app: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "RumApplication" WHERE "projectId" = $1::uuid"#,
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ruled(&pool, "RumApplication", &app).await?, took(&rules));
    // Found again: made once.
    source.create_application(PROJECT, "SHOP").await?;
    let apps: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RumApplication" WHERE "projectId" = $1::uuid"#)
            .bind(PROJECT)
            .fetch_one(&pool)
            .await?;
    assert_eq!(apps, 1);
    Ok(())
}

/// What each job that waits to apply the rules of a new resource is told.
async fn waiting_jobs(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "payload"->'data' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = $1 ORDER BY "id""#,
    )
    .bind(APPLY_RULES_JOB)
    .fetch_all(pool)
    .await
}

/// What ingest makes while its project's rules cannot be read gets what they add from the job
/// that was written with it. Where they can be read, no job is left behind.
#[tokio::test]
async fn what_ingest_adds_takes_its_projects_rules_later_when_they_cannot_be_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor, PgServiceConfig::default());
    let telemetry = PgTelemetryServiceStore::new(pool.clone());
    let replays = PgSessionReplayPolicySource::new(pool.clone());
    let make = async |table: &str, name: &str| -> TestResult {
        match table {
            "KubernetesCluster" => {
                find_or_create_cluster(Some(&pool), PROJECT, name).await?;
            }
            "RumApplication" => {
                replays.create_application(PROJECT, name).await?;
            }
            "Service" => {
                telemetry.find_or_create_service(PROJECT, name).await?;
            }
            _ => {
                let host = DiscoveredResource::new(NonServiceResourceKind::Host, name);
                telemetry.find_or_create_resource(PROJECT, &host).await?;
            }
        }
        Ok(())
    };
    let rename = async |from: String, to: String| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await
    };
    for table in ["KubernetesCluster", "RumApplication", "Service", "Host"] {
        let rules = rules_for_every_new(&pool, PROJECT, table).await?;
        for kind in ["LabelRule", "OwnerRule"] {
            rename(format!("{table}{kind}"), format!("Away{kind}")).await?;
        }
        make(table, "first").await?;
        for kind in ["LabelRule", "OwnerRule"] {
            rename(format!("Away{kind}"), format!("{table}{kind}")).await?;
        }
        let jobs = waiting_jobs(&pool).await?;
        let [job] = jobs.as_slice() else {
            return Err(format!("{table}: {jobs:?}").into());
        };
        assert_eq!(job["table"], table);
        let id = job["recordId"].as_str().ok_or("no recordId")?;
        let nothing = (Vec::new(), Vec::new());
        assert_eq!(ruled(&pool, table, id).await?, nothing, "{table}");
        apply_queued_rules(&pool, &service, &DashboardUrl::default(), job).await?;
        assert_eq!(ruled(&pool, table, id).await?, took(&rules), "{table}");

        make(table, "second").await?;
        assert!(waiting_jobs(&pool).await?.is_empty(), "{table}");
    }
    Ok(())
}

#[derive(Debug)]
struct Lapsed;

impl ou_db_pg::enterprise_features::EnterpriseFeatures for Lapsed {
    fn is_feature_active(&self, _feature: &str) -> bool {
        false
    }
}

/// A cluster's cost allocations are kept as long as it keeps telemetry, else its project, and its
/// cost metrics as long as its other metrics, held to the project's maximum, as Node's
/// `KubernetesCostIngestService` stamped them (#15716); its own settings count only while
/// `telemetry-retention` is active.
#[tokio::test]
async fn a_clusters_costs_are_kept_as_long_as_the_cluster_keeps_telemetry() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let own = find_or_create_cluster(Some(&pool), PROJECT, "prod-eu")
        .await?
        .id;
    sqlx::query(
        r#"UPDATE "KubernetesCluster" SET "retainTelemetryDataForDays" = 9,
                  "telemetryRetentionConfig" = '{"metrics": {"default": 4}}'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&own)
    .execute(&pool)
    .await?;
    let plain = find_or_create_cluster(Some(&pool), PROJECT, "staging")
        .await?
        .id;
    let project_config = ProjectPipelineConfig {
        retention_days: 20,
        project_retention_config: Some(json!({ "metrics": { "default": 30 } })),
        ..ProjectPipelineConfig::default()
    };
    let kept = |allocation_days, metrics_days| KubernetesCostRetention {
        allocation_days,
        metrics_days,
    };
    assert_eq!(
        kubernetes_cost_retention(Some(&pool), PROJECT, &own, &project_config).await?,
        kept(9, 4)
    );
    assert_eq!(
        kubernetes_cost_retention(Some(&pool), PROJECT, &plain, &project_config).await?,
        kept(20, 30)
    );
    // Held to the project's maximum.
    let capped = ProjectPipelineConfig {
        max_retention_days: Some(6),
        ..project_config.clone()
    };
    assert_eq!(
        kubernetes_cost_retention(Some(&pool), PROJECT, &plain, &capped).await?,
        kept(6, 6)
    );
    // A cluster of another project, or no database: the project's.
    assert_eq!(
        kubernetes_cost_retention(
            Some(&pool),
            "22222222-2222-4222-8222-222222222222",
            &own,
            &project_config
        )
        .await?,
        kept(20, 30)
    );
    assert_eq!(
        kubernetes_cost_retention(None, PROJECT, &own, &project_config).await?,
        kept(20, 30)
    );
    // Without the feature, the project's default alone.
    ou_telemetry::retention_edition::install(Some(std::sync::Arc::new(Lapsed)));
    assert_eq!(
        kubernetes_cost_retention(Some(&pool), PROJECT, &own, &project_config).await?,
        kept(20, 20)
    );
    Ok(())
}
