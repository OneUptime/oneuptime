//! `SecurityBlockCloudWaf` through `PgService` and its hooks on the test PostgreSQL, as the
//! blocklist's Add WAF dialog picks one and its page edits and removes it: a WAF is picked from
//! the project's cloud inventory and written as the inventory names it, once a WAF, of a
//! connection of its cloud that may block addresses, reading the client's address where its kind
//! reads it; a change of that address queues the blocklist's reconcile, and a person's plain
//! delete is refused. Node's `SecurityBlockCloudWafService` is the reference.

use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::security_block_cloud_waf::{
    messages, SecurityBlockCloudWafHooks,
};
use ou_domain_platform::security_data_hooks::SecurityDataHookDeps;
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const WEB_ACL_ID: &str = "a1b2c3d4-0000-4000-8000-000000000001";
const OTHER_ACL_ID: &str = "a1b2c3d4-0000-4000-8000-000000000002";
const SUBSCRIPTION: &str = "0F3A8B2C-1D4E-4F5A-9B6C-7D8E9F0A1B2C";

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "SecurityBlockCloudWaf",
        Arc::new(SecurityBlockCloudWafHooks::new(SecurityDataHookDeps::new(
            Some(pool.clone()),
            None,
        ))),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "cloud-waf-hooks-test-encryption-secret-0123456".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn wafs() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityBlockCloudWaf")
        .ok_or_else(|| "no SecurityBlockCloudWaf table".into())
}

/// A project, on a database whose worker queue is there to take the blocklist's reconciles.
async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Cloud WAFs', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("cloud-wafs-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

/// A connection of `project` to `provider`, its WAF blocklist setting `waf_blocklist`.
async fn seed_connection(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    provider: &str,
    waf_blocklist: &str,
) -> TestResult<Uuid> {
    let connection = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, $3, $4, '', $5)"#,
    )
    .bind(connection)
    .bind(project)
    .bind(name)
    .bind(provider)
    .bind(json!({ "wafBlocklist": waf_blocklist }))
    .execute(pool)
    .await?;
    Ok(connection)
}

/// A row of the inventory: what the connection's read found.
struct Resource<'a> {
    name: &'a str,
    provider: &'a str,
    resource_type: &'a str,
    region: &'a str,
    properties: Value,
    provider_id: &'a str,
    connection: Option<Uuid>,
    archived: bool,
}

async fn seed_resource(pool: &PgPool, project: Uuid, resource: Resource<'_>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion", "cloudProperties",
               "providerResourceId", "cloudConnectionId", "isArchived"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'resource', $6, $7, '111111111111', $8, $9, $10, $11, $12)"#,
    )
    .bind(id)
    .bind(project)
    .bind(resource.name)
    .bind(format!("{}-{}", resource.name, id.simple()))
    .bind(format!("resource-{}", id.simple()))
    .bind(resource.provider)
    .bind(resource.resource_type)
    .bind(resource.region)
    .bind(resource.properties)
    .bind(resource.provider_id)
    .bind(resource.connection)
    .bind(resource.archived)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An AWS WAF web ACL as the inventory lists it.
fn web_acl<'a>(name: &'a str, id: Option<&str>, connection: Uuid) -> Resource<'a> {
    let mut properties = json!({ "Name": name, "Scope": "REGIONAL" });
    if let Some(id) = id {
        properties["Id"] = json!(id);
    }
    Resource {
        name,
        provider: "aws",
        resource_type: "AWS::WAFv2::WebACL",
        region: "us-east-1",
        properties,
        provider_id: name,
        connection: Some(connection),
        archived: false,
    }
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

fn id_of(created: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no id".into())
}

/// A WAF's row as stored: its connection, cloud, id, name, region, client address and status.
type Stored = (
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

async fn stored(pool: &PgPool, id: Uuid) -> TestResult<Stored> {
    Ok(sqlx::query_as(
        r#"SELECT "cloudConnectionId", "cloudProvider", "wafId", "name", "region", "clientAddress", "status"
           FROM "SecurityBlockCloudWaf" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlockCloudWaf" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

/// The reconciles of the project's blocklist queued on the worker queue, taken off it.
async fn reconciles_queued(pool: &PgPool, project: Uuid) -> TestResult<usize> {
    let jobs: Vec<Value> = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "idempotency_key" = $1 RETURNING "payload""#,
    )
    .bind(format!("security-blocklist-reconcile-{project}"))
    .fetch_all(pool)
    .await?;
    Ok(jobs.len())
}

#[tokio::test]
async fn a_waf_is_picked_from_the_inventory_and_written_as_the_inventory_names_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let aws = seed_connection(&pool, project, "Prod AWS", "aws", "rule").await?;
    let staging = seed_connection(&pool, project, "Staging AWS", "aws", "off").await?;
    let azure = seed_connection(&pool, project, "Azure prod", "azure", "code").await?;
    let azure_off = seed_connection(&pool, project, "Azure dev", "azure", "off").await?;
    let gcp = seed_connection(&pool, project, "GCP prod", "gcp", "rule").await?;
    let prod_alb =
        seed_resource(&pool, project, web_acl("prod-alb", Some(WEB_ACL_ID), aws)).await?;
    let service = service(&pool)?;
    let table = wafs()?;
    let admin = security_admin(project);
    let create = |data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        service.create(table, data, &admin, Vec::new())
    };

    // Picked by its inventory row, as the dialog sends it: everything else from the inventory.
    let picked = id_of(
        &create(json!({ "cloudResource": { "_id": prod_alb.to_string() }, "clientAddress": "XForwardedFor" }))
            .await?,
    )?;
    assert_eq!(
        stored(&pool, picked).await?,
        (
            Some(aws),
            Some("aws".to_string()),
            Some(format!(
                "arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"
            )),
            Some("prod-alb".to_string()),
            Some("us-east-1".to_string()),
            Some("XForwardedFor".to_string()),
            Some("Checking".to_string()),
        )
    );
    assert_eq!(reconciles_queued(&pool, project).await?, 1);

    // What a create refuses, in Node's words, stores nothing.
    let unlisted = seed_resource(&pool, project, web_acl("new-acl", None, aws)).await?;
    let edge_acl =
        seed_resource(&pool, project, web_acl("edge-acl", Some(OTHER_ACL_ID), aws)).await?;
    let staging_acl = seed_resource(
        &pool,
        project,
        web_acl("staging-acl", Some(OTHER_ACL_ID), staging),
    )
    .await?;
    let mut archived = web_acl("old-acl", Some(OTHER_ACL_ID), aws);
    archived.archived = true;
    let archived = seed_resource(&pool, project, archived).await?;
    let mut orphan = web_acl("orphan-acl", Some(OTHER_ACL_ID), aws);
    orphan.connection = None;
    let orphan = seed_resource(&pool, project, orphan).await?;
    let instance = seed_resource(
        &pool,
        project,
        Resource {
            name: "web-1",
            provider: "aws",
            resource_type: "AWS::EC2::Instance",
            region: "us-east-1",
            properties: json!({}),
            provider_id: "i-0abc",
            connection: Some(aws),
            archived: false,
        },
    )
    .await?;
    let azure_policy = |name: &'static str, connection: Uuid| Resource {
        name,
        provider: "azure",
        resource_type: "microsoft.network/frontdoorwebapplicationfirewallpolicies",
        region: "global",
        properties: json!({}),
        provider_id: "",
        connection: Some(connection),
        archived: false,
    };
    let azure_id = |name: &str| {
        format!("/subscriptions/{SUBSCRIPTION}/resourcegroups/edge/providers/microsoft.network/frontdoorwebapplicationfirewallpolicies/{name}")
    };
    let front_door_id = azure_id("frontdoorwaf");
    let mut front_door = azure_policy("frontdoorwaf", azure);
    front_door.provider_id = &front_door_id;
    let front_door = seed_resource(&pool, project, front_door).await?;
    let dev_id = azure_id("devwaf");
    let mut dev_policy = azure_policy("devwaf", azure_off);
    dev_policy.provider_id = &dev_id;
    let dev_policy = seed_resource(&pool, project, dev_policy).await?;
    let network_policy = seed_resource(
        &pool,
        project,
        Resource {
            name: "net-policy",
            provider: "gcp",
            resource_type: "compute.googleapis.com/SecurityPolicy",
            region: "global",
            properties: json!({ "type": "CLOUD_ARMOR_NETWORK" }),
            provider_id:
                "//compute.googleapis.com/projects/acme-prod/global/securityPolicies/net-policy",
            connection: Some(gcp),
            archived: false,
        },
    )
    .await?;
    let on = |resource: Uuid| json!({ "cloudResourceId": resource.to_string() });
    let mut user_ip = on(edge_acl);
    user_ip["clientAddress"] = json!("UserIp");
    for (data, words) in [
        (
            json!({ "clientAddress": "SourceIp" }),
            messages::PICK_WEB_ACL.to_string(),
        ),
        (on(prod_alb), messages::already_enforcing("prod-alb")),
        (on(instance), messages::NOT_A_WEB_ACL.to_string()),
        (on(archived), messages::NOT_A_WEB_ACL.to_string()),
        (on(unlisted), messages::not_listed("new-acl")),
        (on(orphan), messages::NO_CONNECTION.to_string()),
        (on(staging_acl), messages::turn_on_blocking("Staging AWS")),
        (user_ip, messages::client_address("edge-acl")),
        (
            on(dev_policy),
            messages::turn_on_policy_blocking("Azure dev", "Block addresses in Azure WAF"),
        ),
        (on(front_door), messages::ACCESS_NOT_ASKED.to_string()),
        (on(network_policy), messages::network_policy("net-policy")),
    ] {
        assert_eq!(refusal(create(data.clone()).await), words, "{data}");
    }
    assert_eq!(count(&pool, project).await?, 1);
    assert_eq!(reconciles_queued(&pool, project).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_waf_reads_the_client_s_address_where_its_kind_reads_it_and_leaves_through_remove(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let aws = seed_connection(&pool, project, "Prod AWS", "aws", "rule").await?;
    let prod_alb =
        seed_resource(&pool, project, web_acl("prod-alb", Some(WEB_ACL_ID), aws)).await?;
    let service = service(&pool)?;
    let table = wafs()?;
    let admin = security_admin(project);
    let picked = id_of(
        &service
            .create(
                table,
                record(json!({ "projectId": project.to_string(), "cloudResourceId": prod_alb.to_string() })),
                &admin,
                Vec::new(),
            )
            .await?,
    )?;
    assert_eq!(stored(&pool, picked).await?.5.as_deref(), Some("SourceIp"));
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    let update = |data: Value| {
        service.update_by(table, UpdateBy::by_id(picked, record(data), admin.clone()))
    };

    // An address AWS WAF reads is kept, and the reconcile writes OneUptime's rule again ...
    update(json!({ "clientAddress": "TrueClientIp" })).await?;
    assert_eq!(
        stored(&pool, picked).await?.5.as_deref(),
        Some("TrueClientIp")
    );
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    // ... one it does not read is refused, and nothing changes.
    for address in [json!("UserIp"), json!("ForwardedClient"), Value::Null] {
        assert_eq!(
            refusal(update(json!({ "clientAddress": address })).await),
            messages::client_address("prod-alb"),
            "{address}"
        );
    }
    assert_eq!(
        stored(&pool, picked).await?.5.as_deref(),
        Some("TrueClientIp")
    );

    // A person removes a WAF with Remove, never a plain delete; OneUptime's own delete passes.
    assert_eq!(
        refusal(
            service
                .delete_by(table, DeleteBy::by_id(picked, admin.clone()))
                .await
        ),
        messages::REMOVE_WITH_REMOVE
    );
    assert_eq!(count(&pool, project).await?, 1);
    service
        .delete_by(table, DeleteBy::by_id(picked, InteractionProps::root()))
        .await?;
    assert_eq!(count(&pool, project).await?, 0);
    Ok(())
}
