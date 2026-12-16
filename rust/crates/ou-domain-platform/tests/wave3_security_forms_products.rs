//! Integration tests for Wave 3 Turn 1 issues:
//! - #14137: Public dashboard Read and PromQL rate-limit buckets (with fail-open on store error)
//! - #14169: Server product switches (`ServerProducts`) enforced across platform routes
//! - #13961: Form private-user sessions and follow-up credentials (in-memory & live PostgreSQL)

mod common;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::{send, send_json, user_headers, TestResult};
use ou_config::EnvSource;
use ou_crypto::sign_hs256_jwt;
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_security::rate_limit::{
    DistinctRefusal, InMemoryRateLimitStore, PublicDashboardRateLimit,
    PublicDashboardRateLimitConfig, RateLimitStore, RateLimitStoreError,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug)]
struct FailingRateLimitStore;

#[async_trait]
impl RateLimitStore for FailingRateLimitStore {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }

    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable(
            "simulated valkey outage".to_string(),
        ))
    }

    async fn increment_by(
        &self,
        _key: &str,
        _amount: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable(
            "simulated valkey outage".to_string(),
        ))
    }

    async fn decrement_by(
        &self,
        _key: &str,
        _amount: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable(
            "simulated valkey outage".to_string(),
        ))
    }

    async fn check_and_add_distinct(
        &self,
        _set_key: &str,
        _member: Option<&str>,
        _window_key: Option<&str>,
        _max_distinct: u64,
        _window_limit: u64,
        _ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable(
            "simulated valkey outage".to_string(),
        ))
    }

    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable(
            "simulated valkey outage".to_string(),
        ))
    }
}

fn off_msg(product: ProductKey, reason: ServerProductOffReason) -> String {
    product_off_message(OffProduct { product, reason })
}

fn seed_public_dashboard(store: &InMemoryPlatformStore) -> (String, String) {
    let project_id = Uuid::new_v4().to_string();
    let dashboard_id = Uuid::new_v4().to_string();
    store.seed_dashboard(DashboardRecord {
        id: dashboard_id.clone(),
        project_id: project_id.clone(),
        name: "Public Ops".to_string(),
        description: "Live metrics".to_string(),
        is_public: true,
        master_password: None,
        custom_domain: Some("dash.acme.test".to_string()),
        is_archived: false,
        view_config: json!({ "components": [] }),
        stored_promql_queries: BTreeMap::from([("q1".to_string(), "up".to_string())]),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    });
    (project_id, dashboard_id)
}

#[tokio::test]
async fn public_dashboard_read_and_promql_rate_limits_enforced_and_fail_open() -> TestResult {
    // 1. Tight Read (2) and PromQL (1) buckets prove separate enforcement + 429 Retry-After.
    let rl_store = Arc::new(InMemoryRateLimitStore::new());
    let limiter = PublicDashboardRateLimit::new(
        rl_store,
        PublicDashboardRateLimitConfig {
            read_per_resource: 2,
            read_per_ip: 50,
            promql_per_resource: 1,
            promql_per_ip: 50,
            ..PublicDashboardRateLimitConfig::default()
        },
    );

    let (platform, store) = common::platform_parts();
    let state = Arc::new(platform.with_public_dashboard_rate_limit(limiter));
    let (_project_id, dash_id) = seed_public_dashboard(&store);
    let router = common::router(Arc::clone(&state));

    let ip_hdr = [("x-forwarded-for", "198.51.100.10")];

    // Two Read calls across different public dashboard read routes succeed, 3rd hits 429.
    let r1 = send(
        &router,
        Method::POST,
        &format!("/api/dashboard/overview/{dash_id}"),
        &ip_hdr,
        None,
    )
    .await?;
    assert_eq!(r1.status, StatusCode::OK);

    let r2 = send(
        &router,
        Method::GET,
        &format!("/api/dashboard/seo/{dash_id}"),
        &ip_hdr,
        None,
    )
    .await?;
    assert_eq!(r2.status, StatusCode::OK);

    let r3 = send(
        &router,
        Method::GET,
        &format!("/public-dashboard/{dash_id}/llms.txt"),
        &ip_hdr,
        None,
    )
    .await?;
    assert_eq!(r3.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r3.header("retry-after").is_some());

    // PromQL bucket is independent: first call still succeeds even though Read is exhausted!
    let p1 = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &ip_hdr,
        &json!({ "widgetId": "q1" }),
    )
    .await?;
    assert_eq!(p1.status, StatusCode::OK);

    // Second PromQL call from same IP hits 429 + Retry-After.
    let p2 = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &ip_hdr,
        &json!({ "widgetId": "q1" }),
    )
    .await?;
    assert_eq!(p2.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(p2.header("retry-after").is_some());

    // Every one of the remaining public read routes also shares the Read bucket and refuses 429.
    for (method, uri) in [
        (Method::GET, format!("/api/dashboard/favicon/{dash_id}")),
        (Method::GET, format!("/api/dashboard/logo/{dash_id}")),
        (
            Method::GET,
            format!("/api/dashboard/dark-theme-logo/{dash_id}"),
        ),
        (
            Method::POST,
            format!("/api/dashboard/view-config/{dash_id}"),
        ),
        (
            Method::POST,
            format!("/api/dashboard/metric-types/{dash_id}"),
        ),
        (
            Method::POST,
            format!("/api/dashboard/attribute-values/{dash_id}"),
        ),
        (
            Method::POST,
            format!("/api/dashboard/metrics-aggregate/{dash_id}"),
        ),
        (
            Method::POST,
            format!("/api/dashboard/slo-history-aggregate/{dash_id}"),
        ),
        (
            Method::POST,
            format!("/api/dashboard/resource-list/{dash_id}/monitors"),
        ),
        (Method::POST, format!("/api/dashboard/metadata/{dash_id}")),
    ] {
        let resp = send(&router, method, &uri, &ip_hdr, None).await?;
        assert_eq!(
            resp.status,
            StatusCode::TOO_MANY_REQUESTS,
            "route {uri} did not enforce Read bucket"
        );
    }

    // Domain lookup also enforces Read bucket (keyed by domain).
    let domain_ip = [("x-forwarded-for", "198.51.100.11")];
    for attempt in 0..3 {
        let resp = send_json(
            &router,
            Method::POST,
            "/api/dashboard/domain",
            &domain_ip,
            &json!({ "domain": "dash.acme.test" }),
        )
        .await?;
        if attempt < 2 {
            assert_eq!(resp.status, StatusCode::OK);
        } else {
            assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
        }
    }

    // 2. Fail-open when the rate-limit store is unavailable (both Read and PromQL keep answering).
    let failing = PublicDashboardRateLimit::new(
        Arc::new(FailingRateLimitStore),
        PublicDashboardRateLimitConfig::default(),
    );
    let (platform_fo, store_fo) = common::platform_parts();
    let state_fo = Arc::new(platform_fo.with_public_dashboard_rate_limit(failing));
    let (_p2, dash_fo) = seed_public_dashboard(&store_fo);
    let router_fo = common::router(Arc::clone(&state_fo));

    let fo_read = send(
        &router_fo,
        Method::POST,
        &format!("/api/dashboard/overview/{dash_fo}"),
        &ip_hdr,
        None,
    )
    .await?;
    assert_eq!(fo_read.status, StatusCode::OK);

    let fo_promql = send_json(
        &router_fo,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_fo}"),
        &ip_hdr,
        &json!({ "widgetId": "q1" }),
    )
    .await?;
    assert_eq!(fo_promql.status, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn server_product_switches_refuse_off_products_with_403_and_node_message() -> TestResult {
    let (state, _store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let auth = user_headers("staff-1", &project_id);
    let reason = ServerProductOffReason::SwitchedOff;

    // 1. SecurityEvents off -> refuses served and unserved write/action routes.
    state.set_product_off(ProductKey::SecurityEvents, reason);
    let run_id = Uuid::new_v4();
    let sec_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &auth,
        &json!({ "comment": "ok" }),
    )
    .await?;
    assert_eq!(sec_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        sec_resp.json()?["error"],
        off_msg(ProductKey::SecurityEvents, reason)
    );

    // Read-only routes stay open when SecurityEvents is off.
    let sec_read = send(
        &router,
        Method::POST,
        "/api/security-case/overview",
        &auth,
        None,
    )
    .await?;
    assert_eq!(sec_read.status, StatusCode::OK);
    state.clear_disabled_products();

    // 2. DataObservability off -> refuses DO_CONNECT.
    state.set_product_off(ProductKey::DataObservability, reason);
    let do_resp = send_json(
        &router,
        Method::POST,
        "/api/data-observability/stores/connect",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(do_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        do_resp.json()?["error"],
        off_msg(ProductKey::DataObservability, reason)
    );
    state.clear_disabled_products();

    // 3. DataSecurity vs Code: fix-with-ai requires BOTH DataSecurity and Code!
    state.set_product_off(ProductKey::Code, reason);
    let finding_id = Uuid::new_v4();
    let fix_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/data-security-issue/{finding_id}/fix-with-ai"),
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(fix_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(fix_resp.json()?["error"], off_msg(ProductKey::Code, reason));

    // DataSecurityAction run with fix_issue_with_ai also refuses when Code is off.
    let action_resp = send_json(
        &router,
        Method::POST,
        "/api/data-security-actions/run",
        &auth,
        &json!({ "action": "fix_issue_with_ai" }),
    )
    .await?;
    assert_eq!(action_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        action_resp.json()?["error"],
        off_msg(ProductKey::Code, reason)
    );
    state.clear_disabled_products();

    // 4. Dashboards off -> refuses data-source/test and dashboard/convert-query-with-ai.
    state.set_product_off(ProductKey::Dashboards, reason);
    let ds_resp = send_json(
        &router,
        Method::POST,
        "/api/data-source/test",
        &auth,
        &json!({ "dataSourceId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(ds_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        ds_resp.json()?["error"],
        off_msg(ProductKey::Dashboards, reason)
    );
    let conv_resp = send_json(
        &router,
        Method::POST,
        "/api/dashboard/import/convert-query-with-ai",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(conv_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        conv_resp.json()?["error"],
        off_msg(ProductKey::Dashboards, reason)
    );
    state.clear_disabled_products();

    // 5. StatusPages off -> refuses test-email-report.
    state.set_product_off(ProductKey::StatusPages, reason);
    let sp_resp = send_json(
        &router,
        Method::POST,
        "/api/status-page/test-email-report",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(sp_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        sp_resp.json()?["error"],
        off_msg(ProductKey::StatusPages, reason)
    );
    state.clear_disabled_products();

    // 6. ScheduledMaintenance off -> refuses generate-note-from-ai & calendar feed rotate.
    state.set_product_off(ProductKey::ScheduledMaintenance, reason);
    let sm_resp = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/scheduled-maintenance/generate-note-from-ai/{}",
            Uuid::new_v4()
        ),
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(sm_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        sm_resp.json()?["error"],
        off_msg(ProductKey::ScheduledMaintenance, reason)
    );
    let cal_resp = send_json(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/rotate",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(cal_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        cal_resp.json()?["error"],
        off_msg(ProductKey::ScheduledMaintenance, reason)
    );
    state.clear_disabled_products();

    // 7. Slos off -> refuses add-recommended-burn-rate-rules.
    state.set_product_off(ProductKey::Slos, reason);
    let slo_resp = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
        &auth,
        &json!({ "serviceLevelObjectiveId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(slo_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(slo_resp.json()?["error"], off_msg(ProductKey::Slos, reason));
    state.clear_disabled_products();

    // 8. Forms & target product on staff follow-up routes.
    state.set_product_off(ProductKey::Incidents, reason);
    let fu_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/form-follow-up/Incident/{}/reply", Uuid::new_v4()),
        &auth,
        &json!({ "message": "hello" }),
    )
    .await?;
    assert_eq!(fu_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        fu_resp.json()?["error"],
        off_msg(ProductKey::Incidents, reason)
    );
    state.clear_disabled_products();

    // 9. RuleRun checks the product owning the ruleType table!
    state.set_product_off(ProductKey::Incidents, reason);
    let rule_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/rule-run/IncidentOwnerRule/{}/run", Uuid::new_v4()),
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(rule_resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        rule_resp.json()?["error"],
        off_msg(ProductKey::Incidents, reason)
    );
    state.clear_disabled_products();

    Ok(())
}

#[tokio::test]
async fn server_products_wired_from_postgres_global_config_in_for_server() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4().to_string();

    // Update seeded GlobalConfig row to switch StatusPages off in PG.
    let updated = sqlx::query(r#"UPDATE "GlobalConfig" SET "serverProducts" = $1::jsonb"#)
        .bind(json!({ "off": [ProductKey::StatusPages.as_str()] }))
        .execute(&pool)
        .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "serverProducts", "createdAt", "updatedAt")
               VALUES ($1, 1, $2::jsonb, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(json!({ "off": [ProductKey::StatusPages.as_str()] }))
        .execute(&pool)
        .await?;
    }

    let env = EnvSource::new();
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    // `for_server` automatically constructs live PostgreSQL-backed `ServerProducts`!
    let state = Arc::new(PlatformDomainState::for_server(
        config,
        store,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(ou_cache::LocalCacheBackend::new(1024)),
        ou_db_pg::ModelEventEmitters::recording(),
        &env,
    ));

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("staff-pg", &project_id);

    let resp = send_json(
        &router,
        Method::POST,
        "/api/status-page/test-email-report",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::FORBIDDEN);
    assert_eq!(
        resp.json()?["error"],
        off_msg(ProductKey::StatusPages, ServerProductOffReason::SwitchedOff)
    );

    pool.close().await;
    drop(db);
    Ok(())
}

fn sign_form_session_cookie(
    secret: &str,
    form_id: &str,
    user_id: &str,
    session_id: &str,
    exp: i64,
    extra: Option<(&str, Value)>,
) -> TestResult<String> {
    let mut claims = json!({
        "formId": form_id,
        "userId": user_id,
        "sessionId": session_id,
        "purpose": "form-private-user-session",
        "exp": exp,
    });
    if let Some((k, v)) = extra {
        if let Some(obj) = claims.as_object_mut() {
            obj.insert(k.to_string(), v);
        }
    }
    let token = sign_hs256_jwt(&claims, secret)?;
    Ok(format!("form-private-user-token-{form_id}={token}"))
}

#[tokio::test]
async fn form_sessions_and_follow_up_credentials_reject_forged_headers_strangers_and_other_submitters(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "wave3-form-session-secret";
    let config = PlatformConfig {
        encryption_secret: secret.to_string(),
        token_signing_key: secret.to_string(),
        ..PlatformConfig::default()
    };
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
        Arc::new(InMemoryImporterClient::default()),
    ));
    let router = common::router(Arc::clone(&state));

    // Seed project + two forms (one open public form, one requireSignIn form) directly in PG.
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let open_form_id = Uuid::new_v4();
    let open_share_key = Uuid::new_v4().to_string();
    let gated_form_id = Uuid::new_v4();
    let gated_share_key = Uuid::new_v4().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Form" (
             "_id", "version", "projectId", "name", "shareKey", "isEnabled",
             "requireSignIn", "requireSsoForLogin", "enableFollowUps",
             "allowSignedInVisitorsToSeeAllRequests", "targetType",
             "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $2, 'Open Intake', $3, true, false, false, true, false, 'Incident', NOW(), NOW()),
           ($4, 1, $2, 'Gated Intake', $5, true, true, false, true, false, 'Incident', NOW(), NOW())"#,
    )
    .bind(open_form_id)
    .bind(project_id)
    .bind(Uuid::parse_str(&open_share_key)?)
    .bind(gated_form_id)
    .bind(Uuid::parse_str(&gated_share_key)?)
    .execute(&pool)
    .await?;

    // Seed FormPrivateUser + valid active FormPrivateUserSession + revoked session + login-code session.
    let valid_session_id = Uuid::new_v4();
    let revoked_session_id = Uuid::new_v4();
    let login_code_session_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "FormPrivateUser" ("_id", "version", "projectId", "formId", "email", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'alice@acme.test', NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(project_id)
    .bind(gated_form_id)
    .execute(&pool)
    .await?;

    let future = Utc::now() + Duration::hours(2);
    for (sid, revoked, is_login_code) in [
        (valid_session_id, false, false),
        (revoked_session_id, true, false),
        (login_code_session_id, false, true),
    ] {
        let extra = if is_login_code {
            json!({ "oneuptimePrivateUserSessionPurpose": "login-code" })
        } else {
            json!({})
        };
        sqlx::query(
            r#"INSERT INTO "FormPrivateUserSession" (
                 "_id", "version", "projectId", "formId", "formPrivateUserId",
                 "refreshToken", "refreshTokenExpiresAt", "isRevoked",
                 "additionalInfo", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8::jsonb, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(gated_form_id)
        .bind(user_id)
        .bind(format!("rt-{}", sid.simple()))
        .bind(future)
        .bind(revoked)
        .bind(extra)
        .execute(&pool)
        .await?;
    }

    let base_hdrs = [
        ("origin", "https://oneuptime.com"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];

    // 1. Forged x-form-visitor-email header MUST NOT be trusted on sign-in-state, GET, submit, or mine!
    let forged_hdrs = [
        ("origin", "https://oneuptime.com"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ("x-form-visitor-email", "alice@acme.test"),
    ];
    let state_forged = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{gated_share_key}/sign-in-state"),
        &forged_hdrs,
        None,
    )
    .await?;
    assert_eq!(state_forged.status, StatusCode::OK);
    assert_eq!(state_forged.json()?["isSignedIn"], false);

    let get_forged = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{gated_share_key}"),
        &forged_hdrs,
        None,
    )
    .await?;
    assert_eq!(get_forged.status, StatusCode::UNAUTHORIZED);

    let submit_forged = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{gated_share_key}/submit"),
        &forged_hdrs,
        &json!({ "answers": { "title": "Spoofed" } }),
    )
    .await?;
    assert_eq!(submit_forged.status, StatusCode::UNAUTHORIZED);

    let mine_forged = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{gated_share_key}/follow-up/mine"),
        &forged_hdrs,
        None,
    )
    .await?;
    assert_eq!(mine_forged.status, StatusCode::UNAUTHORIZED);

    // 2. Invalid JWTs (wrong purpose, statusPageId claim, wrong form, expired, revoked, login-code) are refused!
    let now_ts = Utc::now().timestamp();
    let bad_cookies = [
        sign_form_session_cookie(
            secret,
            &gated_form_id.to_string(),
            &user_id.to_string(),
            &valid_session_id.to_string(),
            now_ts + 3600,
            Some(("purpose", json!("wrong-purpose"))),
        )?,
        sign_form_session_cookie(
            secret,
            &gated_form_id.to_string(),
            &user_id.to_string(),
            &valid_session_id.to_string(),
            now_ts + 3600,
            Some(("statusPageId", json!(Uuid::new_v4().to_string()))),
        )?,
        sign_form_session_cookie(
            secret,
            &gated_form_id.to_string(),
            &user_id.to_string(),
            &valid_session_id.to_string(),
            now_ts - 60,
            None,
        )?,
        sign_form_session_cookie(
            secret,
            &gated_form_id.to_string(),
            &user_id.to_string(),
            &revoked_session_id.to_string(),
            now_ts + 3600,
            None,
        )?,
        sign_form_session_cookie(
            secret,
            &gated_form_id.to_string(),
            &user_id.to_string(),
            &login_code_session_id.to_string(),
            now_ts + 3600,
            None,
        )?,
    ];
    for cookie in &bad_cookies {
        let hdrs = [
            ("origin", "https://oneuptime.com"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
            ("cookie", cookie.as_str()),
        ];
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/form/public/{gated_share_key}"),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    }

    // 3. Valid FormPrivateUserSession cookie unlocks sign-in-state, GET, submit, and follow-up/mine!
    let valid_cookie = sign_form_session_cookie(
        secret,
        &gated_form_id.to_string(),
        &user_id.to_string(),
        &valid_session_id.to_string(),
        now_ts + 3600,
        None,
    )?;
    let valid_hdrs = [
        ("origin", "https://oneuptime.com"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ("cookie", valid_cookie.as_str()),
    ];

    let state_ok = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{gated_share_key}/sign-in-state"),
        &valid_hdrs,
        None,
    )
    .await?;
    assert_eq!(state_ok.status, StatusCode::OK);
    assert_eq!(state_ok.json()?["isSignedIn"], true);

    let get_ok = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{gated_share_key}"),
        &valid_hdrs,
        None,
    )
    .await?;
    assert_eq!(get_ok.status, StatusCode::OK);

    let submit_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{gated_share_key}/submit"),
        &valid_hdrs,
        &json!({ "answers": { "title": "Signed-in request" } }),
    )
    .await?;
    assert_eq!(submit_ok.status, StatusCode::OK);
    let gated_submission_id = submit_ok.json()?["submissionId"]
        .as_str()
        .ok_or("missing submissionId")?
        .to_string();

    let mine_ok = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{gated_share_key}/follow-up/mine"),
        &valid_hdrs,
        None,
    )
    .await?;
    assert_eq!(mine_ok.status, StatusCode::OK);
    let requests = mine_ok.json()?["requests"]
        .as_array()
        .ok_or("missing requests array")?
        .clone();
    assert!(
        requests
            .iter()
            .any(|r| r["submissionId"] == gated_submission_id),
        "expected signed-in submission in /follow-up/mine: {requests:?}"
    );

    // 4. Open public form follow-up credentials: submitter A vs stranger vs submitter B!
    let sub_a = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/submit"),
        &base_hdrs,
        &json!({ "submitterEmail": "alice@acme.test", "answers": { "title": "Issue A" } }),
    )
    .await?;
    assert_eq!(sub_a.status, StatusCode::OK);
    let cred_a = sub_a.json()?["followUp"]["credential"]
        .as_str()
        .ok_or("missing followUp.credential A")?
        .to_string();

    let sub_b = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/submit"),
        &base_hdrs,
        &json!({ "submitterEmail": "bob@acme.test", "answers": { "title": "Issue B" } }),
    )
    .await?;
    assert_eq!(sub_b.status, StatusCode::OK);
    let cred_b = sub_b.json()?["followUp"]["credential"]
        .as_str()
        .ok_or("missing followUp.credential B")?
        .to_string();

    // Stranger with guessed 64-hex token is refused (404).
    let sub_a_id = sub_a.json()?["submissionId"]
        .as_str()
        .ok_or("sub_a id")?
        .to_string();
    let follower_a_id = cred_a
        .rsplit_once('-')
        .map(|(prefix, _)| prefix)
        .ok_or("follower_a id")?;
    let stranger = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up"),
        &base_hdrs,
        &json!({ "access": { "credential": format!("{follower_a_id}-{}", "0".repeat(64)) } }),
    )
    .await?;
    assert_eq!(stranger.status, StatusCode::NOT_FOUND);

    // Another submitter (Bob's token paired with Alice's followerId) is refused (404).
    let bob_token = cred_b.rsplit('-').next().ok_or("bob token")?;
    let cross_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up"),
        &base_hdrs,
        &json!({ "access": { "credential": format!("{follower_a_id}-{bob_token}") } }),
    )
    .await?;
    assert_eq!(cross_sub.status, StatusCode::NOT_FOUND);

    // Forged x-form-visitor-email header with no credential is refused (400/404).
    let forged_follow_up = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up"),
        &forged_hdrs,
        &json!({ "access": { "submissionId": sub_a_id } }),
    )
    .await?;
    assert_eq!(forged_follow_up.status, StatusCode::NOT_FOUND);

    // Submitter A with her own credential can read, reply, add collaborator, and stop following!
    let read_a = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up"),
        &base_hdrs,
        &json!({ "access": { "credential": cred_a } }),
    )
    .await?;
    assert_eq!(read_a.status, StatusCode::OK);
    assert_eq!(read_a.json()?["submissionId"], sub_a_id);

    let reply_a = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up/reply"),
        &base_hdrs,
        &json!({ "access": { "credential": cred_a }, "answers": { "message": "More details here" } }),
    )
    .await?;
    assert_eq!(reply_a.status, StatusCode::OK);

    let add_collab = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up/people"),
        &base_hdrs,
        &json!({ "access": { "credential": cred_a }, "email": "carol@acme.test" }),
    )
    .await?;
    assert_eq!(add_collab.status, StatusCode::OK);

    let stop_a = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up/stop"),
        &base_hdrs,
        &json!({ "access": { "credential": cred_a } }),
    )
    .await?;
    assert_eq!(stop_a.status, StatusCode::OK);

    // After stopping, Alice's credential is revoked -> refused (404).
    let read_after_stop = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{open_share_key}/follow-up"),
        &base_hdrs,
        &json!({ "access": { "credential": cred_a } }),
    )
    .await?;
    assert_eq!(read_after_stop.status, StatusCode::NOT_FOUND);

    pool.close().await;
    drop(db);
    Ok(())
}
