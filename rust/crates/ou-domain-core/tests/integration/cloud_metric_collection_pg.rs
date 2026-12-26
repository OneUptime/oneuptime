//! Live PostgreSQL tests of a cloud resource's `collection` route
//! (`POST /api/cloud-connection/resource-metrics/:cloudResourceId/collection`, #10291, #14927),
//! as Node's `CloudResourceMetrics.collectionOf` answered it: how an Azure resource's metrics
//! were collected - when its connection last read them, and what that read could not read of
//! it, from what the reads keep on the connection (`azureMetricStatus`) - for whoever may read
//! the resource; nothing for another cloud's resource. And what people add to those metrics at
//! the same moment.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const VM: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01";

/// A project, a person of it, and the router.
struct World {
    pool: PgPool,
    app: axum::Router,
    project_id: Uuid,
    jwt: String,
}

/// With a person who may read the project's cloud resources and nothing more: Node answered
/// whoever may read the resource, not only who may edit connections.
async fn world(pool: PgPool) -> Result<World, Box<dyn std::error::Error>> {
    world_of(pool, "ReadCloudResource").await
}

async fn world_of(pool: PgPool, permission: &str) -> Result<World, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let reader_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Collections', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("collections-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
           VALUES ($1, 'reader@collections.test', 'Reader', $2, 1)"#,
    )
    .bind(reader_id)
    .bind(format!("user-{}", reader_id.simple()))
    .execute(&pool)
    .await?;
    let resolver = Arc::new(InMemoryAuthResolver::new("cloud-collection-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        reader_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        reader_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow(permission)],
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: reader_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store,
    ));
    Ok(World {
        pool,
        app: build_router(state),
        project_id,
        jwt,
    })
}

impl World {
    /// An Azure connection of the project, with what its reads kept.
    async fn connection(
        &self,
        provider: &str,
        is_enabled: bool,
        pull_state: Value,
        last_pull_result: Value,
        last_error: Option<&str>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let connection_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
                   "isEnabled", "version", "pullState", "lastPullResult", "lastError",
                   "lastSuccessfulPullAt")
               VALUES ($1, $2, 'Production', $3, '{}', $4, 1, $5, $6, $7,
                   '2026-12-18T10:00:00Z')"#,
        )
        .bind(connection_id)
        .bind(self.project_id)
        .bind(provider)
        .bind(is_enabled)
        .bind(pull_state)
        .bind(last_pull_result)
        .bind(last_error)
        .execute(&self.pool)
        .await?;
        Ok(connection_id)
    }

    /// The virtual machine, found an hour before the connection's last read, linked to it.
    async fn machine(
        &self,
        provider: &str,
        connection_id: Uuid,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let resource_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug",
                   "resourceIdentifier", "cloudProvider", "cloudResourceType", "cloudRegion",
                   "providerResourceId", "telemetryAttributes", "cloudConnectionId", "version",
                   "createdAt")
               VALUES ($1, $2, 'web-01', $3, $4, $5, 'Microsoft.Compute/virtualMachines',
                   'westeurope', $6, $7, $8, 1, '2026-12-18T09:00:00Z')"#,
        )
        .bind(resource_id)
        .bind(self.project_id)
        .bind(format!("cr-{}", resource_id.simple()))
        .bind(format!("vm-{}", resource_id.simple()))
        .bind(provider)
        .bind(VM)
        .bind(json!({ "azuremonitor.resource_id": VM }))
        .bind(connection_id)
        .execute(&self.pool)
        .await?;
        Ok(resource_id)
    }

    /// What the route answers of the resource.
    async fn collection(
        &self,
        resource_id: Uuid,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post(resource_id, "collection", json!({})).await
    }

    /// What one of the resource's routes answers.
    async fn post(
        &self,
        resource_id: Uuid,
        route: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/cloud-connection/resource-metrics/{resource_id}/{route}"
            ))
            .header("cookie", format!("user-token={}", self.jwt))
            .header(HEADER_PROJECT_ID, self.project_id.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, body))
    }
}

fn read(status: &str) -> Value {
    json!({ "status": status, "finishedAt": "2026-12-18T10:05:00.000Z", "warnings": [] })
}

#[tokio::test]
async fn an_azure_machine_s_metrics_a_read_could_not_read_are_said_unsupported_first() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let state = json!({ "azureMetricStatus": { VM.to_lowercase(): { "metrics": {
        "network in total": { "name": "Network In Total", "kind": "throttled",
            "error": "ServerBusy: Too many queries are in flight.",
            "since": "2026-12-18T10:05:00.000Z", "at": "2026-12-18T10:05:00.000Z" },
        "data disk read bytes/sec": { "name": "Data Disk Read Bytes/sec", "kind": "unsupported",
            "error": "Sampling type is not found: Total.",
            "since": "2026-12-18T08:00:00.000Z", "at": "2026-12-18T10:05:00.000Z",
            "until": "2026-12-19T08:00:00.000Z" },
    }}}});
    let connection = w
        .connection("azure", true, state, read("partial"), None)
        .await?;
    let machine = w.machine("azure", connection).await?;
    let (status, body) = w.collection(machine).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "collection": {
            "state": "partial",
            "lastReadAt": "2026-12-18T10:05:00.000Z",
            "metrics": [
                { "name": "Data Disk Read Bytes/sec", "kind": "unsupported",
                  "error": "Sampling type is not found: Total.",
                  "since": "2026-12-18T08:00:00.000Z", "at": "2026-12-18T10:05:00.000Z",
                  "until": "2026-12-19T08:00:00.000Z" },
                { "name": "Network In Total", "kind": "throttled",
                  "error": "ServerBusy: Too many queries are in flight.",
                  "since": "2026-12-18T10:05:00.000Z", "at": "2026-12-18T10:05:00.000Z" },
            ],
        }})
    );
    Ok(())
}

/// Two people add a metric each, and both have read what was added before either is saved: both
/// metrics are added (#19323).
#[tokio::test]
async fn metrics_added_at_the_same_moment_are_all_added() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = world_of(pool, "ProjectOwner").await?;
    let connection = w
        .connection("azure", true, json!({}), read("success"), None)
        .await?;
    let machine = w.machine("azure", connection).await?;
    let names = ["Network In Total", "OS Disk Queue Depth"];
    let add = |name: &str| {
        let metric = json!({ "name": name, "scope": "resource", "aggregation": "Average" });
        w.post(machine, "add", metric)
    };

    // Somebody holds the connection until both wait to save theirs.
    let mut holding = w.pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "CloudConnection" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(connection)
        .execute(&mut *holding)
        .await?;
    let let_go = async {
        let waiting = r#"SELECT count(*) FROM pg_stat_activity
                         WHERE datname = current_database() AND wait_event_type = 'Lock'"#;
        while sqlx::query_scalar::<_, i64>(waiting)
            .fetch_one(&w.pool)
            .await?
            < 2
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        holding.rollback().await
    };
    let both = async { tokio::join!(add(names[0]), add(names[1]), let_go) };
    let (first, second, let_go) = tokio::time::timeout(Duration::from_secs(60), both).await?;
    let_go?;
    let (first, second) = (first?, second?);
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    let stored: Value =
        sqlx::query_scalar(r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(connection)
            .fetch_one(&w.pool)
            .await?;
    let metrics = stored["metrics"].as_array().cloned().unwrap_or_default();
    let mut added: Vec<&str> = metrics.iter().filter_map(|m| m["name"].as_str()).collect();
    added.sort_unstable();
    assert_eq!(added, names);
    Ok(())
}

#[tokio::test]
async fn a_failed_read_says_why_and_the_last_read_that_reached_the_machine() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w
        .connection(
            "azure",
            true,
            json!({}),
            read("failed"),
            Some("Azure refused the client secret: it has expired."),
        )
        .await?;
    let machine = w.machine("azure", connection).await?;
    let (status, body) = w.collection(machine).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "collection": {
            "state": "failed",
            "lastReadAt": "2026-12-18T10:00:00.000Z",
            "error": "Azure refused the client secret: it has expired.",
            "metrics": [],
        }})
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_turned_off_is_off_and_another_cloud_s_resource_says_nothing() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let off = w
        .connection("azure", false, json!({}), read("success"), None)
        .await?;
    let machine = w.machine("azure", off).await?;
    let (status, body) = w.collection(machine).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "collection": { "state": "off", "lastReadAt": null, "metrics": [] } })
    );
    let aws = w
        .connection("aws", true, json!({}), read("success"), None)
        .await?;
    let instance = w.machine("aws", aws).await?;
    let (status, body) = w.collection(instance).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "collection": null }));
    Ok(())
}
