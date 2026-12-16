//! Live PostgreSQL + live Valkey integration tests for ProbeAPI telemetry routes (#14074):
//! writes real Redis HASHes and STRINGs under Node's exact Valkey keys and verifies
//! `/probe/work-status`, `/probe/global-probes`, `/probe/:id/device-poll-capacity`,
//! `/probe/:id/self-checks` (including disagreement), `/probe/:id/key-refusal`,
//! `/probe/:id/recent-problems`, and `/probe/:id/global-recent-problems`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use fred::interfaces::{KeysInterface, LuaInterface};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::probe_valkey::{
    PROBE_AGREEMENT_PREFIX, PROBE_DEVICE_POLLS_CLAIMED_PREFIX, PROBE_RECENT_PROBLEMS_PREFIX,
    PROBE_REFUSAL_PREFIX, PROBE_REPLICA_DIAGNOSTICS_PREFIX, PROBE_SCHEDULING_METRICS_KEY,
};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "probe-valkey-test-jwt-secret";
const HSET_LUA: &str = "return redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])";
const HDEL_LUA: &str = "return redis.call('HDEL', KEYS[1], ARGV[1])";

async fn hset(
    valkey: &ValkeyCacheBackend,
    key: &str,
    field: &str,
    value: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let _: i64 = valkey
        .client()
        .eval(
            HSET_LUA,
            vec![key.to_string()],
            vec![field.to_string(), value.to_string()],
        )
        .await?;
    Ok(())
}

async fn hdel(valkey: &ValkeyCacheBackend, key: &str, field: &str) {
    let _: Result<i64, _> = valkey
        .client()
        .eval(HDEL_LUA, vec![key.to_string()], vec![field.to_string()])
        .await;
}

async fn send_req(
    app: &Router,
    method: &str,
    uri: &str,
    bearer: &str,
    project_id: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"));
    if let Some(pid) = project_id {
        builder = builder.header(HEADER_PROJECT_ID, pid);
    }
    let req_body = if let Some(val) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&val)?)
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(req_body)?).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json))
}

#[tokio::test]
async fn probe_routes_read_capacity_self_checks_refusal_and_problems_from_valkey() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let master_id = Uuid::new_v4();
    let project_probe_id = Uuid::new_v4();
    let global_probe_id = Uuid::new_v4();
    let tag = project_id.simple().to_string();

    for (uid, email, is_master) in [
        (owner_id, format!("probe-owner-{tag}@example.com"), false),
        (master_id, format!("probe-master-{tag}@example.com"), true),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
               "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
               VALUES ($1, $2, 'User', $3, 'hash', true, $4, false, false, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(format!("u-{uid}"))
        .bind(is_master)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Probe Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("proj-{tag}"))
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let now_ms = now.timestamp_millis();
    let behind_since = now - chrono::Duration::minutes(15);

    sqlx::query(
        r#"INSERT INTO "Probe"
           ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus",
            "devicePollsLateSince", "version")
           VALUES ($1, $2, 'Office Probe', $3, 'k1', '18.8.0', false, 'Connected', $4, 1)"#,
    )
    .bind(project_probe_id)
    .bind(project_id)
    .bind(format!("p-{project_probe_id}"))
    .bind(behind_since)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Probe"
           ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus",
            "snmpTrapReceiver", "reportedVersion", "version")
           VALUES ($1, NULL, 'Global US', $2, 'k2', '18.8.0', true, 'Connected', $3, '18.8.0', 1)"#,
    )
    .bind(global_probe_id)
    .bind(format!("p-{global_probe_id}"))
    .bind(json!({
        "isEnabled": true,
        "port": 162,
        "engineId": "80001f88",
        "userCount": 4,
        "lastReceivedAt": now.to_rfc3339(),
        "refusals": [{ "source": "10.0.0.5" }]
    }))
    .execute(&pool)
    .await?;

    // Seed 50 pollable NetworkDevices (1-minute interval -> 50 polls/min due).
    for i in 0..50 {
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
               ("_id", "projectId", "name", "slug", "hostname", "probeId", "pollingIntervalInMinutes",
                "isArchived", "isPollingEnabled", "version")
               VALUES ($1, $2, $3, $4, '10.0.0.1', $5, 1, false, true, 1)"#,
        )
        .bind(dev_id)
        .bind(project_id)
        .bind(format!("switch-{i}"))
        .bind(format!("sw-{tag}-{i}"))
        .bind(project_probe_id)
        .execute(&pool)
        .await?;
    }

    // Write real Valkey HASHes & STRINGs under Node's exact keys!
    let mut keys_to_delete: Vec<String> = Vec::new();
    let sched_field = format!("test-replica-{tag}");
    let now_iso = now.to_rfc3339();
    hset(
        &valkey,
        PROBE_SCHEDULING_METRICS_KEY,
        &sched_field,
        &json!({ "reportedAt": now_iso, "refusalEpisodes": [] }).to_string(),
    )
    .await?;

    let diag_key = format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{project_probe_id}");
    keys_to_delete.push(diag_key.clone());
    hset(
        &valkey,
        &diag_key,
        "inst-1",
        &json!({
            "hostname": "probe-a.local",
            "receivedAt": now_iso,
            "icmpCapable": true,
            "icmpFallbackActive": false,
            "playwrightReady": true,
            "devShmFreeBytes": 134217728,
            "clockSkewMs": 4,
            "devicePollSlotsTotal": 20,
            "devicePollSaturated": true
        })
        .to_string(),
    )
    .await?;

    // Claimed device polls: 20 polls/min over last 5 minutes (due = 50/min -> NeedsMore!).
    let cur_min = now_ms / 60_000;
    for offset in 1..=5 {
        let k = format!(
            "{PROBE_DEVICE_POLLS_CLAIMED_PREFIX}{project_probe_id}:{}",
            cur_min - offset
        );
        keys_to_delete.push(k.clone());
        valkey
            .set(&k, "20".to_string(), std::time::Duration::from_secs(300))
            .await?;
    }

    // Agreement hash: 50 checks, 45 failed across 12 monitors -> 90% disagreement!
    let agree_key = format!("{PROBE_AGREEMENT_PREFIX}{project_probe_id}:{cur_min}");
    keys_to_delete.push(agree_key.clone());
    hset(&valkey, &agree_key, "c", "50").await?;
    hset(&valkey, &agree_key, "f", "45").await?;
    for i in 0..12 {
        hset(&valkey, &agree_key, &format!("m:mon-{i}"), "1").await?;
    }

    // Key refusal (hyphenated GlobalCache key!).
    let refusal_key = format!("{PROBE_REFUSAL_PREFIX}{project_probe_id}");
    keys_to_delete.push(refusal_key.clone());
    valkey
        .set(
            &refusal_key,
            json!({
                "refusedAt": now_iso,
                "reason": "keyReset",
                "clientAddress": "203.0.113.10",
                "sentVersion": "18.7.0",
                "keyResetAt": now_iso
            })
            .to_string(),
            std::time::Duration::from_secs(300),
        )
        .await?;

    // Recent problems for both project and global probe.
    for pid in [project_probe_id, global_probe_id] {
        let rp_key = format!("{PROBE_RECENT_PROBLEMS_PREFIX}{pid}");
        keys_to_delete.push(rp_key.clone());
        hset(
            &valkey,
            &rp_key,
            "inst-1",
            &json!({
                "instanceId": "inst-1",
                "hostname": "probe-a.local",
                "receivedAt": now_iso,
                "startupSettings": null,
                "lines": [{ "time": now_iso, "level": "ERROR", "message": "TLS handshake failed" }],
                "disconnections": []
            })
            .to_string(),
        )
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let pid_str = project_id.to_string();
    resolver.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid_str.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        pid_str.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let exp = Some(Utc::now().timestamp() + 3600);
    let owner_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp,
    })?;
    let master_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        is_master_admin: true,
        session_id: None,
        exp,
    })?;

    let pg_store = Arc::new(PgCoreStore::new(pool.clone()).with_atomic_cache(Arc::clone(&valkey)));
    let state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        pg_store,
    )
    .with_atomic_cache(Arc::clone(&valkey));
    assert_eq!(state.wiring(), vec![("probe_status_in_valkey", true)]);
    let app = build_router(Arc::new(state));

    // 1. /probe/work-status -> isKnown=true, refusedSince=null
    let (st, body) = send_req(
        &app,
        "GET",
        "/api/probe/work-status",
        &owner_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["isKnown"], json!(true));
    assert_eq!(body["refusedSince"], Value::Null);

    // 2. /probe/global-probes -> sanitizes snmpTrapReceiver, returns _id & pagination
    let (st, body) = send_req(
        &app,
        "POST",
        "/api/probe/global-probes",
        &owner_tok,
        None,
        Some(json!({
            "select": { "name": true, "snmpTrapReceiver": true, "reportedVersion": true },
            "skip": 0,
            "limit": 10
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["count"], json!(1));
    assert_eq!(body["data"][0]["_id"], json!(global_probe_id.to_string()));
    assert_eq!(body["data"][0]["reportedVersion"], json!("18.8.0"));
    assert_eq!(
        body["data"][0]["snmpTrapReceiver"],
        json!({ "isEnabled": true, "port": 162, "engineId": "80001f88", "refusals": [] })
    );

    // 3. /probe/:id/device-poll-capacity -> NeedsMore with suggestedCopies & suggestedPollsAtOnceEach
    let (st, body) = send_req(
        &app,
        "GET",
        &format!("/api/probe/{project_probe_id}/device-poll-capacity"),
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["verdict"], json!("NeedsMore"));
    assert_eq!(body["deviceCount"], json!(50));
    assert_eq!(body["pollsDuePerMinute"], json!(50.0));
    assert!(body["suggestedCopies"].as_u64().is_some_and(|c| c >= 1));
    assert!(body["suggestedPollsAtOnceEach"]
        .as_u64()
        .is_some_and(|p| p >= 5));

    // 4. /probe/:id/self-checks -> replicas + disagreement
    let (st, body) = send_req(
        &app,
        "GET",
        &format!("/api/probe/{project_probe_id}/self-checks"),
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["replicas"][0]["icmpCapable"], json!(true));
    assert_eq!(body["replicas"][0]["devShmFreeBytes"], json!(134217728));
    assert_eq!(
        body["disagreement"],
        json!({
            "checkCount": 50,
            "failedCheckCount": 45,
            "monitorCount": 12,
            "failedPercent": 90
        })
    );

    // 5. /probe/:id/key-refusal -> refusal object from Valkey
    let (st, body) = send_req(
        &app,
        "GET",
        &format!("/api/probe/{project_probe_id}/key-refusal"),
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["refusal"]["reason"], json!("keyReset"));
    assert_eq!(body["refusal"]["clientAddress"], json!("203.0.113.10"));

    // 6. /probe/:id/recent-problems & /global-recent-problems -> replicas from Valkey
    let (st, body) = send_req(
        &app,
        "GET",
        &format!("/api/probe/{project_probe_id}/recent-problems"),
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["replicas"][0]["hostname"], json!("probe-a.local"));
    assert_eq!(
        body["replicas"][0]["lines"][0]["message"],
        json!("TLS handshake failed")
    );

    let (st, body) = send_req(
        &app,
        "GET",
        &format!("/api/probe/{global_probe_id}/global-recent-problems"),
        &master_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    assert_eq!(body["replicas"][0]["hostname"], json!("probe-a.local"));

    // Clean up all Valkey keys & hash field written by this test.
    hdel(&valkey, PROBE_SCHEDULING_METRICS_KEY, &sched_field).await;
    for k in &keys_to_delete {
        let _: Result<i64, _> = valkey.client().del(k.as_str()).await;
    }

    Ok(())
}
