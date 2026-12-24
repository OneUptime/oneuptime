//! A Database Agent and the server, as they meet in production (#14583): the agent's own client
//! registers with a project's ingestion key, is tied to the database server its operator named,
//! asks for the databases that are due there, reads a real PostgreSQL database with its own
//! login, and reports it; the server, as `ou_app::compose` builds it, hands out the work, and
//! records the tables, the check's value and the store's health.

use std::sync::Arc;

use ou_agent::resource_ai::{
    run_data_observability_round, DatabaseAgentCollect, ResourceAiConfig, ResourceAiIngestClient,
};
use ou_app::boot::BootStep;
use ou_config::EnvSource;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use url::Url;
use uuid::Uuid;

use crate::support::{compose, image, Services, TestResult, LIMIT};

pub(crate) const ENCRYPTION_SECRET: &str =
    concat!("data-observability-agent-", "encryption-0123456789");
pub(crate) const CLUSTER_KEY: &str = concat!("data-observability-agent-", "cluster-0123456789");

/// Runs `statements` in one session, so the statistics its writes leave are that session's own.
async fn run_on(pool: &PgPool, statements: &[&str]) -> TestResult {
    let mut session = pool.acquire().await?;
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *session)
            .await?;
    }
    Ok(())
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
    Ok((project, ingestion_key(pool, project).await?))
}

/// An ingestion key of `project` for its agents, in plain text.
pub(crate) async fn ingestion_key(pool: &PgPool, project: Uuid) -> TestResult<String> {
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Agents', $3, $4, 'Server', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
    .bind(ou_crypto::legacy_hash_bare(
        &key.to_lowercase(),
        ENCRYPTION_SECRET,
    ))
    .execute(pool)
    .await?;
    Ok(key)
}

async fn database_server(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                         "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'orders-db', $3, $4, 'postgresql')"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("orders-db-{}", id.simple()))
    .bind(format!(
        "postgresql|orders-{}.example.com:5432",
        id.simple()
    ))
    .execute(pool)
    .await?;
    Ok(id)
}

/// A database of `server` watched by its Database Agent.
async fn watched_database(
    pool: &PgPool,
    project: Uuid,
    server: Uuid,
    database: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                    "isTableHealthEnabled", "tableHealthDatabaseServerId",
                                    "tableHealthDatabaseName")
           VALUES ($1, 1, $2, 'Orders', $3, 'PostgreSQL', true, $4, $5)"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("database:{id}"))
    .bind(server)
    .bind(database)
    .execute(pool)
    .await?;
    Ok(id)
}

pub(crate) async fn serve(
    router: axum::Router,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let serving = tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router).await {
            tracing::error!("the test server stopped: {error}");
        }
    });
    Ok((base, serving))
}

fn agent_env(base: &str, key: &str, server: Uuid, customer: &Url, reads: &str) -> EnvSource {
    let host = customer.host_str().unwrap_or("127.0.0.1");
    let port = customer.port().unwrap_or(5432).to_string();
    let password = customer.password().unwrap_or_default().replace('$', "$$");
    EnvSource::from_pairs([
        ("ONEUPTIME_URL", base.to_string()),
        ("ONEUPTIME_INGESTION_KEY", key.to_string()),
        (
            "ONEUPTIME_AI_AGENT_RESOURCE_TYPE",
            "DatabaseServer".to_string(),
        ),
        ("DATABASE_SERVER_ID", server.to_string()),
        ("DATABASE_SYSTEM", "postgresql".to_string()),
        ("DATABASE_ENDPOINT", format!("{host}:{port}")),
        ("DATABASE_SERVER_ADDRESS", "orders.example.com".to_string()),
        ("DATABASE_SERVER_PORT", "5432".to_string()),
        ("DATABASE_USERNAME", customer.username().to_string()),
        ("DATABASE_PASSWORD", password),
        ("ONEUPTIME_DATA_OBSERVABILITY", reads.to_string()),
    ])
}

fn client_of(config: &ResourceAiConfig) -> TestResult<ResourceAiIngestClient> {
    let http = reqwest::Client::builder().timeout(LIMIT).build()?;
    Ok(ResourceAiIngestClient::new(
        &config.oneuptime_url,
        &config.ingestion_key,
        http,
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_database_agent_reads_the_databases_of_its_server_and_the_server_records_them(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((clickhouse, metrics)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(customer) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    run_on(
        &customer.connect().await?,
        &[
            "CREATE TABLE orders (id SERIAL PRIMARY KEY, email TEXT, placed_at TIMESTAMPTZ)",
            "INSERT INTO orders (email, placed_at) VALUES
               ('a@example.com', '2026-01-01T00:00:00Z'), (NULL, '2026-01-02T00:00:00Z'),
               ('b@example.com', '2026-01-03T00:00:00Z'), (NULL, '2026-01-04T00:00:00Z')",
            // PostgreSQL holds a session's row counts back for up to a second before it adds
            // them to `pg_stat_user_tables`, and ANALYZE sets the count outright: counts added
            // after it would count the four rows twice, so they are added first.
            "SELECT pg_stat_force_next_flush()",
            "ANALYZE orders",
        ],
    )
    .await?;

    let pool = services.db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let files = image()?;
    let env = services.env(&[
        ("HOST", "agents.example.com"),
        ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("CLICKHOUSE_DATABASE", clickhouse.database()),
    ]);
    let ran = BootStep::new("the database migrations", || async {
        Ok("nothing to do".to_string())
    });
    let server = compose(&env, files.path(), vec![ran]).await?;
    server
        .routes
        .mounted_within(LIMIT)
        .await
        .ok_or("the routes were not mounted")?;
    let (base, serving) = serve(server.router.clone()).await?;

    let (project_id, key) = project(&pool).await?;
    let server_id = database_server(&pool, project_id).await?;
    let store_id = watched_database(&pool, project_id, server_id, customer.name()).await?;
    let customer_url = Url::parse(customer.url())?;

    // An agent that was given a database of another project is refused, saying so.
    let (elsewhere, _) = project(&pool).await?;
    let foreign = database_server(&pool, elsewhere).await?;
    let astray = ResourceAiConfig::from_env(
        &agent_env(&base, &key, foreign, &customer_url, "true"),
        None,
    );
    assert!(client_of(&astray)?.register(&astray, &[]).await.is_err());
    let registered: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ResourceAiAgent" WHERE "projectId" = ANY($1)"#)
            .bind(vec![project_id, elsewhere])
            .fetch_one(&pool)
            .await?;
    assert_eq!(registered, 0);

    // One whose owner has not turned reading on is tied to its server, and handed nothing.
    let off = agent_env(&base, &key, server_id, &customer_url, "false");
    let config = ResourceAiConfig::from_env(&off, None);
    assert!(!config.data_observability.is_on);
    let client = client_of(&config)?;
    let answer = client.register(&config, &[]).await?;
    assert_eq!(answer.resource_id, Some(server_id.to_string()));
    let agent_id = answer.agent_id.clone().ok_or("no agent id")?;
    let collect = DatabaseAgentCollect::new(config.data_observability.clone(), &off);
    assert_eq!(
        run_data_observability_round(&client, &agent_id, &collect).await?,
        (0, None)
    );

    // Turned on - the agent restarts with its new environment - it reads the database that is
    // due and reports it.
    let on = agent_env(&base, &key, server_id, &customer_url, "true");
    let config = ResourceAiConfig::from_env(&on, None);
    let client = client_of(&config)?;
    let answer = client
        .register_with_continuity(&config, &[], answer.agent_key.as_deref(), None)
        .await?;
    assert_eq!(answer.agent_id.as_deref(), Some(agent_id.as_str()));
    let posture: Option<Value> =
        sqlx::query_scalar(r#"SELECT "posture" FROM "ResourceAiAgent" WHERE "_id" = $1::uuid"#)
            .bind(&agent_id)
            .fetch_one(&pool)
            .await?;
    let posture = posture.ok_or("the agent's posture was not kept")?;
    assert_eq!(posture["dataObservability"]["isOn"], true, "{posture}");
    assert_eq!(posture["details"]["serverAddress"], "orders.example.com");
    assert!(
        !posture.to_string().contains("127.0.0.1"),
        "the endpoint the agent connects to is never told: {posture}"
    );
    let collect = Arc::new(DatabaseAgentCollect::new(
        config.data_observability.clone(),
        &on,
    ));
    assert_eq!(
        run_data_observability_round(&client, &agent_id, collect.as_ref()).await?,
        (1, None)
    );
    let store = sqlx::query(
        r#"SELECT "tableHealthStatus", "tableHealthMessage", "tableHealthAssetCount", "tableHealthTarget"
           FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (
            store.try_get::<Option<String>, _>("tableHealthStatus")?,
            store.try_get::<Option<i32>, _>("tableHealthAssetCount")?,
        ),
        (Some("Collected".to_string()), Some(1)),
        "{:?}",
        store.try_get::<Option<String>, _>("tableHealthMessage")?
    );
    // Named as the applications that use it name it, never as the agent reaches it.
    let target: Option<Value> = store.try_get("tableHealthTarget")?;
    assert_eq!(
        target,
        Some(
            json!({ "databaseName": customer.name(), "host": "orders.example.com", "port": 5432 })
        )
    );
    let orders = sqlx::query(
        r#"SELECT "_id", "rowCount", "columnCount" FROM "DataAsset"
           WHERE "dataStoreId" = $1 AND "assetKey" = 'public.orders'"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(orders.try_get::<Option<i64>, _>("rowCount")?, Some(4));
    assert_eq!(orders.try_get::<Option<i32>, _>("columnCount")?, Some(3));
    let orders_id: Uuid = orders.try_get("_id")?;

    // Claimed and collected: nothing is due until its next collection.
    assert_eq!(
        run_data_observability_round(&client, &agent_id, collect.as_ref()).await?,
        (0, None)
    );

    // A check due on the table runs on the agent at the store's next collection.
    let check_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "dataStoreId",
                                    "name", "checkType", "columnName")
           VALUES ($1, 1, $2, $3, $4, 'emails', 'Null Percent', 'email')"#,
    )
    .bind(check_id)
    .bind(project_id)
    .bind(orders_id)
    .bind(store_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = NULL WHERE "_id" = $1"#)
        .bind(store_id)
        .execute(&pool)
        .await?;
    assert_eq!(
        run_data_observability_round(&client, &agent_id, collect.as_ref()).await?,
        (1, None)
    );
    let check: (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastValue"::text FROM "DataCheck" WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(check, (Some("Ran".to_string()), Some("50".to_string())));
    let values: Vec<Value> = metrics
        .query_json_rows(&format!(
            "SELECT value FROM MetricItemV3 WHERE projectId = '{project_id}' AND name = 'oneuptime.data.check.value'"
        ))
        .await?;
    assert_eq!(values.len(), 1, "{values:?}");

    // A database of the server the agent cannot read says why on its page, with no password.
    let missing = watched_database(&pool, project_id, server_id, "no_such_database").await?;
    assert_eq!(
        run_data_observability_round(&client, &agent_id, collect.as_ref()).await?,
        (1, None)
    );
    let failed: (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "tableHealthStatus", "tableHealthMessage" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(missing)
    .fetch_one(&pool)
    .await?;
    assert_eq!(failed.0.as_deref(), Some("Failed"));
    assert!(
        failed
            .1
            .as_deref()
            .is_some_and(|message| message.contains("no_such_database")),
        "{failed:?}"
    );
    serving.abort();
    Ok(())
}
