//! Unit and live-PostgreSQL integration tests for:
//! - #14170: `checkFeatureIsOnPlan` / `TestSendAccess` plan checks on
//!   `MATTERMOST_TEST_SEND`, a status page's test report, On-Call calendar feeds, and
//!   real project plan checks in `PgPlatformStore::calendar_feed_of`;
//! - #14171: `POST /api/rule-run/{ruleType}/{ruleId}/run` `RuleRunType`
//!   validation and `RuleRunPermission` permission matrix (label rules, owner
//!   rules, sync rules, label-scoped grants/blocks, master admin);
//! - #14172: `GET /api/mattermost/auth/user` `WorkspaceOAuthState` single-use
//!   browser-bound consumption and `302 Found` Dashboard browser redirects.
use crate::common;
use crate::common::{bearer, member_headers, resolver, send, user_headers, TestResult};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use chrono::Utc;
use ou_base_api::{ProjectAuthState, SubscriptionPlan, UserSessionClaims};
use ou_db_pg::{
    plan_required_message, PlanType, UserPermission, UserTenantAccessPermission,
    SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_domain_platform::oauth_state::{
    create_oauth_state, ConnectStartPage, WorkspaceOAuthFlow, BROWSER_BINDING_COOKIE_NAME,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::rule_run_permission::{RULE_EDIT_REFUSED, RULE_TYPE_CANNOT_BE_RUN};
use ou_domain_platform::state::*;
use ou_domain_platform::PLAN_UNKNOWN_MESSAGE;
use serde_json::{json, Map};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

fn register_project_with_plan(project_id: &str, plan: Option<PlanType>, unpaid: bool) {
    resolver().add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: plan,
        is_subscription_unpaid: unpaid,
        requires_sso: false,
    });
}

fn master_admin_headers(
    user_id: &'static str,
    project_id: &'static str,
) -> Vec<(&'static str, &'static str)> {
    let claims = UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    };
    let token = resolver().sign_user_jwt(&claims).unwrap_or_default();
    let auth: &'static str = Box::leak(format!("Bearer {token}").into_boxed_str());
    vec![("authorization", auth), ("tenantid", project_id)]
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

#[tokio::test]
async fn plan_checks_enforced_on_test_sends_and_on_call_calendar_feeds() -> TestResult {
    let (state, _store) = common::platform();
    let router = common::router(Arc::clone(&state));

    let free_project = leak(Uuid::new_v4().to_string());
    let unpaid_project = leak(Uuid::new_v4().to_string());
    let unknown_project = leak(Uuid::new_v4().to_string());
    let growth_project = leak(Uuid::new_v4().to_string());

    let free_owner = user_headers("plan-free-user", free_project);
    register_project_with_plan(free_project, Some(PlanType::Free), false);

    let unpaid_owner = user_headers("plan-unpaid-user", unpaid_project);
    register_project_with_plan(unpaid_project, Some(PlanType::Growth), true);

    let unknown_owner = user_headers("plan-unknown-user", unknown_project);
    register_project_with_plan(unknown_project, None, false);

    let growth_owner = user_headers("plan-growth-user", growth_project);
    register_project_with_plan(growth_project, Some(PlanType::Growth), false);

    // 1. Free plan is refused with HTTP 402 Growth plan required on Mattermost test send,
    //    Status Page test email report, and On-Call calendar feed management.
    let expected_growth_msg = plan_required_message(PlanType::Growth);
    // A test report names its page and its address first: Node reads them before the plan.
    let report_body = serde_json::to_vec(&json!({
        "statusPageId": Uuid::new_v4().to_string(),
        "email": "someone@example.com",
    }))?;
    for (method, path, body_field, body) in [
        (
            Method::POST,
            "/api/mattermost/channels/test",
            "message",
            None,
        ),
        (
            Method::POST,
            "/api/status-page/test-email-report",
            "error",
            Some(report_body),
        ),
        (
            Method::GET,
            "/api/on-call-calendar/feed/current",
            "message",
            None,
        ),
        (
            Method::POST,
            "/api/on-call-calendar/feed/rotate",
            "message",
            None,
        ),
    ] {
        let mut free_hdrs = free_owner.clone();
        let mut unpaid_hdrs = unpaid_owner.clone();
        let mut unknown_hdrs = unknown_owner.clone();
        let mut growth_hdrs = growth_owner.clone();
        if method == Method::POST {
            free_hdrs.push(("content-type", "application/json"));
            unpaid_hdrs.push(("content-type", "application/json"));
            unknown_hdrs.push(("content-type", "application/json"));
            growth_hdrs.push(("content-type", "application/json"));
        }
        let free_resp = send(&router, method.clone(), path, &free_hdrs, body.clone()).await?;
        assert_eq!(free_resp.status, StatusCode::PAYMENT_REQUIRED, "{path}");
        assert_eq!(free_resp.json()?[body_field], expected_growth_msg, "{path}");

        let unpaid_resp = send(&router, method.clone(), path, &unpaid_hdrs, body.clone()).await?;
        assert_eq!(unpaid_resp.status, StatusCode::PAYMENT_REQUIRED, "{path}");
        assert_eq!(
            unpaid_resp.json()?[body_field],
            SUBSCRIPTION_UNPAID_MESSAGE,
            "{path}"
        );

        let unknown_resp = send(&router, method.clone(), path, &unknown_hdrs, body.clone()).await?;
        assert_eq!(
            unknown_resp.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}"
        );
        assert_eq!(
            unknown_resp.json()?[body_field],
            PLAN_UNKNOWN_MESSAGE,
            "{path}"
        );

        let growth_resp = send(&router, method.clone(), path, &growth_hdrs, body).await?;
        assert_ne!(growth_resp.status, StatusCode::PAYMENT_REQUIRED, "{path}");
        assert_ne!(
            growth_resp.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}"
        );
    }

    // 2. Master admin bypasses plan checks even on a Free project.
    let ma_headers = master_admin_headers("plan-ma", free_project);
    resolver().set_user_tenant_permissions(
        "plan-ma",
        free_project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let ma_resp = send(
        &router,
        Method::GET,
        "/api/on-call-calendar/feed/current",
        &ma_headers,
        None,
    )
    .await?;
    assert_eq!(ma_resp.status, StatusCode::OK);

    // 3. When billing is disabled, Free plan projects pass cleanly.
    let no_billing_cfg = PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    };
    let no_billing_state = Arc::new(PlatformDomainState::with_components(
        no_billing_cfg,
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let no_billing_router = common::router(no_billing_state);
    let free_ok = send(
        &no_billing_router,
        Method::GET,
        "/api/on-call-calendar/feed/current",
        &free_owner,
        None,
    )
    .await?;
    assert_eq!(free_ok.status, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn pg_calendar_feed_evaluates_real_project_plan_and_subscription_status() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug",
               "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, 'Acme', $2, 'price_free_m', 'active', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'cal@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("cal-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let plans = SubscriptionPlan::from_env([
        (
            "SUBSCRIPTION_PLAN_BASIC".to_string(),
            "Free,price_free_m,price_free_y,0,0,1,0".to_string(),
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH".to_string(),
            "Growth,price_growth_m,price_growth_y,22,220,2,14".to_string(),
        ),
    ]);
    let config = PlatformConfig::default().with_subscription_plans(plans);
    let store = PgPlatformStore::new(pool.clone(), &config);
    let now = Utc::now();

    let mk_feed = |kind: CalendarFeedKind, token_hash: &str| CalendarFeedRecord {
        id: Uuid::new_v4().to_string(),
        kind,
        project_id: project_id.to_string(),
        user_id: (kind == CalendarFeedKind::OnCallUser).then(|| user_id.to_string()),
        schedule_id: None,
        calendar_name: "Feed".to_string(),
        is_enabled: true,
        plan_enabled: true,
        owner_is_project_member: true,
        include_covering_shifts: true,
        include_coverage_gaps: false,
        minimum_gap_minutes: 60,
        rotate_when_member_leaves: false,
        encrypted_token: ou_crypto::encrypt("plain-tok", &config.encryption_secret),
        token_hash: token_hash.to_string(),
        token_hint: "tok1".to_string(),
        rotated_at: now,
        previous_token_hash: None,
        previous_token_expires_at: None,
        past_days: 7,
        future_days: 30,
        refresh_interval: "PT1H".to_string(),
        last_modified: now,
        fetch_count: 0,
        last_fetched_at: None,
        last_fetched_client: None,
        last_render_truncated: false,
    };

    store
        .upsert_calendar_feed(mk_feed(CalendarFeedKind::OnCallProject, "h-oncall"))
        .await?;
    store
        .upsert_calendar_feed(mk_feed(
            CalendarFeedKind::ScheduledMaintenanceProject,
            "h-maint",
        ))
        .await?;

    // Free plan: On-Call project feed has plan_enabled == false; Scheduled Maintenance is true.
    let (oc_free, _) = store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallProject, "h-oncall")
        .await?
        .ok_or("missing oncall feed")?;
    assert!(!oc_free.plan_enabled);

    let (sm_free, _) = store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::ScheduledMaintenanceProject, "h-maint")
        .await?
        .ok_or("missing maint feed")?;
    assert!(sm_free.plan_enabled);

    // Upgrade to Growth (active): On-Call feed becomes plan_enabled == true.
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth_m' WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (oc_growth, _) = store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallProject, "h-oncall")
        .await?
        .ok_or("missing oncall feed")?;
    assert!(oc_growth.plan_enabled);

    // The calendar goes on while a failed payment is tried again, and ends with the
    // subscription, the plan's or the metered one.
    for (column, status, is_on) in [
        ("paymentProviderSubscriptionStatus", "past_due", true),
        ("paymentProviderSubscriptionStatus", "unpaid", false),
        ("paymentProviderSubscriptionStatus", "active", true),
        ("paymentProviderMeteredSubscriptionStatus", "past_due", true),
        ("paymentProviderMeteredSubscriptionStatus", "paused", false),
        ("paymentProviderMeteredSubscriptionStatus", "expired", false),
    ] {
        let set = format!(r#"UPDATE "Project" SET "{column}" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(set))
            .bind(project_id)
            .bind(status)
            .execute(&pool)
            .await?;
        let (feed, _) = store
            .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallProject, "h-oncall")
            .await?
            .ok_or("missing oncall feed")?;
        assert_eq!(feed.plan_enabled, is_on, "{column} {status}");
    }

    Ok(())
}

#[tokio::test]
async fn rule_run_validates_rule_type_and_enforces_rule_run_permission_matrix() -> TestResult {
    let (state, _store) = common::platform();
    let router = common::router(state);

    let project_id = leak(Uuid::new_v4().to_string());
    let rule_id = Uuid::new_v4();
    let owner = user_headers("rr-owner", project_id);

    // 1. Unknown ruleType is rejected with 400 "This rule type cannot be run."
    let unknown = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/NotARealRule/{rule_id}/run"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown.json()?["error"], RULE_TYPE_CANNOT_BE_RUN);

    // 2. MonitorLabelRule:
    //    - roleless -> refused on rule edit
    let roleless = member_headers("rr-none", project_id, "");
    let r1 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/MonitorLabelRule/{rule_id}/run"),
        &roleless,
        None,
    )
    .await?;
    assert_eq!(r1.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r1.json()?["error"], RULE_EDIT_REFUSED);

    //    - rule edit ONLY (lacks Monitor edit) -> refused on resource edit
    let rule_only = member_headers(
        "rr-mon-rule-only",
        project_id,
        "EditMonitorLabelRule,ReadMonitorLabelRule",
    );
    let r2 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/MonitorLabelRule/{rule_id}/run"),
        &rule_only,
        None,
    )
    .await?;
    assert_eq!(r2.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        r2.json()?["error"],
        "You do not have permission to edit every monitor in this project, which running this rule does."
    );

    //    - label-scoped Monitor edit (NOT project-wide) -> refused!
    let label_id = Uuid::new_v4().to_string();
    resolver().set_user_tenant_permissions(
        "rr-mon-labelled",
        project_id,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("EditMonitorLabelRule"),
                UserPermission::allow("ReadMonitorLabelRule"),
                UserPermission {
                    label_ids: vec![label_id.clone()],
                    ..UserPermission::allow("EditProjectMonitor")
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let labelled_hdrs = vec![
        ("authorization", bearer("rr-mon-labelled")),
        ("tenantid", project_id),
    ];
    let r3 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/MonitorLabelRule/{rule_id}/run"),
        &labelled_hdrs,
        None,
    )
    .await?;
    assert_eq!(r3.status, StatusCode::UNPROCESSABLE_ENTITY);

    //    - project-wide Monitor edit PLUS a label-scoped block on EditMonitor -> refused!
    resolver().set_user_tenant_permissions(
        "rr-mon-blocked-label",
        project_id,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("EditMonitorLabelRule"),
                UserPermission::allow("ReadMonitorLabelRule"),
                UserPermission::allow("EditProjectMonitor"),
                UserPermission::allow("ReadProjectMonitor"),
                UserPermission {
                    is_block_permission: true,
                    label_ids: vec![label_id],
                    ..UserPermission::allow("EditProjectMonitor")
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let blocked_hdrs = vec![
        ("authorization", bearer("rr-mon-blocked-label")),
        ("tenantid", project_id),
    ];
    let r4 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/MonitorLabelRule/{rule_id}/run"),
        &blocked_hdrs,
        None,
    )
    .await?;
    assert_eq!(r4.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        r4.json()?["error"]
            .as_str()
            .unwrap_or_default()
            .contains("block list for some labels"),
        "{}",
        r4.json()?
    );

    //    - project-wide edit and read of the rules and the monitors -> passes RuleRunPermission
    //      (reaches the run: this router has no engines to run rules with, so a 400)
    let both = member_headers(
        "rr-mon-both",
        project_id,
        "EditMonitorLabelRule,ReadMonitorLabelRule,EditProjectMonitor,ReadProjectMonitor",
    );
    let r5 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/MonitorLabelRule/{rule_id}/run"),
        &both,
        None,
    )
    .await?;
    assert_eq!(r5.status, StatusCode::BAD_REQUEST);
    assert_eq!(r5.json()?["error"], "This rule cannot be run.");

    // 3. Owner rule (`IncidentOwnerRule`): needs rule update + incident update + owner join create.
    let inc_no_owner_create = member_headers(
        "rr-inc-no-owner",
        project_id,
        "EditIncidentOwnerRule,ReadIncidentOwnerRule,EditProjectIncident,ReadProjectIncident",
    );
    let r6 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/IncidentOwnerRule/{rule_id}/run"),
        &inc_no_owner_create,
        None,
    )
    .await?;
    assert_eq!(r6.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        r6.json()?["error"],
        "You do not have permission to add owners to incidents, which running this rule does."
    );

    let inc_full = member_headers(
        "rr-inc-full",
        project_id,
        "EditIncidentOwnerRule,ReadIncidentOwnerRule,EditProjectIncident,ReadProjectIncident,CreateIncidentOwnerUser,CreateIncidentOwnerTeam",
    );
    let r7 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/IncidentOwnerRule/{rule_id}/run"),
        &inc_full,
        None,
    )
    .await?;
    assert_eq!(r7.status, StatusCode::BAD_REQUEST);
    assert_eq!(r7.json()?["error"], "This rule cannot be run.");

    // 4. Sync rule (`StatusPageMonitorRule`): needs ONLY edit and read of the rules.
    let sp_sync = member_headers(
        "rr-sp-sync",
        project_id,
        "EditStatusPageMonitorRule,ReadStatusPageMonitorRule",
    );
    let r8 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/StatusPageMonitorRule/{rule_id}/run"),
        &sp_sync,
        None,
    )
    .await?;
    assert_eq!(r8.status, StatusCode::BAD_REQUEST);
    assert_eq!(r8.json()?["error"], "This rule cannot be run.");

    // 5. Master admin bypasses RuleRunPermission.
    let ma = master_admin_headers("rr-ma", project_id);
    let r9 = send(
        &router,
        Method::POST,
        &format!("/api/rule-run/IncidentOwnerRule/{rule_id}/run"),
        &ma,
        None,
    )
    .await?;
    assert_eq!(r9.status, StatusCode::BAD_REQUEST);
    assert_eq!(r9.json()?["error"], "This rule cannot be run.");

    Ok(())
}

#[tokio::test]
async fn mattermost_auth_user_redirects_browser_and_persists_token_on_live_postgres() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let router = common::router(Arc::clone(&state));

    // 1. Missing/invalid state -> 302 Found to connect-return?provider=mattermost&error=link-invalid
    let missing = send(&router, Method::GET, "/api/mattermost/auth/user", &[], None).await?;
    assert_eq!(missing.status, StatusCode::FOUND);
    assert_eq!(
        missing.header("location"),
        Some(
            "https://oneuptime.com/dashboard/connect-return?provider=mattermost&error=link-invalid"
        )
    );
    assert_eq!(
        missing.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );

    // Seed Project, User, Team, TeamMember, WorkspaceProjectAuthToken
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let outsider_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let mm_team_id = "1234567890abcdefghij123456";
    let mm_user_id = "abcdefghij1234567890abcdef";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    for (uid, email) in [(user_id, "mm@acme.test"), (outsider_id, "out@acme.test")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, true, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Ops', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ops-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Helper to mint a MattermostUserSignIn state and extract its binding cookie header
    let mint =
        |uid: Uuid, start_page: ConnectStartPage, payload: Map<String, serde_json::Value>| {
            let state = Arc::clone(&state);
            async move {
                let created = create_oauth_state(
                    state.oauth_state_cache.as_ref(),
                    &state.config,
                    &HeaderMap::new(),
                    WorkspaceOAuthFlow::MattermostUserSignIn,
                    &project_id.to_string(),
                    &uid.to_string(),
                    start_page,
                    false,
                    Some(payload),
                )
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
                let cookie_pair = created
                    .set_cookie
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((created.state, cookie_pair))
            }
        };

    let valid_payload = || {
        let mut m = Map::new();
        m.insert("mattermostUserId".to_string(), json!(mm_user_id));
        m.insert("mattermostUsername".to_string(), json!("jdoe"));
        m.insert("teamId".to_string(), json!(mm_team_id));
        m
    };

    // 2. Wrong browser cookie -> 302 link-invalid, AND state is spent (single-use!)
    let (tok_stolen, right_cookie) =
        mint(user_id, ConnectStartPage::UserSettings, valid_payload()).await?;
    let wrong_cookie = format!(
        "{BROWSER_BINDING_COOKIE_NAME}={}",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    let stolen = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={tok_stolen}"),
        &[("cookie", wrong_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(stolen.status, StatusCode::FOUND);
    assert_eq!(
        stolen.header("location"),
        Some(
            "https://oneuptime.com/dashboard/connect-return?provider=mattermost&error=link-invalid"
        )
    );
    // Replay with the real cookie also fails because `take()` atomically deleted the state!
    let replayed = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={tok_stolen}"),
        &[("cookie", right_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(replayed.status, StatusCode::FOUND);
    assert_eq!(
        replayed.header("location"),
        Some(
            "https://oneuptime.com/dashboard/connect-return?provider=mattermost&error=link-invalid"
        )
    );

    // 3. Provider ?error=access_denied -> redirects to originating UserSettings page with ?error=cancelled
    let (tok_cancel, cancel_cookie) =
        mint(user_id, ConnectStartPage::UserSettings, valid_payload()).await?;
    let cancelled = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={tok_cancel}&error=access_denied"),
        &[("cookie", cancel_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(cancelled.status, StatusCode::FOUND);
    assert_eq!(
        cancelled.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/user-settings/mattermost-integration?error=cancelled"
            )
            .as_str()
        )
    );

    // 4. Non-member user -> redirects to originating page with ?error=not-a-member
    let (tok_out, out_cookie) = mint(
        outsider_id,
        ConnectStartPage::ProjectSettings,
        valid_payload(),
    )
    .await?;
    let not_member = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={tok_out}"),
        &[("cookie", out_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(not_member.status, StatusCode::FOUND);
    assert_eq!(
        not_member.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/settings/mattermost-integration?error=not-a-member"
            )
            .as_str()
        )
    );

    // 5. Project not connected to Mattermost team -> ?error=mattermost-not-connected
    let (tok_disconn, disconn_cookie) =
        mint(user_id, ConnectStartPage::ProjectSettings, valid_payload()).await?;
    let disconn = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={tok_disconn}"),
        &[("cookie", disconn_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(disconn.status, StatusCode::FOUND);
    assert_eq!(
        disconn.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/settings/mattermost-integration?error=mattermost-not-connected"
            )
            .as_str()
        )
    );

    // 6. Seed WorkspaceProjectAuthToken -> success redirects cleanly & persists WorkspaceUserAuthToken!
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "projectId", "workspaceType", "workspaceProjectId",
               "authToken", "miscData", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Mattermost', $3, 'bot-tok', '{}'::jsonb, 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mm_team_id)
    .execute(&pool)
    .await?;

    let (tok_ok, ok_cookie) =
        mint(user_id, ConnectStartPage::UserSettings, valid_payload()).await?;
    let ok = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={tok_ok}"),
        &[("cookie", ok_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(ok.status, StatusCode::FOUND);
    assert_eq!(
        ok.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/user-settings/mattermost-integration"
            )
            .as_str()
        )
    );

    let saved = sqlx::query(
        r#"SELECT "workspaceUserId", "miscData"
           FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'Mattermost'"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    let saved_uid: String = saved.try_get("workspaceUserId")?;
    let saved_misc: serde_json::Value = saved.try_get("miscData")?;
    assert_eq!(saved_uid, mm_user_id);
    assert_eq!(saved_misc["username"], "jdoe");

    // Touch HeaderValue import check cleanly
    let _ = HeaderValue::from_static("ok");
    let _ = header::LOCATION;

    Ok(())
}
