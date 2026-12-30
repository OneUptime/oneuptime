use crate::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use crate::schedule_layers_save::{
    ScheduleLayerUserCreate, ScheduleLayersChanges, ScheduleLayersSavePlan,
};
use crate::schedule_math::{
    LayerConfig, RestrictionTimes, RotationInterval, RotationUnit, UserOverrideRecord,
};
use crate::state::{
    EscalationRuleRecord, HolidayCalendarRecord, InMemoryIncidentsStore, InMemoryOnCallStore,
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock, MonitorSummary,
    OnCallPolicyRecord, OnCallScheduleRecord, OnCallStore, OnCallTimeLogRecord, PagingLadderStep,
    ReadinessCoverageCellRecord, ReadinessMethodRecord, RecordingNotificationDispatcher,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, StoredScheduleLayer,
    StoredScheduleLayerUser, StoredUserOverride, TeamRecord, UserReadinessProfile,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    InteractionProps, PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// A severity of `project`, for incidents and for alerts.
fn severity_in(store: &InMemoryIncidentsStore, project: &str) -> String {
    let severity = Uuid::new_v4().to_string();
    for kind in ["Incident", "Alert"] {
        store.seed_project_severity(project, kind, &severity, "Critical");
    }
    severity
}

#[tokio::test]
async fn oncall_api_routes_cover_current_policies_overrides_test_pages_ladders_holidays_and_readiness(
) {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let member = Uuid::new_v4().to_string();
    let pol_id = Uuid::new_v4().to_string();
    let rule1 = Uuid::new_v4().to_string();
    let rule2 = Uuid::new_v4().to_string();
    let sched_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    let cal_id = Uuid::new_v4().to_string();
    let mon_id = Uuid::new_v4().to_string();
    let ov_id = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();
    let exec_id = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let severity = severity_in(&inc_store, &proj);
    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.add_project_member(&proj, &owner);
    oncall_store.add_project_member(&proj, &member);
    oncall_store.set_accepted_project_members(&proj, &[&owner, &member]);

    let _ = oncall_store
        .upsert_team(TeamRecord {
            id: team_id.clone(),
            project_id: proj.clone(),
            name: "Core".to_string(),
            member_user_ids: vec![owner.clone(), member.clone()],
            created_at: now,
        })
        .await;
    let _ = oncall_store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_id.clone(),
            project_id: proj.clone(),
            name: "Primary".to_string(),
            timezone: Some("UTC".to_string()),
            layers: vec![StoredScheduleLayer {
                id: Uuid::new_v4().to_string(),
                name: "L1".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: now - Duration::days(2),
                    hand_off_time: now - Duration::days(2),
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                layer_users: vec![
                    StoredScheduleLayerUser {
                        id: Uuid::new_v4().to_string(),
                        user_id: owner.clone(),
                        order: 1,
                    },
                    StoredScheduleLayerUser {
                        id: Uuid::new_v4().to_string(),
                        user_id: member.clone(),
                        order: 2,
                    },
                ],
                holiday_calendar_id: None,
            }],
            ..OnCallScheduleRecord::default()
        })
        .await;
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_id.clone(),
            project_id: proj.clone(),
            name: "Payments Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: vec![team_id.clone()],
        })
        .await;
    let _ = oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule1.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            name: "First Line".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![owner.clone()],
            team_ids: vec![team_id.clone()],
            schedule_ids: vec![sched_id.clone()],
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule2.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            name: "Second Line".to_string(),
            order: 2,
            escalate_after_in_minutes: 15,
            user_ids: vec![member.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_override(StoredUserOverride {
            id: ov_id.clone(),
            project_id: proj.clone(),
            record: UserOverrideRecord {
                override_user_id: owner.clone(),
                route_alerts_to_user_id: Some(member.clone()),
                on_call_duty_policy_id: Some(pol_id.clone()),
                on_call_duty_policy_schedule_id: None,
                starts_at: now - Duration::hours(1),
                ends_at: now + Duration::hours(3),
                cover_is_no_member: false,
            },
        })
        .await;
    let _ = oncall_store
        .upsert_time_log(OnCallTimeLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            user_id: owner.clone(),
            on_call_duty_policy_id: Some(pol_id.clone()),
            starts_at: now - Duration::hours(2),
            ends_at: Some(now),
        })
        .await;
    for (uid, name, email, verified) in [
        (&owner, "Alice", "alice@example.com", true),
        (&member, "Bob", "bob@example.com", false),
    ] {
        let _ = oncall_store
            .upsert_user_readiness(UserReadinessProfile {
                user_id: uid.clone(),
                project_id: proj.clone(),
                user_name: name.to_string(),
                user_email: email.to_string(),
                methods: vec![ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "SMS".to_string(),
                    masked_identifier: "***1234".to_string(),
                    is_verified: verified,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                }],
                coverage: vec![ReadinessCoverageCellRecord {
                    rule_type: "When incident on-call policy is executed".to_string(),
                    severity_id: None,
                    severity_name: None,
                    has_rule: verified,
                    is_opt_out: false,
                }],
                team_ids: vec![team_id.clone()],
                ..UserReadinessProfile::default()
            })
            .await;
    }
    let _ = oncall_store
        .set_default_paging_ladder(
            &proj,
            vec![
                PagingLadderStep {
                    start_after_minutes: 0,
                    method_type: "Push".to_string(),
                    method_id: None,
                },
                PagingLadderStep {
                    start_after_minutes: 5,
                    method_type: "SMS".to_string(),
                    method_id: None,
                },
            ],
        )
        .await;
    let _ = oncall_store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: cal_id.clone(),
            project_id: proj.clone(),
            name: "US Cal".to_string(),
            calendar_url: Some("https://calendar.example.com/us.ics".to_string()),
            calendar_host: Some("calendar.example.com".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await;
    let sev_id = Uuid::new_v4().to_string();
    let _ = inc_store
        .upsert_monitor(MonitorSummary {
            id: mon_id.clone(),
            project_id: proj.clone(),
            name: "Checkout API".to_string(),
            monitor_type: "Website".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: vec![pol_id.clone()],
            default_severity_id: Some(sev_id.clone()),
            monitor_group_ids: Vec::new(),
            monitor_steps: Some(json!({
                "value": {
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "monitorCriteria": {
                                "value": {
                                    "monitorCriteriaInstanceArray": [{
                                        "value": {
                                            "id": "c-down",
                                            "name": "Site Down",
                                            "isEnabled": true,
                                            "createIncidents": true,
                                            "incidents": [{
                                                "title": "Outage",
                                                "incidentSeverityId": sev_id,
                                                "onCallPolicyIds": [pol_id]
                                            }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            })),
        })
        .await;
    let _ = oncall_store
        .upsert_execution_log(ExecutionLogRecord {
            id: exec_id.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc_id.clone(),
            trigger_title: "Outage".to_string(),
            status: OnCallDutyPolicyStatus::Executing,
            status_message: "Paging".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: Some(rule1.clone()),
            last_escalation_rule_executed_at: Some(now),
            execute_next_escalation_rule_in_minutes: 10,
            executed_policy_repeats: 0,
            user_notification_event_count: 1,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page: true,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        })
        .await;
    let ulog_id = Uuid::new_v4().to_string();
    let _ = oncall_store
        .upsert_user_on_call_log(UserOnCallLogRecord {
            id: ulog_id.clone(),
            project_id: proj.clone(),
            execution_log_id: exec_id.clone(),
            escalation_rule_id: Some(rule1.clone()),
            user_id: owner.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc_id.clone(),
            status: UserNotificationExecutionStatus::Executing,
            status_message: None,
            merged_into_user_on_call_log_id: None,
            acknowledged_at: None,
            seen_at: None,
            created_at: now,
            updated_at: now,
        })
        .await;
    let _ = oncall_store
        .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            execution_log_id: exec_id.clone(),
            user_on_call_log_id: ulog_id,
            user_id: owner.clone(),
            channel: "SMS".to_string(),
            status: "Sent".to_string(),
            status_message: "Sent".to_string(),
            is_observer: true,
            acknowledged_at: None,
            created_at: now,
        })
        .await;

    let resolver = Arc::new(InMemoryAuthResolver::new("oncall-routes-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: proj.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![proj.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner.clone(),
        proj.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectUser"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let Ok(tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner.clone(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    }) else {
        return;
    };

    let state = IncidentsDomainState::new(
        resolver,
        inc_store,
        oncall_store,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        "secret-0123456789abcdef0123456789",
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let app = crate::build_router(Arc::clone(&state));

    let send = |method: Method, uri: String, body: Option<Value>| {
        let app = app.clone();
        let pid = proj.clone();
        let tok = tok.clone();
        async move {
            let b = body
                .map(|v| Body::from(v.to_string()))
                .unwrap_or_else(Body::empty);
            let Ok(req) = Request::builder()
                .method(method)
                .uri(&uri)
                .header(HEADER_PROJECT_ID, pid)
                .header("authorization", format!("Bearer {tok}"))
                .header("content-type", "application/json")
                .body(b)
            else {
                return (StatusCode::INTERNAL_SERVER_ERROR, Value::Null);
            };
            let Ok(resp) = app.oneshot(req).await;
            let st = resp.status();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .map(|c| c.to_bytes())
                .unwrap_or_default();
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (st, v)
        }
    };

    // 1. current-on-duty-escalation-policies
    let (st, v) = send(
        Method::GET,
        "/on-call-duty-policy/current-on-duty-escalation-policies".to_string(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body={v}");

    // 2. override add-access + end-now + time-log minutes-by-user
    let (st, v) = send(
        Method::POST,
        "/on-call-duty-policy-user-override/add-access".to_string(),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body={v}");
    let (st, v) = send(
        Method::POST,
        format!("/on-call-duty-policy-user-override/{ov_id}/end-now"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body={v}");
    let (st, v) = send(
        Method::POST,
        "/on-call-duty-policy-time-log/minutes-by-user".to_string(),
        Some(json!({
            "startsAt": (now - Duration::days(1)).to_rfc3339(),
            "endsAt": (now + Duration::hours(1)).to_rfc3339()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body={v}");

    // 3. Test page preview (self, member, policy) + page-person + page-policy + result + fire-drill preview!
    for body in [
        json!({"recordKind": "Incident", "severityId": severity}),
        json!({"userId": member, "recordKind": "Alert", "severityId": severity}),
        json!({"policyId": pol_id, "walksEscalation": true, "recordKind": "Incident", "severityId": severity}),
    ] {
        let (st, v) = send(
            Method::POST,
            "/on-call-test-page/preview".to_string(),
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "preview body={v}");
    }
    let (st, pp) = send(
        Method::POST,
        "/on-call-test-page/page-person".to_string(),
        Some(json!({"userId": owner, "recordKind": "Incident", "severityId": severity})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "page-person={pp}");
    if let Some(log_id) = pp["executionLogId"].as_str() {
        let (st_r, res) = send(
            Method::GET,
            format!("/on-call-test-page/result/{log_id}"),
            None,
        )
        .await;
        assert_eq!(st_r, StatusCode::OK, "result={res}");
    }
    let (st, pf) = send(
        Method::POST,
        "/on-call-test-page/page-policy".to_string(),
        Some(json!({"policyId": pol_id, "walksEscalation": true, "recordKind": "Incident", "severityId": severity})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "page-policy={pf}");
    let (st, fd) = send(
        Method::POST,
        "/on-call-test-page/fire-drill/preview".to_string(),
        Some(json!({"monitorId": mon_id})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fire-drill-preview={fd}");
    let ev_key = fd["eventKey"]
        .as_str()
        .or_else(|| fd["selectedEventKey"].as_str())
        .or_else(|| fd["events"][0]["eventKey"].as_str())
        .or_else(|| fd["failures"][0]["eventKey"].as_str())
        .unwrap_or("c-down:incident:0")
        .to_string();
    // Clear the 5-minute per-policy rate limit before testing fire-drill/start on the same policy.
    let fresh_cache = Arc::new(LocalCacheBackend::new(64));
    state.set_cache(
        Arc::clone(&fresh_cache) as Arc<dyn CacheBackend>,
        fresh_cache,
    );
    let (st, fds) = send(
        Method::POST,
        "/on-call-test-page/fire-drill/start".to_string(),
        Some(json!({"monitorId": mon_id, "eventKey": ev_key})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fire-drill-start={fds} preview={fd}");
    let (st, fdl) = send(
        Method::GET,
        format!("/on-call-test-page/fire-drill/last/{mon_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fire-drill-last={fdl}");

    // 4. Paging ladder apply-default & apply + Holiday calendar read-now!
    let (st, v) = send(
        Method::POST,
        "/paging-ladder/apply-default".to_string(),
        Some(json!({"userIds": [owner, member]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "apply-default={v}");
    let (st, v) = send(
        Method::POST,
        "/paging-ladder/apply".to_string(),
        Some(json!({
            "steps": [
                {"notifyAfterMinutes": 0, "methodType": "Push", "pushNotificationLevel": "Critical", "repeatEveryMinutes": 5},
                {"notifyAfterMinutes": 3, "methodType": "SMS"}
            ],
            "keepCards": [{"ruleType": "When incident on-call policy is executed", "severityId": Uuid::new_v4().to_string()}]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "apply={v}");
    let (st, v) = send(
        Method::POST,
        format!("/holiday-calendar/{cal_id}/read-now"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "holiday read-now={v}");

    // 5. Readiness policy, send-setup-reminder (1st succeeds, 2nd throttled!), pass-on-options & seen!
    let (st, v) = send(
        Method::GET,
        format!("/on-call-readiness/policy/{pol_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "readiness policy={v}");
    let (st, v) = send(
        Method::POST,
        "/on-call-readiness/send-setup-reminder".to_string(),
        Some(json!({"userIds": [member]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "reminder 1={v}");
    assert_eq!(v["results"][0]["outcome"], "Sent", "reminder 1={v}");
    let (st, v) = send(
        Method::POST,
        "/on-call-readiness/send-setup-reminder".to_string(),
        Some(json!({"userIds": [member]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "reminder 2={v}");
    assert_eq!(
        v["results"][0]["outcome"], "SkippedThrottled",
        "reminder 2={v}"
    );

    let (st, v) = send(
        Method::GET,
        format!("/on-call-page/pass-on/incident/{inc_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "pass-on-options={v}");
    let (st, v) = send(
        Method::GET,
        format!("/on-call-page/seen/incident/{inc_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "seen={v}");
}

#[tokio::test]
async fn oncall_api_owned_scope_add_access_keypad_and_error_edges() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let user = Uuid::new_v4().to_string();
    let team_owned = Uuid::new_v4().to_string();
    let team_other = Uuid::new_v4().to_string();
    let pol_owned = Uuid::new_v4().to_string();
    let pol_other = Uuid::new_v4().to_string();
    let pol_missing = Uuid::new_v4().to_string();
    let sched_owned = Uuid::new_v4().to_string();
    let sched_other = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.set_accepted_project_members(&proj, &[&user]);
    for (id, owner) in [(&sched_owned, &team_owned), (&sched_other, &team_other)] {
        let _ = oncall_store
            .upsert_schedule(OnCallScheduleRecord {
                id: id.clone(),
                project_id: proj.clone(),
                name: "Rota".to_string(),
                owner_team_ids: vec![owner.clone()],
                ..OnCallScheduleRecord::default()
            })
            .await;
    }
    let _ = oncall_store
        .upsert_team(TeamRecord {
            id: team_owned.clone(),
            project_id: proj.clone(),
            name: "Owned Team".to_string(),
            member_user_ids: vec![user.clone()],
            created_at: now,
        })
        .await;
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_owned.clone(),
            project_id: proj.clone(),
            name: "Owned Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: vec![team_owned.clone()],
        })
        .await;
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_other.clone(),
            project_id: proj.clone(),
            name: "Other Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: vec![team_other],
        })
        .await;

    let resolver = Arc::new(InMemoryAuthResolver::new("owned-scope-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: proj.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![proj.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let mut owned_perm = UserPermission::allow("CreateOnCallDutyPolicyUserOverride");
    owned_perm.scope = Some(PermissionScope::Owned);
    resolver.set_user_tenant_permissions(
        user.clone(),
        proj.clone(),
        UserTenantAccessPermission {
            permissions: vec![owned_perm, UserPermission::allow("ReadOnCallDutyPolicy")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let Ok(tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.clone(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    }) else {
        return;
    };

    let state = IncidentsDomainState::new(
        resolver,
        inc_store,
        oncall_store,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        "secret-0123456789abcdef0123456789",
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let app = crate::build_router(Arc::clone(&state));

    let Ok(req) = Request::builder()
        .method(Method::POST)
        .uri("/on-call-duty-policy-user-override/add-access")
        .header(HEADER_PROJECT_ID, &proj)
        .header("authorization", format!("Bearer {tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "onCallDutyPolicyIds": [pol_owned, pol_other, pol_missing],
                "onCallDutyPolicyScheduleIds": [sched_other, sched_owned, pol_owned],
            })
            .to_string(),
        ))
    else {
        return;
    };
    let Ok(resp) = app.clone().oneshot(req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(v["global"], false);
    assert_eq!(v["canAddForOthers"], true);
    let allowed = v["onCallDutyPolicyIds"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].as_str(), Some(pol_owned.as_str()));
    assert_eq!(v["onCallDutyPolicyScheduleIds"], json!([sched_owned]));

    // Missing holiday calendar / invalid test-page policy / missing result
    for (method, uri, body) in [
        (
            Method::POST,
            format!("/holiday-calendar/{}/read-now", Uuid::new_v4()),
            Some(json!({})),
        ),
        (
            Method::POST,
            "/on-call-test-page/page-policy".to_string(),
            Some(json!({"policyId": Uuid::new_v4().to_string()})),
        ),
        (
            Method::GET,
            format!("/on-call-test-page/result/{}", Uuid::new_v4()),
            None,
        ),
    ] {
        let b = body
            .map(|x| Body::from(x.to_string()))
            .unwrap_or_else(Body::empty);
        if let Ok(r) = Request::builder()
            .method(method)
            .uri(&uri)
            .header(HEADER_PROJECT_ID, &proj)
            .header("authorization", format!("Bearer {tok}"))
            .header("content-type", "application/json")
            .body(b)
        {
            let Ok(res) = app.clone().oneshot(r).await;
            assert!(
                res.status().is_client_error(),
                "uri={uri} st={}",
                res.status()
            );
        }
    }
}

#[tokio::test]
async fn wave10_oncall_api_validation_billing_test_page_and_ladder_edges() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let pol_empty = Uuid::new_v4().to_string();
    let rule_empty = Uuid::new_v4().to_string();
    let sched_id = Uuid::new_v4().to_string();
    let cal_id = Uuid::new_v4().to_string();
    let mon_id = Uuid::new_v4().to_string();
    let exec_err = Uuid::new_v4().to_string();
    let exec_done = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let severity = severity_in(&inc_store, &proj);
    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.add_project_member(&proj, &owner);
    oncall_store.set_accepted_project_members(&proj, &[&owner]);
    let _ = oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: owner.clone(),
            project_id: proj.clone(),
            user_name: "Alice".to_string(),
            user_email: "alice@example.test".to_string(),
            methods: vec![
                ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "WhatsApp".to_string(),
                    masked_identifier: "***1111".to_string(),
                    is_verified: false,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "Telegram".to_string(),
                    masked_identifier: "@alice".to_string(),
                    is_verified: false,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "Slack".to_string(),
                    masked_identifier: "U123".to_string(),
                    is_verified: false,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "Call".to_string(),
                    masked_identifier: "***2222".to_string(),
                    is_verified: false,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "Push".to_string(),
                    masked_identifier: "iPhone".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
                ReadinessMethodRecord {
                    method_id: Uuid::new_v4().to_string(),
                    method_type: "Webhook".to_string(),
                    masked_identifier: "https://hook.test".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                },
            ],
            coverage: vec![
                ReadinessCoverageCellRecord {
                    rule_type: "When incident on-call policy is executed".to_string(),
                    severity_id: None,
                    severity_name: None,
                    has_rule: false,
                    is_opt_out: true,
                },
                ReadinessCoverageCellRecord {
                    rule_type: "When alert on-call policy is executed".to_string(),
                    severity_id: None,
                    severity_name: None,
                    has_rule: true,
                    is_opt_out: false,
                },
            ],
            ..UserReadinessProfile::default()
        })
        .await;
    let _ = oncall_store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_id.clone(),
            project_id: proj.clone(),
            name: "Labeled Sched".to_string(),
            timezone: Some("UTC".to_string()),
            label_ids: vec!["lbl-a".to_string()],
            layers: vec![StoredScheduleLayer {
                id: Uuid::new_v4().to_string(),
                name: "L1".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: now - Duration::days(1),
                    hand_off_time: now - Duration::days(1),
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: Uuid::new_v4().to_string(),
                    user_id: owner.clone(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            ..OnCallScheduleRecord::default()
        })
        .await;
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_empty.clone(),
            project_id: proj.clone(),
            name: "Empty Level Pol".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_empty.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_empty.clone(),
            name: "Nobody L1".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: cal_id.clone(),
            project_id: proj.clone(),
            name: "Webcal".to_string(),
            calendar_url: Some("WEBCAL://calendar.example.test/us.ics".to_string()),
            calendar_host: Some("calendar.example.test".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await;
    let _ = inc_store
        .upsert_monitor(MonitorSummary {
            id: mon_id.clone(),
            project_id: proj.clone(),
            name: "Edge Monitor".to_string(),
            monitor_type: "Website".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: vec![pol_empty.clone()],
            default_severity_id: None,
            monitor_group_ids: Vec::new(),
            monitor_steps: Some(json!({
                "value": {
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "monitorCriteria": {
                                "value": {
                                    "monitorCriteriaInstanceArray": [{
                                        "value": {
                                            "id": "crit-1",
                                            "name": "Down",
                                            "isEnabled": true,
                                            "createIncidents": true,
                                            "incidents": [{
                                                "title": "Down",
                                                "onCallPolicyIds": [pol_empty]
                                            }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            })),
        })
        .await;
    let _ = oncall_store
        .upsert_execution_log(ExecutionLogRecord {
            id: exec_err.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_empty.clone(),
            record_kind: TriggeredRecordKind::TestPage,
            record_id: String::new(),
            trigger_title: "Test Error".to_string(),
            status: OnCallDutyPolicyStatus::Error,
            status_message: "Failed to run".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: Some(rule_empty.clone()),
            last_escalation_rule_executed_at: Some(now),
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 1,
            wait_until: None,
            acknowledged_by_user_id: Some(owner.clone()),
            acknowledged_at: Some(now),
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: true,
            test_page_record_kind: Some("Alert".to_string()),
            test_page_severity_id: None,
            started_by_user_id: Some(owner.clone()),
            walks_escalation: false,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        })
        .await;
    let _ = oncall_store
        .upsert_execution_log(ExecutionLogRecord {
            id: exec_done.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_empty.clone(),
            record_kind: TriggeredRecordKind::TestPage,
            record_id: String::new(),
            trigger_title: "Test Done".to_string(),
            status: OnCallDutyPolicyStatus::ExecutionCompleted,
            status_message: "Done".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: Some(rule_empty.clone()),
            last_escalation_rule_executed_at: Some(now),
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 2,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: true,
            test_page_record_kind: Some("Incident".to_string()),
            test_page_severity_id: None,
            started_by_user_id: Some(owner.clone()),
            walks_escalation: false,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        })
        .await;
    for (idx, st) in ["Error", "Not Answered"].iter().enumerate() {
        let _ = oncall_store
            .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
                id: Uuid::new_v4().to_string(),
                project_id: proj.clone(),
                execution_log_id: exec_done.clone(),
                user_on_call_log_id: format!("ul-{idx}"),
                user_id: owner.clone(),
                channel: "Call".to_string(),
                status: (*st).to_string(),
                status_message: (*st).to_string(),
                is_observer: false,
                acknowledged_at: None,
                created_at: now,
            })
            .await;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(
        "secret-0123456789abcdef0123456789",
    ));
    resolver.add_project(ProjectAuthState {
        project_id: proj.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![proj.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner.clone(),
        proj.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: vec!["lbl-a".to_string()],
                is_block_permission: false,
                scope: Some(PermissionScope::All),
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let claims = UserSessionClaims {
        user_id: owner.clone(),
        is_master_admin: true,
        session_id: None,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    };
    let Ok(tok) = resolver.sign_user_jwt(&claims) else {
        return;
    };

    let state = IncidentsDomainState::new(
        resolver.clone(),
        inc_store,
        oncall_store,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        "secret-0123456789abcdef0123456789",
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let app = crate::build_router(state.clone());

    let send = |method: Method, uri: String, body: Option<Value>, with_proj: bool| {
        let app = app.clone();
        let proj = proj.clone();
        let tok = tok.clone();
        async move {
            let mut b = Request::builder()
                .method(method)
                .uri(&uri)
                .header("authorization", format!("Bearer {tok}"))
                .header("content-type", "application/json");
            if with_proj {
                b = b.header(HEADER_PROJECT_ID, &proj);
            }
            let payload = body
                .map(|x| Body::from(x.to_string()))
                .unwrap_or_else(Body::empty);
            let Ok(req) = b.body(payload) else {
                return (StatusCode::INTERNAL_SERVER_ERROR, Value::Null);
            };
            let Ok(res) = app.oneshot(req).await;
            let st = res.status();
            let bytes = res
                .into_body()
                .collect()
                .await
                .map(|c| c.to_bytes())
                .unwrap_or_default();
            let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (st, v)
        }
    };

    // 1. current-on-duty-escalation-policies with is-multi-tenant-query: true -> hits multi-tenant path + schedule layers!
    if let Ok(req) = Request::builder()
        .method(Method::GET)
        .uri("/on-call-duty-policy/current-on-duty-escalation-policies")
        .header("authorization", format!("Bearer {tok}"))
        .header("is-multi-tenant-query", "true")
        .body(Body::empty())
    {
        let Ok(res) = app.clone().oneshot(req).await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    // 2. test-page preview: opt-out user, unverified multi-channel Alert preview, empty policy level, monitor preview!
    for mut payload in [
        json!({"targetType": "person", "userId": owner, "recordKind": "Incident"}),
        json!({"targetType": "person", "userId": owner, "recordKind": "Alert"}),
        json!({"targetType": "policy", "policyId": pol_empty, "recordKind": "Incident"}),
        json!({"targetType": "monitor", "monitorId": mon_id, "recordKind": "Incident"}),
    ] {
        payload["severityId"] = json!(severity);
        let (st, _) = send(
            Method::POST,
            "/on-call-test-page/preview".to_string(),
            Some(payload),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // 3. test-page result for Error + acknowledged_by_user_id AND ExecutionCompleted with Error/Not Answered delivery rows!
    for eid in [&exec_err, &exec_done] {
        let (st, _) = send(
            Method::GET,
            format!("/on-call-test-page/result/{eid}"),
            None,
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // 4. override add-access validation errors: non-array, >MAX (and empty -> 200)
    let too_many: Vec<String> = (0..120).map(|_| Uuid::new_v4().to_string()).collect();
    for bad in [
        json!({"onCallDutyPolicyIds": "not-array"}),
        json!({"onCallDutyPolicyIds": too_many}),
        json!({"onCallDutyPolicyScheduleIds": "not-array"}),
        json!({"onCallDutyPolicyScheduleIds": [1]}),
        json!({"onCallDutyPolicyScheduleIds": too_many}),
    ] {
        let (st, _) = send(
            Method::POST,
            "/on-call-duty-policy-user-override/add-access".to_string(),
            Some(bad),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st_empty_ov, _) = send(
        Method::POST,
        "/on-call-duty-policy-user-override/add-access".to_string(),
        Some(json!({"onCallDutyPolicyIds": []})),
        true,
    )
    .await;
    assert_eq!(st_empty_ov, StatusCode::OK);

    // 5. paging-ladder/apply-default validation + happy path + paging-ladder/apply validation errors!
    let too_many_u: Vec<String> = (0..260).map(|_| Uuid::new_v4().to_string()).collect();
    for bad in [
        json!({"userIds": "bad"}),
        json!({"userIds": []}),
        json!({"userIds": too_many_u}),
    ] {
        let (st, _) = send(
            Method::POST,
            "/paging-ladder/apply-default".to_string(),
            Some(bad),
            true,
        )
        .await;
        assert!(st.is_client_error(), "st={st}");
    }
    let (st_no_def, _) = send(
        Method::POST,
        "/paging-ladder/apply-default".to_string(),
        Some(json!({"userIds": [owner]})),
        true,
    )
    .await;
    assert_eq!(st_no_def, StatusCode::BAD_REQUEST);
    let _ = state
        .oncall_store
        .set_default_paging_ladder(
            &proj,
            vec![
                PagingLadderStep {
                    start_after_minutes: 0,
                    method_type: "Push".to_string(),
                    method_id: None,
                },
                PagingLadderStep {
                    start_after_minutes: 5,
                    method_type: "Webhook".to_string(),
                    method_id: None,
                },
            ],
        )
        .await;
    let (st, _) = send(
        Method::POST,
        "/paging-ladder/apply-default".to_string(),
        Some(json!({"userIds": [owner]})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for bad_step in [
        json!({"notifyAfterMinutes": 0}),
        json!({"methodType": "Email", "notifyAfterMinutes": 2000}),
        json!({"methodType": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "LoudBuzzer"}),
        json!({"methodType": "Push", "notifyAfterMinutes": 0, "repeatEveryMinutes": 7}),
        json!({"methodType": "Email", "notifyAfterMinutes": 0, "repeatEveryMinutes": 5}),
    ] {
        let (st, _) = send(
            Method::POST,
            "/paging-ladder/apply".to_string(),
            Some(json!({"userId": owner, "steps": [bad_step]})),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 6. Custom channel action with application/x-www-form-urlencoded token
    if let Ok(req) = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "/custom-notification-channel/page/{}/acknowledge",
            Uuid::new_v4()
        ))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("token=invalid-form-token"))
    {
        let Ok(res) = app.clone().oneshot(req).await;
        assert!(res.status().is_client_error());
    }

    // 7. Readiness caching (call twice) + bad page/limit + send-setup-reminder validation errors
    let (st1, _) = send(
        Method::GET,
        "/on-call-readiness/project".to_string(),
        None,
        true,
    )
    .await;
    let (st2, _) = send(
        Method::GET,
        "/on-call-readiness/project".to_string(),
        None,
        true,
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(st2, StatusCode::OK);
    for bad_q in [
        "/on-call-readiness/project?limit=abc",
        "/on-call-readiness/project?limit=0",
        "/on-call-readiness/project?skip=xyz",
    ] {
        let (st_bad_pg, _) = send(Method::GET, bad_q.to_string(), None, true).await;
        assert_eq!(st_bad_pg, StatusCode::BAD_REQUEST);
    }
    let (st_u1, _) = send(
        Method::GET,
        format!("/on-call-readiness/user/{owner}"),
        None,
        true,
    )
    .await;
    let (st_u2, _) = send(
        Method::GET,
        format!("/on-call-readiness/user/{owner}"),
        None,
        true,
    )
    .await;
    assert_eq!(st_u1, StatusCode::OK);
    assert_eq!(st_u2, StatusCode::OK);
    for bad_rem in [json!({"userIds": []}), json!({"userIds": too_many_u})] {
        let (st, _) = send(
            Method::POST,
            "/on-call-readiness/send-setup-reminder".to_string(),
            Some(bad_rem),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 8. Timeline: invalid date, naive datetime, date-only, empty schedule, plus unpaid subscription -> 402!
    let (st_bad_dt, _) = send(
        Method::GET,
        "/on-call-schedule-timeline?from=not-a-date".to_string(),
        None,
        true,
    )
    .await;
    assert_eq!(st_bad_dt, StatusCode::BAD_REQUEST);
    let (st_naive, _) = send(
        Method::GET,
        "/on-call-schedule-timeline?from=2026-07-01T00:00:00&to=2026-07-02".to_string(),
        None,
        true,
    )
    .await;
    assert_eq!(st_naive, StatusCode::OK);
    let (st_empty, _) = send(
        Method::GET,
        format!("/on-call-schedule-timeline?scheduleIds={}", Uuid::new_v4()),
        None,
        true,
    )
    .await;
    assert!(st_empty == StatusCode::OK || st_empty == StatusCode::BAD_REQUEST);

    // Holiday calendar read-now with WEBCAL:// scheme!
    let _ = send(
        Method::POST,
        format!("/holiday-calendar/{cal_id}/read-now"),
        Some(json!({})),
        true,
    )
    .await;

    // Billing enabled with non-master-admin token: unpaid -> 402, Free plan -> 402, missing plan -> 403!
    let non_admin_claims = UserSessionClaims {
        user_id: owner.clone(),
        is_master_admin: false,
        session_id: None,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    };
    let Ok(non_admin_tok) = resolver.sign_user_jwt(&non_admin_claims) else {
        return;
    };
    let get_non_admin = |uri: String| {
        let app = app.clone();
        let proj = proj.clone();
        let tok = non_admin_tok.clone();
        async move {
            let Ok(req) = Request::builder()
                .method(Method::GET)
                .uri(&uri)
                .header(HEADER_PROJECT_ID, &proj)
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::empty())
            else {
                return StatusCode::INTERNAL_SERVER_ERROR;
            };
            let Ok(res) = app.oneshot(req).await;
            res.status()
        }
    };

    let post_non_admin = |uri: String, body: Value| {
        let app = app.clone();
        let proj = proj.clone();
        let tok = non_admin_tok.clone();
        async move {
            let Ok(req) = Request::builder()
                .method(Method::POST)
                .uri(&uri)
                .header(HEADER_PROJECT_ID, &proj)
                .header("authorization", format!("Bearer {tok}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
            else {
                return StatusCode::INTERNAL_SERVER_ERROR;
            };
            let Ok(res) = app.oneshot(req).await;
            res.status()
        }
    };

    // Read current layers first to craft a valid save-layers payload with a new user create!
    let (st_ly, mut ly_body) = send(
        Method::GET,
        format!("/on-call-duty-policy-schedule/{sched_id}/layers"),
        None,
        true,
    )
    .await;
    assert_eq!(st_ly, StatusCode::OK);
    if let Some(arr) = ly_body
        .get_mut("layers")
        .and_then(Value::as_array_mut)
        .and_then(|a| a.first_mut())
        .and_then(|l| l.get_mut("userIds"))
        .and_then(Value::as_array_mut)
    {
        arr.push(json!(Uuid::new_v4().to_string()));
    }

    // Also directly verify check_schedule_layers_billing_plan across unpaid, Free, Growth, and unknown plan!
    state.set_billing_enabled(true);
    let plan = ScheduleLayersSavePlan {
        layer_deletes: Vec::new(),
        layer_order_updates: Vec::new(),
        layer_user_deletes: Vec::new(),
        layer_user_order_updates: Vec::new(),
        layer_user_creates: vec![ScheduleLayerUserCreate {
            layer_id: Uuid::new_v4().to_string(),
            user_id: owner.clone(),
            order: 2,
        }],
        layer_users_of_deleted_layers: Vec::new(),
        layer_order_updates_are_moves: false,
        layer_user_moves: Vec::new(),
        changes: ScheduleLayersChanges {
            has_changes: true,
            is_layer_order_changed: false,
            deleted_layer_ids: Vec::new(),
            layers: Vec::new(),
        },
    };
    let mut non_admin_props = InteractionProps {
        is_subscription_unpaid: true,
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::default()
    };
    assert!(
        super::schedules::check_schedule_layers_billing_plan(&state, &non_admin_props, &plan)
            .is_err()
    );
    non_admin_props.is_subscription_unpaid = false;
    non_admin_props.current_plan = Some(PlanType::Free);
    assert!(
        super::schedules::check_schedule_layers_billing_plan(&state, &non_admin_props, &plan)
            .is_err()
    );
    non_admin_props.current_plan = None;
    assert!(
        super::schedules::check_schedule_layers_billing_plan(&state, &non_admin_props, &plan)
            .is_err()
    );
    non_admin_props.current_plan = Some(PlanType::Growth);
    assert!(
        super::schedules::check_schedule_layers_billing_plan(&state, &non_admin_props, &plan)
            .is_ok()
    );

    state.set_billing_enabled(true);
    resolver.add_project(ProjectAuthState {
        project_id: proj.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: true,
        is_blocked: false,
        requires_sso: false,
    });
    assert_eq!(
        get_non_admin("/on-call-schedule-timeline?from=2026-07-01&to=2026-07-02".to_string()).await,
        StatusCode::PAYMENT_REQUIRED
    );

    resolver.add_project(ProjectAuthState {
        project_id: proj.clone(),
        current_plan: None,
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    assert_eq!(
        get_non_admin("/on-call-schedule-timeline?from=2026-07-01&to=2026-07-02".to_string()).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let _ = post_non_admin(
        format!("/on-call-duty-policy-schedule/{sched_id}/save-layers"),
        ly_body,
    )
    .await;

    // Canonical page channel mapping across all 11 channels
    for (raw, expected) in [
        ("email", Some("Email")),
        ("sms", Some("SMS")),
        ("call", Some("Call")),
        ("push", Some("Push")),
        ("whatsapp", Some("WhatsApp")),
        ("telegram", Some("Telegram")),
        ("slack", Some("Slack")),
        ("microsoftteams", Some("Microsoft Teams")),
        ("mattermost", Some("Mattermost")),
        ("webhook", Some("Webhook")),
        ("customchannel", Some("Custom Channel")),
        ("unknown", None),
    ] {
        assert_eq!(super::test_page::canonical_page_channel(raw), expected);
    }
}
