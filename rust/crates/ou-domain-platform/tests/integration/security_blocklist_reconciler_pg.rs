//! Comprehensive PostgreSQL + mock HTTP server integration tests for the full Blocklist Reconciler
//! (`SecurityBlocklist:ReconcileProject` & `SecurityBlocklist:ReconcileSecurityBlocklist`):
//!
//! 1. **Cloudflare**: IP Lists (`oneuptime_block`, `oneuptime_challenge`), custom WAF ruleset,
//!    bulk op polling, ASN IP Access Rule, rule-turned-off drift detection, lift/expire removal,
//!    and `settle_cloudflare` teardown keeping lists that hold non-OneUptime manual items.
//! 2. **Cloud WAFs (AWS WAF, Azure WAF App Gateway, Google Cloud Armor)**: real create/update/remove,
//!    IPv4-only App Gateway refusal of IPv6, challenge refusals, and `SecurityBlockCloudWaf` status.
//! 3. **Firewall Feeds**: `Pending` before fetch, stale pre-block `servedConfirmedAt` ignored,
//!    `Applied` after fresh fetch, IPv4-only family refusal, and `challengeFallsBackToBlock`.
//! 4. **Microsoft Defender, CrowdStrike Falcon, and CrowdSec LAPI**:
//!    - Defender Entra OAuth, 8-group IPv6 expansion, `BlockAndRemediate` for `BlockAndQuarantine`,
//!      `Reach::Edge` silent skip vs `Reach::Everywhere` enforcement, `move_ends`, and `BatchDelete`
//!      404 -> single DELETE fallback.
//!    - CrowdStrike OAuth, SHA-256 enforcement, SHA-1 refusal, `PATCH` `move_ends`, and `DELETE`.
//!    - CrowdSec `/v1/watchers/login` (`User-Agent: OneUptime/<version>`), `/v1/allowlists` refusal,
//!      `ban` + `captcha` + `AS` decisions, 7-day rolling TTL add-before-delete renewal at `<= 3d`,
//!      and `DELETE /v1/decisions/{id}`.
//! 5. **Held-back protection (`#10640`), exponential retry backoff & `only_due`, destination mutex
//!    lock contention enqueueing a delayed retry, and `SecurityBlocklist:ReconcileSecurityBlocklist`
//!    per-project queueing respecting `retryAt` and read-back intervals**.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_block_destinations::find_for_project;
use ou_domain_platform::security_blocklist_reconciler::types::{
    provider_name, sweep_range, SECURITY_BLOCK_HELD_BACK_PREFIX,
};
use ou_domain_platform::security_blocklist_reconciler::{
    reconcile_project, ReconcileDeps, RewriteHostTransport,
};
use ou_domain_platform::security_cloud_waf::service::blocklist_mutex_key;
use ou_domain_platform::security_playbook_blocklist::SecurityPlaybookBlocklistExecutor;
use ou_domain_platform::state::{PlatformConfig, PlatformStore};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST_SECRET: &str = "security-blocklist-reconciler-test-secret-0123456789";
const SUBSCRIPTION: &str = "0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c";
const WEB_ACL_ID: &str = "a1b2c3d4-0000-4000-8000-000000000002";

struct MockServer {
    base_url: String,
    handle: JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_router(router: Router) -> TestResult<MockServer> {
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

fn local_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

async fn build_deps(
    pool: &PgPool,
) -> TestResult<(ExecutorDeps, ReconcileDeps, Arc<LocalCacheBackend>)> {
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
    let rec_deps = ReconcileDeps::from_executor_deps(&exec_deps, local_ssrf_policy())
        .with_lock_cache(Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>))
        .with_fast_polling(true);
    Ok((exec_deps, rec_deps, cache))
}

async fn seed_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 1, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("slug-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_case(pool: &PgPool, project_id: Uuid, number: i32, title: &str) -> TestResult<Uuid> {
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
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "source", "securityCaseStatusId", "securityCasePriorityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'Manual', $6, $7, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(number)
    .bind(format!("SEC-{number}"))
    .bind(title)
    .bind(status_id)
    .bind(priority_id)
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn seed_block(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Option<Uuid>,
    indicator_type: &str,
    value: &str,
    action: &str,
    reach: &str,
    expires_at: Option<DateTime<Utc>>,
    challenge_fallback: bool,
    created_at: DateTime<Utc>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "securityCaseId", "indicatorType", "value",
               "action", "state", "reach", "expiresAt", "challengeFallsBackToBlock",
               "source", "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4, $5,
               $6, 'Active', $7, $8, $9,
               'Person', 'Reconciler test', 'System', $10, $10
           )"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(case_id)
    .bind(indicator_type)
    .bind(value)
    .bind(action)
    .bind(reach)
    .bind(expires_at)
    .bind(challenge_fallback)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn enforcement_row(
    pool: &PgPool,
    block_id: Uuid,
    provider: &str,
) -> TestResult<
    Option<(
        String,
        Option<String>,
        Option<Value>,
        i32,
        Option<DateTime<Utc>>,
    )>,
> {
    let row = sqlx::query(
        r#"SELECT "state", "error", "errorReason", "failedAttempts", "retryAt"
           FROM "SecurityBlockEnforcement"
           WHERE "securityBlockId" = $1 AND "provider" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(block_id)
    .bind(provider)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else {
        return Ok(None);
    };
    Ok(Some((
        r.try_get("state")?,
        r.try_get("error")?,
        r.try_get("errorReason")?,
        r.try_get::<Option<i32>, _>("failedAttempts")?.unwrap_or(0),
        r.try_get("retryAt")?,
    )))
}

// ============================================================================
// Test 1: Cloudflare IP Lists, Custom Rules, ASN Access Rule, Drift, Teardown
// ============================================================================

#[derive(Default)]
struct CfState {
    lists: Mutex<Vec<Value>>,
    items: Mutex<HashMap<String, Vec<Value>>>,
    ruleset: Mutex<Option<Value>>,
    access_rules: Mutex<Vec<Value>>,
    deleted_lists: Mutex<Vec<String>>,
    deleted_access_rules: Mutex<Vec<String>>,
}

#[tokio::test]
async fn cloudflare_lists_rules_asn_drift_and_teardown_settle() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "CF Reconcile").await?;
    let case_id = seed_case(&pool, project_id, 101, "CF Case").await?;

    let st = Arc::new(CfState::default());
    let router = Router::new()
        .route(
            "/zones",
            get(|| async {
                Json(json!({
                    "success": true,
                    "result": [{
                        "id": "z1",
                        "name": "edge.example.com",
                        "account": { "id": "acc-1" },
                        "plan": { "legacy_id": "pro" }
                    }],
                    "result_info": { "total_pages": 1 }
                }))
            }),
        )
        .route(
            "/accounts/acc-1/rules/lists",
            get(|State(st): State<Arc<CfState>>| async move {
                let lists = st.lists.lock().clone();
                Json(json!({ "success": true, "result": lists }))
            })
            .post(
                |State(st): State<Arc<CfState>>, Json(body): Json<Value>| async move {
                    let name = body["name"].as_str().unwrap_or("list").to_string();
                    let list = json!({
                        "id": name.clone(),
                        "name": name,
                        "kind": body["kind"].as_str().unwrap_or("ip"),
                        "description": body["description"].as_str().unwrap_or(""),
                        "num_items": 0
                    });
                    st.lists.lock().push(list.clone());
                    Json(json!({ "success": true, "result": list }))
                },
            ),
        )
        .route(
            "/accounts/acc-1/rules/lists/{list_id}",
            delete(
                |State(st): State<Arc<CfState>>, AxumPath(list_id): AxumPath<String>| async move {
                    st.lists
                        .lock()
                        .retain(|l| l["id"].as_str() != Some(list_id.as_str()));
                    st.deleted_lists.lock().push(list_id.clone());
                    Json(json!({ "success": true, "result": { "id": list_id } }))
                },
            ),
        )
        .route(
            "/accounts/acc-1/rules/lists/{list_id}/items",
            get(
                |State(st): State<Arc<CfState>>, AxumPath(list_id): AxumPath<String>| async move {
                    let items = st.items.lock().get(&list_id).cloned().unwrap_or_default();
                    Json(json!({ "success": true, "result": items }))
                },
            )
            .post(
                |State(st): State<Arc<CfState>>,
                 AxumPath(list_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    let mut map = st.items.lock();
                    let list = map.entry(list_id).or_default();
                    if let Some(arr) = body.as_array() {
                        for it in arr {
                            list.push(json!({
                                "id": format!("item-{}", Uuid::new_v4().simple()),
                                "ip": it["ip"].as_str().unwrap_or(""),
                                "comment": it["comment"].as_str().unwrap_or("")
                            }));
                        }
                    }
                    Json(json!({ "success": true, "result": { "operation_id": "op-1" } }))
                },
            )
            .delete(
                |State(st): State<Arc<CfState>>,
                 AxumPath(list_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    let ids: HashSet<String> = body["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v["id"].as_str().map(str::to_string))
                        .collect();
                    if let Some(list) = st.items.lock().get_mut(&list_id) {
                        list.retain(|it| !it["id"].as_str().is_some_and(|id| ids.contains(id)));
                    }
                    Json(json!({ "success": true, "result": { "operation_id": "op-1" } }))
                },
            ),
        )
        .route(
            "/accounts/acc-1/rules/lists/bulk_operations/{op_id}",
            get(|| async {
                Json(json!({ "success": true, "result": { "status": "completed" } }))
            }),
        )
        .route(
            "/accounts/acc-1/firewall/access_rules/rules",
            get(|State(st): State<Arc<CfState>>| async move {
                let rules = st.access_rules.lock().clone();
                Json(json!({
                    "success": true,
                    "result": rules,
                    "result_info": { "total_pages": 1 }
                }))
            })
            .post(
                |State(st): State<Arc<CfState>>, Json(body): Json<Value>| async move {
                    let id = format!("ar-{}", Uuid::new_v4().simple());
                    let rule = json!({
                        "id": id,
                        "mode": body["mode"].clone(),
                        "notes": body["notes"].clone(),
                        "configuration": body["configuration"].clone(),
                    });
                    st.access_rules.lock().push(rule.clone());
                    Json(json!({ "success": true, "result": rule }))
                },
            ),
        )
        .route(
            "/accounts/acc-1/firewall/access_rules/rules/{rule_id}",
            delete(
                |State(st): State<Arc<CfState>>, AxumPath(rule_id): AxumPath<String>| async move {
                    st.access_rules
                        .lock()
                        .retain(|r| r["id"].as_str() != Some(rule_id.as_str()));
                    st.deleted_access_rules.lock().push(rule_id.clone());
                    Json(json!({ "success": true, "result": { "id": rule_id } }))
                },
            ),
        )
        .route(
            "/zones/z1/rulesets/phases/http_request_firewall_custom/entrypoint",
            get(|State(st): State<Arc<CfState>>| async move {
                match st.ruleset.lock().clone() {
                    Some(rs) => (StatusCode::OK, Json(json!({ "success": true, "result": rs }))),
                    None => (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "success": false, "errors": [{ "code": 10003, "message": "not found" }] })),
                    ),
                }
            }),
        )
        .route(
            "/zones/z1/rulesets",
            post(
                |State(st): State<Arc<CfState>>, Json(body): Json<Value>| async move {
                    let mut rules = body["rules"].as_array().cloned().unwrap_or_default();
                    for (idx, r) in rules.iter_mut().enumerate() {
                        if let Some(m) = r.as_object_mut() {
                            m.entry("id".to_string())
                                .or_insert_with(|| json!(format!("cf-rule-{idx}")));
                        }
                    }
                    let rs = json!({ "id": "rs-1", "name": "default", "rules": rules });
                    *st.ruleset.lock() = Some(rs.clone());
                    Json(json!({ "success": true, "result": rs }))
                },
            ),
        )
        .route(
            "/zones/z1/rulesets/{rs_id}",
            put(
                |State(st): State<Arc<CfState>>, Json(body): Json<Value>| async move {
                    let mut rules = body["rules"].as_array().cloned().unwrap_or_default();
                    for (idx, r) in rules.iter_mut().enumerate() {
                        if let Some(m) = r.as_object_mut() {
                            m.entry("id".to_string())
                                .or_insert_with(|| json!(format!("cf-rule-{idx}")));
                        }
                    }
                    let rs = json!({ "id": "rs-1", "name": "default", "rules": rules });
                    *st.ruleset.lock() = Some(rs.clone());
                    Json(json!({ "success": true, "result": rs }))
                },
            ),
        )
        .route(
            "/zones/z1/rulesets/{rs_id}/rules/{rule_id}",
            delete(
                |State(st): State<Arc<CfState>>,
                 AxumPath((_rs_id, rule_id)): AxumPath<(String, String)>| async move {
                    if let Some(rs) = st.ruleset.lock().as_mut() {
                        if let Some(rules) = rs["rules"].as_array_mut() {
                            rules.retain(|r| r["id"].as_str() != Some(rule_id.as_str()));
                        }
                    }
                    Json(json!({ "success": true, "result": { "id": rule_id } }))
                },
            ),
        )
        .with_state(Arc::clone(&st));
    let cf_mock = spawn_router(router).await?;
    let base_transport = Arc::clone(&rec_deps.transport);
    let rec_deps = rec_deps.with_transport(Arc::new(RewriteHostTransport::new(
        base_transport,
        [(
            "https://api.cloudflare.com/client/v4",
            cf_mock.base_url.as_str(),
        )],
    )));

    let conn_id = Uuid::new_v4();
    let secrets = encrypt(&json!({ "apiToken": "cf-tok" }).to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "blockingSettings", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge CF', 'cloudflare', TRUE, $3, $4, '{"isEnabled":true}'::jsonb, 'System', NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({ "accountId": "acc-1", "zoneId": "z1" }))
    .bind(&secrets)
    .execute(&pool)
    .await?;

    let t0 = Utc::now();
    let ip_block = seed_block(
        &pool,
        project_id,
        Some(case_id),
        "IpAddress",
        "198.51.100.10",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;
    let ip_chal = seed_block(
        &pool,
        project_id,
        Some(case_id),
        "IpAddress",
        "198.51.100.20",
        "Challenge",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;
    let asn_block = seed_block(
        &pool,
        project_id,
        Some(case_id),
        "Asn",
        "AS64500",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;

    // Pass 1: setup lists + custom rules + apply IP Block, IP Challenge, ASN Access Rule
    let pass1 = reconcile_project(&rec_deps, project_id, t0, false).await?;
    assert_eq!(pass1.destinations, 1);
    assert_eq!(pass1.failed, 0);
    assert_eq!(pass1.applied, 3);

    for bid in [ip_block, ip_chal, asn_block] {
        let row = enforcement_row(&pool, bid, provider_name::CLOUDFLARE)
            .await?
            .ok_or("missing CF enforcement")?;
        assert_eq!(row.0, "Applied", "block {bid} row={row:?}");
    }
    assert!(st
        .items
        .lock()
        .get("oneuptime_block")
        .is_some_and(|v| v.iter().any(|it| it["ip"] == "198.51.100.10")));
    assert!(st
        .items
        .lock()
        .get("oneuptime_challenge")
        .is_some_and(|v| v.iter().any(|it| it["ip"] == "198.51.100.20")));
    assert!(
        st.access_rules
            .lock()
            .iter()
            .any(|r| r["configuration"]["target"] == "asn"
                && r["configuration"]["value"] == "AS64500")
    );

    // Case timeline recorded applied enforcement
    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert!(feed_count >= 1, "expected timeline line on case");

    // Destination confirmation row persisted
    let conf_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlockDestinationConfirmation" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(conf_count, 1);

    // Drift: turn off block rule in Cloudflare and re-reconcile after check interval (> 3m)
    if let Some(rs) = st.ruleset.lock().as_mut() {
        if let Some(rules) = rs["rules"].as_array_mut() {
            for r in rules {
                if r["ref"].as_str() == Some("oneuptime_blocklist_block") {
                    r["enabled"] = json!(false);
                }
            }
        }
    }
    let t_drift = t0 + Duration::minutes(4);
    let _ = reconcile_project(&rec_deps, project_id, t_drift, false).await?;
    let drifted_row = enforcement_row(&pool, ip_block, provider_name::CLOUDFLARE)
        .await?
        .ok_or("missing drifted CF row")?;
    assert_eq!(drifted_row.0, "Failed", "drifted row={drifted_row:?}");
    assert!(
        drifted_row
            .1
            .as_deref()
            .is_some_and(|e| e.contains("turned off")),
        "expected turned off drift message, got: {:?}",
        drifted_row.1
    );

    // Re-enable rule, lift ip_block & asn_block -> removed from Cloudflare
    if let Some(rs) = st.ruleset.lock().as_mut() {
        if let Some(rules) = rs["rules"].as_array_mut() {
            for r in rules {
                r["enabled"] = json!(true);
            }
        }
    }
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "_id" IN ($1, $2)"#)
        .bind(ip_block)
        .bind(asn_block)
        .execute(&pool)
        .await?;
    let t_lift = t_drift + Duration::minutes(4);
    let pass_lift = reconcile_project(&rec_deps, project_id, t_lift, false).await?;
    assert!(pass_lift.removed >= 2, "pass_lift={pass_lift:?}");
    assert_eq!(
        enforcement_row(&pool, ip_block, provider_name::CLOUDFLARE)
            .await?
            .map(|r| r.0),
        Some("Removed".to_string())
    );
    assert_eq!(
        enforcement_row(&pool, asn_block, provider_name::CLOUDFLARE)
            .await?
            .map(|r| r.0),
        Some("Removed".to_string())
    );
    assert_eq!(st.deleted_access_rules.lock().len(), 1);
    assert!(st
        .items
        .lock()
        .get("oneuptime_block")
        .is_none_or(Vec::is_empty));

    // Teardown settle: add a manual non-OneUptime item to oneuptime_challenge, disable blocking
    // with removalRequestedAt -> rules deleted, empty oneuptime_block deleted, oneuptime_challenge KEPT!
    st.items
        .lock()
        .entry("oneuptime_challenge".to_string())
        .or_default()
        .push(json!({
            "id": "manual-item-1",
            "ip": "203.0.113.55",
            "comment": "Keep this manual entry"
        }));
    let req_at = (t_lift + Duration::minutes(1)).to_rfc3339();
    sqlx::query(
        r#"UPDATE "SecurityEventConnection"
           SET "blockingSettings" = $1
           WHERE "_id" = $2"#,
    )
    .bind(json!({ "isEnabled": false, "removalRequestedAt": req_at }))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let t_settle = t_lift + Duration::minutes(2);
    let _ = reconcile_project(&rec_deps, project_id, t_settle, false).await?;
    assert!(
        st.deleted_lists
            .lock()
            .iter()
            .any(|id| id == "oneuptime_block"),
        "empty oneuptime_block list should be deleted: {:?}",
        *st.deleted_lists.lock()
    );
    assert!(
        !st.deleted_lists
            .lock()
            .iter()
            .any(|id| id == "oneuptime_challenge"),
        "oneuptime_challenge holding manual item must NOT be deleted"
    );
    let remaining_rules = st
        .ruleset
        .lock()
        .as_ref()
        .and_then(|r| r["rules"].as_array())
        .map(Vec::len)
        .unwrap_or(99);
    assert_eq!(remaining_rules, 0, "OneUptime custom rules must be removed");
    let final_status: Value = sqlx::query_scalar(
        r#"SELECT "blockingStatus" FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        final_status["removalDoneFor"].as_str(),
        Some(req_at.as_str()),
        "expected removalDoneFor on blockingStatus: {final_status}"
    );
    assert_eq!(final_status["removalLeft"], json!(0));
    assert!(
        final_status["error"]
            .as_str()
            .is_some_and(|e| e.contains("oneuptime_challenge")),
        "expected kept-list explanation on blockingStatus: {final_status}"
    );
    Ok(())
}

// ============================================================================
// Test 2: Cloud WAFs (AWS WAF, Azure WAF App Gateway, Google Cloud Armor)
// ============================================================================

#[derive(Default)]
struct FakeClouds {
    aws_ip_sets: Mutex<HashMap<String, Value>>,
    aws_web_acl_rules: Mutex<Vec<Value>>,
    aws_lock_token: Mutex<u32>,
    azure_policy: Mutex<Value>,
    gcp_rules: Mutex<Vec<Value>>,
}

fn json_reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

async fn clouds_mock_handler(
    State(st): State<Arc<FakeClouds>>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path();
    let query = uri.query().unwrap_or("");
    let json_body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));

    if path.starts_with("/aws/wafv2/") {
        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        match target {
            "AWSWAF_20190729.ListIPSets" => {
                let list: Vec<Value> = st
                    .aws_ip_sets
                    .lock()
                    .values()
                    .map(|s| json!({ "Name": s["Name"], "Id": s["Id"], "ARN": s["ARN"] }))
                    .collect();
                return json_reply(StatusCode::OK, json!({ "IPSets": list }));
            }
            "AWSWAF_20190729.CreateIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("").to_string();
                let id = Uuid::new_v4().to_string();
                let arn =
                    format!("arn:aws:wafv2:us-east-1:111111111111:regional/ipset/{name}/{id}");
                let set = json!({
                    "Name": name,
                    "Id": id,
                    "ARN": arn,
                    "Description": json_body["Description"],
                    "IPAddressVersion": json_body["IPAddressVersion"],
                    "Addresses": json_body["Addresses"],
                });
                st.aws_ip_sets.lock().insert(name.clone(), set);
                return json_reply(
                    StatusCode::OK,
                    json!({ "Summary": { "Name": name, "Id": id, "ARN": arn } }),
                );
            }
            "AWSWAF_20190729.GetIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("");
                if let Some(s) = st.aws_ip_sets.lock().get(name) {
                    return json_reply(StatusCode::OK, json!({ "IPSet": s, "LockToken": "tok-1" }));
                }
                return json_reply(
                    StatusCode::BAD_REQUEST,
                    json!({ "__type": "WAFNonexistentItemException" }),
                );
            }
            "AWSWAF_20190729.UpdateIPSet" => {
                let name = json_body["Name"].as_str().unwrap_or("").to_string();
                if let Some(s) = st.aws_ip_sets.lock().get_mut(&name) {
                    s["Addresses"] = json_body["Addresses"].clone();
                    return json_reply(StatusCode::OK, json!({ "NextLockToken": "tok-2" }));
                }
                return json_reply(
                    StatusCode::BAD_REQUEST,
                    json!({ "__type": "WAFNonexistentItemException" }),
                );
            }
            "AWSWAF_20190729.GetWebACL" => {
                let rules = st.aws_web_acl_rules.lock().clone();
                let tok = *st.aws_lock_token.lock();
                return json_reply(
                    StatusCode::OK,
                    json!({
                        "WebACL": {
                            "Name": "prod-alb",
                            "Id": WEB_ACL_ID,
                            "ARN": format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"),
                            "DefaultAction": { "Allow": {} },
                            "VisibilityConfig": {
                                "SampledRequestsEnabled": true,
                                "CloudWatchMetricsEnabled": true,
                                "MetricName": "prod-alb"
                            },
                            "Rules": rules
                        },
                        "LockToken": format!("acl-{tok}")
                    }),
                );
            }
            "AWSWAF_20190729.UpdateWebACL" => {
                *st.aws_web_acl_rules.lock() =
                    json_body["Rules"].as_array().cloned().unwrap_or_default();
                let mut tok = st.aws_lock_token.lock();
                *tok += 1;
                return json_reply(
                    StatusCode::OK,
                    json!({ "NextLockToken": format!("acl-{}", *tok) }),
                );
            }
            _ => {}
        }
    }

    if path.starts_with("/azure-login/") {
        return json_reply(
            StatusCode::OK,
            json!({ "access_token": "az-tok", "expires_in": 3600 }),
        );
    }
    if path.starts_with("/azure/") {
        if method == Method::GET {
            return json_reply(StatusCode::OK, st.azure_policy.lock().clone());
        }
        if method == Method::PUT {
            let mut pol = st.azure_policy.lock();
            if let Some(rules) = json_body
                .get("properties")
                .and_then(|p| p.get("customRules"))
            {
                pol["properties"]["customRules"] = rules.clone();
            }
            pol["etag"] = json!("\"etag-next\"");
            return json_reply(StatusCode::OK, pol.clone());
        }
    }

    if path == "/gcp-token" {
        return json_reply(
            StatusCode::OK,
            json!({ "access_token": "gcp-tok", "expires_in": 3600 }),
        );
    }
    if path == "/gcp/projects/acme-prod" {
        return json_reply(
            StatusCode::OK,
            json!({ "name": "acme-prod", "cloudArmorTier": "CA_STANDARD" }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor") && method == Method::GET {
        let rules = st.gcp_rules.lock().clone();
        return json_reply(
            StatusCode::OK,
            json!({ "name": "edge-armor", "type": "CLOUD_ARMOR", "rules": rules }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/getRule") {
        let prio: i64 = query
            .strip_prefix("priority=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        let rules = st.gcp_rules.lock();
        if let Some(r) = rules.iter().find(|r| r["priority"].as_i64() == Some(prio)) {
            return json_reply(StatusCode::OK, r.clone());
        }
        return json_reply(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "rule not found" } }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/addRule") {
        st.gcp_rules.lock().push(json_body);
        return json_reply(
            StatusCode::OK,
            json!({ "name": "op-add", "status": "DONE" }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/patchRule") {
        let prio: i64 = query
            .strip_prefix("priority=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        let mut rules = st.gcp_rules.lock();
        if let Some(existing) = rules
            .iter_mut()
            .find(|r| r["priority"].as_i64() == Some(prio))
        {
            *existing = json_body;
        }
        return json_reply(
            StatusCode::OK,
            json!({ "name": "op-patch", "status": "DONE" }),
        );
    }
    if path.ends_with("/securityPolicies/edge-armor/removeRule") {
        let prio: i64 = query
            .strip_prefix("priority=")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        st.gcp_rules
            .lock()
            .retain(|r| r["priority"].as_i64() != Some(prio));
        return json_reply(StatusCode::OK, json!({ "name": "op-rm", "status": "DONE" }));
    }

    json_reply(
        StatusCode::NOT_FOUND,
        json!({ "error": { "message": format!("unhandled {method} {path}?{query}") } }),
    )
}

#[tokio::test]
async fn cloud_wafs_aws_azure_gcp_reconcile_end_to_end() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, base_rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Cloud WAFs Reconcile").await?;

    let fake = Arc::new(FakeClouds::default());
    // Application Gateway Azure WAF policy (IPv4 only!)
    *fake.azure_policy.lock() = json!({
        "etag": "\"etag-1\"",
        "location": "eastus",
        "properties": {
            "policySettings": { "state": "Enabled", "mode": "Prevention" },
            "provisioningState": "Succeeded",
            "applicationGateways": [{ "id": "/subscriptions/sub/appgw" }],
            "customRules": []
        }
    });
    *fake.gcp_rules.lock() = vec![json!({
        "priority": 2147483647,
        "action": "allow",
        "match": { "versionedExpr": "SRC_IPS_V1", "config": { "srcIpRanges": ["*"] } }
    })];

    let mock_server = spawn_router(
        Router::new()
            .fallback(clouds_mock_handler)
            .with_state(Arc::clone(&fake)),
    )
    .await?;
    let clouds = Arc::new(
        Clouds::local(
            &mock_server.base_url,
            AwsKeys {
                access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );
    let rec_deps = base_rec_deps.with_clouds(clouds);

    // Seed AWS, Azure, and GCP CloudConnection rows
    let aws_conn = Uuid::new_v4();
    let aws_secrets = encrypt(
        &json!({ "accessKeyId": "AKIAIOSFODNN7EXAMPLE", "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'AWS', 'aws', $3, $4)"#,
    )
    .bind(aws_conn)
    .bind(project_id)
    .bind(&aws_secrets)
    .bind(json!({ "authMethod": "aws-access-key", "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    let az_conn = Uuid::new_v4();
    let az_secrets = encrypt(
        &json!({ "clientSecret": "az-secret" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'Azure', 'azure', $3, $4)"#,
    )
    .bind(az_conn)
    .bind(project_id)
    .bind(&az_secrets)
    .bind(json!({
        "wafBlocklist": "rule",
        "tenantId": "11111111-1111-4111-8111-111111111111",
        "clientId": "22222222-2222-4222-8222-222222222222"
    }))
    .execute(&pool)
    .await?;

    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der = AsDer::<Pkcs8V1Der>::as_der(&key)?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    let gcp_sa = json!({
        "client_email": "oneuptime@acme-prod.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let gcp_conn = Uuid::new_v4();
    let gcp_secrets = encrypt(
        &json!({ "serviceAccountJson": gcp_sa }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'GCP', 'gcp', $3, $4)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .bind(&gcp_secrets)
    .bind(json!({ "wafBlocklist": "rule" }))
    .execute(&pool)
    .await?;

    // Seed 3 SecurityBlockCloudWaf rows
    let aws_waf_row = Uuid::new_v4();
    let az_waf_row = Uuid::new_v4();
    let gcp_waf_row = Uuid::new_v4();
    for (id, conn, prov, waf_id, name, region) in [
        (
            aws_waf_row,
            aws_conn,
            "aws",
            format!("arn:aws:wafv2:us-east-1:111111111111:regional/webacl/prod-alb/{WEB_ACL_ID}"),
            "prod-alb",
            "us-east-1",
        ),
        (
            az_waf_row,
            az_conn,
            "azure",
            format!(
                "/subscriptions/{SUBSCRIPTION}/resourceGroups/rg-sec/providers/Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies/appgw-waf"
            ),
            "appgw-waf",
            "eastus",
        ),
        (
            gcp_waf_row,
            gcp_conn,
            "gcp",
            "projects/acme-prod/global/securityPolicies/edge-armor".to_string(),
            "edge-armor",
            "global",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockCloudWaf" (
                   "_id", "version", "projectId", "cloudConnectionId", "cloudProvider",
                   "wafId", "name", "region", "clientAddress", "status"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'SourceIp', 'Checking')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(conn)
        .bind(prov)
        .bind(&waf_id)
        .bind(name)
        .bind(region)
        .execute(&pool)
        .await?;
    }

    let t0 = Utc::now();
    let b_v4 = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.40",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;
    let b_v6 = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "2001:db8::40",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;
    let b_chal = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.41",
        "Challenge",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;

    let pass1 = reconcile_project(&rec_deps, project_id, t0, false).await?;
    assert_eq!(pass1.destinations, 3);
    assert_eq!(pass1.failed_destinations, 0);
    assert_eq!(pass1.failed, 3);

    // AWS WAF enforces all 3 (IPv4 block, IPv6 block, IPv4 challenge)
    for bid in [b_v4, b_v6, b_chal] {
        let r = enforcement_row(&pool, bid, provider_name::AWS_WAF)
            .await?
            .ok_or("missing AWS WAF row")?;
        assert_eq!(r.0, "Applied", "AWS WAF block {bid} row={r:?}");
    }
    assert!(!fake.aws_web_acl_rules.lock().is_empty());

    // Azure App Gateway enforces IPv4 block, refuses IPv6 & Challenge with exact reasons
    let az_v4 = enforcement_row(&pool, b_v4, provider_name::AZURE_WAF)
        .await?
        .ok_or("missing Azure v4")?;
    assert_eq!(az_v4.0, "Applied");
    let az_v6 = enforcement_row(&pool, b_v6, provider_name::AZURE_WAF)
        .await?
        .ok_or("missing Azure v6")?;
    assert_eq!(az_v6.0, "Failed");
    assert!(
        az_v6
            .1
            .as_deref()
            .is_some_and(|e| e.contains("Application Gateway matches IPv4 addresses only")),
        "az_v6={az_v6:?}"
    );
    assert!(az_v6.2.is_some(), "expected structured errorReason");
    let az_ch = enforcement_row(&pool, b_chal, provider_name::AZURE_WAF)
        .await?
        .ok_or("missing Azure chal")?;
    assert_eq!(az_ch.0, "Failed");
    assert!(
        az_ch
            .1
            .as_deref()
            .is_some_and(|e| e.contains("Azure WAF cannot challenge")),
        "az_ch={az_ch:?}"
    );

    // Cloud Armor enforces IPv4 & IPv6 blocks, refuses Challenge
    assert_eq!(
        enforcement_row(&pool, b_v4, provider_name::CLOUD_ARMOR)
            .await?
            .map(|r| r.0),
        Some("Applied".to_string())
    );
    assert_eq!(
        enforcement_row(&pool, b_v6, provider_name::CLOUD_ARMOR)
            .await?
            .map(|r| r.0),
        Some("Applied".to_string())
    );
    let gcp_ch = enforcement_row(&pool, b_chal, provider_name::CLOUD_ARMOR)
        .await?
        .ok_or("missing GCP chal")?;
    assert_eq!(gcp_ch.0, "Failed");
    assert!(gcp_ch
        .1
        .as_deref()
        .is_some_and(|e| e.contains("Cloud Armor cannot challenge")));

    // SecurityBlockCloudWaf rows transitioned to Enforcing
    for row_id in [aws_waf_row, az_waf_row, gcp_waf_row] {
        let status: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "SecurityBlockCloudWaf" WHERE "_id" = $1"#)
                .bind(row_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "Enforcing", "waf {row_id} status={status}");
    }

    // Lift IPv4 block -> removed across all 3 cloud WAFs
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "_id" = $1"#)
        .bind(b_v4)
        .execute(&pool)
        .await?;
    let pass2 = reconcile_project(&rec_deps, project_id, t0 + Duration::minutes(1), false).await?;
    for prov in [
        provider_name::AWS_WAF,
        provider_name::AZURE_WAF,
        provider_name::CLOUD_ARMOR,
    ] {
        let row = enforcement_row(&pool, b_v4, prov).await?;
        assert_eq!(
            row.as_ref().map(|r| r.0.as_str()),
            Some("Removed"),
            "prov {prov} row={row:?} pass2={pass2:?}"
        );
    }
    assert_eq!(pass2.removed, 3, "pass2={pass2:?}");
    Ok(())
}

// ============================================================================
// Test 3: Firewall Feed Pending, Stale Pre-Block Fetch, Family & Fallback
// ============================================================================

#[tokio::test]
async fn firewall_feed_pending_confirmed_stale_family_and_challenge_fallback() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Feed Reconcile").await?;

    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "family", "servedValues",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge FW', 'IPv4', '[]'::jsonb, NOW(), NOW())"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let t0 = Utc::now();
    let b_v4 = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.50",
        "Block",
        "Edge",
        None,
        false,
        t0,
    )
    .await?;
    let b_v6 = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "2001:db8::50",
        "Block",
        "Edge",
        None,
        false,
        t0,
    )
    .await?;
    let b_chal_fb = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.51",
        "Challenge",
        "Edge",
        None,
        true,
        t0,
    )
    .await?;
    let b_chal_no_fb = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.52",
        "Challenge",
        "Edge",
        None,
        false,
        t0,
    )
    .await?;

    // Pass 1: before firewall fetch
    let _ = reconcile_project(&rec_deps, project_id, t0, false).await?;
    assert_eq!(
        enforcement_row(&pool, b_v4, provider_name::FEED)
            .await?
            .map(|r| r.0),
        Some("Pending".to_string())
    );
    assert_eq!(
        enforcement_row(&pool, b_chal_fb, provider_name::FEED)
            .await?
            .map(|r| r.0),
        Some("Pending".to_string())
    );
    let r_v6 = enforcement_row(&pool, b_v6, provider_name::FEED)
        .await?
        .ok_or("missing v6")?;
    assert_eq!(r_v6.0, "Failed");
    assert!(r_v6.1.as_deref().is_some_and(|e| e.contains("IPv4")));
    let r_ch = enforcement_row(&pool, b_chal_no_fb, provider_name::FEED)
        .await?
        .ok_or("missing chal")?;
    assert_eq!(r_ch.0, "Failed");
    assert!(r_ch
        .1
        .as_deref()
        .is_some_and(|e| e.contains("Edge FW cannot challenge")));

    // Pass 2: stale fetch BEFORE block creation -> remains Pending
    sqlx::query(
        r#"UPDATE "SecurityBlocklistFeed"
           SET "servedValues" = '["198.51.100.50","198.51.100.51"]'::jsonb,
               "servedConfirmedAt" = $1
           WHERE "_id" = $2"#,
    )
    .bind(t0 - Duration::minutes(1))
    .bind(feed_id)
    .execute(&pool)
    .await?;
    let _ = reconcile_project(&rec_deps, project_id, t0 + Duration::seconds(10), false).await?;
    assert_eq!(
        enforcement_row(&pool, b_v4, provider_name::FEED)
            .await?
            .map(|r| r.0),
        Some("Pending".to_string())
    );

    // Pass 3: fresh fetch AFTER block creation -> BOTH b_v4 and fallback b_chal_fb Applied
    sqlx::query(r#"UPDATE "SecurityBlocklistFeed" SET "servedConfirmedAt" = $1 WHERE "_id" = $2"#)
        .bind(t0 + Duration::seconds(30))
        .bind(feed_id)
        .execute(&pool)
        .await?;
    let _ = reconcile_project(&rec_deps, project_id, t0 + Duration::seconds(40), false).await?;
    assert_eq!(
        enforcement_row(&pool, b_v4, provider_name::FEED)
            .await?
            .map(|r| r.0),
        Some("Applied".to_string())
    );
    assert_eq!(
        enforcement_row(&pool, b_chal_fb, provider_name::FEED)
            .await?
            .map(|r| r.0),
        Some("Applied".to_string())
    );
    Ok(())
}

/// The places that hold a project's blocks: the row, the block, and how it stands there.
async fn enforcements(pool: &PgPool, project_id: Uuid) -> TestResult<Vec<(Uuid, Uuid, String)>> {
    Ok(sqlx::query_as(
        r#"SELECT "_id", "securityBlockId", "state" FROM "SecurityBlockEnforcement"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "_id""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?)
}

/// With more blocks than one statement reads, all of them reach the firewall's list, and a later
/// pass knows every row that an earlier one wrote (#17772).
#[tokio::test]
async fn a_pass_goes_on_until_no_block_is_left() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let rec_deps = rec_deps.with_rows_per_page(2);
    let project_id = seed_project(&pool, "Many Blocks").await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "family", "servedValues",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge FW', 'IPv4', '[]'::jsonb, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let made_at = now - Duration::hours(1);
    let block = |address: String, minutes: i64, ends_at: Option<DateTime<Utc>>| {
        let pool = pool.clone();
        async move {
            seed_block(
                &pool,
                project_id,
                None,
                "IpAddress",
                &address,
                "Block",
                "Edge",
                ends_at,
                false,
                made_at + Duration::minutes(minutes),
            )
            .await
        }
    };
    // One whose time is over stands in front, and three were made at one moment, so that a page
    // ends between them.
    let ended = now - Duration::minutes(5);
    block("198.51.100.1".to_string(), -10, Some(ended)).await?;
    let mut blocks: HashSet<Uuid> = HashSet::new();
    for (address, minutes) in [(2, 0), (3, 0), (4, 0), (5, 1), (6, 2)] {
        blocks.insert(block(format!("198.51.100.{address}"), minutes, None).await?);
    }

    reconcile_project(&rec_deps, project_id, now, false).await?;
    let first = enforcements(&pool, project_id).await?;
    let reached: HashSet<Uuid> = first.iter().map(|row| row.1).collect();
    assert_eq!(reached, blocks);
    assert!(first.iter().all(|row| row.2 == "Pending"), "{first:?}");

    reconcile_project(&rec_deps, project_id, now + Duration::minutes(1), false).await?;
    assert_eq!(enforcements(&pool, project_id).await?, first);

    // The feed was turned off for a while: the rows of then are used again.
    sqlx::query(
        r#"UPDATE "SecurityBlockEnforcement" SET "state" = 'Removed' WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    reconcile_project(&rec_deps, project_id, now + Duration::minutes(2), false).await?;
    assert_eq!(enforcements(&pool, project_id).await?, first);
    Ok(())
}

/// How each block of the project stands after a pass that no destination is known to hold, or that
/// one is to let go, the oldest first.
async fn blocks_not_applied(
    pool: &PgPool,
    rec_deps: &ReconcileDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> TestResult<Value> {
    reconcile_project(rec_deps, project_id, now, false).await?;
    let rows: Vec<(String, String, Option<Value>)> = sqlx::query_as(
        r#"SELECT b."value", e."state", e."errorReason"
           FROM "SecurityBlockEnforcement" AS e
           JOIN "SecurityBlock" AS b ON b."_id" = e."securityBlockId"
           WHERE e."projectId" = $1 AND e."state" <> 'Applied'
           ORDER BY b."createdAt""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(json!(rows))
}

/// What the firewall gets when it reads the feed at `now`, noted on the feed as a fetch is.
async fn fetch_feed(pool: &PgPool, feed_id: Uuid, now: DateTime<Utc>) -> TestResult<Vec<String>> {
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let feed = store
        .get_blocklist_feed(&feed_id.to_string())
        .await?
        .ok_or("no feed")?;
    let feed = store.hold_blocklist_feed_to_protections(feed).await?;
    let entries = feed.entries.into_iter();
    let served: Vec<String> = entries.map(|entry| entry.address).collect();
    sqlx::query(
        r#"UPDATE "SecurityBlocklistFeed" SET "servedValues" = $1, "servedConfirmedAt" = $2
           WHERE "_id" = $3"#,
    )
    .bind(json!(served))
    .bind(now)
    .bind(feed_id)
    .execute(pool)
    .await?;
    Ok(served)
}

/// A feed for Check Point that is set to serve IPv4 and IPv6 serves both, so a block of either is
/// in force once the firewall has read the feed (#19258).
#[tokio::test]
async fn a_feed_for_check_point_serves_every_block_it_is_to_hold() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Check Point Feed").await?;
    let now = Utc::now();
    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "firewall", "family"
           ) VALUES ($1, 1, $2, 'Gateway', 'CheckPoint', 'Both')"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (value, age_in_minutes) in [("198.51.100.50", 3), ("2001:db8::50", 2)] {
        seed_block(
            &pool,
            project_id,
            None,
            "IpAddress",
            value,
            "Block",
            "Edge",
            None,
            false,
            now - Duration::minutes(age_in_minutes),
        )
        .await?;
    }
    assert_eq!(
        blocks_not_applied(&pool, &rec_deps, project_id, now).await?,
        json!([
            ["198.51.100.50", "Pending", null],
            ["2001:db8::50", "Pending", null]
        ])
    );

    assert_eq!(
        fetch_feed(&pool, feed_id, now).await?,
        ["198.51.100.50", "2001:db8::50"]
    );
    assert_eq!(
        blocks_not_applied(&pool, &rec_deps, project_id, now + Duration::minutes(1)).await?,
        json!([])
    );
    Ok(())
}

/// A feed serves 20,000 addresses. When more are blocked, those that a person blocked keep their
/// places, then the newest do, and each block without a place says so on its page (#18863).
#[tokio::test]
async fn a_full_feed_says_which_blocks_it_has_no_place_for() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Full Feed").await?;
    let now = Utc::now();
    // The firewall holds the oldest block, which a person made, and 19,999 automatic ones.
    seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "203.0.113.7",
        "Block",
        "Edge",
        None,
        false,
        now - Duration::days(30),
    )
    .await?;
    let automatic = r#"INSERT INTO "SecurityBlock" (
            "version", "projectId", "indicatorType", "value", "source", "createdAt"
        )
        SELECT 1, $1, 'IpAddress', host($2::inet + n), 'AutomaticResponse', $3 + n * interval '1 second'
        FROM generate_series(1, $4::int) AS n"#;
    sqlx::query(automatic)
        .bind(project_id)
        .bind("1.0.0.0")
        .bind(now - Duration::days(2))
        .bind(19_999)
        .execute(&pool)
        .await?;
    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "servedValues", "servedConfirmedAt"
           )
           SELECT $1, 1, $2, 'Edge FW', jsonb_agg("value"), $3
           FROM "SecurityBlock" WHERE "projectId" = $2"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .bind(now - Duration::minutes(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "version", "projectId", "securityBlockId", "destinationKey", "destinationName",
               "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt"
           )
           SELECT 1, "projectId", "_id", $2, 'Edge FW', 'Feed', $3, 'Applied', $4, $4
           FROM "SecurityBlock" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .bind(format!("Feed:{feed_id}"))
    .bind(feed_id)
    .bind(now - Duration::minutes(2))
    .execute(&pool)
    .await?;
    sqlx::query(automatic)
        .bind(project_id)
        .bind("198.51.100.0")
        .bind(now - Duration::minutes(1))
        .bind(2)
        .execute(&pool)
        .await?;

    let full = json!({
        "template": "Not applied: {{reason}}",
        "parts": { "reason": {
            "template": "{{feed}} is full: a feed serves at most {{entries}} addresses, first those a person blocked, then the newest.",
            "values": { "feed": "Edge FW" },
            "numbers": { "entries": 20_000 }
        } }
    });
    assert_eq!(
        blocks_not_applied(&pool, &rec_deps, project_id, now).await?,
        json!([
            ["1.0.0.1", "Failed", full],
            ["1.0.0.2", "Failed", full],
            ["198.51.100.1", "Pending", null],
            ["198.51.100.2", "Pending", null]
        ])
    );
    let error: Option<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "error" FROM "SecurityBlockEnforcement" WHERE "state" = 'Failed'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        error.as_deref(),
        Some("Not applied: Edge FW is full: a feed serves at most 20,000 addresses, first those a person blocked, then the newest.")
    );

    // The firewall fetches the list: it serves the very blocks that have a place.
    assert_eq!(fetch_feed(&pool, feed_id, now).await?.len(), 20_000);
    assert_eq!(
        blocks_not_applied(&pool, &rec_deps, project_id, now + Duration::minutes(1)).await?,
        json!([["1.0.0.1", "Failed", full], ["1.0.0.2", "Failed", full]])
    );

    // A place that a lifted block leaves goes to the newest of those without one.
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "value" = '1.0.0.9'"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        blocks_not_applied(&pool, &rec_deps, project_id, now + Duration::minutes(2)).await?,
        json!([
            ["1.0.0.1", "Failed", full],
            ["1.0.0.2", "Pending", null],
            ["1.0.0.9", "Removing", null]
        ])
    );
    Ok(())
}

// ============================================================================
// Test 4: Microsoft Defender, CrowdStrike Falcon, and CrowdSec LAPI
// ============================================================================

#[derive(Default)]
struct EndpointAndCrowdSecState {
    // Defender
    defender_indicators: Mutex<Vec<Value>>,
    defender_batch_delete_404: AtomicBool,
    defender_single_deletes: Mutex<Vec<String>>,
    // CrowdStrike
    cs_iocs: Mutex<Vec<Value>>,
    cs_patch_count: AtomicUsize,
    cs_delete_ids: Mutex<Vec<String>>,
    // CrowdSec
    crowdsec_user_agents: Mutex<Vec<String>>,
    crowdsec_alerts: Mutex<Vec<Value>>,
    crowdsec_next_dec_id: AtomicUsize,
    crowdsec_event_log: Mutex<Vec<String>>,
    crowdsec_fail_500: AtomicBool,
    crowdsec_list_calls: AtomicUsize,
}

async fn spawn_endpoint_and_crowdsec_mock(
    st: Arc<EndpointAndCrowdSecState>,
) -> TestResult<MockServer> {
    let router = Router::new()
        // ---- Defender ----
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async { Json(json!({ "access_token": "def-tok", "expires_in": 3600 })) }),
        )
        .route(
            "/api/indicators",
            get(|State(st): State<Arc<EndpointAndCrowdSecState>>| async move {
                let value = st.defender_indicators.lock().clone();
                Json(json!({ "value": value }))
            }),
        )
        .route(
            "/api/indicators/import",
            post(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, Json(body): Json<Value>| async move {
                    let mut store = st.defender_indicators.lock();
                    let mut results = Vec::new();
                    if let Some(arr) = body["Indicators"].as_array() {
                        for ind in arr {
                            let id = format!("def-{}", Uuid::new_v4().simple());
                            let val = ind["indicatorValue"].as_str().unwrap_or("").to_string();
                            let mut saved = ind.clone();
                            if let Some(m) = saved.as_object_mut() {
                                m.insert("id".to_string(), json!(id));
                            }
                            store.push(saved);
                            results.push(json!({
                                "indicator": val,
                                "id": id,
                                "isFailed": false
                            }));
                        }
                    }
                    Json(json!({ "value": results }))
                },
            ),
        )
        .route(
            "/api/indicators/BatchDelete",
            post(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, Json(body): Json<Value>| async move {
                    if st.defender_batch_delete_404.load(Ordering::SeqCst) {
                        return (StatusCode::NOT_FOUND, Json(json!({ "error": { "message": "not found" } })));
                    }
                    let ids: HashSet<String> = body["IndicatorIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    st.defender_indicators
                        .lock()
                        .retain(|i| !i["id"].as_str().is_some_and(|id| ids.contains(id)));
                    (StatusCode::OK, Json(json!({ "value": [] })))
                },
            ),
        )
        .route(
            "/api/indicators/{id}",
            delete(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, AxumPath(id): AxumPath<String>| async move {
                    st.defender_single_deletes.lock().push(id.clone());
                    st.defender_indicators
                        .lock()
                        .retain(|i| i["id"].as_str() != Some(id.as_str()));
                    StatusCode::NO_CONTENT
                },
            ),
        )
        // ---- CrowdStrike ----
        .route(
            "/oauth2/token",
            post(|| async { Json(json!({ "access_token": "cs-tok", "expires_in": 1800 })) }),
        )
        .route(
            "/iocs/combined/indicator/v1",
            get(|State(st): State<Arc<EndpointAndCrowdSecState>>| async move {
                let resources = st.cs_iocs.lock().clone();
                Json(json!({ "resources": resources, "meta": { "pagination": {} } }))
            }),
        )
        .route(
            "/iocs/entities/indicators/v1",
            post(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, Json(body): Json<Value>| async move {
                    let mut store = st.cs_iocs.lock();
                    let mut created = Vec::new();
                    if let Some(arr) = body["indicators"].as_array() {
                        for ind in arr {
                            let id = format!("cs-{}", Uuid::new_v4().simple());
                            let mut saved = ind.clone();
                            if let Some(m) = saved.as_object_mut() {
                                m.insert("id".to_string(), json!(id));
                                m.insert("expired".to_string(), json!(false));
                            }
                            store.push(saved.clone());
                            created.push(saved);
                        }
                    }
                    Json(json!({ "resources": created }))
                },
            )
            .patch(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, Json(body): Json<Value>| async move {
                    st.cs_patch_count.fetch_add(1, Ordering::SeqCst);
                    let mut store = st.cs_iocs.lock();
                    if let Some(arr) = body["indicators"].as_array() {
                        for upd in arr {
                            let id = upd["id"].as_str().unwrap_or("");
                            if let Some(existing) =
                                store.iter_mut().find(|i| i["id"].as_str() == Some(id))
                            {
                                if let Some(exp) = upd.get("expiration") {
                                    existing["expiration"] = exp.clone();
                                }
                                if let Some(desc) = upd.get("description") {
                                    existing["description"] = desc.clone();
                                }
                            }
                        }
                    }
                    Json(json!({ "resources": [] }))
                },
            )
            .delete(
                |State(st): State<Arc<EndpointAndCrowdSecState>>,
                 Query(params): Query<Vec<(String, String)>>| async move {
                    let ids: HashSet<String> = params
                        .into_iter()
                        .filter(|(k, _)| k == "ids")
                        .map(|(_, v)| v)
                        .collect();
                    st.cs_delete_ids.lock().extend(ids.iter().cloned());
                    st.cs_iocs
                        .lock()
                        .retain(|i| !i["id"].as_str().is_some_and(|id| ids.contains(id)));
                    Json(json!({ "resources": [] }))
                },
            ),
        )
        // ---- CrowdSec LAPI ----
        .route(
            "/v1/watchers/login",
            post(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, headers: HeaderMap| async move {
                    if let Some(ua) = headers.get("user-agent").and_then(|v| v.to_str().ok()) {
                        st.crowdsec_user_agents.lock().push(ua.to_string());
                    }
                    Json(json!({ "code": 200, "token": "lapi-jwt" }))
                },
            ),
        )
        .route(
            "/v1/allowlists",
            get(|| async {
                Json(json!([{
                    "name": "office",
                    "items": [{ "value": "198.51.100.99" }]
                }]))
            }),
        )
        .route(
            "/v1/alerts",
            get(|State(st): State<Arc<EndpointAndCrowdSecState>>| async move {
                st.crowdsec_list_calls.fetch_add(1, Ordering::SeqCst);
                if st.crowdsec_fail_500.load(Ordering::SeqCst) {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "message": "LAPI temporarily unavailable" })),
                    );
                }
                let alerts = st.crowdsec_alerts.lock().clone();
                (StatusCode::OK, Json(Value::Array(alerts)))
            })
            .post(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, Json(body): Json<Value>| async move {
                    let mut store = st.crowdsec_alerts.lock();
                    let mut log = st.crowdsec_event_log.lock();
                    let mut alert_ids = Vec::new();
                    if let Some(arr) = body.as_array() {
                        for alert in arr {
                            let mut saved = alert.clone();
                            if let Some(decs) = saved
                                .get_mut("decisions")
                                .and_then(Value::as_array_mut)
                            {
                                for dec in decs {
                                    let id = st.crowdsec_next_dec_id.fetch_add(1, Ordering::SeqCst)
                                        + 1;
                                    if let Some(m) = dec.as_object_mut() {
                                        m.insert("id".to_string(), json!(id));
                                    }
                                    let val = dec["value"].as_str().unwrap_or("");
                                    log.push(format!("add:{val}:{id}"));
                                }
                            }
                            let aid = (store.len() + 1).to_string();
                            store.push(saved);
                            alert_ids.push(aid);
                        }
                    }
                    Json(Value::Array(
                        alert_ids.into_iter().map(Value::String).collect(),
                    ))
                },
            ),
        )
        .route(
            "/v1/decisions/{id}",
            delete(
                |State(st): State<Arc<EndpointAndCrowdSecState>>, AxumPath(id): AxumPath<String>| async move {
                    st.crowdsec_event_log.lock().push(format!("del:{id}"));
                    let mut store = st.crowdsec_alerts.lock();
                    for alert in store.iter_mut() {
                        if let Some(decs) = alert
                            .get_mut("decisions")
                            .and_then(Value::as_array_mut)
                        {
                            decs.retain(|d| {
                                let did = match d.get("id") {
                                    Some(Value::String(s)) => s.clone(),
                                    Some(Value::Number(n)) => n.to_string(),
                                    _ => String::new(),
                                };
                                did != id
                            });
                        }
                    }
                    Json(json!({ "nbDeleted": "1" }))
                },
            ),
        )
        .with_state(st);
    spawn_router(router).await
}

#[tokio::test]
async fn microsoft_defender_crowdstrike_and_crowdsec_end_to_end() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Endpoints + CrowdSec").await?;

    let st = Arc::new(EndpointAndCrowdSecState::default());
    st.defender_batch_delete_404.store(true, Ordering::SeqCst);
    let mock = spawn_endpoint_and_crowdsec_mock(Arc::clone(&st)).await?;
    let base_transport = Arc::clone(&rec_deps.transport);
    let rec_deps = rec_deps.with_transport(Arc::new(RewriteHostTransport::new(
        base_transport,
        [
            ("https://login.microsoftonline.com", mock.base_url.as_str()),
            ("https://api.security.microsoft.com", mock.base_url.as_str()),
            ("https://api.crowdstrike.com", mock.base_url.as_str()),
        ],
    )));

    // Seed Defender, CrowdStrike, and CrowdSec connections with blockIndicators = true
    let def_secrets = encrypt(
        &json!({ "clientSecret": "def-sec" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Defender', 'microsoft-defender-xdr', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "tenantId": "tenant-1",
        "clientId": "client-1"
    }))
    .bind(&def_secrets)
    .execute(&pool)
    .await?;

    let cs_secrets = encrypt(
        &json!({ "clientSecret": "cs-sec" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Falcon', 'crowdstrike-falcon', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "clientId": "cs-client"
    }))
    .bind(&cs_secrets)
    .execute(&pool)
    .await?;

    let csec_secrets = encrypt(&json!({ "password": "lapi-pass" }).to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge LAPI', 'crowdsec', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "lapiUrl": mock.base_url,
        "machineId": "oneuptime-machine",
        "challengeWithCaptcha": true
    }))
    .bind(&csec_secrets)
    .execute(&pool)
    .await?;

    let t0 = Utc::now();
    let sha256 = "a".repeat(64);
    let sha1 = "b".repeat(40);

    let b_edge_ip = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.80",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(2)),
        false,
        t0,
    )
    .await?;
    let b_every_v6 = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "2001:db8::80",
        "Block",
        "Everywhere",
        Some(t0 + Duration::hours(2)),
        false,
        t0,
    )
    .await?;
    let b_chal_perm = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.81",
        "Challenge",
        "Edge",
        None,
        false,
        t0,
    )
    .await?;
    let b_asn = seed_block(
        &pool,
        project_id,
        None,
        "Asn",
        "AS64512",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(2)),
        false,
        t0,
    )
    .await?;
    let b_allowlisted = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.99",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(2)),
        false,
        t0,
    )
    .await?;
    let b_sha256 = seed_block(
        &pool,
        project_id,
        None,
        "FileSha256",
        &sha256,
        "BlockAndQuarantine",
        "Everywhere",
        Some(t0 + Duration::hours(2)),
        false,
        t0,
    )
    .await?;
    let b_sha1 = seed_block(
        &pool,
        project_id,
        None,
        "FileSha1",
        &sha1,
        "Block",
        "Everywhere",
        Some(t0 + Duration::hours(2)),
        false,
        t0,
    )
    .await?;

    // Pass 1: apply across all 3 providers
    let pass1 = reconcile_project(&rec_deps, project_id, t0, false).await?;
    assert_eq!(pass1.destinations, 3);
    assert_eq!(pass1.failed_destinations, 0);

    // CrowdSec User-Agent verified
    assert!(
        st.crowdsec_user_agents
            .lock()
            .iter()
            .any(|ua| ua.starts_with("OneUptime/")),
        "missing OneUptime/<version> User-Agent: {:?}",
        *st.crowdsec_user_agents.lock()
    );

    // Defender: skips Edge IP silently, enforces Everywhere IPv6 expanded to 8 groups,
    // enforces BlockAndQuarantine as BlockAndRemediate, enforces SHA-1
    assert!(
        enforcement_row(&pool, b_edge_ip, provider_name::MICROSOFT_DEFENDER)
            .await?
            .is_none(),
        "Defender must NOT enforce Edge-only IP"
    );
    for bid in [b_every_v6, b_sha256, b_sha1] {
        assert_eq!(
            enforcement_row(&pool, bid, provider_name::MICROSOFT_DEFENDER)
                .await?
                .map(|r| r.0),
            Some("Applied".to_string()),
            "Defender block {bid}"
        );
    }
    {
        let defs = st.defender_indicators.lock();
        assert!(
            defs.iter()
                .any(|d| d["indicatorValue"] == "2001:db8:0:0:0:0:0:80" && d["action"] == "Block"),
            "expected expanded 8-group IPv6 in Defender: {defs:?}"
        );
        assert!(
            defs.iter()
                .any(|d| d["indicatorValue"] == sha256 && d["action"] == "BlockAndRemediate"),
            "expected BlockAndRemediate for BlockAndQuarantine SHA-256: {defs:?}"
        );
    }

    // CrowdStrike: enforces SHA-256, marks SHA-1 Failed, skips IP addresses silently
    assert_eq!(
        enforcement_row(&pool, b_sha256, provider_name::CROWDSTRIKE)
            .await?
            .map(|r| r.0),
        Some("Applied".to_string())
    );
    let cs_sha1 = enforcement_row(&pool, b_sha1, provider_name::CROWDSTRIKE)
        .await?
        .ok_or("missing CS sha1 row")?;
    assert_eq!(cs_sha1.0, "Failed");
    assert!(
        cs_sha1
            .1
            .as_deref()
            .is_some_and(|e| e.contains("SHA-256 or MD5")),
        "cs_sha1={cs_sha1:?}"
    );
    assert!(
        enforcement_row(&pool, b_edge_ip, provider_name::CROWDSTRIKE)
            .await?
            .is_none()
    );

    // CrowdSec: enforces ban, captcha, AS 64512; refuses allowlisted IP with exact reason
    for bid in [b_edge_ip, b_every_v6, b_chal_perm, b_asn] {
        assert_eq!(
            enforcement_row(&pool, bid, provider_name::CROWDSEC)
                .await?
                .map(|r| r.0),
            Some("Applied".to_string()),
            "CrowdSec block {bid}"
        );
    }
    let cs_allow = enforcement_row(&pool, b_allowlisted, provider_name::CROWDSEC)
        .await?
        .ok_or("missing allowlist row")?;
    assert_eq!(cs_allow.0, "Failed");
    assert!(
        cs_allow
            .1
            .as_deref()
            .is_some_and(|e| e.contains("CrowdSec's allowlist office holds 198.51.100.99")),
        "cs_allow={cs_allow:?}"
    );
    {
        let alerts = st.crowdsec_alerts.lock();
        let all_decs: Vec<&Value> = alerts
            .iter()
            .filter_map(|a| a["decisions"].as_array())
            .flatten()
            .collect();
        assert!(all_decs
            .iter()
            .any(|d| d["value"] == "198.51.100.81" && d["type"] == "captcha"));
        assert!(all_decs
            .iter()
            .any(|d| d["scope"] == "AS" && d["value"] == "64512" && d["type"] == "ban"));
    }

    // Pass 2: move_ends (extend expiry on IPv6 + SHA-256) + CrowdSec rolling TTL renewal (<= 3d left)
    let new_exp = t0 + Duration::hours(24);
    sqlx::query(r#"UPDATE "SecurityBlock" SET "expiresAt" = $1 WHERE "_id" IN ($2, $3)"#)
        .bind(new_exp)
        .bind(b_every_v6)
        .bind(b_sha256)
        .execute(&pool)
        .await?;
    // Simulate only 48h remaining on the permanent CrowdSec captcha decision (triggers renewal!)
    {
        let mut alerts = st.crowdsec_alerts.lock();
        for a in alerts.iter_mut() {
            if let Some(decs) = a.get_mut("decisions").and_then(Value::as_array_mut) {
                for d in decs {
                    if d["value"] == "198.51.100.81" {
                        d["duration"] = json!("48h0m0s");
                    }
                }
            }
        }
    }
    st.crowdsec_event_log.lock().clear();
    let _ = reconcile_project(&rec_deps, project_id, t0 + Duration::minutes(1), false).await?;

    // CrowdStrike PATCHed expiry
    assert!(
        st.cs_patch_count.load(Ordering::SeqCst) >= 1,
        "expected CrowdStrike PATCH on expiry extension"
    );
    // Defender replaced indicator (single delete fallback ran when moving end!)
    assert!(
        !st.defender_single_deletes.lock().is_empty(),
        "expected Defender single DELETE fallback when moving expiry"
    );
    // CrowdSec renewed permanent decision via ADD-BEFORE-DELETE!
    {
        let log = st.crowdsec_event_log.lock();
        let add_idx = log
            .iter()
            .position(|e| e.starts_with("add:198.51.100.81:"))
            .ok_or(format!("missing CrowdSec renewal add: {log:?}"))?;
        let del_idx = log
            .iter()
            .position(|e| e.starts_with("del:"))
            .ok_or(format!("missing CrowdSec renewal del: {log:?}"))?;
        assert!(
            add_idx < del_idx,
            "CrowdSec rolling renewal must add new decision BEFORE deleting old one: {log:?}"
        );
    }

    // Pass 3: lift IPv6, SHA-256, and permanent captcha -> removed from Defender, CrowdStrike, CrowdSec
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Lifted' WHERE "_id" IN ($1, $2, $3)"#)
        .bind(b_every_v6)
        .bind(b_sha256)
        .bind(b_chal_perm)
        .execute(&pool)
        .await?;
    let pass3 = reconcile_project(&rec_deps, project_id, t0 + Duration::minutes(2), false).await?;
    assert!(pass3.removed >= 4, "pass3={pass3:?}");
    assert_eq!(
        enforcement_row(&pool, b_sha256, provider_name::CROWDSTRIKE)
            .await?
            .map(|r| r.0),
        Some("Removed".to_string())
    );
    assert!(!st.cs_delete_ids.lock().is_empty());
    assert_eq!(
        enforcement_row(&pool, b_every_v6, provider_name::MICROSOFT_DEFENDER)
            .await?
            .map(|r| r.0),
        Some("Removed".to_string())
    );
    assert_eq!(
        enforcement_row(&pool, b_chal_perm, provider_name::CROWDSEC)
            .await?
            .map(|r| r.0),
        Some("Removed".to_string())
    );
    Ok(())
}

/// A connection whose settings OneUptime cannot use says so on each block, keeps what it held, and
/// stops none of the project's other connections to the same product.
#[tokio::test]
async fn a_connection_that_cannot_be_used_says_why_and_the_others_go_on() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Two of each").await?;
    let mock = spawn_endpoint_and_crowdsec_mock(Arc::default()).await?;
    let base_transport = Arc::clone(&rec_deps.transport);
    let rec_deps = rec_deps.with_transport(Arc::new(RewriteHostTransport::new(
        base_transport,
        [
            ("https://login.microsoftonline.com", mock.base_url.as_str()),
            ("https://api.security.microsoft.com", mock.base_url.as_str()),
            ("https://api.crowdstrike.com", mock.base_url.as_str()),
        ],
    )));

    let now = Utc::now();
    let ends = Some(now + Duration::hours(2));
    let file = "a".repeat(64);
    let [address, file] = [
        ("IpAddress", "198.51.100.80"),
        ("FileSha256", file.as_str()),
    ];
    let block = async |(kind, value): (&str, &str)| {
        seed_block(
            &pool,
            project_id,
            None,
            kind,
            value,
            "Block",
            "Everywhere",
            ends,
            false,
            now,
        )
        .await
    };
    let (address, file) = (block(address).await?, block(file).await?);

    let defender = json!({ "tenantId": "tenant-1", "clientId": "client-1" });
    let falcon = json!({ "clientId": "client-2" });
    let elsewhere = |mut config: Value| {
        config["cloud"] = json!("elsewhere");
        config
    };
    // Of each product, first those that cannot be used, and what the block one is to hold says there.
    let connections = [
        (
            provider_name::MICROSOFT_DEFENDER,
            "Microsoft Defender (Old)",
            elsewhere(defender.clone()),
            Some(r#"The connection's Microsoft cloud "elsewhere" is not one OneUptime knows."#),
        ),
        (
            provider_name::MICROSOFT_DEFENDER,
            "Microsoft Defender (New)",
            defender,
            None,
        ),
        (
            provider_name::CROWDSTRIKE,
            "CrowdStrike Falcon (Old)",
            elsewhere(falcon.clone()),
            Some(r#"The connection's Falcon cloud "elsewhere" is not one OneUptime knows."#),
        ),
        (
            provider_name::CROWDSTRIKE,
            "CrowdStrike Falcon (New)",
            falcon,
            None,
        ),
        (
            provider_name::CROWDSEC,
            "CrowdSec (Old)",
            json!({ "lapiUrl": "crowdsec.example.com", "machineId": "oneuptime" }),
            Some("The Local API URL must be an address such as https://crowdsec.example.com:8080."),
        ),
        (
            provider_name::CROWDSEC,
            "CrowdSec (Without a machine)",
            json!({ "lapiUrl": mock.base_url }),
            Some("CrowdSec's Local API needs a machine to sign in as: a machine ID with its password, or a client certificate with its key."),
        ),
        (
            provider_name::CROWDSEC,
            "CrowdSec (New)",
            json!({ "lapiUrl": mock.base_url, "machineId": "oneuptime" }),
            None,
        ),
    ];
    let mut expected = Vec::new();
    for (nth, (provider, shown_as, mut config, why)) in connections.into_iter().enumerate() {
        let (product, secrets, held) = match provider {
            provider_name::MICROSOFT_DEFENDER => (
                "microsoft-defender-xdr",
                json!({ "clientSecret": "secret-1" }),
                address,
            ),
            provider_name::CROWDSTRIKE => (
                "crowdstrike-falcon",
                json!({ "clientSecret": "secret-2" }),
                file,
            ),
            _ => ("crowdsec", json!({ "password": "secret-3" }), address),
        };
        let connection = Uuid::new_v4();
        let name = shown_as
            .split_once(" (")
            .map_or(shown_as, |(_, name)| name.trim_end_matches(')'));
        config["blockIndicators"] = json!(true);
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnection" (
                   "_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, TRUE, $5, $6, 'System', $7, NOW())"#,
        )
        .bind(connection)
        .bind(project_id)
        .bind(name)
        .bind(product)
        .bind(config)
        .bind(encrypt(&secrets.to_string(), TEST_SECRET))
        .bind(now + Duration::seconds(i64::try_from(nth)?))
        .execute(&pool)
        .await?;
        let key = format!("{provider}:{connection}");
        let said = why.map(|why| format!("{shown_as} is not ready to hold blocks: {why}"));
        expected.push((key, shown_as.to_string(), held, said));
    }
    // What one of them held before its settings became what they are.
    let (without_a_machine, shown_as, held, _) = &expected[5];
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'CrowdSec', $4, $5, 'Applied', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(held)
    .bind(without_a_machine)
    .bind(shown_as)
    .execute(&pool)
    .await?;

    let pass = reconcile_project(&rec_deps, project_id, now, false).await?;
    assert_eq!(
        (pass.destinations, pass.failed_destinations, pass.removed),
        (7, 4, 0)
    );
    for (key, shown_as, block, said) in &expected {
        let (state, error): (String, Option<String>) = sqlx::query_as(
            r#"SELECT "state", "error" FROM "SecurityBlockEnforcement"
               WHERE "securityBlockId" = $1 AND "destinationKey" = $2"#,
        )
        .bind(block)
        .bind(key)
        .fetch_one(&pool)
        .await?;
        let holds = said.is_none() || key == without_a_machine;
        let is_as_it_should_be = if holds { "Applied" } else { "Pending" };
        assert_eq!(state, is_as_it_should_be, "{shown_as}: {error:?}");
        assert_eq!(&error, said, "{shown_as}");
    }

    // The Blocklist names the same places.
    let listed = find_for_project(&exec_deps.service, project_id).await;
    assert!(listed.failed_providers.is_empty(), "{listed:?}");
    let named = listed.destinations.into_iter().map(|at| (at.key, at.name));
    let expected = expected.into_iter().map(|(key, name, ..)| (key, name));
    assert_eq!(
        named.collect::<HashSet<_>>(),
        expected.collect::<HashSet<_>>()
    );
    Ok(())
}

// ============================================================================
// Test 5: Held-Back Protection, Exponential Retry Backoff, Lock Contention,
//         and SecurityBlocklist:ReconcileSecurityBlocklist Queueing
// ============================================================================

#[tokio::test]
async fn held_back_protection_retry_backoff_lock_contention_and_queue_due_projects() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (exec_deps, rec_deps, cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Policy & Queueing").await?;

    let st = Arc::new(EndpointAndCrowdSecState::default());
    let mock = spawn_endpoint_and_crowdsec_mock(Arc::clone(&st)).await?;

    let csec_conn_id = Uuid::new_v4();
    let csec_secrets = encrypt(&json!({ "password": "lapi-pass" }).to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge LAPI', 'crowdsec', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(csec_conn_id)
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "lapiUrl": mock.base_url,
        "machineId": "oneuptime-machine"
    }))
    .bind(&csec_secrets)
    .execute(&pool)
    .await?;

    let t0 = Utc::now();
    let b_prot = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.60",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0,
    )
    .await?;

    // 1. Apply normally, then protect the IP -> held back & removed from CrowdSec (#10640)
    let _ = reconcile_project(&rec_deps, project_id, t0, false).await?;
    assert_eq!(
        enforcement_row(&pool, b_prot, provider_name::CROWDSEC)
            .await?
            .map(|r| r.0),
        Some("Applied".to_string())
    );
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IP Address', '198.51.100.60/32', 'Critical ingress', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Build fresh ReconcileDeps so protected-address 1-minute cache doesn't hide newly inserted entity
    let rec_deps_fresh = ReconcileDeps::from_executor_deps(&exec_deps, local_ssrf_policy())
        .with_lock_cache(Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>))
        .with_fast_polling(true);
    let _ = reconcile_project(
        &rec_deps_fresh,
        project_id,
        t0 + Duration::seconds(5),
        false,
    )
    .await?;
    let held_row = enforcement_row(&pool, b_prot, provider_name::CROWDSEC)
        .await?
        .ok_or("missing held-back row")?;
    assert_eq!(held_row.0, "Failed");
    assert!(
        held_row
            .1
            .as_deref()
            .is_some_and(|e| e.starts_with(SECURITY_BLOCK_HELD_BACK_PREFIX)),
        "expected Held back prefix, got: {:?}",
        held_row.1
    );
    assert!(held_row.2.is_some(), "expected errorReason JSON");
    // Decision was removed from CrowdSec!
    let remaining_decs: usize = st
        .crowdsec_alerts
        .lock()
        .iter()
        .filter_map(|a| a["decisions"].as_array())
        .map(Vec::len)
        .sum();
    assert_eq!(
        remaining_decs, 0,
        "held-back block must be removed from provider"
    );

    // 2. Exponential retry backoff & only_due
    let b_retry = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.61",
        "Block",
        "Edge",
        Some(t0 + Duration::hours(24)),
        false,
        t0 + Duration::seconds(10),
    )
    .await?;
    st.crowdsec_fail_500.store(true, Ordering::SeqCst);
    let t_fail = t0 + Duration::seconds(15);
    let fail_pass = reconcile_project(&rec_deps_fresh, project_id, t_fail, false).await?;
    assert_eq!(fail_pass.failed_destinations, 1);
    let r_fail = enforcement_row(&pool, b_retry, provider_name::CROWDSEC)
        .await?
        .ok_or("missing failed row")?;
    // Node parity: a new block whose destination is temporarily unreachable stays Pending
    // with error text, failedAttempts = 1, and exponential retryAt (+1m).
    assert_eq!(r_fail.0, "Pending", "r_fail={r_fail:?}");
    assert!(
        r_fail.1.as_deref().is_some_and(|e| !e.is_empty()),
        "expected error message on retryable failure: {r_fail:?}"
    );
    assert_eq!(r_fail.3, 1, "failedAttempts should be 1");
    let retry_at = r_fail.4.ok_or("retryAt should be set")?;
    assert!(
        (retry_at - (t_fail + Duration::minutes(1)))
            .num_seconds()
            .abs()
            <= 2,
        "first retry should wait 1m: retry_at={retry_at}, t_fail={t_fail}"
    );

    // Before retryAt: pass skips destination with zero provider HTTP calls!
    let calls_before = st.crowdsec_list_calls.load(Ordering::SeqCst);
    let skip_pass = reconcile_project(
        &rec_deps_fresh,
        project_id,
        t_fail + Duration::seconds(30),
        true,
    )
    .await?;
    assert_eq!(skip_pass.skipped, 1);
    assert_eq!(st.crowdsec_list_calls.load(Ordering::SeqCst), calls_before);

    // After retryAt: restore 200 -> succeeds and resets failedAttempts & retryAt
    st.crowdsec_fail_500.store(false, Ordering::SeqCst);
    let t_ok = t_fail + Duration::minutes(2);
    let ok_pass = reconcile_project(&rec_deps_fresh, project_id, t_ok, true).await?;
    assert_eq!(ok_pass.failed_destinations, 0);
    assert_eq!(ok_pass.failed, 1); // b_prot remains Failed (Held back)
    let r_ok = enforcement_row(&pool, b_retry, provider_name::CROWDSEC)
        .await?
        .ok_or("missing recovered row")?;
    assert_eq!(r_ok.0, "Applied");
    assert_eq!(r_ok.3, 0);
    assert!(r_ok.4.is_none());

    // 3. Destination lock contention -> skipped & enqueues delayed ReconcileProject job (~60s)
    let lock_key = blocklist_mutex_key(&format!("CrowdSec:{csec_conn_id}"));
    let acquired = cache
        .set_if_absent(
            &lock_key,
            "held-by-another-worker".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    assert!(acquired);
    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    let locked_pass = reconcile_project(
        &rec_deps_fresh,
        project_id,
        t_ok + Duration::seconds(10),
        false,
    )
    .await?;
    assert_eq!(locked_pass.skipped, 1);
    let delayed_jobs: Vec<(Value, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT payload, available_at
           FROM ou_jobs
           WHERE payload->>'jobName' = 'SecurityBlocklist:ReconcileProject'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        delayed_jobs.len(),
        1,
        "expected 1 delayed retry job: {delayed_jobs:?}"
    );
    assert_eq!(
        delayed_jobs[0].0["data"]["projectId"],
        project_id.to_string()
    );
    assert!(
        delayed_jobs[0].1 >= Utc::now() + Duration::seconds(45),
        "expected delayed available_at (~60s), got {}",
        delayed_jobs[0].1
    );
    let _ = cache.delete(&lock_key).await;

    // 4. SecurityBlocklist:ReconcileSecurityBlocklist per-project queueing respecting retryAt & read-back interval
    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    let now = Utc::now();

    // P_due_retry: failed enforcement with retryAt <= now -> MUST queue
    let p_due_retry = seed_project(&pool, "P Due Retry").await?;
    let b_p1 = seed_block(
        &pool,
        p_due_retry,
        None,
        "IpAddress",
        "198.51.100.1",
        "Block",
        "Edge",
        None,
        false,
        now - Duration::minutes(10),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "failedAttempts", "retryAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'CrowdSec', 'CrowdSec:p1', 'CrowdSec', 'Failed', 1, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_due_retry)
    .bind(b_p1)
    .bind(now - Duration::seconds(10))
    .execute(&pool)
    .await?;

    // P_wait_retry: failed enforcement with retryAt > now (and ensure UUID is NOT in current sweep slice)
    let (slice_start, slice_end) = sweep_range(now);
    let in_slice = |id: Uuid| {
        let s = id.to_string();
        slice_start.as_deref().is_none_or(|lo| s.as_str() >= lo)
            && slice_end.as_deref().is_none_or(|hi| s.as_str() < hi)
    };
    let mut p_wait_retry = seed_project(&pool, "P Wait Retry").await?;
    while in_slice(p_wait_retry) {
        p_wait_retry = seed_project(&pool, "P Wait Retry 2").await?;
    }
    let b_p2 = seed_block(
        &pool,
        p_wait_retry,
        None,
        "IpAddress",
        "198.51.100.2",
        "Block",
        "Edge",
        None,
        false,
        now - Duration::minutes(10),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "failedAttempts", "retryAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'CrowdSec', 'CrowdSec:p2', 'CrowdSec', 'Failed', 2, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_wait_retry)
    .bind(b_p2)
    .bind(now + Duration::minutes(10))
    .execute(&pool)
    .await?;

    // P_stale_confirm: Applied enforcement with confirmation older than 5m -> MUST queue
    let p_stale = seed_project(&pool, "P Stale Confirm").await?;
    let b_p3 = seed_block(
        &pool,
        p_stale,
        None,
        "IpAddress",
        "198.51.100.3",
        "Block",
        "Edge",
        None,
        false,
        now - Duration::minutes(20),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "lastConfirmedAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'CrowdSec', 'CrowdSec:p3', 'CrowdSec', 'Applied', $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_stale)
    .bind(b_p3)
    .bind(now - Duration::minutes(7))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockDestinationConfirmation" ("projectId", "destinationKey", "confirmedAt", "version")
           VALUES ($1, 'CrowdSec:p3', $2, 1)"#,
    )
    .bind(p_stale)
    .bind(now - Duration::minutes(7))
    .execute(&pool)
    .await?;

    // P_cf_work: Cloudflare connection with blockingSettings.isEnabled = true and NULL blockingStatus -> MUST queue
    let p_cf_work = seed_project(&pool, "P CF Pending Setup").await?;
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "blockingSettings", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'CF New', 'cloudflare', TRUE, '{"accountId":"acc-x"}'::jsonb, '{}', '{"isEnabled":true}'::jsonb, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_cf_work)
    .execute(&pool)
    .await?;

    let executor = SecurityPlaybookBlocklistExecutor::new(exec_deps.clone())
        .with_lock_cache(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>);
    let spec = find_job_spec("SecurityBlocklist:ReconcileSecurityBlocklist", false)
        .ok_or("missing ReconcileSecurityBlocklist job spec")?;
    let ctx = WorkerJobContext::new(
        "SecurityBlocklist:ReconcileSecurityBlocklist",
        spec.queue,
        json!({}),
        JobDeadline::with_timeout(std::time::Duration::from_secs(60)),
    );
    let res = executor.execute(spec, &ctx).await?;
    assert!(res.records_processed >= 3, "res={res:?}");

    let queued_rows: Vec<Value> = sqlx::query_scalar(
        r#"SELECT payload
           FROM ou_jobs
           WHERE payload->>'jobName' = 'SecurityBlocklist:ReconcileProject'"#,
    )
    .fetch_all(&pool)
    .await?;
    let queued_projects: HashSet<String> = queued_rows
        .iter()
        .filter_map(|p| p["data"]["projectId"].as_str().map(str::to_string))
        .collect();
    // Deduplicated: each project appears at most once
    assert_eq!(
        queued_projects.len(),
        queued_rows.len(),
        "duplicate jobs queued: {queued_rows:?}"
    );
    assert!(
        queued_projects.contains(&p_due_retry.to_string()),
        "due retry project should be queued: {queued_projects:?}"
    );
    assert!(
        !queued_projects.contains(&p_wait_retry.to_string()),
        "future retryAt project outside sweep slice must NOT be queued: {queued_projects:?}"
    );
    assert!(
        queued_projects.contains(&p_stale.to_string()),
        "stale confirmation project should be queued: {queued_projects:?}"
    );
    assert!(
        queued_projects.contains(&p_cf_work.to_string()),
        "Cloudflare pending setup project should be queued: {queued_projects:?}"
    );
    Ok(())
}

/// Concurrent reconciliation passes never fail with a duplicate-key error when another pass
/// inserts the same `(securityBlockId, destinationKey)` enforcement row mid-pass, and a write
/// failure on one destination never aborts the remaining destinations in the project (#21800).
#[tokio::test]
async fn reconcile_upserts_competing_enforcement_rows_and_isolates_destination_errors() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_exec_deps, rec_deps, _cache) = build_deps(&pool).await?;
    let project_id = seed_project(&pool, "Upsert & Isolation").await?;
    let now = Utc::now();

    let block_id = seed_block(
        &pool,
        project_id,
        None,
        "IpAddress",
        "198.51.100.88",
        "Block",
        "Edge",
        Some(now + Duration::hours(24)),
        false,
        now - Duration::minutes(1),
    )
    .await?;

    // Part A: Mock CrowdSec LAPI injects a competing SecurityBlockEnforcement row during
    // read_back (after the reconciler loaded empty rows, before write_row runs).
    let csec_conn_id = Uuid::new_v4();
    let dest_key = format!("CrowdSec:{csec_conn_id}");
    let competing_row_id = Uuid::new_v4();
    let injected = Arc::new(AtomicBool::new(false));
    let alerts: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    let inject_pool = pool.clone();
    let inject_flag = Arc::clone(&injected);
    let inject_dest_key = dest_key.clone();
    let alerts_get = Arc::clone(&alerts);
    let alerts_post = Arc::clone(&alerts);

    let router = Router::new()
        .route(
            "/v1/watchers/login",
            post(|| async {
                Json(
                    json!({ "code": 200, "token": "jwt-upsert", "expire": "2099-01-01T00:00:00Z" }),
                )
            }),
        )
        .route("/v1/allowlists", get(|| async { Json(json!([])) }))
        .route(
            "/v1/alerts",
            get(move || {
                let pool = inject_pool.clone();
                let flag = Arc::clone(&inject_flag);
                let dk = inject_dest_key.clone();
                let store = Arc::clone(&alerts_get);
                async move {
                    if !flag.swap(true, Ordering::SeqCst) {
                        let _ = sqlx::query(
                            r#"INSERT INTO "SecurityBlockEnforcement" (
                                   "_id", "version", "projectId", "securityBlockId",
                                   "destinationKey", "destinationName", "provider", "connectionId",
                                   "state", "createdByActorType", "createdAt", "updatedAt"
                               ) VALUES (
                                   $1, 1, $2, $3, $4, 'Race LAPI', 'CrowdSec', $5,
                                   'Pending', 'System', NOW(), NOW()
                               )"#,
                        )
                        .bind(competing_row_id)
                        .bind(project_id)
                        .bind(block_id)
                        .bind(&dk)
                        .bind(csec_conn_id)
                        .execute(&pool)
                        .await;
                    }
                    Json(Value::Array(store.lock().clone()))
                }
            })
            .post(move |Json(body): Json<Value>| {
                let store = Arc::clone(&alerts_post);
                async move {
                    let mut guard = store.lock();
                    if let Some(arr) = body.as_array() {
                        for alert in arr {
                            let mut saved = alert.clone();
                            if let Some(ds) =
                                saved.get_mut("decisions").and_then(Value::as_array_mut)
                            {
                                for (idx, d) in ds.iter_mut().enumerate() {
                                    if let Some(m) = d.as_object_mut() {
                                        m.insert("id".to_string(), json!(100 + idx));
                                    }
                                }
                            }
                            guard.push(saved);
                        }
                    }
                    Json(json!(["1"]))
                }
            }),
        );
    let mock = spawn_router(router).await?;

    let csec_secrets = encrypt(&json!({ "password": "lapi-pass" }).to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Race LAPI', 'crowdsec', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(csec_conn_id)
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "lapiUrl": mock.base_url,
        "machineId": "oneuptime-race"
    }))
    .bind(&csec_secrets)
    .execute(&pool)
    .await?;

    let race_pass = reconcile_project(&rec_deps, project_id, now, false).await?;
    assert!(injected.load(Ordering::SeqCst));
    assert_eq!(race_pass.failed_destinations, 0, "race_pass={race_pass:?}");

    let rows: Vec<(Uuid, String, i32)> = sqlx::query_as(
        r#"SELECT "_id", "state", "version"
           FROM "SecurityBlockEnforcement"
           WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(block_id)
    .bind(&dest_key)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, competing_row_id);
    assert_eq!(rows[0].1, "Applied");
    assert_eq!(rows[0].2, 2);

    // Part B: Two firewall feeds where writing enforcement rows for the first raises a DB error.
    // The reconciler must count that destination as failed and still reconcile the second feed.
    let bad_feed_id = Uuid::new_v4();
    let good_feed_id = Uuid::new_v4();
    for (fid, name, created) in [
        (bad_feed_id, "Failing Feed", now - Duration::minutes(2)),
        (good_feed_id, "Healthy Feed", now - Duration::minutes(1)),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlocklistFeed" (
                   "_id", "version", "projectId", "name", "firewall", "family",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, 'Other', 'Both', $4, $4)"#,
        )
        .bind(fid)
        .bind(project_id)
        .bind(name)
        .bind(created)
        .execute(&pool)
        .await?;
    }

    let bad_dest_key = format!("Feed:{bad_feed_id}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE OR REPLACE FUNCTION fail_bad_feed_enforcement() RETURNS trigger AS $$
           BEGIN
               IF NEW."destinationKey" = '{bad_dest_key}' THEN
                   RAISE EXCEPTION 'simulated enforcement write failure for %', NEW."destinationKey";
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#
    )))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_fail_bad_feed_enforcement
           BEFORE INSERT OR UPDATE ON "SecurityBlockEnforcement"
           FOR EACH ROW EXECUTE FUNCTION fail_bad_feed_enforcement()"#,
    )
    .execute(&pool)
    .await?;

    let iso_pass =
        reconcile_project(&rec_deps, project_id, now + Duration::seconds(5), false).await?;
    assert_eq!(iso_pass.failed_destinations, 1, "iso_pass={iso_pass:?}");

    let good_state: Option<String> = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityBlockEnforcement"
           WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(block_id)
    .bind(format!("Feed:{good_feed_id}"))
    .fetch_optional(&pool)
    .await?;
    assert_eq!(good_state.as_deref(), Some("Pending"));

    sqlx::query(
        r#"DROP TRIGGER IF EXISTS trg_fail_bad_feed_enforcement ON "SecurityBlockEnforcement""#,
    )
    .execute(&pool)
    .await?;
    Ok(())
}
