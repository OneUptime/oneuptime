//! `SecurityEventConnection` through `PgService` and its hooks on the test PostgreSQL, as the
//! Dashboard's form saves, edits and deletes one: settings held to the product's catalog entry,
//! its own rules and the addresses the server may reach, credentials merged on an edit, the
//! product fixed, settings changed one connection at a time, a blocking connection's blocklist
//! reconciled, a Cloudflare connection that blocks kept until blocking is off and taken away, and
//! an AWS connection that signs in as the server saved only where its operator lets it.
//! Node's `SecurityEventConnectionService` is the reference.

use ou_config::EnvSource;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::security_event_connection::{
    SecurityEventConnectionHooks, ALERTING_ONLY_REFUSED, ONE_CONNECTION_AT_A_TIME, PROVIDER_FIXED,
};
use ou_domain_platform::security_data_hooks::SecurityDataHookDeps;
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use ou_security_connectors::transport::GuardedTransport;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ENCRYPTION_SECRET: &str = "connection-hooks-test-encryption-secret-0123456789";
const CLIENT_ID: &str = "0123456789abcdef0123456789abcdef";
const CASE_SEVERITY_REFUSED: &str =
    "Open Cases From Severity must be Low, Medium, High or Critical. Leave it empty to open no cases.";

/// The service with the connection's hooks, on a self-hosted server.
fn service(pool: &PgPool) -> TestResult<PgService> {
    service_of(pool, &[])
}

/// The same, on a server set up as `env` says.
fn service_of(pool: &PgPool, env: &[(&str, &str)]) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "SecurityEventConnection",
        Arc::new(
            SecurityEventConnectionHooks::new(SecurityDataHookDeps::new(Some(pool.clone()), None))
                .with_transport(Arc::new(GuardedTransport::new(false, "OneUptime")))
                .with_env(Arc::new(EnvSource::from_pairs(env.iter().copied()))),
        ),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn connections() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityEventConnection")
        .ok_or_else(|| "no SecurityEventConnection table".into())
}

/// A project, on a database whose worker queue is there to take the blocklist's reconciles.
async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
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

/// A Security Admin of `project`, signed in.
fn security_admin(project: Uuid) -> InteractionProps {
    let project = project.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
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

/// A CrowdStrike Falcon connection of `project`, as the create form sends it.
fn falcon(project: Uuid, config: Value, secrets: Value) -> Map<String, Value> {
    record(json!({
        "projectId": project.to_string(),
        "name": format!("Falcon {}", Uuid::new_v4().simple()),
        "provider": "crowdstrike-falcon",
        "config": config,
        "secrets": secrets.to_string(),
    }))
}

fn id_of(created: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no id".into())
}

/// A connection's configuration, credentials as the column holds them, and poll interval.
async fn stored(pool: &PgPool, id: Uuid) -> TestResult<(Value, String, i32)> {
    Ok(sqlx::query_as(
        r#"SELECT "config", "secrets", "pollIntervalInMinutes" FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// The credentials a connection holds, as OneUptime reads them back.
async fn secrets_of(service: &PgService, id: Uuid) -> TestResult<Value> {
    let row = service
        .find_one_by_id(
            connections()?,
            id,
            Some(&record(json!({ "_id": true, "secrets": true }))),
            &InteractionProps::root(),
        )
        .await?
        .ok_or("no connection")?;
    let text = row
        .get("secrets")
        .and_then(Value::as_str)
        .ok_or("no secrets")?;
    Ok(serde_json::from_str(text)?)
}

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityEventConnection" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

/// The reconciles of the project's blocklist queued on the worker queue, taken off it.
async fn reconciles_queued(pool: &PgPool, project: Uuid) -> TestResult<usize> {
    let jobs: Vec<Value> = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "waiting_dedup_key" = $1 RETURNING "payload""#,
    )
    .bind(format!("security-blocklist-reconcile-{project}"))
    .fetch_all(pool)
    .await?;
    assert!(jobs
        .iter()
        .all(|job| job["jobName"] == "SecurityBlocklist:ReconcileProject"));
    Ok(jobs.len())
}

#[tokio::test]
async fn a_connection_is_saved_as_its_product_takes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = connections()?;
    let admin = security_admin(project);

    // A Falcon connection that blocks: the product's poll interval, the secret encrypted, and the
    // project's blocklist reconciled at once.
    let created = service
        .create(
            table,
            falcon(
                project,
                json!({ "clientId": CLIENT_ID, "cloud": "eu-1", "blockIndicators": true }),
                json!({ "clientSecret": "falcon-secret" }),
            ),
            &admin,
            Vec::new(),
        )
        .await?;
    let id = id_of(&created)?;
    let (config, secrets, interval) = stored(&pool, id).await?;
    assert_eq!(
        config,
        json!({ "clientId": CLIENT_ID, "cloud": "eu-1", "blockIndicators": true })
    );
    assert!(!secrets.contains("falcon-secret"), "{secrets}");
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "clientSecret": "falcon-secret" })
    );
    assert_eq!(interval, 5);
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    // One that does not block reconciles nothing; a poll interval given is kept.
    let mut data = falcon(
        project,
        json!({ "clientId": CLIENT_ID, "cloud": "us-2" }),
        json!({ "clientSecret": "s" }),
    );
    data.insert("pollIntervalInMinutes".to_string(), json!(30));
    let quiet = id_of(&service.create(table, data, &admin, Vec::new()).await?)?;
    assert_eq!(stored(&pool, quiet).await?.2, 30);
    assert_eq!(reconciles_queued(&pool, project).await?, 0);

    // What a save refuses, in Node's words, stores nothing.
    let with = |key: &str, value: Value| {
        let mut data = falcon(
            project,
            json!({ "clientId": CLIENT_ID, "cloud": "us-1" }),
            json!({ "clientSecret": "s" }),
        );
        data.insert(key.to_string(), value);
        data
    };
    for (data, words) in [
        (with("provider", json!("carrier-pigeon")), "Provider must be one of the supported security event connectors."),
        (with("pollIntervalInMinutes", json!(0)), "Poll interval must be a whole number of minutes between 1 and 1440."),
        (with("pollIntervalInMinutes", json!(2.5)), "Poll interval must be a whole number of minutes between 1 and 1440."),
        (with("alertingOnly", json!(null)), ALERTING_ONLY_REFUSED),
        (with("alertingOnly", json!("some")), "alertingOnly must be true or false."),
        (with("caseMinimumSeverity", json!("P1")), CASE_SEVERITY_REFUSED),
        (with("caseMinimumSeverity", json!("Unknown")), CASE_SEVERITY_REFUSED),
        (with("config", json!("[1]")), "Configuration must be a JSON object."),
        (falcon(project, json!({ "clientId": CLIENT_ID, "cloud": "us-1" }), json!({})), "Client secret is required for CrowdStrike Falcon."),
        (falcon(project, json!({ "clientId": CLIENT_ID, "cloud": "mars-1" }), json!({ "clientSecret": "s" })), "Falcon cloud must be one of: us-1, us-2, eu-1, us-gov-1."),
        (falcon(project, json!({ "clientId": CLIENT_ID, "cloud": "us-1", "region": "x" }), json!({ "clientSecret": "s" })), "Configuration contains an unknown setting \"region\" for CrowdStrike Falcon."),
        (falcon(project, json!({ "clientId": "short", "cloud": "us-1" }), json!({ "clientSecret": "s" })), "Client ID must be the Falcon API client ID shown under API clients and keys in the Falcon console."),
        (
            record(json!({
                "projectId": project.to_string(),
                "name": "Kibana",
                "provider": "elastic-security",
                "config": { "kibanaUrl": "https://127.0.0.1:5601" },
                "secrets": json!({ "apiKey": "k" }).to_string(),
            })),
            "Data source host 127.0.0.1 is not allowed: loopback address.",
        ),
    ] {
        let refused = service.create(table, data, &admin, Vec::new()).await;
        assert_eq!(refusal(refused), words);
    }
    assert_eq!(count(&pool, project).await?, 2);
    Ok(())
}

/// The severity that opens cases was any text, and one OneUptime does not know opened none
/// (#20552).
#[tokio::test]
async fn cases_open_from_one_of_four_severities_or_from_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = connections()?;
    let admin = security_admin(project);
    let mut data = falcon(
        project,
        json!({ "clientId": CLIENT_ID, "cloud": "us-1" }),
        json!({ "clientSecret": "s" }),
    );
    data.insert("caseMinimumSeverity".to_string(), json!(" critical "));
    let id = id_of(&service.create(table, data, &admin, Vec::new()).await?)?;
    let opens_from = || {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "caseMinimumSeverity" FROM "SecurityEventConnection" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
    };
    assert_eq!(opens_from().await?.as_deref(), Some("Critical"));

    let update = |severity: Value| {
        let change = record(json!({ "caseMinimumSeverity": severity }));
        service.update_one_by_id(table, id, change, None, &admin)
    };
    update(json!("MEDIUM")).await?;
    assert_eq!(opens_from().await?.as_deref(), Some("Medium"));
    for unknown in ["Major", "Fatal", "Never"] {
        assert_eq!(
            refusal(update(json!(unknown)).await),
            CASE_SEVERITY_REFUSED,
            "{unknown}"
        );
    }
    assert_eq!(opens_from().await?.as_deref(), Some("Medium"));
    for none in [json!(""), Value::Null] {
        update(none.clone()).await?;
        assert_eq!(json!(opens_from().await?), none);
    }
    Ok(())
}

#[tokio::test]
async fn an_edit_merges_credentials_holds_the_product_and_one_connection_at_a_time() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = connections()?;
    let admin = security_admin(project);
    let id = id_of(
        &service
            .create(
                table,
                falcon(
                    project,
                    json!({ "clientId": CLIENT_ID, "cloud": "us-1", "blockIndicators": true }),
                    json!({ "clientSecret": "stored-secret" }),
                ),
                &admin,
                Vec::new(),
            )
            .await?,
    )?;
    reconciles_queued(&pool, project).await?;
    let update = |data: Value| service.update_one_by_id(table, id, record(data), None, &admin);

    // A secret left blank is kept; the configuration sent replaces the stored one whole, and a
    // connection that stops blocking has its blocklist reconciled.
    update(json!({
        "config": { "clientId": CLIENT_ID, "cloud": "us-1" },
        "secrets": json!({ "clientSecret": "" }).to_string(),
    }))
    .await?;
    assert_eq!(
        stored(&pool, id).await?.0,
        json!({ "clientId": CLIENT_ID, "cloud": "us-1" })
    );
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "clientSecret": "stored-secret" })
    );
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    update(json!({ "secrets": json!({ "clientSecret": "another-secret" }).to_string() })).await?;
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "clientSecret": "another-secret" })
    );
    // Another cloud is another address: the secret goes only to the one it was entered for.
    let elsewhere = json!({ "clientId": CLIENT_ID, "cloud": "us-2" });
    assert_eq!(
        refusal(update(json!({ "config": elsewhere, "secrets": "{}" })).await),
        "Enter the client secret again: a saved client secret is only sent to the address it was entered for."
    );
    update(json!({
        "config": elsewhere,
        "secrets": json!({ "clientSecret": "new-secret" }).to_string(),
    }))
    .await?;
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "clientSecret": "new-secret" })
    );
    // A connection that never blocked reconciles nothing.
    assert_eq!(reconciles_queued(&pool, project).await?, 0);
    // Turning one off, or how often it polls, needs no secret.
    update(json!({ "isEnabled": false, "pollIntervalInMinutes": 60, "alertingOnly": false }))
        .await?;

    // What an edit refuses changes nothing.
    for (data, words) in [
        (
            json!({ "secrets": json!({ "clientSecret": null }).to_string() }),
            "Client secret is required for CrowdStrike Falcon.",
        ),
        (json!({ "provider": "okta-system-log" }), PROVIDER_FIXED),
        (json!({ "provider": "crowdstrike-falcon" }), PROVIDER_FIXED),
        (
            json!({ "pollIntervalInMinutes": 1441 }),
            "Poll interval must be a whole number of minutes between 1 and 1440.",
        ),
        (json!({ "alertingOnly": null }), ALERTING_ONLY_REFUSED),
        (
            json!({ "config": { "clientId": CLIENT_ID, "cloud": "nowhere" } }),
            "Falcon cloud must be one of: us-1, us-2, eu-1, us-gov-1.",
        ),
    ] {
        assert_eq!(refusal(update(data.clone()).await), words, "{data}");
    }
    assert_eq!(
        stored(&pool, id).await?.0,
        json!({ "clientId": CLIENT_ID, "cloud": "us-2" })
    );
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "clientSecret": "new-secret" })
    );

    // Settings are changed one connection at a time; anything else may be changed for many.
    let by_project = |data: Value| {
        service.update_by(
            table,
            UpdateBy::new(
                record(json!({ "projectId": project.to_string() })),
                record(data),
                InteractionProps::root(),
            ),
        )
    };
    assert_eq!(
        refusal(by_project(json!({ "secrets": json!({ "clientSecret": "x" }).to_string() })).await),
        ONE_CONNECTION_AT_A_TIME
    );
    by_project(json!({ "isEnabled": true })).await?;
    assert_eq!(
        secrets_of(&service, id).await?,
        json!({ "clientSecret": "new-secret" })
    );
    Ok(())
}

#[tokio::test]
async fn a_cloudflare_connection_that_blocks_is_kept_and_a_blocking_one_s_delete_reconciles(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = connections()?;
    let admin = security_admin(project);
    let cloudflare = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "blockingSettings", "createdByActorType")
           VALUES ($1, 1, $2, 'Edge', 'cloudflare', '{}', '{}', $3, 'System')"#,
    )
    .bind(cloudflare)
    .bind(project)
    .bind(json!({ "isEnabled": true, "zoneIds": ["z1"] }))
    .execute(&pool)
    .await?;
    let delete = |id: Uuid| service.delete_one_by_id(table, id, false, &admin);

    assert_eq!(
        refusal(delete(cloudflare).await),
        "Edge blocks addresses at Cloudflare. Turn blocking off first: OneUptime then asks whether to remove its lists and rules from Cloudflare."
    );
    // Turned off, while OneUptime still takes its lists and rules away.
    let set = |settings: Value, status: Value| {
        sqlx::query(
            r#"UPDATE "SecurityEventConnection" SET "blockingSettings" = $2, "blockingStatus" = $3 WHERE "_id" = $1"#,
        )
        .bind(cloudflare)
        .bind(settings)
        .bind(status)
        .execute(&pool)
    };
    set(
        json!({ "isEnabled": false, "removalRequestedAt": "2026-12-18T10:00:00.000Z" }),
        json!({ "checkedAt": "2026-12-18T10:00:05.000Z", "actions": [], "removalDoneFor": "2026-12-18T09:00:00.000Z" }),
    )
    .await?;
    assert_eq!(
        refusal(delete(cloudflare).await),
        "OneUptime is still removing its lists and rules from Cloudflare for Edge. Delete it once that is done, in a few minutes."
    );
    assert_eq!(count(&pool, project).await?, 1);
    // Taken away: it deletes as any other.
    set(
        json!({ "isEnabled": false, "removalRequestedAt": "2026-12-18T10:00:00.000Z" }),
        json!({ "checkedAt": "2026-12-18T10:01:00.000Z", "actions": [], "removalDoneFor": "2026-12-18T10:00:00.000Z" }),
    )
    .await?;
    delete(cloudflare).await?;
    assert_eq!(count(&pool, project).await?, 0);
    assert_eq!(reconciles_queued(&pool, project).await?, 0);

    // A connection that blocks is no longer a destination of the blocklist once deleted.
    let falcon_id = id_of(
        &service
            .create(
                table,
                falcon(
                    project,
                    json!({ "clientId": CLIENT_ID, "cloud": "us-1", "blockIndicators": true }),
                    json!({ "clientSecret": "s" }),
                ),
                &admin,
                Vec::new(),
            )
            .await?,
    )?;
    reconciles_queued(&pool, project).await?;
    service
        .delete_by(
            table,
            DeleteBy::new(
                record(json!({ "_id": falcon_id.to_string() })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    Ok(())
}

const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub";
const AWS_KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
const ALLOW_SERVER_IDENTITY: (&str, &str) = (
    "SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY",
    "true",
);

/// An AWS Security Hub connection of `project`, as the create form and Terraform send it.
fn security_hub(project: Uuid, config: Value, secrets: Value) -> Map<String, Value> {
    record(json!({
        "projectId": project.to_string(),
        "name": format!("Security Hub {}", Uuid::new_v4().simple()),
        "provider": "aws-security-hub",
        "config": config,
        "secrets": secrets,
    }))
}

#[tokio::test]
async fn a_connection_is_saved_to_sign_in_as_the_server_only_where_its_operator_lets_it(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let table = connections()?;
    let admin = security_admin(project);
    let as_the_server = json!({ "region": "eu-central-1", "authMethod": "server-identity" });
    let to_a_role = json!({
        "region": "eu-central-1", "authMethod": "server-identity", "roleArn": ROLE
    });

    let ask = "This OneUptime does not let connections sign in as its own AWS identity. Sign in with an access key, or ask whoever runs this OneUptime to set SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY=true and restart it.";
    let cloud = "This OneUptime does not let connections sign in as its own AWS identity. Sign in with an access key, which can sign in to an IAM role.";
    let billing = ("BILLING_ENABLED", "true");
    let refusing: [(&[(&str, &str)], &str); 4] = [
        (&[], ask),
        (&[(ALLOW_SERVER_IDENTITY.0, "false")], ask),
        (&[ALLOW_SERVER_IDENTITY, billing], cloud),
        (&[billing], cloud),
    ];
    for (env, words) in refusing {
        let service = service_of(&pool, env)?;
        // Not the project's own admin, nor a key of the API, which is no more than one.
        for config in [&as_the_server, &to_a_role] {
            let data = security_hub(project, config.clone(), json!("{}"));
            let refused = service.create(table, data, &admin, Vec::new()).await;
            assert_eq!(refusal(refused), words, "{env:?}");
        }
        // Nor by changing one that signs in with a key.
        let key = json!({ "region": "eu-central-1", "accessKeyId": AWS_KEY_ID });
        let data = security_hub(project, key.clone(), json!({ "secretAccessKey": "stored" }));
        let id = id_of(&service.create(table, data, &admin, Vec::new()).await?)?;
        for props in [&admin, &InteractionProps::root()] {
            let change = record(json!({ "config": as_the_server }));
            let refused = service
                .update_one_by_id(table, id, change, None, props)
                .await;
            assert_eq!(refusal(refused), words, "{env:?}");
        }
        assert_eq!(stored(&pool, id).await?.0, key);
        assert_eq!(
            secrets_of(&service, id).await?,
            json!({ "secretAccessKey": "stored" })
        );
        service.delete_one_by_id(table, id, false, &admin).await?;
    }

    // Allowed, it needs no credentials: none, an object without any, or Terraform's
    // `jsonencode({})`.
    let service = service_of(&pool, &[ALLOW_SERVER_IDENTITY])?;
    for (config, secrets) in [
        (&as_the_server, json!("{}")),
        (&to_a_role, json!({})),
        (&to_a_role, json!("")),
    ] {
        let data = security_hub(project, config.clone(), secrets);
        let id = id_of(&service.create(table, data, &admin, Vec::new()).await?)?;
        assert_eq!(&stored(&pool, id).await?.0, config);
        assert_eq!(secrets_of(&service, id).await?, json!({}));
    }
    // A key it would not use is refused, not kept and forgotten about.
    for (config, secrets, words) in [
        (
            json!({ "region": "eu-central-1", "authMethod": "server-identity", "accessKeyId": AWS_KEY_ID }),
            json!({}),
            "Access key ID is not used when authMethod is \"server-identity\": leave it out.",
        ),
        (
            as_the_server.clone(),
            json!({ "secretAccessKey": "s" }),
            "Secret access key is not used when authMethod is \"server-identity\": leave it out.",
        ),
    ] {
        let data = security_hub(project, config, secrets);
        let refused = service.create(table, data, &admin, Vec::new()).await;
        assert_eq!(refusal(refused), words);
    }
    Ok(())
}

#[tokio::test]
async fn an_aws_connection_changes_how_it_signs_in_without_keeping_a_key_it_does_not_use(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service_of(&pool, &[ALLOW_SERVER_IDENTITY])?;
    let table = connections()?;
    let admin = security_admin(project);
    let key = json!({ "region": "eu-central-1", "accessKeyId": AWS_KEY_ID });
    let secret = json!({ "secretAccessKey": "stored-secret" });
    let data = security_hub(project, key.clone(), secret.clone());
    let id = id_of(&service.create(table, data, &admin, Vec::new()).await?)?;
    let update = |data: Value| service.update_one_by_id(table, id, record(data), None, &admin);

    // A role is added without the key being entered again: it still goes to AWS and nowhere else.
    let mut with_a_role = key.clone();
    with_a_role["roleArn"] = ROLE.into();
    update(json!({ "config": with_a_role })).await?;
    assert_eq!(stored(&pool, id).await?.0, with_a_role);
    assert_eq!(secrets_of(&service, id).await?, secret);

    // What no role or Region is, is refused.
    for (name, value, words) in [
        (
            "roleArn",
            "arn:aws:iam::123456789012:user/someone",
            "IAM role ARN must be the ARN of an IAM role, such as arn:aws:iam::123456789012:role/OneUptimeSecurityHub.",
        ),
        (
            "roleArn",
            "https://sts.example.com/role",
            "IAM role ARN must be the ARN of an IAM role, such as arn:aws:iam::123456789012:role/OneUptimeSecurityHub.",
        ),
        (
            "roleArn",
            "arn:aws-us-gov:iam::123456789012:role/Reader",
            "IAM role ARN must be a role that can read the Region eu-central-1, whose roles start with arn:aws: - AWS keeps its GovCloud (US) and China Regions apart from the others.",
        ),
        (
            "region",
            "eu-central-1.example.com",
            "Region must be an AWS Region code such as us-east-1, eu-central-1 or us-gov-west-1.",
        ),
        (
            "authMethod",
            "anyone",
            "How OneUptime signs in must be one of: access-key, server-identity.",
        ),
    ] {
        let mut config = with_a_role.clone();
        config[name] = value.into();
        assert_eq!(
            refusal(update(json!({ "config": config })).await),
            words,
            "{name} {value}"
        );
    }

    // As the server: the key is gone from the row, also when only the configuration is sent, as
    // Terraform does for a connection whose `secrets` did not change.
    let as_the_server = json!({ "region": "eu-central-1", "authMethod": "server-identity" });
    update(json!({ "config": as_the_server })).await?;
    assert_eq!(stored(&pool, id).await?.0, as_the_server);
    assert_eq!(secrets_of(&service, id).await?, json!({}));

    // Back to a key: there is none to go back to, so it is asked for.
    assert_eq!(
        refusal(update(json!({ "config": key })).await),
        "Secret access key is required for AWS Security Hub."
    );
    update(json!({ "config": key, "secrets": secret })).await?;
    assert_eq!(stored(&pool, id).await?.0, key);
    assert_eq!(secrets_of(&service, id).await?, secret);
    Ok(())
}

/// Turned off since, the connection can still be renamed, turned off and deleted: only its
/// settings have to be ones it may have.
#[tokio::test]
async fn a_connection_saved_while_it_was_allowed_can_still_be_turned_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let table = connections()?;
    let admin = security_admin(project);
    let config = json!({ "region": "eu-central-1", "authMethod": "server-identity" });
    let data = security_hub(project, config, json!({}));
    let created = service_of(&pool, &[ALLOW_SERVER_IDENTITY])?
        .create(table, data, &admin, Vec::new())
        .await?;
    let id = id_of(&created)?;

    let service = service(&pool)?;
    let change = record(json!({ "name": "Security Hub (old)", "isEnabled": false }));
    service
        .update_one_by_id(table, id, change, None, &admin)
        .await?;
    service.delete_one_by_id(table, id, false, &admin).await?;
    assert_eq!(count(&pool, project).await?, 0);
    Ok(())
}
