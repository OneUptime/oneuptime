//! Which resource an AI agent on a host, a database or a platform serves, against a real
//! PostgreSQL (Node's `resolveResource` and `resolveDatabaseServerId`): the row OneUptime has of
//! it, found by what the agent calls it, or added when it has none; and for a Database Agent the
//! database whose id it was given, or whose endpoint it names. An agent whose resource cannot be
//! named so is refused, and told what to set.

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_runbook::pg_store::{database_endpoint_of_identity, deterministic_resource_uuid};
use ou_runbook::{
    DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore, ServerSecurityConfig,
};
use ou_telemetry::discovery::DiscoveredResource;
use ou_telemetry::service_resolution::{
    NonServiceResourceKind as Kind, PgTelemetryServiceStore, TelemetryServiceStore,
};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ENCRYPTION_SECRET: &str = "resource-ai-agent-resource-encryption-secret";

#[test]
fn a_database_is_named_by_the_endpoint_its_telemetry_names() {
    for (identity, endpoint) in [
        (
            "postgresql|Orders.Example.com",
            Some("orders.example.com:5432"),
        ),
        (
            "mysql|orders.example.com:3307",
            Some("orders.example.com:3307"),
        ),
        ("redis|[FE80::1]:6380", Some("[fe80::1]:6380")),
        ("redis|fe80::1", Some("[fe80::1]:6379")),
        (
            "cockroachdb|orders.example.com.",
            Some("orders.example.com"),
        ),
        ("postgresql|orders.example.com:0", None),
        ("postgresql|orders.example.com:http", None),
        ("postgresql|", None),
        ("postgresql|a|b", None),
        ("orders.example.com", None),
    ] {
        assert_eq!(
            database_endpoint_of_identity(identity).as_deref(),
            endpoint,
            "{identity}"
        );
    }
}

struct Server {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    router: Router,
    project: Uuid,
    key: String,
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let store = Arc::new(
            PgRunbookStore::new(pool.clone()).with_encryption_secrets(ENCRYPTION_SECRET, None),
        );
        let router = PgRunbookServerState::with_store(
            store,
            Arc::new(DefaultWorkerStepExecutor::default()),
            ServerSecurityConfig::default(),
            None,
            None,
            format!("resource-ai-agent-{}:", Uuid::new_v4().simple()),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .router();
        let (project, key) = project(&pool).await?;
        Ok(Some(Self {
            _db: db,
            pool,
            router,
            project,
            key,
        }))
    }

    async fn post(&self, uri: &str, body: Value) -> TestResult<(StatusCode, Value)> {
        let response = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .header("x-oneuptime-token", &self.key)
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn register(&self, body: Value) -> TestResult<(StatusCode, Value)> {
        self.post("/resource-ai-agent-ingest/register", body).await
    }

    async fn agent(&self, id: &Value) -> TestResult<(Uuid, Option<Value>)> {
        Ok(sqlx::query_as(
            r#"SELECT "resourceId", "posture" FROM "ResourceAiAgent" WHERE "_id" = $1::uuid"#,
        )
        .bind(id.as_str())
        .fetch_one(&self.pool)
        .await?)
    }

    /// The rows of `table`: each with its name, and whether it is marked as seen.
    async fn rows(&self, table: &str) -> TestResult<Vec<(Uuid, String, bool)>> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "_id", "name", "otelCollectorStatus" IS NOT DISTINCT FROM 'connected'
               FROM "{table}" WHERE "projectId" = $1"#
        )))
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Leaves an agent of the host `named` as an older server did, which had not seen its host.
    async fn forgets_the_host(&self, agent: &Value, named: &str) -> TestResult {
        sqlx::query(r#"DELETE FROM "Host" WHERE "projectId" = $1"#)
            .bind(self.project)
            .execute(&self.pool)
            .await?;
        sqlx::query(r#"UPDATE "ResourceAiAgent" SET "resourceId" = $2 WHERE "_id" = $1::uuid"#)
            .bind(agent["agentId"].as_str())
            .bind(deterministic_resource_uuid(self.project, "Host", named))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn database(&self, project: Uuid, endpoint: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                             "databaseIdentifier", "dbSystem")
               VALUES ($1, 1, $2, 'orders', $3, $3, 'postgresql')"#,
        )
        .bind(id)
        .bind(project)
        .bind(format!("orders-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "version", "projectId",
                                                     "databaseServerId", "endpoint", "source")
               VALUES ($1, 1, $2, $3, $4, 'trace')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(id)
        .bind(endpoint)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
}

/// A project with an ingestion key, the key in plain text.
async fn project(pool: &PgPool) -> TestResult<(Uuid, String)> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{}", project.simple()))
    .execute(pool)
    .await?;
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Agents', $3, $4, 'Server', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(encrypt(&key, ENCRYPTION_SECRET))
    .bind(legacy_hash_bare(&key.to_lowercase(), ENCRYPTION_SECRET))
    .execute(pool)
    .await?;
    Ok((project, key))
}

#[tokio::test]
async fn an_agent_adds_the_resource_oneuptime_does_not_have() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let telemetry = PgTelemetryServiceStore::new(server.pool.clone());
    let pool_id = "613F541C-4BED-FC77-7CA8-2DB6B68F079C";
    for (kind, table, identity, name) in [
        (Kind::Host, "Host", "Web-01", "web-01"),
        (Kind::DockerHost, "DockerHost", "Web-01", "web-01"),
        (Kind::PodmanHost, "PodmanHost", "Web-01", "web-01"),
        (
            Kind::DockerSwarmCluster,
            "DockerSwarmCluster",
            "Shop",
            "Shop",
        ),
        (Kind::ProxmoxCluster, "ProxmoxCluster", "Shop", "Shop"),
        (Kind::VMwareVCenter, "VMwareVCenter", "Shop", "Shop"),
        (Kind::CephCluster, "CephCluster", "Shop", "Shop"),
        (Kind::OpenStackCloud, "OpenStackCloud", "Shop", "Shop"),
        (Kind::XcpNgPool, "XcpNgPool", pool_id, "Pool 613f541c"),
    ] {
        let named = json!({ "resourceType": table, "resourceIdentifier": identity });
        let (status, agent) = server.register(named.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{table}: {agent}");
        let rows = server.rows(table).await?;
        let [(id, called, is_seen)] = &rows[..] else {
            return Err(format!("{table}: {rows:?}").into());
        };
        assert_eq!(agent["resourceId"], json!(id), "{table}");
        assert_eq!(called, name, "{table}");
        // Its agent registered: that is no sign of its collector.
        assert!(!is_seen, "{table}");
        let added: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}Feed" WHERE "projectId" = $1
               AND "feedInfoInMarkdown" LIKE '%was created automatically by OneUptime%'"#
        )))
        .bind(server.project)
        .fetch_one(&server.pool)
        .await?;
        assert_eq!(added, 1, "{table}");

        // The same one when the agent starts again, and for the telemetry of its collector.
        let mut again = named;
        again["previousAgentKey"] = agent["agentKey"].clone();
        let (status, restarted) = server.register(again).await?;
        assert_eq!(status, StatusCode::OK, "{table}: {restarted}");
        assert_eq!(restarted["agentId"], agent["agentId"], "{table}");
        assert_eq!(restarted["resourceId"], agent["resourceId"], "{table}");
        let reported = DiscoveredResource::new(kind, identity.to_lowercase());
        let found = telemetry
            .find_or_create_resource(&server.project.to_string(), &reported)
            .await?;
        let found = found.ok_or("the telemetry has no resource")?.service_id;
        assert_eq!(found, id.to_string(), "{table}");
        assert_eq!(server.rows(table).await?.len(), 1, "{table}");
    }
    Ok(())
}

#[tokio::test]
async fn a_database_agent_adds_the_database_its_address_names() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    // By its identity, or by its settings when somebody gave it a name.
    let settings = json!({ "details": {
        "databaseSystem": "mysql", "serverAddress": "payments.example.com", "serverPort": 3307,
    }});
    for (identity, posture, endpoint) in [
        (
            "postgresql|Orders.example.com",
            Value::Null,
            "orders.example.com:5432",
        ),
        ("Payments", settings, "payments.example.com:3307"),
    ] {
        let named = json!({
            "resourceType": "DatabaseServer",
            "resourceIdentifier": identity,
            "posture": posture,
        });
        let (status, agent) = server.register(named.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{identity}: {agent}");
        let owner: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT ds."_id", ds."otelCollectorStatus" IS NOT NULL
                            OR ds."collectorLastSeenAt" IS NOT NULL
               FROM "DatabaseServer" ds
               JOIN "DatabaseServerEndpoint" de ON de."databaseServerId" = ds."_id"
               WHERE ds."projectId" = $1 AND de."endpoint" = $2"#,
        )
        .bind(server.project)
        .bind(endpoint)
        .fetch_all(&server.pool)
        .await?;
        let [(id, is_seen)] = owner[..] else {
            return Err(format!("{identity}: {owner:?}").into());
        };
        assert_eq!(agent["resourceId"], json!(id), "{identity}");
        assert!(!is_seen, "{identity}: no collector was heard");
        let says: String = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "DatabaseServerFeed"
               WHERE "databaseServerId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerCreated'"#,
        )
        .bind(id)
        .fetch_one(&server.pool)
        .await?;
        let how = format!("was created automatically when its AI agent connected for {endpoint}.");
        assert!(says.ends_with(&how), "{says}");

        let mut again = named;
        again["previousAgentKey"] = agent["agentKey"].clone();
        let (status, restarted) = server.register(again).await?;
        assert_eq!(status, StatusCode::OK, "{identity}: {restarted}");
        assert_eq!(restarted["agentId"], agent["agentId"], "{identity}");
        assert_eq!(restarted["resourceId"], agent["resourceId"], "{identity}");
    }
    assert_eq!(server.rows("DatabaseServer").await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_agent_whose_resource_cannot_be_named_is_refused_and_told_what_to_set() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let long = |length: usize| "n".repeat(length);
    let host = |name: Value| json!({ "resourceType": "Host", "resourceIdentifier": name });
    let database =
        |name: &str| json!({ "resourceType": "DatabaseServer", "resourceIdentifier": name });
    let mut given = database("postgresql|orders.example.com");
    given["resourceId"] = json!("orders");
    let (identifier, nowhere) = ("resource_identifier_invalid", "resource_not_found");
    for (agent, reason, says) in [
        (
            host(json!(" ")),
            identifier,
            "did not say which host it serves. Set HOST_NAME",
        ),
        (
            host(json!(long(101))),
            identifier,
            "101 characters long; the limit is 100",
        ),
        (
            database(&long(501)),
            identifier,
            "501 characters long; the limit is 500",
        ),
        (
            json!({ "resourceType": "XcpNgPool", "resourceIdentifier": "rack-1" }),
            identifier,
            "\"rack-1\", which is not a pool's UUID. Set XCP_NG_POOL_ID",
        ),
        (
            database("Orders"),
            identifier,
            "names neither a database id nor an endpoint",
        ),
        (
            database("postgresql|localhost"),
            nowhere,
            "Set DATABASE_SERVER_ADDRESS",
        ),
        (
            database("postgresql|10.1.2.3"),
            nowhere,
            "No database in this project owns 10.1.2.3:5432",
        ),
        (
            given,
            nowhere,
            "\"orders\" is not a database in this project",
        ),
    ] {
        let (status, refused) = server.register(agent.clone()).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{agent}: {refused}");
        assert_eq!(refused["reason"], json!(reason), "{agent}: {refused}");
        let message = refused["message"].as_str().ok_or("no message")?;
        assert!(message.contains(says), "{agent}: {message}");
    }
    for table in ["Host", "XcpNgPool", "DatabaseServer"] {
        assert_eq!(server.rows(table).await?, [], "{table}");
    }
    let agents: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ResourceAiAgent""#)
        .fetch_one(&server.pool)
        .await?;
    assert_eq!(agents, 0);

    // A database at an address of one network only is served once somebody added it.
    let id = server.database(server.project, "10.1.2.3:5432").await?;
    let (status, agent) = server.register(database("postgresql|10.1.2.3")).await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    assert_eq!(agent["resourceId"], json!(id));
    Ok(())
}

#[tokio::test]
async fn a_long_version_of_an_agent_is_kept_cut() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let version = "18.8.0-".repeat(30);
    for (ingress, table) in [
        ("kubernetes-ai-agent-ingest", "KubernetesAiAgent"),
        ("resource-ai-agent-ingest", "ResourceAiAgent"),
    ] {
        let agent = json!({
            "clusterName": "shop",
            "resourceType": "Host",
            "resourceIdentifier": "web-01",
            "agentVersion": version,
        });
        let (status, answer) = server.post(&format!("/{ingress}/register"), agent).await?;
        assert_eq!(status, StatusCode::OK, "{table}: {answer}");
        let kept: Option<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "agentVersion" FROM "{table}""#
        )))
        .fetch_one(&server.pool)
        .await?;
        assert_eq!(kept.as_deref(), version.get(..100), "{table}");
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_that_registered_before_its_host_was_seen_is_tied_to_it_at_a_heartbeat(
) -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let (status, agent) = server
        .register(json!({
            "resourceType": "Host",
            "resourceIdentifier": "Web-01",
            "posture": { "allowWrites": "yes", "agentVersion": " 18.8.0 ", "resourceType": "Project" },
        }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    server.forgets_the_host(&agent, "Web-01").await?;
    let (_, posture) = server.agent(&agent["agentId"]).await?;
    // Kept as it reads, never as it was sent.
    let posture = posture.ok_or("the agent's posture was not kept")?;
    assert_eq!(posture["allowWrites"], json!(false), "{posture}");
    assert_eq!(posture["agentVersion"], json!("18.8.0"), "{posture}");
    assert_eq!(posture["resourceType"], json!("Host"), "{posture}");

    let host = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'web-01', $3, 'web-01')"#,
    )
    .bind(host)
    .bind(server.project)
    .bind(format!("web-01-{}", host.simple()))
    .execute(&server.pool)
    .await?;
    let heartbeat = json!({ "agentId": agent["agentId"], "agentKey": agent["agentKey"] });
    let (status, answer) = server
        .post("/resource-ai-agent-ingest/heartbeat", heartbeat)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Tied to its host, and what it said at registration stays: the heartbeat said nothing.
    assert_eq!(
        server.agent(&agent["agentId"]).await?,
        (host, Some(posture))
    );

    // Or when it registers again: its host is added then.
    server.forgets_the_host(&agent, "Web-01").await?;
    let (status, again) = server
        .register(json!({
            "resourceType": "Host",
            "resourceIdentifier": "Web-01",
            "previousAgentKey": agent["agentKey"],
        }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["agentId"], agent["agentId"]);
    let hosts = server.rows("Host").await?;
    let [(host, ..)] = &hosts[..] else {
        return Err(format!("{hosts:?}").into());
    };
    assert_eq!(server.agent(&agent["agentId"]).await?.0, *host);
    Ok(())
}

#[tokio::test]
async fn a_database_agent_serves_the_database_it_was_given_or_whose_endpoint_it_names() -> TestResult
{
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let orders = server
        .database(server.project, "orders.example.com:5432")
        .await?;
    let named = json!({
        "resourceType": "DatabaseServer",
        "resourceIdentifier": "postgresql|Orders.example.com",
    });
    let (status, by_endpoint) = server.register(named).await?;
    assert_eq!(status, StatusCode::OK, "{by_endpoint}");
    assert_eq!(by_endpoint["resourceId"], json!(orders));

    // The same database, given by its id: the same agent, as a database has one.
    let given = |id: Uuid, key: &Value| {
        json!({
            "resourceType": "DatabaseServer",
            "resourceIdentifier": id.to_string(),
            "previousAgentKey": key,
        })
    };
    let (status, by_id) = server
        .register(given(orders, &by_endpoint["agentKey"]))
        .await?;
    assert_eq!(status, StatusCode::OK, "{by_id}");
    assert_eq!(by_id["agentId"], by_endpoint["agentId"]);
    assert_eq!(by_id["resourceId"], json!(orders));

    // One that is not the project's is refused, and no agent is made of it.
    let (elsewhere, _) = project(&server.pool).await?;
    let foreign = server
        .database(elsewhere, "payments.example.com:5432")
        .await?;
    let (status, refused) = server.register(given(foreign, &Value::Null)).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["reason"], json!("resource_not_found"));
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|message| message.contains("is not a database in this project")),
        "{refused}"
    );
    let agents: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ResourceAiAgent""#)
        .fetch_one(&server.pool)
        .await?;
    assert_eq!(agents, 1);
    Ok(())
}
