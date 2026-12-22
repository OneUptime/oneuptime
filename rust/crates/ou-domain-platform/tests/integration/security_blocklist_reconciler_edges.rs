//! Edge-case live-PG + mock-HTTP tests for `security_blocklist_reconciler`
//! (`cloudflare/blocking.rs`, `cloudflare/destination.rs`, and `reconcile.rs`).

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{Duration, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_blocklist_reconciler::cloudflare::{
    find_cloudflare_destinations, find_cloudflare_project_ids_with_work, settle_cloudflare,
};
use ou_domain_platform::security_blocklist_reconciler::types::SupportVerdict;
use ou_domain_platform::security_blocklist_reconciler::{
    reconcile_project, ReconcileDeps, RewriteHostTransport,
};
use ou_domain_platform::security_cloud_waf::service::blocklist_mutex_key;
use ou_domain_platform::security_data_hooks::security_block_rules::{Action, IndicatorType};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST_SECRET: &str = "security-blocklist-reconciler-edges-secret-0123456789";

struct MockServer {
    base_url: String,
    handle: JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

type CfHandler = Arc<dyn Fn(Method, HeaderMap, Uri, Value) -> Response + Send + Sync>;

async fn spawn_cf(handler: CfHandler) -> TestResult<MockServer> {
    let router = Router::new()
        .fallback(
            |State(f): State<CfHandler>,
             method: Method,
             headers: HeaderMap,
             uri: Uri,
             body: Bytes| async move {
                let json_body = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                f(method, headers, uri, json_body)
            },
        )
        .with_state(handler);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(MockServer {
        base_url: format!("http://{addr}"),
        handle,
    })
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn local_ssrf() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

async fn build_deps(pool: &PgPool) -> TestResult<(ReconcileDeps, Arc<LocalCacheBackend>)> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let env = Arc::new(EnvSource::from_pairs([("ENCRYPTION_SECRET", TEST_SECRET)]));
    let cfg = PgServiceConfig {
        encryption_secret: TEST_SECRET.to_string(),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ));
    let cache = Arc::new(LocalCacheBackend::new(4096));
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
    )
    .with_env(env);
    let rec_deps = ReconcileDeps::from_executor_deps(&exec_deps, local_ssrf())
        .with_lock_cache(Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>))
        .with_fast_polling(true);
    Ok((rec_deps, cache))
}

async fn seed_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let pid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(pid)
    .bind(name)
    .bind(format!("edge-{}", pid.simple()))
    .execute(pool)
    .await?;
    Ok(pid)
}

async fn seed_block(
    pool: &PgPool,
    project_id: Uuid,
    indicator_type: &str,
    value: &str,
    action: &str,
    state: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action",
               "state", "reach", "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'Edge', 'edge test', 'System', NOW() - INTERVAL '5 minutes', NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(indicator_type)
    .bind(value)
    .bind(action)
    .bind(state)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_cf_conn(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    config: Value,
    secrets_json: Value,
    blocking_settings: Value,
    blocking_status: Option<Value>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let enc = encrypt(&secrets_json.to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "blockingSettings", "blockingStatus",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'cloudflare', TRUE, $4, $5, $6, $7, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(config)
    .bind(enc)
    .bind(blocking_settings)
    .bind(blocking_status)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn cloudflare_reconciler_covers_free_plan_access_rules_drift_busy_retries_skips_and_settle(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "CF Edges").await?;
    let now = Utc::now();

    // Protect 203.0.113.50 so Cloudflare skip rule filter removes it while keeping 203.0.113.60!
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IP Address', '203.0.113.50', 'office', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    #[derive(Default)]
    struct CfState {
        zones: Mutex<Vec<Value>>,
        lists: Mutex<HashMap<String, Value>>,
        list_items: Mutex<HashMap<String, Vec<Value>>>,
        rulesets: Mutex<HashMap<String, Value>>,
        access_rules: Mutex<Vec<Value>>,
        busy_once: Mutex<bool>,
        fail_bulk_status: Mutex<Option<String>>,
        create_rule_err: Mutex<Option<(StatusCode, Value)>>,
        fail_list_create: Mutex<Option<(StatusCode, Value)>>,
        fail_add_rule: Mutex<Option<(StatusCode, Value)>>,
        fail_read_back_once: Mutex<bool>,
    }
    let st = Arc::new(CfState::default());
    // Free plan account: 1 list allowed -> Block gets List, Challenge falls back to AccessRules!
    *st.zones.lock() = vec![json!({
        "id": "z1",
        "name": "free.example.com",
        "status": "active",
        "plan": { "legacy_id": "free" }
    })];
    // Existing custom ruleset with a drifted (disabled) OneUptime block rule + customer skip rule
    st.rulesets.lock().insert(
        "z1".to_string(),
        json!({
            "id": "rs-z1",
            "rules": [
                {
                    "id": "r-blk",
                    "ref": "oneuptime_blocklist_block",
                    "action": "block",
                    "expression": "(ip.src in $oneuptime_block)",
                    "enabled": false
                },
                {
                    "id": "r-skip",
                    "ref": "cust_skip",
                    "action": "skip",
                    "expression": "(ip.src in { 203.0.113.50 203.0.113.60 })",
                    "enabled": true
                }
            ]
        }),
    );
    let st_ref = Arc::clone(&st);

    let srv = spawn_cf(Arc::new(move |method, _headers, uri, body| {
        let path = uri.path();
        if method == Method::GET && path == "/client/v4/zones" {
            return reply(
                StatusCode::OK,
                json!({ "success": true, "result": *st_ref.zones.lock(), "result_info": { "page": 1, "total_pages": 1 } }),
            );
        }
        if method == Method::GET && path == "/client/v4/accounts/acc-1/rules/lists" {
            let list: Vec<Value> = st_ref.lists.lock().values().cloned().collect();
            return reply(StatusCode::OK, json!({ "success": true, "result": list }));
        }
        if method == Method::POST && path == "/client/v4/accounts/acc-1/rules/lists" {
            if let Some((code, err)) = st_ref.fail_list_create.lock().take() {
                return reply(code, err);
            }
            let id = format!("list-{}", Uuid::new_v4().simple());
            let obj = json!({
                "id": id,
                "name": body["name"],
                "description": body["description"],
                "num_items": 0
            });
            st_ref.lists.lock().insert(id.clone(), obj.clone());
            st_ref.list_items.lock().insert(id, Vec::new());
            return reply(StatusCode::OK, json!({ "success": true, "result": obj }));
        }
        if path.starts_with("/client/v4/accounts/acc-1/rules/lists/") && path.ends_with("/items") {
            let lid = path
                .trim_start_matches("/client/v4/accounts/acc-1/rules/lists/")
                .trim_end_matches("/items");
            if method == Method::GET {
                if *st_ref.fail_read_back_once.lock() {
                    *st_ref.fail_read_back_once.lock() = false;
                    return reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "success": false, "errors": [{ "code": 500, "message": "readback boom" }] }));
                }
                let items = st_ref.list_items.lock().get(lid).cloned().unwrap_or_default();
                return reply(StatusCode::OK, json!({ "success": true, "result": items }));
            }
            if method == Method::POST {
                let mut busy = st_ref.busy_once.lock();
                if *busy {
                    *busy = false;
                    return reply(StatusCode::BAD_REQUEST, json!({ "success": false, "errors": [{ "code": 10035, "message": "A pending bulk operation is already in progress" }] }));
                }
                drop(busy);
                if st_ref.fail_bulk_status.lock().is_none() {
                    let mut map = st_ref.list_items.lock();
                    let entry = map.entry(lid.to_string()).or_default();
                    if let Some(arr) = body.as_array() {
                        for item in arr {
                            entry.push(json!({
                                "id": format!("it-{}", Uuid::new_v4().simple()),
                                "ip": item["ip"],
                                "comment": item["comment"],
                            }));
                        }
                    }
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": { "operation_id": "op-1" } }));
            }
            if method == Method::DELETE {
                if st_ref.fail_bulk_status.lock().is_none() {
                    let ids: Vec<String> = body["items"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|x| x["id"].as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    if let Some(items) = st_ref.list_items.lock().get_mut(lid) {
                        items.retain(|it| !ids.contains(&it["id"].as_str().unwrap_or("").to_string()));
                    }
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": { "operation_id": "op-1" } }));
            }
        }
        if method == Method::DELETE && path.starts_with("/client/v4/accounts/acc-1/rules/lists/") {
            let lid = path.trim_start_matches("/client/v4/accounts/acc-1/rules/lists/");
            st_ref.lists.lock().remove(lid);
            return reply(StatusCode::OK, json!({ "success": true, "result": { "id": lid } }));
        }
        if path == "/client/v4/accounts/acc-1/rules/lists/bulk_operations/op-1" {
            if let Some(err_msg) = st_ref.fail_bulk_status.lock().take() {
                return reply(StatusCode::OK, json!({ "success": true, "result": { "id": "op-1", "status": "failed", "error": err_msg } }));
            }
            return reply(StatusCode::OK, json!({ "success": true, "result": { "id": "op-1", "status": "completed" } }));
        }
        if path.contains("/rulesets/phases/http_request_firewall_custom/entrypoint") && method == Method::GET {
            let zid = path.split('/').nth(4).unwrap_or("");
            if let Some(rs) = st_ref.rulesets.lock().get(zid) {
                return reply(StatusCode::OK, json!({ "success": true, "result": rs.clone() }));
            }
            return reply(StatusCode::NOT_FOUND, json!({ "success": false, "errors": [{ "code": 10003, "message": "not found" }] }));
        }
        if path.contains("/rulesets/") && path.contains("/rules/") && method == Method::PATCH {
            let zid = path.split('/').nth(4).unwrap_or("");
            let rid = path.rsplit('/').next().unwrap_or("");
            let mut rss = st_ref.rulesets.lock();
            if let Some(rs) = rss.get_mut(zid) {
                if let Some(arr) = rs["rules"].as_array_mut() {
                    for r in arr {
                        if r["id"].as_str() == Some(rid) {
                            r["enabled"] = json!(true);
                            r["action"] = body["action"].clone();
                            r["expression"] = body["expression"].clone();
                        }
                    }
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": rs.clone() }));
            }
        }
        if path.contains("/rulesets/") && path.ends_with("/rules") && method == Method::POST {
            if let Some((code, err)) = st_ref.fail_add_rule.lock().take() {
                return reply(code, err);
            }
            let zid = path.split('/').nth(4).unwrap_or("");
            let mut rss = st_ref.rulesets.lock();
            if let Some(rs) = rss.get_mut(zid) {
                let mut rule = body.clone();
                rule["id"] = json!(format!("r-{}", Uuid::new_v4().simple()));
                if let Some(arr) = rs["rules"].as_array_mut() {
                    arr.push(rule);
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": rs.clone() }));
            }
        }
        if path.contains("/rulesets/") && path.contains("/rules/") && method == Method::DELETE {
            let zid = path.split('/').nth(4).unwrap_or("");
            let rid = path.rsplit('/').next().unwrap_or("");
            if let Some(rs) = st_ref.rulesets.lock().get_mut(zid) {
                if let Some(arr) = rs["rules"].as_array_mut() {
                    arr.retain(|r| r["id"].as_str() != Some(rid));
                }
            }
            return reply(StatusCode::OK, json!({ "success": true, "result": {} }));
        }
        if path == "/client/v4/accounts/acc-1/firewall/access_rules/rules" && method == Method::GET {
            let rules = st_ref.access_rules.lock().clone();
            return reply(
                StatusCode::OK,
                json!({ "success": true, "result": rules, "result_info": { "page": 1, "total_pages": 1 } }),
            );
        }
        if path == "/client/v4/accounts/acc-1/firewall/access_rules/rules" && method == Method::POST {
            if let Some((code, err)) = st_ref.create_rule_err.lock().take() {
                return reply(code, err);
            }
            let id = format!("ar-{}", Uuid::new_v4().simple());
            let obj = json!({
                "id": id,
                "mode": body["mode"],
                "configuration": body["configuration"],
                "notes": body["notes"],
            });
            st_ref.access_rules.lock().push(obj.clone());
            return reply(StatusCode::OK, json!({ "success": true, "result": obj }));
        }
        if path.starts_with("/client/v4/accounts/acc-1/firewall/access_rules/rules/") && method == Method::DELETE {
            let rid = path.rsplit('/').next().unwrap_or("");
            st_ref.access_rules.lock().retain(|r| r["id"].as_str() != Some(rid));
            return reply(StatusCode::OK, json!({ "success": true, "result": { "id": rid } }));
        }
        reply(StatusCode::NOT_FOUND, json!({ "success": false, "errors": [{ "code": 404, "message": format!("unhandled {method} {path}") }] }))
    }))
    .await?;

    // Seed Cloudflare connection with zoneIds as comma string
    let base_transport = Arc::clone(&deps.transport);
    let deps = deps.with_transport(Arc::new(RewriteHostTransport::new(
        base_transport,
        [("https://api.cloudflare.com", srv.base_url.as_str())],
    )));
    let conn_id = seed_cf_conn(
        &pool,
        project_id,
        "Main CF",
        json!({ "accountId": "acc-1", "zoneIds": "z1" }),
        json!({ "apiToken": "cf-tok" }),
        json!({ "isEnabled": true, "setupRequestedAt": now.to_rfc3339() }),
        None,
    )
    .await?;

    // Seed blocks: Block IP (goes to list), Challenge IP (goes to IP Access Rules on Free plan!),
    // Challenge /25 CIDR (unsupported by IP Access Rules!), Challenge ASN (goes to Access Rules),
    // and an unsupported FileHash indicator!
    let b_blk = seed_block(
        &pool,
        project_id,
        "IpAddress",
        "198.51.100.1",
        "Block",
        "Active",
    )
    .await?;
    let b_ch = seed_block(
        &pool,
        project_id,
        "IpAddress",
        "198.51.100.2",
        "Challenge",
        "Active",
    )
    .await?;
    let _b_ch_cidr = seed_block(
        &pool,
        project_id,
        "IpRange",
        "198.51.100.0/25",
        "Challenge",
        "Active",
    )
    .await?;
    let _b_asn = seed_block(&pool, project_id, "Asn", "AS64512", "Challenge", "Active").await?;
    let _b_hash = seed_block(
        &pool,
        project_id,
        "FileSha256",
        "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
        "Block",
        "Active",
    )
    .await?;

    // Exercise Busy retry during bulk op add!
    *st.busy_once.lock() = true;
    let pass1 = reconcile_project(&deps, project_id, now, false).await?;
    let status_val: Value = sqlx::query_scalar(
        r#"SELECT "blockingStatus" FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pass1.destinations, 1);
    assert!(pass1.applied >= 3, "pass1={pass1:?} status={status_val:?}");
    assert!(
        pass1.failed >= 2,
        "unsupported CIDR + hash should fail: {pass1:?}"
    );

    // Verify skip_addresses had protected 203.0.113.50 removed while keeping 203.0.113.60
    assert_eq!(
        status_val["zones"][0]["skipAddresses"],
        json!(["203.0.113.60"])
    );
    assert_eq!(
        status_val["zones"][0]["rules"][0]["state"],
        json!("Enforcing")
    );

    // Test bulk op failure ("maximum items limit exceeded") & post-write read-back failure
    let _b_blk2 = seed_block(
        &pool,
        project_id,
        "IpAddress",
        "198.51.100.9",
        "Block",
        "Active",
    )
    .await?;
    *st.fail_bulk_status.lock() = Some("maximum list items limit exceeded".to_string());
    let pass_full = reconcile_project(&deps, project_id, now + Duration::minutes(1), false).await?;
    assert!(pass_full.failed >= 1);

    // Test AccessRules LimitReached on new Challenge IP
    let _b_ch2 = seed_block(
        &pool,
        project_id,
        "IpAddress",
        "198.51.100.10",
        "Challenge",
        "Active",
    )
    .await?;
    *st.create_rule_err.lock() = Some((
        StatusCode::BAD_REQUEST,
        json!({ "success": false, "errors": [{ "code": 10009, "message": "limit reached" }] }),
    ));
    let _ = reconcile_project(&deps, project_id, now + Duration::minutes(2), false).await?;

    // Lift both b_blk and b_ch -> exercises list delete + access rule delete, plus post-write read-back failure
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "_id" IN ($1, $2)"#)
        .bind(b_blk)
        .bind(b_ch)
        .execute(&pool)
        .await?;
    *st.fail_read_back_once.lock() = true;
    let _ = reconcile_project(&deps, project_id, now + Duration::minutes(3), false).await?;
    // Next pass succeeds read-back and transitions to Removed
    let pass_rem = reconcile_project(&deps, project_id, now + Duration::minutes(10), false).await?;
    assert!(pass_rem.removed >= 2, "pass_rem={pass_rem:?}");

    // Test find_cloudflare_project_ids_with_work with pagination `after` cursor
    let due_ids = find_cloudflare_project_ids_with_work(
        &pool,
        Some(Uuid::nil()),
        10,
        now + Duration::hours(1),
    )
    .await?;
    assert!(due_ids.contains(&project_id));

    // Test settle_cloudflare: lock held skips; then released tears down rules, list (with manual item kept!), and access rules!
    let req_iso = (now + Duration::minutes(15)).to_rfc3339();
    sqlx::query(
        r#"UPDATE "SecurityEventConnection"
           SET "blockingSettings" = $1
           WHERE "_id" = $2"#,
    )
    .bind(json!({ "isEnabled": false, "removalRequestedAt": req_iso }))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    // Add a manual non-OneUptime item into the list so tear_down keeps the list and warns!
    if let Some((_, items)) = st.list_items.lock().iter_mut().next() {
        items.push(json!({ "id": "manual-1", "ip": "198.51.100.250", "comment": "added by ops" }));
    }

    // Hold lock -> settle_cloudflare skips
    let lock_key = blocklist_mutex_key("Cloudflare:acc-1");
    let _ = AtomicCacheBackend::set_if_absent(
        cache.as_ref(),
        &lock_key,
        "other".to_string(),
        std::time::Duration::from_secs(60),
    )
    .await?;
    settle_cloudflare(
        &pool,
        project_id,
        TEST_SECRET,
        None,
        &deps.transport,
        Some(cache.as_ref()),
        now + Duration::minutes(16),
        true,
    )
    .await?;
    let _ = AtomicCacheBackend::delete_if_value(cache.as_ref(), &lock_key, "other").await?;

    // Release lock -> settle_cloudflare tears down!
    settle_cloudflare(
        &pool,
        project_id,
        TEST_SECRET,
        None,
        &deps.transport,
        Some(cache.as_ref()),
        now + Duration::minutes(16),
        true,
    )
    .await?;
    let settled_status: Value = sqlx::query_scalar(
        r#"SELECT "blockingStatus" FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(settled_status["removalDoneFor"], json!(req_iso));
    assert!(settled_status["error"]
        .as_str()
        .is_some_and(|e| e.contains("someone added addresses")));

    // Broken destinations (missing apiToken / missing accountId) + multiple connections display name + settle_gone_destinations
    let p2 = seed_project(&pool, "Broken CF").await?;
    let _no_tok = seed_cf_conn(
        &pool,
        p2,
        "Missing Token",
        json!({ "accountId": "acc-2", "zoneId": "z2" }),
        json!({}),
        json!({ "isEnabled": true }),
        None,
    )
    .await?;
    let _no_acc = seed_cf_conn(
        &pool,
        p2,
        "Missing Account",
        json!({ "zoneIds": ["z3"] }),
        json!({ "apiToken": "tok" }),
        json!({ "isEnabled": true }),
        None,
    )
    .await?;
    let dests =
        find_cloudflare_destinations(&pool, p2, TEST_SECRET, None, &deps.transport, now, true)
            .await?;
    assert_eq!(dests.len(), 2);
    assert!(dests[0].name().contains("Missing Token"));
    assert!(dests[0].prepare().await.is_err());
    assert!(dests[0].read_back().await.is_err());
    assert!(dests[0].apply(&[]).await.is_err());
    assert!(dests[0].remove(&[]).await.is_err());
    assert!(matches!(
        dests[0].supports(IndicatorType::IpAddress, Action::Block, "198.51.100.1"),
        SupportVerdict::Unsupported { .. }
    ));
    assert!(dests[0]
        .capacity()
        .await
        .map_err(|e| e.message)?
        .limit
        .is_none());

    // Reconcile project with broken destinations -> record_destination_failure runs + settle_gone_destinations settles removed dest
    let b_p2 = seed_block(&pool, p2, "IpAddress", "198.51.100.55", "Block", "Active").await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Cloudflare', 'Cloudflare:gone-conn', 'Old CF', 'Applied', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(p2)
    .bind(b_p2)
    .execute(&pool)
    .await?;
    let broken_pass = reconcile_project(&deps, p2, now, false).await?;
    assert_eq!(broken_pass.failed_destinations, 2);
    assert_eq!(broken_pass.removed, 1);
    let gone_row = sqlx::query(
        r#"SELECT "state", "error" FROM "SecurityBlockEnforcement" WHERE "destinationKey" = 'Cloudflare:gone-conn'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(gone_row.try_get::<String, _>("state")?, "Removed");
    assert!(gone_row
        .try_get::<Option<String>, _>("error")?
        .unwrap_or_default()
        .contains("no longer enforces"));
    Ok(())
}

#[derive(Debug)]
struct FailingLockCache;

#[async_trait]
impl AtomicCacheBackend for FailingLockCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("lock backend down".to_string()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("lock backend down".to_string()))
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("lock backend down".to_string()))
    }
}

#[tokio::test]
async fn cloudflare_and_reconcile_polish_covers_no_rule_left_check_drift_errors_readback_and_timelines(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "CF Polish").await?;
    let now = Utc::now();

    // Seed a SecurityCase so write_row exercises BOTH COLOR_ENFORCED and COLOR_NOT_APPLIED timeline posts!
    let status_id = Uuid::new_v4();
    let priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Open', 'open', '#3b82f6', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "source", "securityCaseStatusId", "securityCasePriorityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 1, 'SEC-1', 'Edge Case', 'Manual', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(priority_id)
    .execute(&pool)
    .await?;

    #[derive(Default)]
    struct PolishCf {
        zones: Mutex<Vec<Value>>,
        lists: Mutex<HashMap<String, Value>>,
        list_items: Mutex<HashMap<String, Vec<Value>>>,
        rulesets: Mutex<HashMap<String, Value>>,
        access_rules: Mutex<Vec<Value>>,
        fail_post_items_500: Mutex<bool>,
        fail_get_items_on_call: Mutex<u32>,
        get_items_calls: Mutex<u32>,
        fail_bulk_msg: Mutex<Option<String>>,
        fail_access_403: Mutex<bool>,
        fail_delete_list_err: Mutex<bool>,
    }
    let st = Arc::new(PolishCf::default());
    // Two zones: z-clean (Pro, 0 custom rules -> add_custom_rule POST path!)
    // and z-full (Free, 5 customer rules -> AccessRulesReason::NoRuleLeft when used alone!)
    *st.zones.lock() = vec![json!({
        "id": "z-clean",
        "name": "clean.example.com",
        "status": "active",
        "plan": { "legacy_id": "pro" }
    })];
    st.rulesets.lock().insert(
        "z-clean".to_string(),
        json!({ "id": "rs-clean", "rules": [] }),
    );
    let st_ref = Arc::clone(&st);
    let srv = spawn_cf(Arc::new(move |method, _h, uri, body| {
        let path = uri.path();
        if method == Method::GET && path == "/client/v4/zones" {
            return reply(
                StatusCode::OK,
                json!({ "success": true, "result": *st_ref.zones.lock(), "result_info": { "page": 1, "total_pages": 1 } }),
            );
        }
        if method == Method::GET && path == "/client/v4/accounts/acc-p/rules/lists" {
            let list: Vec<Value> = st_ref.lists.lock().values().cloned().collect();
            return reply(StatusCode::OK, json!({ "success": true, "result": list }));
        }
        if method == Method::POST && path == "/client/v4/accounts/acc-p/rules/lists" {
            let id = format!("list-{}", Uuid::new_v4().simple());
            let obj = json!({ "id": id, "name": body["name"], "description": body["description"], "num_items": 0 });
            st_ref.lists.lock().insert(id.clone(), obj.clone());
            st_ref.list_items.lock().insert(id, Vec::new());
            return reply(StatusCode::OK, json!({ "success": true, "result": obj }));
        }
        if path.starts_with("/client/v4/accounts/acc-p/rules/lists/") && path.ends_with("/items") {
            let lid = path
                .trim_start_matches("/client/v4/accounts/acc-p/rules/lists/")
                .trim_end_matches("/items");
            if method == Method::GET {
                let mut cnt = st_ref.get_items_calls.lock();
                *cnt += 1;
                let target = *st_ref.fail_get_items_on_call.lock();
                if target > 0 && *cnt == target {
                    return reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "success": false, "errors": [{ "code": 500, "message": "post-write readback fail" }] }));
                }
                let items = st_ref.list_items.lock().get(lid).cloned().unwrap_or_default();
                return reply(StatusCode::OK, json!({ "success": true, "result": items }));
            }
            if method == Method::POST {
                if *st_ref.fail_post_items_500.lock() {
                    return reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "success": false, "errors": [{ "code": 500, "message": "write fail" }] }));
                }
                if st_ref.fail_bulk_msg.lock().is_none() {
                    let mut map = st_ref.list_items.lock();
                    let entry = map.entry(lid.to_string()).or_default();
                    if let Some(arr) = body.as_array() {
                        for item in arr {
                            entry.push(json!({ "id": format!("it-{}", Uuid::new_v4().simple()), "ip": item["ip"], "comment": item["comment"] }));
                        }
                    }
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": { "operation_id": "op-p" } }));
            }
            if method == Method::DELETE {
                if st_ref.fail_bulk_msg.lock().is_none() {
                    let ids: Vec<String> = body["items"].as_array().map(|a| a.iter().filter_map(|x| x["id"].as_str().map(str::to_string)).collect()).unwrap_or_default();
                    if let Some(items) = st_ref.list_items.lock().get_mut(lid) {
                        items.retain(|it| !ids.contains(&it["id"].as_str().unwrap_or("").to_string()));
                    }
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": { "operation_id": "op-p" } }));
            }
        }
        if method == Method::DELETE && path.starts_with("/client/v4/accounts/acc-p/rules/lists/") {
            if *st_ref.fail_delete_list_err.lock() {
                return reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "success": false, "errors": [{ "code": 500, "message": "delete list err" }] }));
            }
            let lid = path.trim_start_matches("/client/v4/accounts/acc-p/rules/lists/");
            st_ref.lists.lock().remove(lid);
            return reply(StatusCode::OK, json!({ "success": true, "result": { "id": lid } }));
        }
        if path == "/client/v4/accounts/acc-p/rules/lists/bulk_operations/op-p" {
            if let Some(msg) = st_ref.fail_bulk_msg.lock().take() {
                return reply(StatusCode::OK, json!({ "success": true, "result": { "id": "op-p", "status": "failed", "error": msg } }));
            }
            return reply(StatusCode::OK, json!({ "success": true, "result": { "id": "op-p", "status": "completed" } }));
        }
        if path.contains("/rulesets/phases/http_request_firewall_custom/entrypoint") && method == Method::GET {
            let zid = path.split('/').nth(4).unwrap_or("");
            if let Some(rs) = st_ref.rulesets.lock().get(zid) {
                return reply(StatusCode::OK, json!({ "success": true, "result": rs.clone() }));
            }
            return reply(StatusCode::NOT_FOUND, json!({ "success": false, "errors": [{ "code": 10003, "message": "missing" }] }));
        }
        if path.contains("/rulesets/") && path.ends_with("/rules") && method == Method::POST {
            let zid = path.split('/').nth(4).unwrap_or("");
            let mut rss = st_ref.rulesets.lock();
            if let Some(rs) = rss.get_mut(zid) {
                let mut rule = body.clone();
                rule["id"] = json!(format!("r-{}", Uuid::new_v4().simple()));
                if let Some(arr) = rs["rules"].as_array_mut() {
                    arr.push(rule);
                }
                return reply(StatusCode::OK, json!({ "success": true, "result": rs.clone() }));
            }
        }
        if path.contains("/rulesets/") && path.contains("/rules/") && method == Method::DELETE {
            return reply(StatusCode::OK, json!({ "success": true, "result": {} }));
        }
        if path == "/client/v4/accounts/acc-p/firewall/access_rules/rules" && method == Method::GET {
            let rules = st_ref.access_rules.lock().clone();
            return reply(StatusCode::OK, json!({ "success": true, "result": rules, "result_info": { "page": 1, "total_pages": 1 } }));
        }
        if path == "/client/v4/accounts/acc-p/firewall/access_rules/rules" && method == Method::POST {
            if *st_ref.fail_access_403.lock() {
                return reply(StatusCode::FORBIDDEN, json!({ "success": false, "errors": [{ "code": 10000, "message": "auth error" }] }));
            }
            let obj = json!({ "id": format!("ar-{}", Uuid::new_v4().simple()), "mode": body["mode"], "configuration": body["configuration"], "notes": body["notes"] });
            st_ref.access_rules.lock().push(obj.clone());
            return reply(StatusCode::OK, json!({ "success": true, "result": obj }));
        }
        reply(StatusCode::NOT_FOUND, json!({ "success": false, "errors": [{ "code": 404, "message": "not found" }] }))
    }))
    .await?;

    let base_transport = Arc::clone(&deps.transport);
    let deps = deps.with_transport(Arc::new(RewriteHostTransport::new(
        base_transport,
        [("https://api.cloudflare.com", srv.base_url.as_str())],
    )));
    let conn_id = seed_cf_conn(
        &pool,
        project_id,
        "Polish CF",
        json!({ "accountId": "acc-p", "zoneIds": ["z-clean"] }),
        json!({ "apiToken": "tok" }),
        json!({ "isEnabled": true, "setupRequestedAt": now.to_rfc3339() }),
        None,
    )
    .await?;

    // Seed blocks tied to securityCaseId so timeline writes fire on Applied + Failed!
    let b1 = Uuid::new_v4();
    let b_bad = Uuid::new_v4();
    for (id, ind, val) in [
        (b1, "IpAddress", "198.51.100.11"),
        (
            b_bad,
            "FileSha256",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "_id", "version", "projectId", "securityCaseId", "indicatorType", "value", "action",
                   "state", "reach", "reason", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'Block', 'Active', 'Edge', 'case block', 'System', NOW() - INTERVAL '5 minutes', NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(case_id)
        .bind(ind)
        .bind(val)
        .execute(&pool)
        .await?;
    }

    // 1. Failing AtomicCacheBackend -> DestinationOutcome::Locked!
    let locked_deps = ReconcileDeps {
        lock_cache: Some(Arc::new(FailingLockCache)),
        ..deps.clone()
    };
    let locked_res = reconcile_project(&locked_deps, project_id, now, false).await?;
    assert_eq!(locked_res.skipped, 1);

    // 2. First real pass: calls add_custom_rule (POST), applies b1, fails b_bad, writes 2 timeline rows!
    let p1 = reconcile_project(&deps, project_id, now, false).await?;
    assert_eq!(p1.applied, 1);
    assert_eq!(p1.failed, 1);
    let feed_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_cnt, 2);

    // 3. only_due=true immediately after -> DestinationOutcome::Skipped!
    let p_skip = reconcile_project(&deps, project_id, now + Duration::seconds(10), true).await?;
    assert_eq!(p_skip.skipped, 1);

    // 4. Stale lastConfirmedAt (> 1h) with only_due=true -> triggers due read-back + confirmations_by_time!
    let p_refresh = reconcile_project(&deps, project_id, now + Duration::hours(2), true).await?;
    assert_eq!(p_refresh.applied, 1);

    // 5. Write failure (POST /items 500) -> COULD_NOT_WRITE + record_destination_failure!
    let b2 = seed_block(
        &pool,
        project_id,
        "IpAddress",
        "198.51.100.12",
        "Block",
        "Active",
    )
    .await?;
    *st.fail_post_items_500.lock() = true;
    let p_wfail = reconcile_project(
        &deps,
        project_id,
        now + Duration::hours(2) + Duration::minutes(1),
        false,
    )
    .await?;
    assert_eq!(p_wfail.failed_destinations, 1);
    *st.fail_post_items_500.lock() = false;

    // 6. Post-write read_back failure (GET /items fails on 2nd read in pass) + ended block -> hits COULD_NOT_READ_BACK on BOTH active & ended!
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "_id" = $1"#)
        .bind(b1)
        .execute(&pool)
        .await?;
    *st.get_items_calls.lock() = 0;
    *st.fail_get_items_on_call.lock() = 2;
    let _ = reconcile_project(
        &deps,
        project_id,
        now + Duration::hours(2) + Duration::minutes(5),
        false,
    )
    .await?;
    *st.fail_get_items_on_call.lock() = 0;

    // 7. Generic bulk op failed on add (non-limit) + AccessRules 403 MissingPermission on ASN!
    let _b3 = seed_block(
        &pool,
        project_id,
        "IpAddress",
        "198.51.100.13",
        "Block",
        "Active",
    )
    .await?;
    let _b_asn = seed_block(&pool, project_id, "Asn", "AS64555", "Block", "Active").await?;
    *st.fail_bulk_msg.lock() = Some("transient list error".to_string());
    *st.fail_access_403.lock() = true;
    let _ = reconcile_project(
        &deps,
        project_id,
        now + Duration::hours(2) + Duration::minutes(10),
        false,
    )
    .await?;
    *st.fail_access_403.lock() = false;

    // 8. Generic bulk op failed on remove!
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "_id" = $1"#)
        .bind(b2)
        .execute(&pool)
        .await?;
    *st.fail_bulk_msg.lock() = Some("remove op failed".to_string());
    let _ = reconcile_project(
        &deps,
        project_id,
        now + Duration::hours(2) + Duration::minutes(15),
        false,
    )
    .await?;

    // 9. Drift check after >1h: delete list & disable rule in Cloudflare, run check()!
    st.lists.lock().clear();
    if let Some(rs) = st.rulesets.lock().get_mut("z-clean") {
        if let Some(arr) = rs["rules"].as_array_mut() {
            for r in arr {
                r["enabled"] = json!(false);
            }
        }
    }
    let _ = reconcile_project(&deps, project_id, now + Duration::hours(5), false).await?;

    // 10. Zone with 5 full custom rules -> AccessRulesReason::NoRuleLeft!
    let p_full_rules = seed_project(&pool, "CF NoRuleLeft").await?;
    *st.zones.lock() = vec![json!({
        "id": "z-full",
        "name": "full.example.com",
        "status": "active",
        "plan": { "legacy_id": "free" }
    })];
    st.rulesets.lock().insert(
        "z-full".to_string(),
        json!({
            "id": "rs-full",
            "rules": [
                { "id": "r1", "ref": "c1", "action": "block", "expression": "true", "enabled": true },
                { "id": "r2", "ref": "c2", "action": "block", "expression": "true", "enabled": true },
                { "id": "r3", "ref": "c3", "action": "block", "expression": "true", "enabled": true },
                { "id": "r4", "ref": "c4", "action": "block", "expression": "true", "enabled": true },
                { "id": "r5", "ref": "c5", "action": "block", "expression": "true", "enabled": true }
            ]
        }),
    );
    let conn_full = seed_cf_conn(
        &pool,
        p_full_rules,
        "Full Rules CF",
        json!({ "accountId": "acc-p", "zoneIds": ["z-full"] }),
        json!({ "apiToken": "tok" }),
        json!({ "isEnabled": true, "setupRequestedAt": now.to_rfc3339() }),
        None,
    )
    .await?;
    let _ = seed_block(
        &pool,
        p_full_rules,
        "IpAddress",
        "198.51.100.77",
        "Block",
        "Active",
    )
    .await?;
    let _ = reconcile_project(&deps, p_full_rules, now, false).await?;
    let full_st: Value = sqlx::query_scalar(
        r#"SELECT "blockingStatus" FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(conn_full)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        full_st["actions"][0]["choice"]["reason"],
        json!("NoRuleLeft")
    );

    // 11. settle_cloudflare failure + retry backoff skip + Debug formatting
    let req_iso = (now + Duration::hours(6)).to_rfc3339();
    sqlx::query(r#"UPDATE "SecurityEventConnection" SET "blockingSettings" = $1 WHERE "_id" = $2"#)
        .bind(json!({ "isEnabled": false, "removalRequestedAt": req_iso }))
        .bind(conn_id)
        .execute(&pool)
        .await?;
    // Re-seed one list owned by OneUptime and fail its deletion -> settle records error!
    let del_lid = "list-del-fail".to_string();
    st.lists.lock().insert(
        del_lid.clone(),
        json!({ "id": del_lid, "name": "oneuptime_block", "description": "Managed by OneUptime", "num_items": 1 }),
    );
    st.list_items.lock().insert(
        del_lid.clone(),
        vec![json!({ "id": "i1", "ip": "198.51.100.11", "comment": "OneUptime blocklist" })],
    );
    *st.fail_bulk_msg.lock() = Some("teardown bulk fail".to_string());
    settle_cloudflare(
        &pool,
        project_id,
        TEST_SECRET,
        None,
        &deps.transport,
        Some(cache.as_ref()),
        now + Duration::hours(6) + Duration::seconds(5),
        true,
    )
    .await?;
    // Immediately re-calling settle_cloudflare within retry backoff skips!
    settle_cloudflare(
        &pool,
        project_id,
        TEST_SECRET,
        None,
        &deps.transport,
        Some(cache.as_ref()),
        now + Duration::hours(6) + Duration::seconds(10),
        true,
    )
    .await?;
    // Debug formatting of CloudflareDestination
    let dests = find_cloudflare_destinations(
        &pool,
        p_full_rules,
        TEST_SECRET,
        None,
        &deps.transport,
        now,
        true,
    )
    .await?;
    assert!(!format!("{:?}", dests).is_empty());
    Ok(())
}
