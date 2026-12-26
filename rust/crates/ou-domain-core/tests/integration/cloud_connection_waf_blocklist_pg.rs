//! A cloud connection that enforces the project's blocklist in a cloud WAF, through `PgService` and
//! the server's hooks on the test PostgreSQL: it keeps the setting that lets it block addresses -
//! not turned off, and on AWS not moved from adding OneUptime's rule itself - and stays, until each
//! WAF is removed from the Blocklist page; one that enforces it nowhere changes and goes freely.
//! Node's `CloudConnectionService` is the reference.

use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::register_model_hooks;
use ou_model_hooks::resource_rules::testing::seed;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "cloud-connection-waf-blocklist-test-secret-012".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn connections() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("CloudConnection")
        .ok_or_else(|| "no CloudConnection table".into())
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

/// A project, on a database whose worker queue is there for what a connection's writes queue.
async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Connections', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("connections-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

/// `count` cloud WAFs that enforce `project`'s blocklist through `connection`.
async fn seed_wafs(pool: &PgPool, project: Uuid, connection: Uuid, count: i32) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" ("_id", "version", "projectId", "cloudConnectionId", "cloudProvider", "wafId", "name", "clientAddress", "status", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, $2, 'aws', 'waf-' || gen_random_uuid(), 'waf-' || n, 'SourceIp', 'Active', NOW(), NOW() FROM generate_series(1, $3) AS n"#,
    )
    .bind(project)
    .bind(connection)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// What the connection's WAF blocklist setting is, as stored.
async fn setting(pool: &PgPool, connection: Uuid) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "config"->>'wafBlocklist' FROM "CloudConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection)
    .fetch_optional(pool)
    .await?
    .flatten())
}

#[tokio::test]
async fn a_connection_that_enforces_the_blocklist_keeps_its_setting_and_stays() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = connections()?;
    let root = InteractionProps::root();
    let create = |data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        service.create(table, data, &root, Vec::new())
    };
    let id_of = |created: &ou_db_pg::CreateResult| {
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or("no id")
    };
    // A form sends all settings of a connection.
    let role = |waf_blocklist: &str| json!({ "roleArn": "arn:aws:iam::111111111111:role/OneUptime", "wafBlocklist": waf_blocklist });
    let app_id = Uuid::new_v4();
    let app = |waf_blocklist: &str| json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": app_id, "wafBlocklist": waf_blocklist });
    let aws = id_of(
        &create(json!({
            "name": "Prod AWS",
            "provider": "aws",
            "config": role("rule"),
            "secrets": {},
        }))
        .await?,
    )?;
    let azure = id_of(
        &create(json!({
            "name": "Prod Azure",
            "provider": "azure",
            "config": app("rule"),
            "secrets": { "clientSecret": "s3cret" },
        }))
        .await?,
    )?;
    let set = |id: Uuid, config: Value| {
        let change = record(json!({ "config": config }));
        service.update_by(table, UpdateBy::by_id(id, change, root.clone()))
    };
    let delete = |id: Uuid| service.delete_by(table, DeleteBy::by_id(id, root.clone()));

    // A web ACL enforces the blocklist through the AWS connection: it keeps its setting.
    seed_wafs(&pool, project, aws, 1).await?;
    assert_eq!(
        refusal(set(aws, role("off")).await),
        "This connection enforces your blocklist in a web ACL. Remove the web ACL under Cloud WAFs on the Blocklist page first, so OneUptime takes its rule out of it, then turn off Block addresses in AWS WAF."
    );
    assert_eq!(
        refusal(set(aws, role("code")).await),
        "This connection enforces your blocklist in a web ACL. Remove the web ACL under Cloud WAFs on the Blocklist page first, so OneUptime takes its rule out of it, then pick \"On, and I add the rule in code\"."
    );
    seed_wafs(&pool, project, aws, 1).await?;
    assert_eq!(
        refusal(delete(aws).await),
        "This connection enforces your blocklist in 2 web ACLs. Remove them under Cloud WAFs on the Blocklist page first, so OneUptime takes its rule out of each, then delete this connection."
    );
    assert_eq!(setting(&pool, aws).await?.as_deref(), Some("rule"));

    // An Azure connection's are WAF policies; what keeps it on is saved.
    seed_wafs(&pool, project, azure, 1).await?;
    assert_eq!(
        refusal(set(azure, app("off")).await),
        "This connection enforces your blocklist in a WAF policy. Remove it under Cloud WAFs on the Blocklist page first, so OneUptime takes its rules out of it, then turn off Block addresses in Azure WAF."
    );
    assert_eq!(
        refusal(delete(azure).await),
        "This connection enforces your blocklist in a WAF policy. Remove it under Cloud WAFs on the Blocklist page first, so OneUptime takes its rules out of it, then delete this connection."
    );
    set(azure, app("rule")).await?;
    assert_eq!(setting(&pool, azure).await?.as_deref(), Some("rule"));

    // Once its WAFs are removed, the setting changes and the connection goes.
    sqlx::query(r#"DELETE FROM "SecurityBlockCloudWaf" WHERE "projectId" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    set(aws, role("code")).await?;
    // Moving from code to rule keeps the blocklist on, so a web ACL does not stand in its way.
    seed_wafs(&pool, project, aws, 1).await?;
    set(aws, role("rule")).await?;
    assert_eq!(setting(&pool, aws).await?.as_deref(), Some("rule"));
    sqlx::query(r#"DELETE FROM "SecurityBlockCloudWaf" WHERE "projectId" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    set(aws, role("off")).await?;
    assert_eq!(setting(&pool, aws).await?.as_deref(), Some("off"));

    // Its accounts keep when it went: the days until their resources are archived count from
    // then (#18849).
    let account = json!({
        "name": "Prod", "provider": "aws", "accountId": "111111111111", "cloudConnectionId": aws,
        "updatedAt": "2026-01-01T00:00:00Z",
    });
    seed(&pool, &project.to_string(), "CloudAccount", account).await?;
    delete(aws).await?;
    assert_eq!(setting(&pool, aws).await?, None);
    let went: (Option<Uuid>, bool) = sqlx::query_as(
        r#"SELECT "cloudConnectionId", "updatedAt" > now() - interval '1 minute'
           FROM "CloudAccount" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(went, (None, true));
    Ok(())
}
