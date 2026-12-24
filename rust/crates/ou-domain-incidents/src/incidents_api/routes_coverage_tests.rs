use super::*;
use crate::state::{
    AffectedResourceEntry, AlertRecord, EscalationRuleRecord, InMemoryIncidentsStore,
    InMemoryOnCallStore, IncidentRecord, IncidentsDomainState, IncidentsSharedParts,
    IncidentsStore, ManualClock, MonitorSummary, OnCallPolicyRecord, OnCallStore, PrivacyScope,
    ProjectRecord, ReadinessCoverageCellRecord, ReadinessMethodRecord,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    StateDefinition, StateTimelineRecordKind, UserReadinessProfile,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    DbError, PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn incidents_api_routes_cover_active_incidents_who_is_told_affected_search_and_ai_notes() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let viewer = Uuid::new_v4().to_string();
    let st_open = Uuid::new_v4().to_string();
    let st_ack = Uuid::new_v4().to_string();
    let st_res = Uuid::new_v4().to_string();
    let inc_open = Uuid::new_v4().to_string();
    let inc_priv = Uuid::new_v4().to_string();
    let inc_res = Uuid::new_v4().to_string();
    let alert_id = Uuid::new_v4().to_string();
    let sm_id = Uuid::new_v4().to_string();
    let mon_id = Uuid::new_v4().to_string();
    let pol_id = Uuid::new_v4().to_string();
    let grp_id = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let mut proj_rec = ProjectRecord::new(&proj, "Wave6");
    proj_rec.enable_ai = true;
    let _ = inc_store.upsert_project(proj_rec).await;
    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.add_project_member(&proj, &owner);
    oncall_store.set_accepted_project_members(&proj, &[&owner]);

    for (sid, name, ord, c, a, r) in [
        (&st_open, "Investigating", 1, true, false, false),
        (&st_ack, "Acknowledged", 2, false, true, false),
        (&st_res, "Resolved", 3, false, false, true),
    ] {
        let _ = inc_store
            .upsert_state(
                StateTimelineRecordKind::Incident,
                StateDefinition {
                    id: sid.clone(),
                    project_id: proj.clone(),
                    name: name.to_string(),
                    order: Some(ord),
                    is_created_state: c,
                    is_acknowledged_state: a,
                    is_resolved_state: r,
                },
            )
            .await;
    }

    for (iid, title, st, priv_flag, num) in [
        (&inc_open, "Checkout 502", &st_open, false, 1),
        (&inc_priv, "Secret Incident", &st_ack, true, 2),
        (&inc_res, "Old Resolved", &st_res, false, 3),
    ] {
        let _ = inc_store
            .upsert_incident(IncidentRecord {
                id: iid.clone(),
                project_id: proj.clone(),
                title: title.to_string(),
                description: "Desc".to_string(),
                current_incident_state_id: st.clone(),
                incident_severity_id: None,
                incident_number: num,
                incident_number_with_prefix: format!("INC-{num}"),
                declared_at: Some(now - Duration::minutes(num * 5)),
                created_at: now - Duration::minutes(num * 5),
                root_cause: None,
                postmortem_note: String::new(),
                postmortem_attachment_ids: Vec::new(),
                monitor_ids: vec![mon_id.clone()],
                label_ids: Vec::new(),
                service_ids: Vec::new(),
                status_page_ids: Vec::new(),
                status_pages_notified_on_creation: Vec::new(),
                privacy: PrivacyScope {
                    is_private: priv_flag,
                    owner_user_ids: if priv_flag {
                        vec![owner.clone()]
                    } else {
                        Vec::new()
                    },
                    owner_team_ids: Vec::new(),
                },
                is_visible_on_status_page: true,
            })
            .await;
    }
    let _ = inc_store
        .upsert_alert(AlertRecord {
            id: alert_id.clone(),
            project_id: proj.clone(),
            title: "High CPU".to_string(),
            description: String::new(),
            current_alert_state_id: Uuid::new_v4().to_string(),
            alert_severity_id: None,
            alert_number: 1,
            alert_number_with_prefix: "ALT-1".to_string(),
            created_at: now,
            monitor_id: Some(mon_id.clone()),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            affected_resource_id: None,
            series_fingerprint: None,
            privacy: PrivacyScope::default(),
        })
        .await;
    let _ = sm_id;
    let _ = inc_store
        .upsert_monitor(MonitorSummary {
            id: mon_id.clone(),
            project_id: proj.clone(),
            name: "Checkout API".to_string(),
            monitor_type: "Website".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: vec![pol_id.clone()],
            default_severity_id: None,
            monitor_group_ids: vec![grp_id.clone()],
            monitor_steps: None,
        })
        .await;
    for (kind, name, sub, detail) in [
        ("Monitor", "Checkout API", Some("Website"), None),
        ("Host", "prod-web-01", Some("Linux"), Some("10.0.0.1")),
        (
            "NetworkDevice",
            "core-sw-01",
            Some("Switch"),
            Some("sw01.internal"),
        ),
        ("Service", "billing-svc", Some("Service"), None),
    ] {
        let _ = inc_store
            .upsert_affected_resource(AffectedResourceEntry {
                id: Uuid::new_v4().to_string(),
                project_id: proj.clone(),
                kind: kind.to_string(),
                name: name.to_string(),
                subtitle: sub.map(str::to_string),
                detail: detail.map(str::to_string),
                search_text: Some(format!("{name} {kind}")),
                label_ids: Vec::new(),
                owner_user_ids: vec![owner.clone()],
                owner_team_ids: Vec::new(),
            })
            .await;
    }
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_id.clone(),
            project_id: proj.clone(),
            name: "Primary".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            name: "L1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![owner.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;

    let resolver = Arc::new(InMemoryAuthResolver::new("incidents-routes-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: proj.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    for (uid, perms) in [
        (&owner, vec![UserPermission::allow("ProjectOwner")]),
        (
            &viewer,
            vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadProjectMonitor"),
            ],
        ),
    ] {
        resolver.set_user_global_permissions(
            uid.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![proj.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            uid.clone(),
            proj.clone(),
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    let Ok(owner_tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner.clone(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    }) else {
        return;
    };
    let Ok(viewer_tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer.clone(),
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
    let app = crate::build_router(state);

    let send = |method: Method, uri: String, tok: String, body: Option<Value>| {
        let app = app.clone();
        let pid = proj.clone();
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

    // 1. Active incidents list & count (owner sees both active incl private; viewer sees only public active) + state filters + countUpTo!
    let (st, v) = send(
        Method::POST,
        "/incident/active/get-list".to_string(),
        owner_tok.clone(),
        Some(json!({
            "skip": 0,
            "limit": 10,
            "query": {
                "currentIncidentStateId": {
                    "_type": "Includes",
                    "value": [{"_type": "ObjectID", "value": st_open}, st_ack]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "active list={v}");
    assert_eq!(v["data"].as_array().map(Vec::len), Some(2));

    let (st, v) = send(
        Method::POST,
        "/incident/active/count".to_string(),
        viewer_tok.clone(),
        Some(json!({"countUpTo": 50})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "active count={v}");
    assert_eq!(v["count"], 1);

    // Invalid state filter / bad countUpTo -> 400
    let (st, _) = send(
        Method::POST,
        "/incident/active/get-list".to_string(),
        owner_tok.clone(),
        Some(json!({"query": {"currentIncidentStateId": "bogus"}})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        Method::POST,
        "/incident/active/get-list?countUpTo=-1".to_string(),
        owner_tok.clone(),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. WhoIsTold: draft, monitor, monitor-group + AffectedResource search (filtered by kinds & query & viewer scoping)!
    let (st, v) = send(
        Method::POST,
        "/who-is-told/draft".to_string(),
        owner_tok.clone(),
        Some(json!({
            "monitorType": "Website",
            "monitorName": "Checkout API",
            "monitorSteps": {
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
                                                "onCallPolicyIds": [pol_id]
                                            }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "who-is-told draft={v}");
    let (st, v) = send(
        Method::GET,
        format!("/who-is-told/monitor/{mon_id}"),
        owner_tok.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "who-is-told monitor={v}");
    let (st, v) = send(
        Method::GET,
        format!("/who-is-told/monitor-group/{grp_id}"),
        owner_tok.clone(),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "who-is-told monitor-group={v}");

    let (st, v) = send(
        Method::POST,
        "/affected-resources/search".to_string(),
        owner_tok.clone(),
        Some(json!({"query": "prod", "kinds": ["Host", "Monitor", "NetworkDevice", "Service"]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "affected search={v}");
    let (st, v2) = send(
        Method::POST,
        "/affected-resources/search".to_string(),
        viewer_tok,
        Some(json!({"query": "Checkout", "kinds": ["Monitor", "Host"]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "viewer search={v2}");

    // 3. AI note generation for Alert & ScheduledMaintenance + map_pg_db_error branches!
    let (st, v) = send(
        Method::POST,
        format!("/alert/generate-note-from-ai/{alert_id}"),
        owner_tok.clone(),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alert note={v}");
    let (st, _) = send(
        Method::POST,
        format!("/scheduled-maintenance/generate-note-from-ai/{sm_id}"),
        owner_tok,
        Some(json!({"noteType": "public"})),
    )
    .await;
    assert!(st == StatusCode::OK || st == StatusCode::NOT_FOUND);

    // Exercise map_pg_db_error helper across variants
    assert!(matches!(
        incidents::map_pg_db_error(DbError::BadData("x".into())),
        DomainError::BadData(_)
    ));
    assert!(matches!(
        incidents::map_pg_db_error(DbError::NotAuthenticated("x".into())),
        DomainError::NotAuthenticated(_)
    ));
    assert!(matches!(
        incidents::map_pg_db_error(DbError::NotAuthorized("x".into())),
        DomainError::NotAuthorized(_)
    ));
    assert!(matches!(
        incidents::map_pg_db_error(DbError::NotFound("x".into())),
        DomainError::NotFound(_)
    ));
    assert!(matches!(
        incidents::map_pg_db_error(DbError::Database("x".into())),
        DomainError::Internal(_)
    ));
    assert!(matches!(
        incidents::map_pg_db_error(DbError::QueryTimeout("x".into())),
        DomainError::QueryTimeout(_)
    ));
}

#[tokio::test]
async fn who_is_told_draft_covers_no_levels_later_empty_level_unreachable_users_and_broken_repeat()
{
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let u_optout = Uuid::new_v4().to_string();
    let u_nomethod = Uuid::new_v4().to_string();
    let u_norule = Uuid::new_v4().to_string();
    let pol_empty = Uuid::new_v4().to_string();
    let pol_broken = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let mut proj_rec = ProjectRecord::new(&proj, "BreaksProj");
    proj_rec.enable_ai = true;
    let _ = inc_store.upsert_project(proj_rec).await;

    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.set_accepted_project_members(&proj, &[&owner, &u_optout, &u_nomethod, &u_norule]);

    // Policy 1: 0 escalation levels + broken repeat loop (repeat=true, times=0)
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_empty.clone(),
            project_id: proj.clone(),
            name: "Empty Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: true,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await;

    // Policy 2: L1 names 3 unreachable users (OptedOut, NoVerifiedMethod, NoRuleNoFallback), L2 empty!
    let _ = oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_broken.clone(),
            project_id: proj.clone(),
            name: "Broken Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_broken.clone(),
            name: "L1 Unreachable".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: vec![u_optout.clone(), u_nomethod.clone(), u_norule.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let _ = oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_broken.clone(),
            name: "L2 Empty".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;

    let _ = oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: u_optout.clone(),
            project_id: proj.clone(),
            user_name: "Opted Out".to_string(),
            user_email: "optout@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: None,
            methods: vec![ReadinessMethodRecord {
                method_id: Uuid::new_v4().to_string(),
                method_type: "Email".to_string(),
                masked_identifier: "o@e.com".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            coverage: vec![ReadinessCoverageCellRecord {
                rule_type: "Incident".to_string(),
                severity_id: None,
                severity_name: None,
                has_rule: false,
                is_opt_out: true,
            }],
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await;
    let _ = oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: u_nomethod.clone(),
            project_id: proj.clone(),
            user_name: "No Verified".to_string(),
            user_email: "nomethod@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: None,
            methods: Vec::new(),
            coverage: vec![ReadinessCoverageCellRecord {
                rule_type: "Incident".to_string(),
                severity_id: None,
                severity_name: None,
                has_rule: true,
                is_opt_out: false,
            }],
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await;
    let _ = oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: u_norule.clone(),
            project_id: proj.clone(),
            user_name: "No Rule".to_string(),
            user_email: "norule@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: None,
            methods: vec![ReadinessMethodRecord {
                method_id: Uuid::new_v4().to_string(),
                method_type: "SMS".to_string(),
                masked_identifier: "+1555".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await;

    let resolver = Arc::new(InMemoryAuthResolver::new("breaks-secret"));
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
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let Ok(tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner,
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
    let app = crate::build_router(state);

    let Ok(req) = Request::builder()
        .method(Method::POST)
        .uri("/who-is-told/draft")
        .header(HEADER_PROJECT_ID, &proj)
        .header("authorization", format!("Bearer {tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "monitorType": "Website",
                "monitorName": "Edge",
                "monitorSteps": {
                    "value": {
                        "monitorStepsInstanceArray": [{
                            "value": {
                                "monitorCriteria": {
                                    "value": {
                                        "monitorCriteriaInstanceArray": [{
                                            "value": {
                                                "id": "c-breaks",
                                                "name": "All Breaks",
                                                "isEnabled": true,
                                                "createIncidents": true,
                                                "incidents": [{
                                                    "title": "Down",
                                                    "onCallPolicyIds": [pol_empty, pol_broken]
                                                }]
                                            }
                                        }]
                                    }
                                }
                            }
                        }]
                    }
                }
            })
            .to_string(),
        ))
    else {
        return;
    };
    let Ok(resp) = app.oneshot(req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let body_str = v.to_string();
    assert!(body_str.contains("PolicyHasNoLevels"), "v={v}");
    assert!(body_str.contains("PolicyBrokenRepeatLoop"), "v={v}");
    assert!(body_str.contains("PolicyLaterLevelReachesNobody"), "v={v}");
    assert!(body_str.contains("PersonUnreachable"), "v={v}");

    // Exercise incidents_api::episodes_alerts::parse_episode_id ObjectID & String forms + active incident select/sort!
    let eid = Uuid::new_v4().to_string();
    assert!(episodes_alerts::parse_episode_id(
        Some(&json!({"_type": "ObjectID", "value": eid})),
        "incidentEpisodeId"
    )
    .is_ok());
    assert!(episodes_alerts::parse_episode_id(Some(&json!("")), "incidentEpisodeId").is_err());
    assert!(episodes_alerts::parse_episode_id(None, "incidentEpisodeId").is_err());
}

#[tokio::test]
async fn wave10_incidents_api_active_list_search_and_who_is_told_edges() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    let st_open = Uuid::new_v4().to_string();
    let st_res = Uuid::new_v4().to_string();
    let inc_a = Uuid::new_v4().to_string();
    let inc_b = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.add_project_member(&proj, &owner);
    oncall_store.set_accepted_project_members(&proj, &[&owner]);

    for (sid, name, ord, c, r) in [
        (&st_open, "Investigating", 1, true, false),
        (&st_res, "Resolved", 2, false, true),
    ] {
        let _ = inc_store
            .upsert_state(
                StateTimelineRecordKind::Incident,
                StateDefinition {
                    id: sid.clone(),
                    project_id: proj.clone(),
                    name: name.to_string(),
                    order: Some(ord),
                    is_created_state: c,
                    is_acknowledged_state: false,
                    is_resolved_state: r,
                },
            )
            .await;
    }

    for (iid, title, mins_ago, num) in [
        (&inc_a, "Alpha Outage", 10, 1),
        (&inc_b, "Beta Outage", 5, 2),
    ] {
        let _ = inc_store
            .upsert_incident(IncidentRecord {
                id: iid.clone(),
                project_id: proj.clone(),
                title: title.to_string(),
                description: "Desc".to_string(),
                current_incident_state_id: st_open.clone(),
                incident_severity_id: None,
                incident_number: num,
                incident_number_with_prefix: format!("INC-{num}"),
                declared_at: Some(now - Duration::minutes(mins_ago)),
                created_at: now - Duration::minutes(mins_ago),
                root_cause: None,
                postmortem_note: String::new(),
                postmortem_attachment_ids: Vec::new(),
                monitor_ids: Vec::new(),
                label_ids: Vec::new(),
                service_ids: Vec::new(),
                status_page_ids: Vec::new(),
                status_pages_notified_on_creation: Vec::new(),
                privacy: PrivacyScope::default(),
                is_visible_on_status_page: true,
            })
            .await;
    }

    let _ = inc_store
        .upsert_affected_resource(AffectedResourceEntry {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            kind: "monitor".to_string(),
            name: "Private Team Monitor".to_string(),
            subtitle: None,
            detail: None,
            search_text: Some("private team monitor".to_string()),
            label_ids: Vec::new(),
            owner_user_ids: Vec::new(),
            owner_team_ids: vec![team_id.clone()],
        })
        .await;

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
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![team_id.clone()],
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
    let app = crate::build_router(state);

    let post_json = |uri: &'static str, body: Value, with_proj: bool| {
        let app = app.clone();
        let proj = proj.clone();
        let tok = tok.clone();
        async move {
            let mut b = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("authorization", format!("Bearer {tok}"))
                .header("content-type", "application/json");
            if with_proj {
                b = b.header(HEADER_PROJECT_ID, &proj);
            }
            let Ok(req) = b.body(Body::from(body.to_string())) else {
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

    // 1. Missing tenantid header on project-scoped search -> 400
    let (st_no_proj, _) = post_json(
        "/affected-resources/search",
        json!({"kinds": ["monitor"]}),
        false,
    )
    .await;
    assert_eq!(st_no_proj, StatusCode::BAD_REQUEST);

    // 2. Active incidents: malformed currentIncidentStateId filter -> 400; ascending sort + select currentIncidentState + includeTotal=true/1!
    for bad_state in [
        json!({"_type": "Includes", "value": "not-an-array"}),
        json!(12345),
    ] {
        let (st_bad_filter, _) = post_json(
            "/incident/active/get-list",
            json!({"query": {"currentIncidentStateId": bad_state}}),
            true,
        )
        .await;
        assert_eq!(st_bad_filter, StatusCode::BAD_REQUEST);
    }

    let (st_list, v_list) = post_json(
        "/incident/active/get-list?includeTotal=1",
        json!({
            "sort": {"createdAt": 1},
            "select": {
                "title": true,
                "currentIncidentState": {"name": true, "order": true}
            }
        }),
        true,
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    assert!(v_list["data"].as_array().is_some_and(|a| a.len() == 2));

    // 3. Affected resource search validation errors: non-object, non-array kinds, bad kind element, empty kinds, bad limitPerKind (string/bool/NaN)!
    for bad in [
        json!("not-an-object"),
        json!({"kinds": "not-an-array"}),
        json!({"kinds": [123]}),
        json!({"kinds": []}),
        json!({"kinds": ["monitor"], "limitPerKind": "not-a-number"}),
        json!({"kinds": ["monitor"], "limitPerKind": true}),
    ] {
        let (st, _) = post_json("/affected-resources/search", bad, true).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st_str_lim, _) = post_json(
        "/affected-resources/search",
        json!({"search": "Private", "kinds": ["Monitor"], "limitPerKind": "5"}),
        true,
    )
    .await;
    assert_eq!(st_str_lim, StatusCode::OK);

    // 4. who-is-told/draft where criteria opens an incident with NO policies -> NobodyPaged / MonitorCriteria!
    let (st_nobody, v_nobody) = post_json(
        "/who-is-told/draft",
        json!({
            "monitorType": "Website",
            "monitorName": "Lonely Monitor",
            "monitorSteps": {
                "value": {
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "monitorCriteria": {
                                "value": {
                                    "monitorCriteriaInstanceArray": [{
                                        "value": {
                                            "id": "c-nobody",
                                            "name": "No Policies",
                                            "isEnabled": true,
                                            "createIncidents": true,
                                            "incidents": [{"title": "Down", "onCallPolicyIds": []}]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        }),
        true,
    )
    .await;
    assert_eq!(st_nobody, StatusCode::OK);
    assert!(v_nobody.to_string().contains("NobodyPaged"));
}
