//! Routes backed by `map_db_error`, `video_call_oauth`, and `security_case_context` keep
//! HTTP 402 (`PaymentRequiredException`) when a project's plan or unpaid subscription refuses a
//! request, while bulk/retention routes that intentionally swallow plan refusals keep doing so
//! (#20976).

use crate::common::{self, send, user_headers, TestResult};
use axum::http::{Method, StatusCode};
use ou_base_api::ProjectAuthState;
use ou_db_pg::PlanType;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::video_call_oauth::{
    LiveVideoCallOAuthProvider, VideoCallOAuthConfig, VIDEO_CALL_RECONNECT_QUERY_PARAM,
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn plan_refused_routes_answer_402_and_bulk_callers_keep_their_handling() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project_id, user_id, conn_id, slo_id, case_id] = std::array::from_fn(|_| Uuid::new_v4());
    ensure_project(&pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Alex', 'alex@acme.test', 'alex', NOW(), NOW())"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;

    let config = PlatformConfig {
        is_billing_enabled: true,
        ..PlatformConfig::default()
    };
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        pg_store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(LiveVideoCallOAuthProvider::new(
            VideoCallOAuthConfig::default(),
        )),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let router = common::router(state);

    let user_str = user_id.to_string();
    let project_str = project_id.to_string();
    let owner = user_headers(&user_str, &project_str);
    common::resolver().add_project(ProjectAuthState {
        project_id: project_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: true,
        requires_sso: false,
    });

    let mut json_owner = owner.clone();
    json_owner.push(("content-type", "application/json"));

    // 1. Routes answering through `map_db_error` (SLO recommended rules on unpaid-blocked
    // ServiceLevelObjective) and `assert_on_plan` (on-call calendar feed publish): 402 Payment Required.
    let slo_single_resp = send(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        &json_owner,
        Some(
            json!({ "serviceLevelObjectiveId": slo_id })
                .to_string()
                .into_bytes(),
        ),
    )
    .await?;
    assert_eq!(
        slo_single_resp.status,
        StatusCode::PAYMENT_REQUIRED,
        "body: {}",
        slo_single_resp.text()?
    );
    let cal_resp = send(
        &router,
        Method::POST,
        "/api/on-call-calendar/project-feed/publish",
        &json_owner,
        Some(b"{}".to_vec()),
    )
    .await?;
    assert_eq!(
        cal_resp.status,
        StatusCode::PAYMENT_REQUIRED,
        "body: {}",
        cal_resp.text()?
    );
    let cal_json = cal_resp.json()?;
    assert!(
        cal_json
            .get("message")
            .and_then(|v| v.as_str())
            .is_some_and(|m| !m.is_empty()),
        "expected refusal message in {cal_json}"
    );

    // 2. Video call OAuth reconnect route (`video_call_oauth/handlers.rs`): 402 Payment Required.
    let oauth_uri = format!(
        "/api/video-call-oauth/zoom/authorize-url?{VIDEO_CALL_RECONNECT_QUERY_PARAM}={conn_id}"
    );
    let oauth_resp = send(&router, Method::GET, &oauth_uri, &owner, None).await?;
    assert_eq!(
        oauth_resp.status,
        StatusCode::PAYMENT_REQUIRED,
        "body: {}",
        oauth_resp.text()?
    );
    let oauth_json = oauth_resp.json()?;
    assert!(
        oauth_json
            .get("message")
            .and_then(|v| v.as_str())
            .is_some_and(|m| !m.is_empty()),
        "expected refusal message in {oauth_json}"
    );

    // 3. Security case context route (`security_case_context/routes.rs`): 402 Payment Required.
    let ctx_resp = send(
        &router,
        Method::POST,
        "/api/security-case-context/matches",
        &json_owner,
        Some(json!({ "caseId": case_id }).to_string().into_bytes()),
    )
    .await?;
    assert_eq!(
        ctx_resp.status,
        StatusCode::PAYMENT_REQUIRED,
        "body: {}",
        ctx_resp.text()?
    );

    // 4. Bulk SLO policy and rule routes keep turning plan refusals into per-SLO `Refused` rows.
    let slo_body = json!({ "serviceLevelObjectiveIds": [slo_id] })
        .to_string()
        .into_bytes();
    for path in [
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
        "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk",
    ] {
        let resp = send(
            &router,
            Method::POST,
            path,
            &json_owner,
            Some(slo_body.clone()),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "{path}: {}", resp.text()?);
        let body = resp.json()?;
        assert_eq!(
            body["results"][0]["status"],
            json!("Refused"),
            "{path}: {body}"
        );
    }

    // 5. Detection rule retention check keeps returning 200 with no rules when plan refuses reads.
    let ret_resp = send(
        &router,
        Method::POST,
        "/api/detection-rule/retention",
        &json_owner,
        Some(b"{}".to_vec()),
    )
    .await?;
    assert_eq!(
        ret_resp.status,
        StatusCode::OK,
        "body: {}",
        ret_resp.text()?
    );
    let ret_json = ret_resp.json()?;
    assert!(ret_json["rulesPastRetention"].is_null(), "{ret_json}");

    Ok(())
}
