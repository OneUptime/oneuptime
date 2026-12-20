//! `SecurityBlocklistFeed` through `PgService` and its hooks on the test PostgreSQL, as the feed
//! form saves, edits and reads one: a feed named after its firewall unless someone names it, a
//! name trimmed and never cleared, a firewall and the addresses it serves from their lists, the
//! blocklist of the feeds' own projects reconciled when one is changed or deleted, and what only
//! OneUptime reads left out of what a person selects. Node's `SecurityBlocklistFeedService` is
//! the reference.

use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::security_record_hooks::{
    SecurityBlocklistFeedHooks, BLOCKLIST_FEED_FAMILY_REFUSED, BLOCKLIST_FEED_NAME_REQUIRED,
};
use ou_domain_platform::security_data_hooks::SecurityDataHookDeps;
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const FIREWALLS: &str = "A feed's firewall is one of PaloAlto, FortiGate, CheckPoint, Cisco, OPNsense, PfSense, Nftables, Ipset, Nginx, HAProxy, WindowsFirewall, Other.";

/// The service with the feed's hooks.
fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "SecurityBlocklistFeed",
        Arc::new(SecurityBlocklistFeedHooks::new(SecurityDataHookDeps::new(
            Some(pool.clone()),
            None,
        ))),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "blocklist-feed-hooks-test-encryption-secret-0123".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn feeds() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityBlocklistFeed")
        .ok_or_else(|| "no SecurityBlocklistFeed table".into())
}

/// A project, on a database whose worker queue is there to take the blocklist's reconciles.
async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Feeds', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("feeds-{}", project.simple()))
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

fn id_of(created: &ou_db_pg::CreateResult) -> TestResult<Uuid> {
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no id".into())
}

/// A feed's name, firewall, family and allowlist, as stored.
async fn stored(pool: &PgPool, id: Uuid) -> TestResult<(String, String, String, Option<String>)> {
    Ok(sqlx::query_as(
        r#"SELECT "name", "firewall", "family", "allowedSourceAddresses" FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlocklistFeed" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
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
async fn a_feed_is_named_after_its_firewall_and_holds_to_the_firewalls_and_families() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let admin = security_admin(project);
    let create = |data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        service.create(table, data, &admin, Vec::new())
    };

    // Nobody names it: named after its firewall, serving what its maker documents.
    let other = id_of(&create(json!({})).await?)?;
    assert_eq!(
        stored(&pool, other).await?,
        (
            "Blocklist feed".to_string(),
            "Other".to_string(),
            "Both".to_string(),
            None
        )
    );
    let check_point = id_of(&create(json!({ "firewall": "CheckPoint", "name": "  " })).await?)?;
    assert_eq!(
        stored(&pool, check_point).await?,
        (
            "Check Point feed".to_string(),
            "CheckPoint".to_string(),
            "IPv4".to_string(),
            None
        )
    );
    // A name given is trimmed and kept to 100 characters; an allowlist one address a line.
    let named = id_of(
        &create(json!({
            "name": format!("  Edge {}  ", "x".repeat(150)),
            "firewall": "PaloAlto",
            "family": "IPv6",
            "allowedSourceAddresses": "198.51.100.1, 2001:db8::/32",
        }))
        .await?,
    )?;
    let (name, firewall, family, allowlist) = stored(&pool, named).await?;
    assert_eq!(name, format!("Edge {}", "x".repeat(95)));
    assert_eq!((firewall.as_str(), family.as_str()), ("PaloAlto", "IPv6"));
    assert_eq!(allowlist.as_deref(), Some("198.51.100.1\n2001:db8::/32"));
    assert_eq!(reconciles_queued(&pool, project).await?, 1);

    // What a save refuses, in Node's words, stores nothing.
    for (data, words) in [
        (json!({ "firewall": "Palo Alto" }), FIREWALLS),
        (json!({ "firewall": 7 }), FIREWALLS),
        (json!({ "family": "IPv5" }), BLOCKLIST_FEED_FAMILY_REFUSED),
        (json!({ "family": "ipv4" }), BLOCKLIST_FEED_FAMILY_REFUSED),
    ] {
        assert_eq!(refusal(create(data.clone()).await), words, "{data}");
    }
    assert_eq!(count(&pool, project).await?, 3);
    Ok(())
}

#[tokio::test]
async fn an_edit_never_clears_a_feed_s_name_and_reconciles_the_feed_s_own_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let admin = security_admin(project);
    let id = id_of(
        &service
            .create(
                table,
                record(json!({ "projectId": project.to_string(), "name": "Edge", "firewall": "Nginx" })),
                &admin,
                Vec::new(),
            )
            .await?,
    )?;
    reconciles_queued(&pool, project).await?;
    let update = |data: Value| service.update_one_by_id(table, id, record(data), None, &admin);

    // What an edit refuses changes nothing.
    for (data, words) in [
        (json!({ "name": "" }), BLOCKLIST_FEED_NAME_REQUIRED),
        (json!({ "name": "   " }), BLOCKLIST_FEED_NAME_REQUIRED),
        (json!({ "name": null }), BLOCKLIST_FEED_NAME_REQUIRED),
        (json!({ "firewall": "Squid" }), FIREWALLS),
        (json!({ "family": null }), BLOCKLIST_FEED_FAMILY_REFUSED),
    ] {
        assert_eq!(refusal(update(data.clone()).await), words, "{data}");
    }
    assert_eq!(
        stored(&pool, id).await?,
        (
            "Edge".to_string(),
            "Nginx".to_string(),
            "Both".to_string(),
            None
        )
    );
    assert_eq!(reconciles_queued(&pool, project).await?, 0);

    // A rename is trimmed; an allowlist that is not text is none.
    update(json!({ "name": "  Edge proxy ", "allowedSourceAddresses": 5 })).await?;
    assert_eq!(
        stored(&pool, id).await?,
        (
            "Edge proxy".to_string(),
            "Nginx".to_string(),
            "Both".to_string(),
            None
        )
    );
    assert_eq!(reconciles_queued(&pool, project).await?, 1);

    // OneUptime's own change of a feed, with no project in its props, reconciles the feed's.
    service
        .update_by(
            table,
            UpdateBy::by_id(
                id,
                record(json!({ "family": "IPv4" })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    service
        .delete_by(
            table,
            DeleteBy::new(
                record(json!({ "_id": id.to_string() })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(count(&pool, project).await?, 0);
    assert_eq!(reconciles_queued(&pool, project).await?, 1);
    Ok(())
}

#[tokio::test]
async fn what_only_oneuptime_reads_is_left_out_of_what_a_person_selects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let table = feeds()?;
    let admin = security_admin(project);
    let id = id_of(
        &service
            .create(
                table,
                record(json!({ "projectId": project.to_string(), "name": "Edge" })),
                &admin,
                Vec::new(),
            )
            .await?,
    )?;
    let select = record(json!({
        "_id": true, "name": true, "secretHint": true,
        "secret": true, "previousSecret": true, "servedValues": true, "servedBodyMd5": true,
    }));

    // Answered everything else, rather than refused.
    let row = service
        .find_one_by_id(table, id, Some(&select), &admin)
        .await?
        .ok_or("no feed")?;
    assert_eq!(row.get("name"), Some(&json!("Edge")));
    assert!(row
        .get("secretHint")
        .and_then(Value::as_str)
        .is_some_and(|hint| hint.len() == 4));
    for column in ["secret", "previousSecret", "servedValues", "servedBodyMd5"] {
        assert!(row.get(column).is_none(), "{column}: {row:?}");
    }
    // OneUptime itself reads them.
    let row = service
        .find_one_by_id(table, id, Some(&select), &InteractionProps::root())
        .await?
        .ok_or("no feed")?;
    assert!(row
        .get("secret")
        .and_then(Value::as_str)
        .is_some_and(|secret| !secret.is_empty()));
    Ok(())
}
