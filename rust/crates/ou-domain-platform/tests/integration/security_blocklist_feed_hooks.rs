//! `SecurityBlocklistFeed` through `PgService` and its hooks on the test PostgreSQL, as the feed
//! form saves, edits and reads one: a feed named after its firewall unless someone names it, and
//! numbered when that name is taken, a name trimmed and never cleared, a firewall and the
//! addresses it serves from their lists, the blocklist of the feeds' own projects reconciled when
//! one is changed or deleted, and what only OneUptime reads left out of what a person selects.
//! Node's `SecurityBlocklistFeedService` is the reference.

use crate::common;
use axum::http::{header, Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::SERVER_PRODUCTS_ENV_VAR;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, ModelEventEmitters, PgHookRegistry, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_blocklist_reconciler::{reconcile_project, ReconcileDeps};
use ou_domain_platform::security_data::{
    hash_blocklist_secret, match_blocklist_secret, md5_hex, render_blocklist_feed,
    verify_blocklist_secret, BlocklistFeedFormat, SecretMatchKind,
    BLOCKLIST_EMPTY_IPV4_PLACEHOLDER, BLOCKLIST_EMPTY_IPV6_PLACEHOLDER,
};
use ou_domain_platform::security_data_hooks::security_record_hooks::{
    SecurityBlocklistFeedHooks, BLOCKLIST_FEED_FAMILY_REFUSED, BLOCKLIST_FEED_NAME_REQUIRED,
};
use ou_domain_platform::security_data_hooks::SecurityDataHookDeps;
use ou_domain_platform::state::{
    BlocklistFeedEntry, InMemoryPlatformStore, PlatformConfig, PlatformDomainState, PlatformStore,
    SecurityBlocklistFeedRecord,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use ou_security::InMemoryRateLimitStore;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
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
        r#"DELETE FROM "ou_jobs" WHERE "waiting_dedup_key" = $1 RETURNING "payload""#,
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

/// Where names have to be unique, a name that nobody typed is numbered, and one that somebody did
/// is refused.
#[tokio::test]
async fn a_feed_nobody_named_is_numbered_when_its_name_is_taken() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let service = service(&pool)?;
    let admin = security_admin(project);
    let name_of = async |name: Value| -> TestResult<String> {
        let feed = json!({ "projectId": project, "firewall": "CheckPoint", "name": name });
        let created = service.create(feeds()?, record(feed), &admin, Vec::new());
        Ok(stored(&pool, id_of(&created.await?)?).await?.0)
    };
    for _ in 0..2 {
        assert_eq!(name_of(Value::Null).await?, "Check Point feed");
    }

    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = TRUE WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    assert_eq!(name_of(Value::Null).await?, "Check Point feed 2");
    assert_eq!(name_of(json!("  ")).await?, "Check Point feed 3");
    let typed = name_of(json!("Check Point feed")).await;
    let refusal = typed.err().ok_or("a typed name was numbered")?;
    assert!(matches!(
        refusal.downcast_ref::<DbError>(),
        Some(DbError::NameTaken { .. })
    ));
    assert_eq!(count(&pool, project).await?, 4);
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

#[tokio::test]
async fn blocklist_feed_http_routes_cover_methods_formats_etag_checkpoint_rotation_and_pg_audit(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let admin_id = Uuid::new_v4();
    let enc_secret = "blocklist-feed-route-test-secret-0123456789";

    // Seed an admin user + SecurityBlock rows (IPv4, covered IPv4 inside /24, IPv6, protected IP, inactive block)
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Sec Admin', $2, $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(admin_id)
    .bind(format!("sec-{}@example.com", admin_id.simple()))
    .bind(format!("sec-{}", admin_id.simple()))
    .execute(&pool)
    .await?;

    for (ind_type, val, state, reason) in [
        (
            "IpRange",
            "198.51.100.0/24",
            "Active",
            "broad range\nsecond line",
        ),
        ("IpAddress", "198.51.100.7", "Active", "covered inside /24"),
        ("IpAddress", "2001:db8:beef::1", "Active", "ipv6 attacker"),
        ("IpAddress", "203.0.113.99", "Active", "protected address"),
        ("IpAddress", "198.51.100.200", "Lifted", "already lifted"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "_id", "version", "projectId", "indicatorType", "value", "action", "state", "reason"
               ) VALUES ($1, 1, $2, $3, $4, 'Block', $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(ind_type)
        .bind(val)
        .bind(state)
        .bind(reason)
        .execute(&pool)
        .await?;
    }
    // Protect 203.0.113.99 so it is held back from every served feed format
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IP Address', '203.0.113.99', 'corp egress', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;

    // Seed two feeds in PG: a general Both feed (with source allowlist) and a CheckPoint Both feed
    let feed_id = Uuid::new_v4();
    let initial_secret = "feed-initial-secret-abcdef0123456789";
    let initial_hash = hash_blocklist_secret(initial_secret, enc_secret);
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "firewall", "family",
               "secret", "secretHint", "allowedSourceAddresses",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge Feed', 'Nftables', 'Both', $3, '6789', '198.51.100.0/24', 'System', NOW(), NOW())"#,
    )
    .bind(feed_id)
    .bind(project)
    .bind(&initial_hash)
    .execute(&pool)
    .await?;

    let cp_feed_id = Uuid::new_v4();
    let cp_secret = "cp-secret-abcdef0123456789";
    let cp_hash = hash_blocklist_secret(cp_secret, enc_secret);
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "firewall", "family",
               "secret", "secretHint",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'CP Feed', 'CheckPoint', 'Both', $3, '6789', 'System', NOW(), NOW())"#,
    )
    .bind(cp_feed_id)
    .bind(project)
    .bind(&cp_hash)
    .execute(&pool)
    .await?;

    let env = EnvSource::from_pairs([(SERVER_PRODUCTS_ENV_VAR, r#"{"securityEvents":true}"#)]);
    let config = PlatformConfig {
        encryption_secret: enc_secret.to_string(),
        token_signing_key: enc_secret.to_string(),
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let state = Arc::new(PlatformDomainState::for_server(
        config,
        store,
        Arc::new(InMemoryRateLimitStore::new()),
        cache,
        ModelEventEmitters::recording(),
        &env,
    ));
    let app = common::router(Arc::clone(&state));

    // 1. Fallback & method checks: OPTIONS 200, POST 405, GET missing path 404, bad UUID 404, bad file 404
    let opt = common::send(&app, Method::OPTIONS, "/api/blocklist-feed", &[], None).await?;
    assert_eq!(opt.status, StatusCode::OK);
    assert!(opt.header(header::ALLOW.as_str()).is_some());

    let post_fb = common::send(&app, Method::POST, "/api/blocklist-feed", &[], None).await?;
    assert_eq!(post_fb.status, StatusCode::METHOD_NOT_ALLOWED);

    let get_fb = common::send(&app, Method::GET, "/api/blocklist-feed", &[], None).await?;
    assert_eq!(get_fb.status, StatusCode::NOT_FOUND);

    let opt_route = common::send(
        &app,
        Method::OPTIONS,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(opt_route.status, StatusCode::OK);

    let post_route = common::send(
        &app,
        Method::POST,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(post_route.status, StatusCode::METHOD_NOT_ALLOWED);

    let bad_file = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/evil.sh"),
        &[],
        None,
    )
    .await?;
    assert_eq!(bad_file.status, StatusCode::NOT_FOUND);

    let bad_uuid = common::send(
        &app,
        Method::GET,
        "/api/blocklist-feed/not-a-uuid/blocklist.txt",
        &[],
        None,
    )
    .await?;
    assert_eq!(bad_uuid.status, StatusCode::NOT_FOUND);

    // 2. Auth failures: missing header -> 401 + WWW-Authenticate, wrong Digest -> 401, wrong path secret -> 404, wrong Bearer -> 401, unknown feed -> 404
    let no_auth = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(no_auth.status, StatusCode::UNAUTHORIZED);
    assert!(no_auth.header(header::WWW_AUTHENTICATE.as_str()).is_some());

    let bad_scheme = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[(header::AUTHORIZATION.as_str(), "Digest abc")],
        None,
    )
    .await?;
    assert_eq!(bad_scheme.status, StatusCode::UNAUTHORIZED);

    let bad_path_sec = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/wrong-secret/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(bad_path_sec.status, StatusCode::NOT_FOUND);

    let bad_bearer = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[(header::AUTHORIZATION.as_str(), "Bearer wrong")],
        None,
    )
    .await?;
    assert_eq!(bad_bearer.status, StatusCode::UNAUTHORIZED);

    let missing_feed = common::send(
        &app,
        Method::GET,
        &format!(
            "/api/blocklist-feed/{}/secret/blocklist.txt",
            Uuid::new_v4()
        ),
        &[],
        None,
    )
    .await?;
    assert_eq!(missing_feed.status, StatusCode::NOT_FOUND);

    // 3. Source IP allowlist refusal -> 403 Forbidden
    let denied_ip = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt"),
        &[("x-forwarded-for", "203.0.113.5")],
        None,
    )
    .await?;
    assert_eq!(denied_ip.status, StatusCode::FORBIDDEN);

    // 4. Plain format with comments=true + Basic auth + protected address omitted + PG fetch audit recorded
    let basic_val = format!("Basic {}", STANDARD.encode(format!("fw:{initial_secret}")));
    let plain = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt?comments=true"),
        &[
            (header::AUTHORIZATION.as_str(), basic_val.as_str()),
            ("x-forwarded-for", "198.51.100.12"),
            (header::USER_AGENT.as_str(), "PaloAlto-EDL/1.0"),
        ],
        None,
    )
    .await?;
    assert_eq!(plain.status, StatusCode::OK);
    let plain_text = String::from_utf8(plain.body.clone())?;
    assert_eq!(
        plain_text,
        "# OneUptime blocklist until lifted\n198.51.100.0/24\n\
         # OneUptime blocklist until lifted\n198.51.100.7\n\
         # OneUptime blocklist until lifted\n2001:db8:beef::1\n"
    );
    let plain_etag = plain
        .header(header::ETAG.as_str())
        .ok_or("missing etag")?
        .to_string();

    // 5. Cisco .md5 companion file -> 32 lowercase hex digits with NO trailing newline
    let md5_resp = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt.md5?comments=true"),
        &[("x-forwarded-for", "198.51.100.12")],
        None,
    )
    .await?;
    assert_eq!(md5_resp.status, StatusCode::OK);
    let md5_text = String::from_utf8(md5_resp.body)?;
    assert_eq!(md5_text, md5_hex(&plain_text));
    assert_eq!(md5_text.len(), 32);
    assert!(!md5_text.ends_with('\n'));

    // 6. HEAD returns 200 empty body and does NOT insert an extra SecurityBlocklistFeedFetch row
    let fetches_before_head: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlocklistFeedFetch" WHERE "securityBlocklistFeedId" = $1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    let head = common::send(
        &app,
        Method::HEAD,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt?comments=true"),
        &[
            (header::AUTHORIZATION.as_str(), basic_val.as_str()),
            ("x-forwarded-for", "198.51.100.12"),
        ],
        None,
    )
    .await?;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    let fetches_after_head: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlocklistFeedFetch" WHERE "securityBlocklistFeedId" = $1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(fetches_after_head, fetches_before_head);

    // 7. 304 If-None-Match (weak ETag & wildcard '*')
    let weak_etag = format!("W/{plain_etag}");
    let not_mod = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt?comments=true"),
        &[
            (header::AUTHORIZATION.as_str(), basic_val.as_str()),
            ("x-forwarded-for", "198.51.100.12"),
            (header::IF_NONE_MATCH.as_str(), weak_etag.as_str()),
        ],
        None,
    )
    .await?;
    assert_eq!(not_mod.status, StatusCode::NOT_MODIFIED);

    let bearer_init = format!("Bearer {initial_secret}");
    let not_mod_star = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[
            (header::AUTHORIZATION.as_str(), bearer_init.as_str()),
            ("x-forwarded-for", "198.51.100.12"),
            (header::IF_NONE_MATCH.as_str(), "*"),
        ],
        None,
    )
    .await?;
    assert_eq!(not_mod_star.status, StatusCode::NOT_MODIFIED);

    // 8. nftables.nft deduplicates overlapping CIDR (198.51.100.7 covered by 198.51.100.0/24!) & includes v4 + v6 sets
    let nft = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/nftables.nft"),
        &[("x-forwarded-for", "198.51.100.12")],
        None,
    )
    .await?;
    assert_eq!(nft.status, StatusCode::OK);
    let nft_text = String::from_utf8(nft.body)?;
    assert!(nft_text.contains("add element inet oneuptime blocklist_v4 { 198.51.100.0/24 }"));
    assert!(!nft_text.contains("198.51.100.7"));
    assert!(nft_text.contains("add element inet oneuptime blocklist_v6 { 2001:db8:beef::1 }"));

    // 9. nginx.conf emits deny directives
    let nginx = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/nginx.conf"),
        &[("x-forwarded-for", "198.51.100.12")],
        None,
    )
    .await?;
    assert_eq!(nginx.status, StatusCode::OK);
    let nginx_text = String::from_utf8(nginx.body)?;
    assert!(nginx_text.contains("deny 198.51.100.0/24;"));

    // 10. A feed for Check Point that is set to serve both families serves both (#19258).
    let cp_resp = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{cp_feed_id}/{cp_secret}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(cp_resp.status, StatusCode::OK);
    let cp_text = String::from_utf8(cp_resp.body)?;
    assert!(cp_text.contains("198.51.100.0/24"));
    assert!(cp_text.contains("2001:db8:beef::1"));

    // 11. Rotate secret -> returns new secret, updates PG secretHint, old secret still works during grace & sets usedPreviousSecret=true
    let admin_uid = admin_id.to_string();
    let project_str = project.to_string();
    let mut admin_headers = common::member_headers(&admin_uid, &project_str, "SecurityAdmin");
    admin_headers.push(("content-type", "application/json"));
    let rot = common::send(
        &app,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &admin_headers,
        Some(b"{}".to_vec()),
    )
    .await?;
    assert_eq!(rot.status, StatusCode::OK);
    let rot_json: Value = rot.json()?;
    let new_secret = rot_json["secret"].as_str().ok_or("no rotated secret")?;
    assert!(rot_json["previousSecretExpiresAt"].as_str().is_some());

    // Fetch using previous secret within 24h grace -> 200 and records usedPreviousSecret=true
    let prev_ok = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt"),
        &[("x-forwarded-for", "198.51.100.12")],
        None,
    )
    .await?;
    assert_eq!(prev_ok.status, StatusCode::OK);
    let used_prev: bool = sqlx::query_scalar(
        r#"SELECT "usedPreviousSecret" FROM "SecurityBlocklistFeedFetch"
           WHERE "securityBlocklistFeedId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    assert!(used_prev);

    // New secret also works!
    let new_ok = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{new_secret}/blocklist.txt"),
        &[("x-forwarded-for", "198.51.100.12")],
        None,
    )
    .await?;
    assert_eq!(new_ok.status, StatusCode::OK);

    // 12. Revoke secret -> clears secretHint, stamps revokedAt, rejects further fetches
    let rev = common::send(
        &app,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/revoke-secret"),
        &admin_headers,
        Some(b"{}".to_vec()),
    )
    .await?;
    assert_eq!(rev.status, StatusCode::OK);
    let row = sqlx::query(
        r#"SELECT "secretHint", "revokedAt" FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    assert!(row.try_get::<Option<String>, _>("secretHint")?.is_none());
    assert!(row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("revokedAt")?
        .is_some());

    let bearer_new = format!("Bearer {new_secret}");
    let after_revoke = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[(header::AUTHORIZATION.as_str(), bearer_new.as_str())],
        None,
    )
    .await?;
    assert_eq!(after_revoke.status, StatusCode::UNAUTHORIZED);

    // 13. 503 protection_check_unavailable + empty RFC placeholders + ENCRYPTION_SECRET_PREVIOUS / plain SHA-256 fallback
    let mem_store = Arc::new(InMemoryPlatformStore::new());
    let mem_feed_id = Uuid::new_v4();
    let mem_secret = "mem-secret-1234";
    let prev_enc = "old-encryption-secret-0123456789";
    let mem_config = PlatformConfig {
        encryption_secret: enc_secret.to_string(),
        previous_encryption_secret: Some(prev_enc.to_string()),
        token_signing_key: enc_secret.to_string(),
        ..PlatformConfig::default()
    };
    let rec = SecurityBlocklistFeedRecord {
        id: mem_feed_id.to_string(),
        project_id: project.to_string(),
        name: "Mem Feed".to_string(),
        secret_hash: Some(hash_blocklist_secret(mem_secret, prev_enc)),
        previous_secret_hash: Some(hex::encode(Sha256::digest(b"legacy-plain-secret"))),
        previous_secret_expires_at: Some(Utc::now() + Duration::hours(1)),
        source_ip_allowlist: Vec::new(),
        entries: Vec::new(),
        protected_addresses: HashSet::new(),
        protection_check_unavailable: true,
        last_fetched_at: None,
        fetch_count: 0,
    };
    assert_eq!(
        match_blocklist_secret(&rec, mem_secret, Utc::now(), enc_secret, Some(prev_enc)),
        Some(SecretMatchKind::Current)
    );
    assert!(verify_blocklist_secret(
        &rec,
        "legacy-plain-secret",
        Utc::now(),
        enc_secret,
        Some(prev_enc)
    ));
    assert!(match_blocklist_secret(
        &rec,
        "legacy-plain-secret",
        Utc::now() + Duration::hours(2),
        enc_secret,
        Some(prev_enc)
    )
    .is_none());
    assert!(match_blocklist_secret(&rec, "   ", Utc::now(), enc_secret, None).is_none());

    mem_store.upsert_blocklist_feed(rec.clone()).await?;
    let mem_state = Arc::new(PlatformDomainState::for_server(
        mem_config,
        Arc::clone(&mem_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(64)),
        ModelEventEmitters::recording(),
        &env,
    ));
    let mem_app = common::router(Arc::clone(&mem_state));
    let unavail = common::send(
        &mem_app,
        Method::GET,
        &format!("/api/blocklist-feed/{mem_feed_id}/{mem_secret}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(unavail.status, StatusCode::SERVICE_UNAVAILABLE);

    // Clear protection_check_unavailable -> empty plain lists return RFC 5737 / RFC 3849 placeholders
    let mut rec_ok = rec;
    rec_ok.protection_check_unavailable = false;
    mem_store.upsert_blocklist_feed(rec_ok).await?;
    let empty_v6 = common::send(
        &mem_app,
        Method::GET,
        &format!("/api/blocklist-feed/{mem_feed_id}/{mem_secret}/blocklist.txt?family=IPv6&comments=true"),
        &[],
        None,
    )
    .await?;
    assert_eq!(empty_v6.status, StatusCode::OK);
    let empty_v6_text = String::from_utf8(empty_v6.body)?;
    assert!(empty_v6_text.contains(BLOCKLIST_EMPTY_IPV6_PLACEHOLDER));

    let empty_v4 = render_blocklist_feed(
        &[BlocklistFeedEntry {
            address: "198.51.100.1".to_string(),
            is_ipv6: false,
            comment: None,
            active: false,
        }],
        &HashSet::new(),
        BlocklistFeedFormat::Plain,
        false,
    );
    assert_eq!(empty_v4, format!("{BLOCKLIST_EMPTY_IPV4_PLACEHOLDER}\n"));
    Ok(())
}

/// What a firewall reads of blocks as the server stores them. The lines are those of the page
/// "Blocklist Feeds for Firewalls and Proxies".
#[tokio::test]
async fn a_feed_says_a_blocks_case_and_until_when_and_lists_each_address_once_in_order(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let case: Uuid = sqlx::query_scalar(
        r#"WITH "status" AS (
               INSERT INTO "SecurityCaseStatus" ("version", "projectId", "name", "slug", "color", "isNewStatus", "order")
               VALUES (1, $1, 'Open', 'open', '#3b82f6', TRUE, 1) RETURNING "_id"
           ), "priority" AS (
               INSERT INTO "SecurityCasePriority" ("version", "projectId", "name", "slug", "color", "order")
               VALUES (1, $1, 'High', 'high', '#ef4444', 1) RETURNING "_id"
           )
           INSERT INTO "SecurityCase" (
               "version", "projectId", "title", "caseNumberWithPrefix",
               "securityCaseStatusId", "securityCasePriorityId"
           )
           SELECT 1, $1, 'Sign-ins from one address', 'CASE-42', "status"."_id", "priority"."_id"
           FROM "status", "priority"
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let of_the_case = "2099-11-21T10:42:31Z";
    for (kind, value, reach, case, until, reason) in [
        (
            "IpAddress",
            "203.0.113.7",
            "Edge",
            Some(case),
            Some(of_the_case),
            Some("The laptop Ada lost"),
        ),
        (
            "IpAddress",
            "203.0.113.7",
            "Everywhere",
            None,
            None,
            Some("Ada's laptop, on every machine"),
        ),
        ("IpAddress", "2001:db8:beef::1", "Edge", None, None, None),
        ("IpRange", "198.51.100.0/24", "Edge", None, None, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "version", "projectId", "indicatorType", "value", "reach", "securityCaseId",
                   "expiresAt", "reason"
               ) VALUES (1, $1, $2, $3, $4, $5, $6::timestamptz, $7)"#,
        )
        .bind(project)
        .bind(kind)
        .bind(value)
        .bind(reach)
        .bind(case)
        .bind(until)
        .bind(reason)
        .execute(&pool)
        .await?;
    }

    let config = PlatformConfig {
        encryption_secret: "blocklist-feed-lines-test-secret-0123456789".to_string(),
        token_signing_key: "blocklist-feed-lines-test-secret-0123456789".to_string(),
        ..PlatformConfig::default()
    };
    let feed_id = Uuid::new_v4().to_string();
    let secret = "feed-lines-secret-abcdef0123456789";
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project.to_string(),
            name: "FortiGate feed".to_string(),
            secret_hash: Some(hash_blocklist_secret(secret, &config.encryption_secret)),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: Vec::new(),
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;
    let app = common::router(Arc::new(PlatformDomainState::for_server(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(64)),
        ModelEventEmitters::recording(),
        &EnvSource::from_pairs([(SERVER_PRODUCTS_ENV_VAR, r#"{"securityEvents":true}"#)]),
    )));
    for (file, holds) in [
        (
            "blocklist.txt?comments=1",
            "# OneUptime blocklist until lifted\n198.51.100.0/24\n\
             # OneUptime case CASE-42 until 2099-11-21 10:42 UTC\n203.0.113.7\n\
             # OneUptime blocklist until lifted\n2001:db8:beef::1\n",
        ),
        (
            "blocklist.txt",
            "198.51.100.0/24\n203.0.113.7\n2001:db8:beef::1\n",
        ),
        (
            "nginx.conf",
            "# OneUptime blocklist: 3 entries. Include it in an http, server or location block.\n\
             deny 198.51.100.0/24;\ndeny 203.0.113.7;\ndeny 2001:db8:beef::1;\n",
        ),
    ] {
        let uri = format!("/api/blocklist-feed/{feed_id}/{secret}/{file}");
        let answer = common::send(&app, Method::GET, &uri, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{file}");
        assert_eq!(String::from_utf8(answer.body)?, holds, "{file}");
    }
    let counts: Vec<Option<i32>> =
        sqlx::query_scalar(r#"SELECT DISTINCT "entryCount" FROM "SecurityBlocklistFeedFetch""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(counts, [Some(3)]);

    // A feed holds 20,000 addresses, first those a person blocked, however long ago, then the
    // newest. A feed of one family keeps its places for that family.
    sqlx::query(
        r#"UPDATE "SecurityBlock" SET
               "createdAt" = now() - interval '1 year',
               "source" = CASE "indicatorType" || "value"
                   WHEN 'IpAddress2001:db8:beef::1' THEN 'Playbook' ELSE 'Person' END"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "version", "projectId", "indicatorType", "value", "source", "createdAt"
           )
           SELECT 1, $1, 'IpAddress', host('1.0.0.0'::inet + n), 'AutomaticResponse',
                  now() - interval '1 day' + n * interval '1 second'
           FROM generate_series(1, 20000) AS n"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    for (family, count, ends) in [
        ("Both", 20_000, ["1.0.0.3", "203.0.113.7"]),
        ("IPv6", 1, ["2001:db8:beef::1", "2001:db8:beef::1"]),
    ] {
        sqlx::query(r#"UPDATE "SecurityBlocklistFeed" SET "family" = $1"#)
            .bind(family)
            .execute(&pool)
            .await?;
        let feed = store.get_blocklist_feed(&feed_id).await?.ok_or("no feed")?;
        assert!(feed.entries.is_empty(), "read once a fetch is let in");
        let feed = store.hold_blocklist_feed_to_protections(feed).await?;
        let found = [feed.entries.first(), feed.entries.last()]
            .map(|entry| entry.map(|entry| entry.address.as_str()));
        assert_eq!(
            (feed.entries.len(), found),
            (count, ends.map(Some)),
            "{family}"
        );
    }
    Ok(())
}

/// Cisco's `.md5` fetch confirms held enforcement only when its checksum equals the checksum of
/// the list the firewall last fetched in full; an older slower fetch cannot overwrite a newer
/// confirmed list; a changed held set queues an `onlyDue` reconcile; and `usualFetchIntervalInSeconds`
/// is left untouched for the health job (#21784).
#[tokio::test]
async fn md5_fetch_confirms_only_matching_list_cas_guards_older_fetch_and_queues_reconcile(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let base = Utc::now() - Duration::minutes(20);
    let at = |mins: i64| base + Duration::minutes(mins);

    let add_block = |ip: &'static str, created: chrono::DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "SecurityBlock" (
                       "_id", "version", "projectId", "indicatorType", "value",
                       "action", "state", "reach", "source", "createdByActorType",
                       "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, 'IpAddress', $3, 'Block', 'Active', 'Edge', 'Person', 'System', $4, $4)"#,
            )
            .bind(id)
            .bind(project)
            .bind(ip)
            .bind(created)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    let b1 = add_block("35.205.11.131", at(0)).await?;
    let enc_secret = "blocklist-md5-parity-test-secret-0123456789";
    let config = PlatformConfig {
        encryption_secret: enc_secret.to_string(),
        token_signing_key: enc_secret.to_string(),
        ..PlatformConfig::default()
    };
    let feed_id = Uuid::new_v4();
    let secret = "md5-parity-secret-0123456789abcdef";
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.to_string(),
            project_id: project.to_string(),
            name: "Cisco SI Feed".to_string(),
            secret_hash: Some(hash_blocklist_secret(secret, enc_secret)),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: Vec::new(),
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;

    let state = Arc::new(PlatformDomainState::for_server(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(64)),
        ModelEventEmitters::recording(),
        &EnvSource::from_pairs([(SERVER_PRODUCTS_ENV_VAR, r#"{"securityEvents":true}"#)]),
    ));
    let app = common::router(Arc::clone(&state));
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service(&pool)?),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let rec_deps = ReconcileDeps::from_executor_deps(&exec_deps, SsrfPolicy::default());

    let feed_row = || {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"SELECT "servedConfirmedAt", "servedValues", "servedCount", "servedBodyMd5",
                          "usualFetchIntervalInSeconds"
                   FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
            )
            .bind(feed_id)
            .fetch_one(&pool)
            .await
        }
    };
    let block_state = |block_id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                r#"SELECT "state" FROM "SecurityBlockEnforcement"
                   WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(block_id)
            .bind(format!("Feed:{feed_id}"))
            .fetch_optional(&pool)
            .await
        }
    };
    let drain_reconciles = || {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Value>(
                r#"DELETE FROM "ou_jobs" WHERE "waiting_dedup_key" = $1 RETURNING "payload""#,
            )
            .bind(format!("security-blocklist-reconcile-{project}"))
            .fetch_all(&pool)
            .await
        }
    };

    // 1. Fetching `.md5` BEFORE any full list fetch must NOT confirm enforcement or queue reconcile.
    state.config.set_now(Some(at(1)));
    let md5_before = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt.md5"),
        &[],
        None,
    )
    .await?;
    assert_eq!(md5_before.status, StatusCode::OK);
    let row = feed_row().await?;
    assert!(row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("servedConfirmedAt")?
        .is_none());
    assert!(row.try_get::<Option<Value>, _>("servedValues")?.is_none());
    assert!(row.try_get::<Option<String>, _>("servedBodyMd5")?.is_none());
    assert!(row
        .try_get::<Option<i32>, _>("usualFetchIntervalInSeconds")?
        .is_none());
    assert!(drain_reconciles().await?.is_empty());

    reconcile_project(&rec_deps, project, at(1), false).await?;
    assert_eq!(block_state(b1).await?.as_deref(), Some("Pending"));

    // 2. Full list fetch writes held values/MD5, leaves usualFetchIntervalInSeconds NULL, and queues an `onlyDue` reconcile.
    state.config.set_now(Some(at(2)));
    let full1 = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(full1.status, StatusCode::OK);
    let full1_body = String::from_utf8(full1.body)?;
    let full1_md5 = md5_hex(&full1_body);
    let row = feed_row().await?;
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<Utc>>, _>("servedConfirmedAt")?
            .map(|t| t.timestamp()),
        Some(at(2).timestamp())
    );
    assert_eq!(
        row.try_get::<Option<Value>, _>("servedValues")?,
        Some(json!(["35.205.11.131"]))
    );
    assert_eq!(row.try_get::<Option<i32>, _>("servedCount")?, Some(1));
    assert_eq!(
        row.try_get::<Option<String>, _>("servedBodyMd5")?
            .as_deref(),
        Some(full1_md5.as_str())
    );
    assert!(row
        .try_get::<Option<i32>, _>("usualFetchIntervalInSeconds")?
        .is_none());
    let queued = drain_reconciles().await?;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["data"]["onlyDue"], json!(true));

    reconcile_project(&rec_deps, project, at(2), true).await?;
    assert_eq!(block_state(b1).await?.as_deref(), Some("Applied"));

    // 3. Matching `.md5` fetch refreshes `servedConfirmedAt` without touching `servedBodyMd5` or queueing reconcile.
    state.config.set_now(Some(at(6)));
    let md5_same = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt.md5"),
        &[],
        None,
    )
    .await?;
    assert_eq!(md5_same.status, StatusCode::OK);
    assert_eq!(String::from_utf8(md5_same.body)?, full1_md5);
    let row = feed_row().await?;
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<Utc>>, _>("servedConfirmedAt")?
            .map(|t| t.timestamp()),
        Some(at(6).timestamp())
    );
    assert!(row
        .try_get::<Option<i32>, _>("usualFetchIntervalInSeconds")?
        .is_none());
    assert!(drain_reconciles().await?.is_empty());

    // 4. A second block is added: `.md5` changes and MUST NOT mark the new block Applied until full fetch.
    let b2 = add_block("198.51.100.7", at(7)).await?;
    state.config.set_now(Some(at(8)));
    let md5_changed = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt.md5"),
        &[],
        None,
    )
    .await?;
    assert_eq!(md5_changed.status, StatusCode::OK);
    let row = feed_row().await?;
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<Utc>>, _>("servedConfirmedAt")?
            .map(|t| t.timestamp()),
        Some(at(6).timestamp())
    );
    assert_eq!(
        row.try_get::<Option<Value>, _>("servedValues")?,
        Some(json!(["35.205.11.131"]))
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("servedBodyMd5")?
            .as_deref(),
        Some(full1_md5.as_str())
    );
    assert!(drain_reconciles().await?.is_empty());

    reconcile_project(&rec_deps, project, at(8), false).await?;
    assert_eq!(block_state(b1).await?.as_deref(), Some("Applied"));
    assert_eq!(block_state(b2).await?.as_deref(), Some("Pending"));

    // 5. Full fetch at t=9 confirms both blocks and queues reconcile; reconciler marks b2 Applied.
    state.config.set_now(Some(at(9)));
    let full2 = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(full2.status, StatusCode::OK);
    assert_eq!(drain_reconciles().await?.len(), 1);
    reconcile_project(&rec_deps, project, at(9), true).await?;
    assert_eq!(block_state(b2).await?.as_deref(), Some("Applied"));

    // 6. An older slower fetch (t=5 < servedConfirmedAt t=9) must NOT overwrite the newer confirmed state.
    state.config.set_now(Some(at(5)));
    let stale_full = common::send(
        &app,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(stale_full.status, StatusCode::OK);
    let row = feed_row().await?;
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<Utc>>, _>("servedConfirmedAt")?
            .map(|t| t.timestamp()),
        Some(at(9).timestamp())
    );
    assert_eq!(
        row.try_get::<Option<Value>, _>("servedValues")?,
        Some(json!(["35.205.11.131", "198.51.100.7"]))
    );
    assert!(row
        .try_get::<Option<i32>, _>("usualFetchIntervalInSeconds")?
        .is_none());
    Ok(())
}
