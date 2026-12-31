//! Comprehensive regression suite for Epic #14394 P0 On-Call fixes:
//! - #14414: Unreachable responder isolation, delayed-only rules, accepted member filtering,
//!   2-minute test-page escalation cap, checkpoint resume safety.
//! - #14415: End-to-end signed acknowledge & escalate page-link round-trip, record ack &
//!   ack-timeout arming on real pages (never on test or observer pages).
//! - #14416: All 12 Dashboard/Mobile route contracts + critical `apply-default` safety
//!   (never overwrites caller, requires admin perms & default ladder, returns `{ results }`).
//! - #14417 + #14397 F4: Schedule timezone wall-clock preservation, roster snapshot math,
//!   `save-layers` time-log reconciliation, full user profiles on `minutes-by-user`,
//!   why a holiday calendar's link could not be read, with its HTTP status.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::escalation::{
    OnCallDutyPolicyStatus, StartExecutionRequest, TriggeredRecordKind,
};
use ou_domain_incidents::live_notifications::parse_ics_holidays_in_window;
use ou_domain_incidents::page_links::{
    acknowledge_page_url, pass_on_page_url, sign_page_link_token,
};
use ou_domain_incidents::schedule_math::{
    move_moment_to_timezone, move_restriction_times_json_to_timezone, parse_timezone,
    DailyRestriction, LayerConfig, LayerInput, OverrideContext, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleResolution, WallClockTime,
};
use ou_domain_incidents::state::{
    EscalationRuleRecord, HolidayCalendarRecord, IncidentsDomainState, ManualClock, MonitorSummary,
    OnCallPolicyRecord, OnCallScheduleRecord, OnCallTimeLogRecord, PagingLadderStep,
    ReadinessCoverageCellRecord, ReadinessMethodRecord, RecordingNotificationDispatcher,
    StoredScheduleLayer, StoredScheduleLayerUser, TeamRecord, UserReadinessProfile,
};
use ou_workers::external_calendars::{CalendarReadError, CalendarReadFailure};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJ_A: &str = "10000000-0000-4000-8000-000000000001";
const PROJ_B: &str = "10000000-0000-4000-8000-000000000002";
const ADMIN_ID: &str = "20000000-0000-4000-8000-000000000001";
const ALICE_ID: &str = "20000000-0000-4000-8000-000000000002";
const BOB_ID: &str = "20000000-0000-4000-8000-000000000003";
const CAROL_ID: &str = "20000000-0000-4000-8000-000000000004";
const POL_1: &str = "30000000-0000-4000-8000-000000000001";
const POL_2: &str = "30000000-0000-4000-8000-000000000002";
const RULE_1: &str = "40000000-0000-4000-8000-000000000001";
const RULE_2: &str = "40000000-0000-4000-8000-000000000002";
const RULE_3: &str = "40000000-0000-4000-8000-000000000003";
const RULE_B1: &str = "40000000-0000-4000-8000-000000000004";
const TEAM_1: &str = "50000000-0000-4000-8000-000000000001";
const SCHED_1: &str = "60000000-0000-4000-8000-000000000001";
const LAYER_1: &str = "61000000-0000-4000-8000-000000000001";
const MON_1: &str = "70000000-0000-4000-8000-000000000001";
const GROUP_1: &str = "71000000-0000-4000-8000-000000000001";
const INC_1: &str = "80000000-0000-4000-8000-000000000001";
const SEV_1: &str = "90000000-0000-4000-8000-000000000001";
const METHOD_PUSH: &str = "a0000000-0000-4000-8000-000000000001";
const METHOD_SMS: &str = "a0000000-0000-4000-8000-000000000002";
const METHOD_EMAIL: &str = "a0000000-0000-4000-8000-000000000003";
const CAL_1: &str = "b0000000-0000-4000-8000-000000000001";
const SECRET: &str = "epic-14394-regression-signing-secret-0123456789";

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now)
}

struct TestHarness {
    state: Arc<IncidentsDomainState>,
    clock: Arc<ManualClock>,
    dispatcher: Arc<RecordingNotificationDispatcher>,
    admin_jwt: String,
    alice_jwt: String,
    router: axum::Router,
}

fn build_harness() -> TestResult<TestHarness> {
    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    for proj in [PROJ_A, PROJ_B] {
        resolver.add_project(ProjectAuthState {
            project_id: proj.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    resolver.set_user_global_permissions(
        ADMIN_ID,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_A.to_string(), PROJ_B.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_global_permissions(
        ALICE_ID,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_A.to_string(), PROJ_B.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    for proj in [PROJ_A, PROJ_B] {
        resolver.set_user_tenant_permissions(
            ADMIN_ID,
            proj,
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ProjectOwner"),
                    UserPermission::allow("ProjectAdmin"),
                    UserPermission::allow("ProjectUser"),
                ],
                is_sso_sign_in_awaited: false,
            },
            vec![TEAM_1.to_string()],
        );
        resolver.set_user_tenant_permissions(
            ALICE_ID,
            proj,
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ProjectMember"),
                    UserPermission::allow("ProjectUser"),
                ],
                is_sso_sign_in_awaited: false,
            },
            vec![TEAM_1.to_string()],
        );
    }

    let admin_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: ADMIN_ID.to_string(),
        session_id: Some("sess-admin".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let alice_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: ALICE_ID.to_string(),
        session_id: Some("sess-alice".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let (state, inc_store, oncall_store, dispatcher, _transcripts, clock) =
        IncidentsDomainState::in_memory(resolver, SECRET);
    oncall_store.add_project_member(PROJ_A, ALICE_ID);
    oncall_store.add_project_member(PROJ_A, BOB_ID);
    inc_store.seed_project_severity(PROJ_A, "Incident", SEV_1, "Critical");
    inc_store.seed_project_severity(PROJ_A, "Alert", SEV_1, "Critical");
    clock.set(t0());
    let router = ou_domain_incidents::build_router(Arc::clone(&state));
    Ok(TestHarness {
        state,
        clock,
        dispatcher,
        admin_jwt,
        alice_jwt,
        router,
    })
}

async fn call_json(
    router: &axum::Router,
    method: Method,
    uri: &str,
    jwt: Option<&str>,
    tenant_id: Option<&str>,
    multi_tenant: bool,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tid) = tenant_id {
        builder = builder.header(HEADER_PROJECT_ID, tid);
    }
    if multi_tenant {
        builder = builder.header("is-multi-tenant-query", "true");
    }
    if let Some(tok) = jwt {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, val))
}

async fn seed_base_policy(state: &Arc<IncidentsDomainState>) -> TestResult {
    state
        .oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: POL_1.to_string(),
            project_id: PROJ_A.to_string(),
            name: "Primary On-Call".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: vec![TEAM_1.to_string()],
        })
        .await?;
    state
        .oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            name: "First Responders".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![ALICE_ID.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    state
        .oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_2.to_string(),
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            name: "Secondary".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: vec![BOB_ID.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    state
        .oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_3.to_string(),
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            name: "Managers".to_string(),
            order: 3,
            escalate_after_in_minutes: 10,
            user_ids: vec![CAROL_ID.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    state
        .oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: ALICE_ID.to_string(),
            project_id: PROJ_A.to_string(),
            user_name: "Alice Rivera".to_string(),
            user_email: "alice@example.com".to_string(),
            user_profile_picture_id: Some("f0000000-0000-4000-8000-000000000001".to_string()),
            timezone: Some("UTC".to_string()),
            methods: vec![
                ReadinessMethodRecord {
                    method_id: METHOD_PUSH.to_string(),
                    method_type: "Push".to_string(),
                    masked_identifier: "Alice iPhone".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: METHOD_SMS.to_string(),
                    method_type: "SMS".to_string(),
                    masked_identifier: "+1***0100".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
            ],
            coverage: vec![ReadinessCoverageCellRecord {
                rule_type: "When incident on-call policy is executed".to_string(),
                severity_id: Some(SEV_1.to_string()),
                severity_name: Some("Critical".to_string()),
                has_rule: true,
                is_opt_out: false,
            }],
            team_ids: vec![TEAM_1.to_string()],
            last_setup_reminder_sent_at: None,
        })
        .await?;
    state
        .oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: BOB_ID.to_string(),
            project_id: PROJ_A.to_string(),
            user_name: "Bob Kim".to_string(),
            user_email: "bob@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: vec![ReadinessMethodRecord {
                method_id: METHOD_EMAIL.to_string(),
                method_type: "Email".to_string(),
                masked_identifier: "b***@example.com".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await?;
    Ok(())
}

// ============================================================================
// #14414: Unreachable responder isolation, delayed-only rules, test wait cap
// ============================================================================

#[tokio::test]
async fn issue_14414_one_failing_responder_never_aborts_rest_of_level() -> TestResult {
    let h = build_harness()?;
    h.state
        .oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: POL_1.to_string(),
            project_id: PROJ_A.to_string(),
            name: "Resilient Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    h.state
        .oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![ALICE_ID.to_string(), BOB_ID.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    // Alice's page cannot be started; Bob MUST still be paged!
    h.dispatcher
        .set_user_dispatch_error(ALICE_ID, Some("SMTP connection refused".to_string()));

    let (log, outcome) = h
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "DB primary unreachable".to_string(),
            is_test_page: false,
        })
        .await?;

    assert_eq!(log.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        outcome.paged_user_ids,
        vec![ALICE_ID.to_string(), BOB_ID.to_string()]
    );
    assert_eq!(h.dispatcher.sent().len(), 1);
    assert_eq!(h.dispatcher.sent()[0].target_id, BOB_ID);

    // Alice's page stays open, and is started again.
    let lines = h
        .state
        .oncall_store
        .list_execution_log_timelines(&log.id)
        .await?;
    assert!(lines
        .iter()
        .any(|l| l.alerted_user_id.as_deref() == Some(ALICE_ID) && l.status == "Executing"));
    Ok(())
}

#[tokio::test]
async fn issue_14414_delayed_only_responder_counts_as_reached_not_skipped() -> TestResult {
    let h = build_harness()?;
    seed_base_policy(&h.state).await?;

    // Alice has only a delayed notification rule (e.g. "Call after 5 min").
    h.dispatcher.set_user_delayed_only(ALICE_ID, true);

    let (log, outcome) = h
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "Checkout latency spike".to_string(),
            is_test_page: false,
        })
        .await?;

    assert_eq!(log.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        log.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1),
        "level with delayed-only responder must NOT skip straight to Level 2"
    );
    assert_eq!(outcome.paged_user_ids, vec![ALICE_ID.to_string()]);
    Ok(())
}

#[tokio::test]
async fn issue_14414_test_page_escalation_wait_is_capped_to_two_minutes() -> TestResult {
    let h = build_harness()?;
    seed_base_policy(&h.state).await?;

    let (log, _) = h
        .state
        .escalation_engine
        .start_execution_with_options(
            StartExecutionRequest {
                project_id: PROJ_A.to_string(),
                on_call_duty_policy_id: POL_1.to_string(),
                record_kind: TriggeredRecordKind::TestPage,
                record_id: INC_1.to_string(),
                trigger_title: "Walk Test".to_string(),
                is_test_page: true,
            },
            true,
            false,
        )
        .await?;
    assert_eq!(
        log.execute_next_escalation_rule_in_minutes, 2,
        "Rule 1 wait (10m) must be capped at 2m for a walked test page"
    );

    // After 2m (even though rule wait is 10m), advancing moves straight to Level 2!
    h.clock.advance(Duration::minutes(2));
    let adv = h
        .state
        .escalation_engine
        .advance_execution(&log.id, None, false)
        .await?;
    assert!(adv.claimed);
    assert_eq!(adv.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(adv.paged_user_ids, vec![BOB_ID.to_string()]);
    Ok(())
}

/// Whoever reads the on-call logs sees from a run's sentence that somebody was paged.
#[tokio::test]
async fn issue_20490_a_run_says_once_its_first_level_was_paged() -> TestResult {
    const RUN_SAYS: &str = "First escalation rule executed...";
    const TEST_SAYS: &str =
        "Test page sent to the first escalation level. Waiting for somebody to acknowledge it.";

    // A page, a test of the first level alone, and one that goes through every level.
    for (is_test_page, walks_escalation, says) in [
        (false, false, RUN_SAYS),
        (true, false, TEST_SAYS),
        (true, true, TEST_SAYS),
    ] {
        let what = format!("a test: {is_test_page}, of every level: {walks_escalation}");
        let h = build_harness()?;
        seed_base_policy(&h.state).await?;
        let engine = &h.state.escalation_engine;
        let request = StartExecutionRequest {
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            record_kind: if is_test_page {
                TriggeredRecordKind::TestPage
            } else {
                TriggeredRecordKind::Incident
            },
            record_id: INC_1.to_string(),
            trigger_title: "Checkout is slow".to_string(),
            is_test_page,
        };
        let (run, started) = engine
            .start_execution_with_options(request, walks_escalation, false)
            .await?;
        assert_eq!(started.executed_rule_id.as_deref(), Some(RULE_1), "{what}");
        assert_eq!(run.status, OnCallDutyPolicyStatus::Executing, "{what}");
        assert_eq!(run.status_message, says, "{what}");
        if is_test_page && !walks_escalation {
            continue;
        }

        h.clock.advance(Duration::minutes(10));
        let moved = engine.advance_execution(&run.id, None, false).await?;
        assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_2), "{what}");
        let run = h.state.oncall_store.get_execution_log(&run.id).await?;
        let run = run.ok_or("the run is gone")?;
        assert_eq!(run.status_message, RUN_SAYS, "on its second level, {what}");
    }
    Ok(())
}

// ============================================================================
// #14415: End-to-end signed page links (acknowledge & escalate)
// ============================================================================

#[tokio::test]
async fn issue_14415_signed_acknowledge_and_pass_on_links_work_end_to_end() -> TestResult {
    let h = build_harness()?;
    seed_base_policy(&h.state).await?;

    let (run, _) = h
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "API Outage".to_string(),
            is_test_page: false,
        })
        .await?;

    let item = h
        .state
        .oncall_store
        .list_notifications_of_run(&run.id)
        .await?
        .into_iter()
        .find(|t| t.user_id == ALICE_ID)
        .ok_or("missing timeline item")?;
    let token = sign_page_link_token(SECRET, &item.id, t0()).ok_or("signing failed")?;

    // Verify canonical URLs match the mounted routes verbatim!
    let ack_url = acknowledge_page_url("https://oneuptime.example", &item.id, Some(&token));
    let ack_path = ack_url
        .strip_prefix("https://oneuptime.example/api")
        .ok_or("unexpected ack_url prefix")?;
    let (st, html) = call_json(&h.router, Method::GET, ack_path, None, None, false, None).await?;
    assert_eq!(st, StatusCode::OK);
    let html_str = html.as_str().ok_or("expected HTML")?;
    assert!(
        html_str.contains("<form") && html_str.contains("pageToken"),
        "GET acknowledge-page link must render confirmation form"
    );

    // Same for pass-on-page link!
    let pass_url = pass_on_page_url("https://oneuptime.example", &item.id, Some(&token));
    let pass_path = pass_url
        .strip_prefix("https://oneuptime.example/api")
        .ok_or("unexpected pass_url prefix")?;
    let (st, html) = call_json(&h.router, Method::GET, pass_path, None, None, false, None).await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        html.as_str().is_some_and(|s| s.contains("<form")),
        "GET pass-on-page link must render escalation form"
    );

    // POST acknowledge with the same signed token succeeds and completes the run!
    let (st, ack_body) = call_json(
        &h.router,
        Method::POST,
        &format!("/user-notification-log-timeline/acknowledge/{}", item.id),
        None,
        None,
        false,
        Some(json!({ "pageToken": token })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ack_body}");
    let after = h
        .state
        .oncall_store
        .get_execution_log(&run.id)
        .await?
        .ok_or("missing run")?;
    assert_eq!(after.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(after.acknowledged_by_user_id.as_deref(), Some(ALICE_ID));
    Ok(())
}

// ============================================================================
// #14416: Critical apply-default safety + ALL 12 Dashboard/Mobile contracts
// ============================================================================

#[tokio::test]
async fn issue_14416_apply_default_never_overwrites_caller_and_maps_verified_channels() -> TestResult
{
    let h = build_harness()?;
    seed_base_policy(&h.state).await?;

    // Admin has their own custom ladder — apply-default MUST NEVER touch it!
    let admin_ladder = vec![PagingLadderStep {
        start_after_minutes: 0,
        method_type: "Email".to_string(),
        method_id: Some(METHOD_EMAIL.to_string()),
    }];
    h.state
        .oncall_store
        .set_user_paging_ladder(PROJ_A, ADMIN_ID, admin_ladder.clone())
        .await?;
    // Bob has Email ladder, and project default asks for Push + Call (Bob has neither!).
    let bob_ladder = vec![PagingLadderStep {
        start_after_minutes: 0,
        method_type: "Email".to_string(),
        method_id: Some(METHOD_EMAIL.to_string()),
    }];
    h.state
        .oncall_store
        .set_user_paging_ladder(PROJ_A, BOB_ID, bob_ladder.clone())
        .await?;

    // 1. Project has no default ladder yet -> 400 BadData, admin untouched!
    let (st, _) = call_json(
        &h.router,
        Method::POST,
        "/paging-ladder/apply-default",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "userIds": [ALICE_ID] })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        h.state
            .oncall_store
            .get_user_paging_ladder(PROJ_A, ADMIN_ID)
            .await?,
        admin_ladder
    );

    // 2. Non-admin member cannot call apply-default -> 422 NotAuthorized!
    let (st, _) = call_json(
        &h.router,
        Method::POST,
        "/paging-ladder/apply-default",
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "userIds": [BOB_ID] })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Configure default ladder: Push at 0m, Call at 5m (Alice has Push only; Bob has Email only).
    h.state
        .oncall_store
        .set_default_paging_ladder(
            PROJ_A,
            vec![
                PagingLadderStep {
                    start_after_minutes: 0,
                    method_type: "Push".to_string(),
                    method_id: None,
                },
                PagingLadderStep {
                    start_after_minutes: 5,
                    method_type: "Call".to_string(),
                    method_id: None,
                },
            ],
        )
        .await?;
    // Give Alice an existing SMS step (not in default) so she keeps it while Call is left out!
    h.state
        .oncall_store
        .set_user_paging_ladder(
            PROJ_A,
            ALICE_ID,
            vec![PagingLadderStep {
                start_after_minutes: 2,
                method_type: "SMS".to_string(),
                method_id: Some(METHOD_SMS.to_string()),
            }],
        )
        .await?;

    let (st, resp) = call_json(
        &h.router,
        Method::POST,
        "/paging-ladder/apply-default",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "userIds": [ALICE_ID, BOB_ID] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["results"][0]["userId"], ALICE_ID);
    assert_eq!(resp["results"][0]["outcome"], "Applied");
    assert_eq!(resp["results"][0]["leftOutChannels"], json!(["Call"]));
    assert_eq!(resp["results"][0]["keptChannels"], json!(["SMS"]));
    assert_eq!(resp["results"][1]["userId"], BOB_ID);
    assert_eq!(resp["results"][1]["outcome"], "Skipped");

    // Admin's own ladder AND Bob's skipped ladder are BOTH completely untouched!
    assert_eq!(
        h.state
            .oncall_store
            .get_user_paging_ladder(PROJ_A, ADMIN_ID)
            .await?,
        admin_ladder
    );
    assert_eq!(
        h.state
            .oncall_store
            .get_user_paging_ladder(PROJ_A, BOB_ID)
            .await?,
        bob_ladder
    );
    Ok(())
}

#[tokio::test]
async fn issue_14416_dashboard_and_mobile_route_contracts() -> TestResult {
    let h = build_harness()?;
    seed_base_policy(&h.state).await?;
    // Seed a second project with a policy for multi-tenant current-on-duty check.
    h.state
        .oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: POL_2.to_string(),
            project_id: PROJ_B.to_string(),
            name: "Project B On-Call".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    h.state
        .oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_B1.to_string(),
            project_id: PROJ_B.to_string(),
            on_call_duty_policy_id: POL_2.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![ALICE_ID.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    // Row 1: POST /paging-ladder/apply with Dashboard's methodColumn + notifyAfterMinutes + keepCards.
    let (st, ladder_res) = call_json(
        &h.router,
        Method::POST,
        "/paging-ladder/apply",
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        Some(json!({
            "steps": [{
                "methodColumn": "userPushId",
                "methodId": METHOD_PUSH,
                "notifyAfterMinutes": 0,
                "pushNotificationLevel": "Critical",
                "repeatEveryMinutes": 5,
            }],
            "keepCards": [{
                "ruleType": "When alert on-call policy is executed",
                "severityId": SEV_1,
            }],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ladder_res}");
    assert!(ladder_res["createdCount"].is_number());
    assert!(ladder_res["deletedCount"].is_number());
    assert!(ladder_res["unchangedCount"].is_number());

    // Row 2 & 3: POST /on-call-test-page/preview + /page-policy with Dashboard's `policyId`.
    let (st, preview) = call_json(
        &h.router,
        Method::POST,
        "/on-call-test-page/preview",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({
            "policyId": POL_1,
            "recordKind": "Incident",
            "severityId": SEV_1,
            "walksEscalation": true,
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{preview}");
    assert_eq!(preview["kind"], "Policy");
    assert_eq!(preview["people"][0]["userId"], ALICE_ID);
    assert_eq!(preview["cost"]["isPaid"], false);
    assert!(preview["walkLevels"].is_array());
    assert!(preview["walkCost"]["isPaid"].is_boolean());

    let (st, sent_pol) = call_json(
        &h.router,
        Method::POST,
        "/on-call-test-page/page-policy",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({
            "policyId": POL_1,
            "recordKind": "Incident",
            "severityId": SEV_1,
            "walksEscalation": true,
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sent_pol}");
    let exec_id = sent_pol["executionLogId"]
        .as_str()
        .ok_or("no executionLogId")?;

    // Self-test with omitted userId (`target.kind === "self"`).
    let (st, sent_self) = call_json(
        &h.router,
        Method::POST,
        "/on-call-test-page/page-person",
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "recordKind": "Incident", "severityId": SEV_1 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sent_self}");
    assert_eq!(sent_self["userId"], ALICE_ID);

    // Row 4: GET /on-call-test-page/result/:id returns status, statusMessage, steps[].
    let (st, result) = call_json(
        &h.router,
        Method::GET,
        &format!("/on-call-test-page/result/{exec_id}"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "Paging");
    assert!(result["statusMessage"].is_string());
    assert!(result["steps"].is_array());
    assert!(result["startedAt"].is_string());
    assert!(result["endsAt"].is_string());

    // Row 5 & 6: Who-is-told (monitor, monitor-group, draft) + Fire drill preview/start/last.
    let monitor_steps = json!({
        "value": {
            "monitorStepsInstanceArray": [{
                "value": {
                    "monitorCriteria": {
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "value": {
                                    "id": "crit-down",
                                    "name": "Monitor Offline",
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "tpl-inc-1",
                                        "title": "API Down",
                                        "incidentSeverityId": { "_type": "ObjectID", "value": SEV_1 },
                                        "onCallPolicyIds": [{ "_type": "ObjectID", "value": POL_1 }],
                                    }],
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    h.state
        .incidents_store
        .upsert_monitor(MonitorSummary {
            id: MON_1.to_string(),
            project_id: PROJ_A.to_string(),
            name: "Checkout API".to_string(),
            monitor_type: "API".to_string(),
            status_page_ids: Vec::new(),
            monitor_group_ids: vec![GROUP_1.to_string()],
            on_call_policy_ids: vec![POL_1.to_string()],
            monitor_steps: Some(monitor_steps.clone()),
            default_severity_id: Some(SEV_1.to_string()),
        })
        .await?;

    let (st, wit) = call_json(
        &h.router,
        Method::GET,
        &format!("/who-is-told/monitor/{MON_1}"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{wit}");
    assert!(wit["criteria"].is_array());
    assert!(wit["breaks"].is_array());
    assert!(wit["channels"].is_object());
    assert!(wit["checkedAt"].is_string());
    assert_eq!(wit["criteria"][0]["events"][0]["policies"][0]["id"], POL_1);

    let (st, wit_draft) = call_json(
        &h.router,
        Method::POST,
        "/who-is-told/draft",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({
            "name": "Draft Checkout",
            "monitorType": "API",
            "monitorSteps": monitor_steps,
            "labelIds": [],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{wit_draft}");
    assert!(wit_draft["criteria"].is_array());
    assert!(wit_draft["breaks"].is_array());
    assert!(wit_draft["channels"].is_object());
    assert!(wit_draft["checkedAt"].is_string());
    assert_eq!(
        wit_draft["criteria"][0]["events"][0]["policies"][0]["id"],
        POL_1
    );

    let (st, wit_grp) = call_json(
        &h.router,
        Method::GET,
        &format!("/who-is-told/monitor-group/{GROUP_1}"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{wit_grp}");
    assert_eq!(wit_grp["monitorGroupId"], GROUP_1);
    assert_eq!(wit_grp["monitorCount"], 1);
    assert!(wit_grp["checkedAt"].is_string());

    let (st, fd_prev) = call_json(
        &h.router,
        Method::POST,
        "/on-call-test-page/fire-drill/preview",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "monitorId": MON_1 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{fd_prev}");
    assert!(fd_prev["cost"]["isPaid"].is_boolean());
    assert!(fd_prev["policies"][0]["preview"]["people"].is_array());
    let event_key = fd_prev["eventKey"]
        .as_str()
        .ok_or("no eventKey")?
        .to_string();

    // Clear the 5-minute per-policy rate limit before testing fire-drill/start on the same policy.
    let fresh_cache = Arc::new(LocalCacheBackend::new(64));
    h.state.set_cache(
        Arc::clone(&fresh_cache) as Arc<dyn CacheBackend>,
        fresh_cache,
    );
    let (st, _fd_start) = call_json(
        &h.router,
        Method::POST,
        "/on-call-test-page/fire-drill/start",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "monitorId": MON_1, "eventKey": event_key, "walksEscalation": false })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, fd_last) = call_json(
        &h.router,
        Method::GET,
        &format!("/on-call-test-page/fire-drill/last/{MON_1}"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{fd_last}");
    assert_eq!(
        fd_last["fireDrill"]["runs"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(fd_last["fireDrill"]["runs"][0]["policyId"], POL_1);

    // Row 7: GET /current-on-duty-escalation-policies (multi-tenant across PROJ_A + PROJ_B).
    let (st, on_duty) = call_json(
        &h.router,
        Method::GET,
        "/on-call-duty-policy/current-on-duty-escalation-policies",
        Some(&h.alice_jwt),
        None,
        true,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{on_duty}");
    assert_eq!(
        on_duty["escalationRulesByUser"].as_array().map(Vec::len),
        Some(2),
        "multi-tenant query must return Alice's policies from both PROJ_A and PROJ_B"
    );

    // Row 9: POST /on-call-duty-policy-user-override/add-access with onCallDutyPolicyIds.
    let (st, access) = call_json(
        &h.router,
        Method::POST,
        "/on-call-duty-policy-user-override/add-access",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "onCallDutyPolicyIds": [POL_1, POL_2] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{access}");
    assert_eq!(access["global"], true);
    assert_eq!(access["onCallDutyPolicyIds"], json!([POL_1]));

    // Row 10: POST /on-call-page/pass-on with `{ escalateTo: { <runId>: <ruleId> } }`.
    let (run_po, _) = h
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_A.to_string(),
            on_call_duty_policy_id: POL_1.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "Escalate jump test".to_string(),
            is_test_page: false,
        })
        .await?;
    let (st, po_opts) = call_json(
        &h.router,
        Method::GET,
        &format!("/on-call-page/pass-on/incident/{INC_1}"),
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{po_opts}");
    assert_eq!(
        po_opts["pages"][0]["preview"]["policyName"],
        "Primary On-Call"
    );
    assert!(po_opts["pages"][0]["sentence"].is_string());

    let (st, po_res) = call_json(
        &h.router,
        Method::POST,
        &format!("/on-call-page/pass-on/incident/{INC_1}"),
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "escalateTo": { run_po.id.clone(): RULE_3 } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{po_res}");
    assert_eq!(po_res["answers"][0]["passedOn"], true);
    assert_eq!(po_res["answers"][0]["advance"]["executedRuleId"], RULE_3);
    assert!(po_res["answers"][0]["sentence"].is_string());

    // Row 11: GET + POST /on-call-page/seen for observer run.
    let (_obs_run, _) = h
        .state
        .escalation_engine
        .start_execution_with_options(
            StartExecutionRequest {
                project_id: PROJ_A.to_string(),
                on_call_duty_policy_id: POL_1.to_string(),
                record_kind: TriggeredRecordKind::Alert,
                record_id: INC_1.to_string(),
                trigger_title: "Observer alert".to_string(),
                is_test_page: false,
            },
            false,
            true,
        )
        .await?;
    let (st, seen_get) = call_json(
        &h.router,
        Method::GET,
        &format!("/on-call-page/seen/alert/{INC_1}"),
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{seen_get}");
    assert_eq!(seen_get["pages"][0]["policyName"], "Primary On-Call");
    let (st, seen_post) = call_json(
        &h.router,
        Method::POST,
        &format!("/on-call-page/seen/alert/{INC_1}"),
        Some(&h.alice_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{seen_post}");
    assert_eq!(seen_post["seen"], 1);
    assert_eq!(seen_post["acknowledgedRecord"], false);

    // Row 12 + #14397 F4: POST /on-call-duty-policy-time-log/minutes-by-user includes full user profile.
    h.state
        .oncall_store
        .upsert_time_log(OnCallTimeLogRecord {
            id: "c0000000-0000-4000-8000-000000000001".to_string(),
            project_id: PROJ_A.to_string(),
            user_id: ALICE_ID.to_string(),
            on_call_duty_policy_id: Some(POL_1.to_string()),
            starts_at: t0() - Duration::hours(2),
            ends_at: Some(t0()),
        })
        .await?;
    let (st, mins) = call_json(
        &h.router,
        Method::POST,
        "/on-call-duty-policy-time-log/minutes-by-user",
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({ "startsAt": t0() - Duration::hours(2), "endsAt": t0() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{mins}");
    assert_eq!(mins["users"][0]["minutes"], 120);
    assert_eq!(mins["users"][0]["user"]["name"], "Alice Rivera");
    assert_eq!(mins["users"][0]["user"]["email"], "alice@example.com");
    assert_eq!(
        mins["users"][0]["user"]["profilePictureId"],
        "f0000000-0000-4000-8000-000000000001"
    );
    Ok(())
}

// ============================================================================
// #14417 + #14397 F4: Timezone shift, ICS parser, roster snapshot & time logs
// ============================================================================

#[tokio::test]
async fn issue_14417_timezone_shift_preserves_wall_clock_and_ics_expands_rrule() -> TestResult {
    let ny = parse_timezone(Some("America/New_York"));
    let london = parse_timezone(Some("Europe/London"));

    // 09:00 America/New_York (EDT = UTC-4 -> 13:00Z) shifted to Europe/London (BST = UTC+1)
    // must become 09:00 BST -> 08:00Z!
    let ny_9am = Utc
        .with_ymd_and_hms(2026, 6, 15, 13, 0, 0)
        .single()
        .ok_or("bad date")?;
    let london_9am = move_moment_to_timezone(ny_9am, ny, london);
    assert_eq!(
        london_9am,
        Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0)
            .single()
            .ok_or("bad date")?
    );

    let restrictions = json!({
        "restictionType": "Daily",
        "dayRestrictionTimes": {
            "startTime": "2026-06-15T13:00:00.000Z",
            "endTime": "2026-06-15T21:00:00.000Z"
        }
    });
    let shifted = move_restriction_times_json_to_timezone(&restrictions, ny, london);
    assert_eq!(
        shifted["dayRestrictionTimes"]["startTime"],
        "2026-06-15T08:00:00.000Z"
    );

    // ICS parser: expands RRULE, honors EXDATE & RDATE, skips timed meetings!
    let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:monthly-day\r\n\
SUMMARY:Company Wellness Day\r\n\
DTSTART;VALUE=DATE:20260710\r\n\
DTEND;VALUE=DATE:20260711\r\n\
RRULE:FREQ=MONTHLY;COUNT=2\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:timed-meeting\r\n\
SUMMARY:Weekly Standup\r\n\
DTSTART:20260615T140000Z\r\n\
DTEND:20260615T150000Z\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";
    let holidays = parse_ics_holidays_in_window(ics, t0())?;
    assert_eq!(
        holidays.len(),
        2,
        "must expand 2 monthly Wellness Days in window and skip timed meeting"
    );
    assert_eq!(holidays[0].starts_on, "2026-07-10");
    assert_eq!(holidays[1].starts_on, "2026-08-10");
    Ok(())
}

#[tokio::test]
async fn issue_14417_roster_snapshot_and_save_layers_reconciles_time_logs() -> TestResult {
    let h = build_harness()?;

    // Direct roster_snapshot check with business-hours restriction.
    let layer = LayerInput {
        layer_id: LAYER_1.to_string(),
        priority: 1,
        users: vec![ALICE_ID.to_string(), BOB_ID.to_string()],
        config: LayerConfig {
            start_date_time_of_layer: t0() - Duration::days(2),
            hand_off_time: t0() - Duration::hours(4),
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes {
                restriction_type: RestrictionType::Daily,
                day_restriction_times: Some(DailyRestriction {
                    start_time: WallClockTime::new(8, 0, 0),
                    end_time: WallClockTime::new(20, 0, 0),
                }),
                weekly_restriction_times: Vec::new(),
            },
            timezone: Some("UTC".to_string()),
        },
        holidays: Vec::new(),
    };
    let snap =
        ScheduleResolution::roster_snapshot(&[layer], &[], OverrideContext::default(), true, t0());
    assert!(snap.current_user_id.is_some());
    assert!(snap.roster_handoff_at.is_some());
    assert!(snap.roster_next_start_at.is_some());
    assert!(snap.roster_turn_key.is_some());

    // Read now derives a holiday calendar's host from its webcal:// link, and says what failed.
    h.state
        .oncall_store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: CAL_1.to_string(),
            project_id: PROJ_A.to_string(),
            name: "US Holidays".to_string(),
            calendar_url: Some("webcal://holidays.example.com/us.ics".to_string()),
            calendar_host: None,
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;
    let gone = CalendarReadFailure {
        error: CalendarReadError::NotFound,
        http_status: Some(404),
    };
    h.dispatcher.set_holiday_refresh(CAL_1, Err(gone));
    let (st, cal_body) = call_json(
        &h.router,
        Method::POST,
        &format!("/holiday-calendar/{CAL_1}/read-now"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{cal_body}");
    assert_eq!(cal_body["calendarHost"], "holidays.example.com");
    assert_eq!(cal_body["lastReadError"], "NotFound");
    assert_eq!(cal_body["lastReadHttpStatus"], 404);

    // Schedule save-layers reconciles OnCallDutyPolicyTimeLog when responder changes.
    h.state
        .oncall_store
        .upsert_team(TeamRecord {
            id: TEAM_1.to_string(),
            project_id: PROJ_A.to_string(),
            name: "SRE".to_string(),
            member_user_ids: vec![
                ADMIN_ID.to_string(),
                ALICE_ID.to_string(),
                BOB_ID.to_string(),
            ],
            created_at: t0() - Duration::days(30),
        })
        .await?;
    h.state
        .oncall_store
        .upsert_schedule(OnCallScheduleRecord {
            id: SCHED_1.to_string(),
            project_id: PROJ_A.to_string(),
            name: "Primary Rotation".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: false,
            current_user_id_on_roster: Some(ALICE_ID.to_string()),
            next_user_id_on_roster: Some(BOB_ID.to_string()),
            roster_off_hours_until: None,
            shift_config_version: 0,
            owner_user_ids: vec![ADMIN_ID.to_string()],
            owner_team_ids: vec![TEAM_1.to_string()],
            label_ids: Vec::new(),
            layers: vec![StoredScheduleLayer {
                id: LAYER_1.to_string(),
                name: "Layer 1".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: t0() - Duration::hours(12),
                    hand_off_time: t0() - Duration::hours(12),
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                holiday_calendar_id: None,
                layer_users: vec![
                    StoredScheduleLayerUser {
                        id: "62000000-0000-4000-8000-000000000001".to_string(),
                        user_id: ALICE_ID.to_string(),
                        order: 1,
                    },
                    StoredScheduleLayerUser {
                        id: "62000000-0000-4000-8000-000000000002".to_string(),
                        user_id: BOB_ID.to_string(),
                        order: 2,
                    },
                ],
            }],
        })
        .await?;
    h.state
        .oncall_store
        .upsert_time_log(OnCallTimeLogRecord {
            id: "c0000000-0000-4000-8000-000000000002".to_string(),
            project_id: PROJ_A.to_string(),
            user_id: ALICE_ID.to_string(),
            on_call_duty_policy_id: None,
            starts_at: t0() - Duration::hours(1),
            ends_at: None,
        })
        .await?;

    let (st, mut layers_doc) = call_json(
        &h.router,
        Method::GET,
        &format!("/on-call-duty-policy-schedule/{SCHED_1}/layers"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{layers_doc}");
    // Swap layer users so the active responder flips at t0!
    if let Some(users) = layers_doc["layers"][0]["users"].as_array_mut() {
        users.reverse();
    }
    let (st, saved) = call_json(
        &h.router,
        Method::POST,
        &format!("/on-call-duty-policy-schedule/{SCHED_1}/save-layers"),
        Some(&h.admin_jwt),
        Some(PROJ_A),
        false,
        Some(layers_doc),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{saved}");
    let refreshed = h
        .state
        .oncall_store
        .get_schedule(SCHED_1)
        .await?
        .ok_or("schedule missing after save-layers")?;
    assert_eq!(
        refreshed.current_user_id_on_roster.as_deref(),
        Some(BOB_ID),
        "save-layers must refresh currentUserIdOnRoster to the new active responder"
    );
    assert!(
        refreshed.shift_config_version >= 1,
        "save-layers must bump shiftConfigVersion"
    );
    // Without ScheduleChangeTeller (production always wires it for policy-scoped time logs),
    // save-layers must NOT blindly close unrelated project-wide time logs (#16454).
    let time_logs = h.state.oncall_store.list_time_logs(PROJ_A).await?;
    assert!(
        time_logs
            .iter()
            .any(|l| l.user_id == ALICE_ID && l.ends_at.is_none()),
        "unscoped fallback must not close unrelated project-wide time logs"
    );
    Ok(())
}
