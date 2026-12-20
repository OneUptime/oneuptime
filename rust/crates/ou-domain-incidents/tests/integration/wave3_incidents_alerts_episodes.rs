//! Exhaustive Wave 3 tests: State timelines, atomic numbering, SLA computation,
//! episode grouping & private-title HMAC dedup, postmortem CRDT & compaction,
//! public note approval workflow, and all Wave 3 HTTP routes.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    InteractionProps, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::grouping::{
    EpisodeGroupingKey, GroupableRecord, GroupingOutcome, GroupingRule, FITTED_KEY_PREFIX,
};
use ou_domain_incidents::postmortem::{
    create_state_change_feed_items, POSTMORTEM_EDIT_LOG_FOLD_EDITS,
};
use ou_domain_incidents::sla::{
    IncidentSlaEngine, IncidentSlaRecord, IncidentSlaRuleRecord, IncidentSlaStatus,
};
use ou_domain_incidents::state::{
    AffectedResourceEntry, AiActivityLogEntry, AlertRecord, CallSummaryStatus, EpisodeKind,
    EpisodeRecord, FileRecord, IncidentRecord, IncidentVideoCallRecord, IncidentsStore,
    MonitorSummary, NoteKind, NoteRecord, NumberKind, NumberSequenceConfig,
    PostmortemActionItemRecord, PrivacyScope, ProjectRecord, PublicNoteApprovalPolicy,
    PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord, PublicNoteApprovalStatus,
    PublicNoteApprovalStepRecord, StateDefinition, StateTimelineRecordKind, StatusPageSummary,
    WhoWasToldEntry, WriteSource,
};
use ou_domain_incidents::state_timeline::{
    can_access_related_record, decide_state_row_delete, NumberPrefixUtil, StateMoveState,
    StateMoveUtil, StateRowDeleteEffect, StateTransitionRequest, StateTransitionSideEffects,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ_ID: &str = "11111111-1111-4111-8111-111111111111";
const USER_OWNER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const USER_OTHER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const ST_CREATED: &str = "c1111111-1111-4111-8111-111111111111";
const ST_ACK: &str = "c2222222-2222-4222-8222-222222222222";
const ST_RES: &str = "c3333333-3333-4333-8333-333333333333";
const INC_1: &str = "d1111111-1111-4111-8111-111111111111";
const INC_2: &str = "d2222222-2222-4222-8222-222222222222";
const ALERT_1: &str = "e1111111-1111-4111-8111-111111111111";
const EP_1: &str = "f1111111-1111-4111-8111-111111111111";
const ALERT_EP_1: &str = "f2222222-2222-4222-8222-222222222222";
const FILE_1: &str = "a1111111-1111-4111-8111-111111111111";
const NOTE_1: &str = "b1111111-1111-4111-8111-111111111111";
const CALL_1: &str = "91111111-1111-4111-8111-111111111111";
const MON_1: &str = "81111111-1111-4111-8111-111111111111";
const SP_1: &str = "71111111-1111-4111-8111-111111111111";
const SEV_1: &str = "61111111-1111-4111-8111-111111111111";
const ACTION_1: &str = "51111111-1111-4111-8111-111111111111";

fn build_wave3_auth() -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("test-jwt-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJ_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        USER_OWNER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_ID.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        USER_OWNER,
        PROJ_ID,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER_OWNER.to_string(),
        session_id: Some("sess-owner".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    Ok((resolver, owner_jwt))
}

async fn req_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    auth: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(tok) = auth {
        b = b.header("authorization", format!("Bearer {tok}"));
        b = b.header(HEADER_PROJECT_ID, PROJ_ID);
    }
    let req = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(serde_json::to_vec(&v)?))?
    } else {
        b.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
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

fn default_states() -> Vec<StateDefinition> {
    vec![
        StateDefinition {
            id: ST_CREATED.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Investigating".to_string(),
            order: Some(1),
            is_created_state: true,
            is_acknowledged_state: false,
            is_resolved_state: false,
        },
        StateDefinition {
            id: ST_ACK.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Acknowledged".to_string(),
            order: Some(2),
            is_created_state: false,
            is_acknowledged_state: true,
            is_resolved_state: false,
        },
        StateDefinition {
            id: ST_RES.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Resolved".to_string(),
            order: Some(3),
            is_created_state: false,
            is_acknowledged_state: false,
            is_resolved_state: true,
        },
    ]
}

async fn seed_states(
    store: &dyn IncidentsStore,
    kind: StateTimelineRecordKind,
) -> Result<(), Box<dyn std::error::Error>> {
    for st in default_states() {
        store.upsert_state(kind, st).await?;
    }
    Ok(())
}

async fn state_timeline_monotonicity_numbering_privacy_and_deletion_invariants() -> TestResult {
    let states = default_states();
    let s1 = StateMoveState::from(&states[0]);
    let s2 = StateMoveState::from(&states[1]);
    let s3 = StateMoveState::from(&states[2]);

    assert!(StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_CREATED),
        ST_ACK
    ));
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_ACK),
        ST_ACK
    ));
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_RES),
        ST_CREATED
    ));
    assert!(StateMoveUtil::get_move_refusal(
        StateTimelineRecordKind::Incident,
        Some(&s2),
        &s2,
        None,
        false
    )
    .is_some_and(|m| m.contains("cannot be same as previous state")));
    assert!(StateMoveUtil::get_move_refusal(
        StateTimelineRecordKind::Incident,
        Some(&s3),
        &s1,
        None,
        false
    )
    .is_some_and(|m| m.contains("cannot transition to Investigating state from Resolved state")));
    assert!(StateMoveUtil::get_move_refusal(
        StateTimelineRecordKind::Incident,
        Some(&s3),
        &s1,
        None,
        true
    )
    .is_none());
    assert_eq!(
        StateMoveUtil::get_states_to_move_to(&states, Some(ST_CREATED)).len(),
        2
    );

    // Delete decisions.
    assert_eq!(
        decide_state_row_delete(false, false),
        StateRowDeleteEffect::OnlyState
    );
    assert_eq!(
        decide_state_row_delete(false, true),
        StateRowDeleteEffect::NothingMoves
    );
    assert_eq!(
        decide_state_row_delete(true, false),
        StateRowDeleteEffect::PreviousIsCurrentAgain
    );
    assert_eq!(
        decide_state_row_delete(true, true),
        StateRowDeleteEffect::PreviousTakesOver
    );

    // Privacy filter.
    let priv_scope = PrivacyScope {
        is_private: true,
        owner_user_ids: vec![USER_OWNER.to_string()],
        owner_team_ids: Vec::new(),
    };
    let mut owner_props = InteractionProps {
        user_type: UserType::User,
        user_id: Some(USER_OWNER.to_string()),
        tenant_id: Some(PROJ_ID.to_string()),
        ..Default::default()
    };
    owner_props.user_tenant_access_permission.insert(
        PROJ_ID.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let mut member_props = InteractionProps {
        user_type: UserType::User,
        user_id: Some(USER_OTHER.to_string()),
        tenant_id: Some(PROJ_ID.to_string()),
        ..Default::default()
    };
    member_props.user_tenant_access_permission.insert(
        PROJ_ID.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    assert!(can_access_related_record(
        &priv_scope,
        PROJ_ID,
        &owner_props,
        &[]
    ));
    assert!(!can_access_related_record(
        &priv_scope,
        PROJ_ID,
        &member_props,
        &[]
    ));

    // NumberPrefixUtil & atomic numbering.
    assert_eq!(NumberPrefixUtil::format_number(Some("INC-"), 42), "INC-42");
    assert_eq!(NumberPrefixUtil::format_number(None, 7), "#7");
    assert!(NumberPrefixUtil::normalize(Some("INC-"), "Incident Prefix")?.is_some());

    let (resolver, _owner_jwt) = build_wave3_auth()?;
    let (state, inc_store, _oncall, _disp, _tr, clock, _members) =
        ou_domain_incidents::testing::bundle(resolver, "enc-secret");
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("dt")?;
    clock.set(t0);

    let mut proj = ProjectRecord::new(PROJ_ID, "Prod");
    proj.sequences.insert(
        NumberKind::Incident,
        NumberSequenceConfig {
            counter: 0,
            starts_at: Some(100),
            prefix: Some("INC-".to_string()),
        },
    );
    inc_store.upsert_project(proj).await?;
    seed_states(inc_store.as_ref(), StateTimelineRecordKind::Incident).await?;

    let n1 = state
        .timeline_engine
        .take_next_number(PROJ_ID, NumberKind::Incident)
        .await?;
    assert_eq!(n1.counter, 100);
    assert_eq!(n1.number_with_prefix, "INC-100");
    let n2 = state
        .timeline_engine
        .take_next_number(PROJ_ID, NumberKind::Incident)
        .await?;
    assert_eq!(n2.counter, 101);
    assert_eq!(n2.number_with_prefix, "INC-101");

    // Transition Created -> Acknowledged -> Resolved, reject duplicate & backward, allow grouping reopen.
    let root_props = InteractionProps {
        is_root: true,
        ..Default::default()
    };

    let r1 = state
        .timeline_engine
        .transition_state(
            StateTransitionRequest {
                project_id: PROJ_ID.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: INC_1.to_string(),
                target_state_id: ST_CREATED.to_string(),
                starts_at: Some(t0),
                is_grouping_rule_reopen: false,
                side_effects: StateTransitionSideEffects::default(),
            },
            &root_props,
        )
        .await?;
    assert_eq!(r1.state_id, ST_CREATED);

    // Deleting sole remaining row MUST fail!
    assert!(state
        .timeline_engine
        .delete_timeline_row(StateTimelineRecordKind::Incident, INC_1, &r1.id)
        .await
        .is_err());

    clock.advance(Duration::minutes(5));
    let r2 = state
        .timeline_engine
        .transition_state(
            StateTransitionRequest {
                project_id: PROJ_ID.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: INC_1.to_string(),
                target_state_id: ST_ACK.to_string(),
                starts_at: None,
                is_grouping_rule_reopen: false,
                side_effects: StateTransitionSideEffects::default(),
            },
            &root_props,
        )
        .await?;
    assert_eq!(r2.state_id, ST_ACK);

    // Backward move rejected normally.
    assert!(state
        .timeline_engine
        .transition_state(
            StateTransitionRequest {
                project_id: PROJ_ID.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: INC_1.to_string(),
                target_state_id: ST_CREATED.to_string(),
                starts_at: None,
                is_grouping_rule_reopen: false,
                side_effects: StateTransitionSideEffects::default(),
            },
            &root_props,
        )
        .await
        .is_err());

    // Backward move allowed ONLY with server-internal `is_grouping_rule_reopen = true`.
    clock.advance(Duration::minutes(5));
    let r3 = state
        .timeline_engine
        .transition_state(
            StateTransitionRequest {
                project_id: PROJ_ID.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: INC_1.to_string(),
                target_state_id: ST_RES.to_string(),
                starts_at: None,
                is_grouping_rule_reopen: false,
                side_effects: StateTransitionSideEffects::default(),
            },
            &root_props,
        )
        .await?;
    assert_eq!(r3.state_id, ST_RES);
    clock.advance(Duration::minutes(2));
    let reopen = state
        .timeline_engine
        .transition_state(
            StateTransitionRequest {
                project_id: PROJ_ID.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: INC_1.to_string(),
                target_state_id: ST_CREATED.to_string(),
                starts_at: None,
                is_grouping_rule_reopen: true,
                side_effects: StateTransitionSideEffects::default(),
            },
            &root_props,
        )
        .await?;
    assert_eq!(reopen.state_id, ST_CREATED);

    // Retention purge preserves the current state row!
    let purged = state
        .timeline_engine
        .purge_rows_older_than(
            StateTimelineRecordKind::Incident,
            INC_1,
            t0 + Duration::hours(1),
        )
        .await?;
    assert_eq!(purged, 3);
    let remaining = inc_store
        .list_timeline_rows(StateTimelineRecordKind::Incident, INC_1)
        .await?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, reopen.id);
    Ok(())
}

#[test]
fn incident_sla_computation_at_risk_precedence_and_reminders() -> TestResult {
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("dt")?;
    let rule = IncidentSlaRuleRecord {
        id: "sla-rule-1".to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Sev1 SLA".to_string(),
        order: 1,
        is_enabled: true,
        incident_severity_ids: vec![SEV_1.to_string()],
        monitor_ids: Vec::new(),
        label_ids: Vec::new(),
        response_time_in_minutes: Some(10),
        resolution_time_in_minutes: Some(60),
        at_risk_threshold_in_percentage: None, // defaults to 80%
        internal_note_reminder_interval_in_minutes: Some(15),
        public_note_reminder_interval_in_minutes: Some(30),
    };

    let start = IncidentSlaEngine::compute_start(
        Some(t0),
        t0,
        rule.response_time_in_minutes,
        rule.resolution_time_in_minutes,
        None,
        None,
        t0,
    );
    assert_eq!(start.sla_started_at, t0);
    assert_eq!(start.response_deadline, Some(t0 + Duration::minutes(10)));
    assert_eq!(start.resolution_deadline, Some(t0 + Duration::minutes(60)));
    assert_eq!(start.status, IncidentSlaStatus::OnTrack);

    let mut sla = IncidentSlaRecord {
        id: "sla-1".to_string(),
        project_id: PROJ_ID.to_string(),
        incident_id: INC_1.to_string(),
        incident_sla_rule_id: rule.id.clone(),
        sla_started_at: start.sla_started_at,
        response_deadline: start.response_deadline,
        resolution_deadline: start.resolution_deadline,
        responded_at: None,
        resolved_at: None,
        status: start.status,
        last_internal_note_reminder_sent_at: None,
        last_public_note_reminder_sent_at: None,
        deleted_at: None,
    };

    // At 8 minutes (80% of 10m response budget) -> AtRisk!
    let at_8m = IncidentSlaEngine::evaluate_breach_check(
        &sla,
        rule.at_risk_threshold_in_percentage,
        t0 + Duration::minutes(8),
    )
    .ok_or("at_risk")?;
    assert_eq!(at_8m.new_status, IncidentSlaStatus::AtRisk);

    // Prefilter returns this SLA at 8m.
    let due = IncidentSlaEngine::prefilter_ids_due_for_breach_check(
        std::slice::from_ref(&sla),
        std::slice::from_ref(&rule),
        t0 + Duration::minutes(8),
        None,
        100,
    );
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, "sla-1");

    // At 12m -> ResponseBreached.
    let at_12m = IncidentSlaEngine::evaluate_breach_check(
        &sla,
        rule.at_risk_threshold_in_percentage,
        t0 + Duration::minutes(12),
    )
    .ok_or("resp_breached")?;
    assert_eq!(at_12m.new_status, IncidentSlaStatus::ResponseBreached);

    // At 65m -> ResolutionBreached overrides ResponseBreached!
    let at_65m = IncidentSlaEngine::evaluate_breach_check(
        &sla,
        rule.at_risk_threshold_in_percentage,
        t0 + Duration::minutes(65),
    )
    .ok_or("res_breached")?;
    assert_eq!(at_65m.new_status, IncidentSlaStatus::ResolutionBreached);

    // Note reminder due at 15m for internal note.
    assert!(IncidentSlaEngine::is_note_reminder_due(
        rule.internal_note_reminder_interval_in_minutes,
        sla.last_internal_note_reminder_sent_at,
        sla.sla_started_at,
        t0 + Duration::minutes(15)
    ));

    // Responded at 5m + Resolved at 30m -> Met!
    assert!(IncidentSlaEngine::mark_responded(
        &mut sla,
        t0 + Duration::minutes(5)
    ));
    let final_status = IncidentSlaEngine::mark_resolved(&mut sla, t0 + Duration::minutes(30));
    assert_eq!(final_status, IncidentSlaStatus::Met);
    Ok(())
}

async fn episode_grouping_private_hmac_interoperability_waiting_buffer_and_single_membership(
) -> TestResult {
    assert_eq!(
        EpisodeGroupingKey::normalize_title("Disk 91% full on node-04"),
        EpisodeGroupingKey::normalize_title("Disk 99% full on node-12")
    );
    let long_key = "x".repeat(600);
    let fitted = EpisodeGroupingKey::fit_to_column(&long_key);
    assert!(fitted.starts_with(FITTED_KEY_PREFIX));
    assert!(fitted.len() < 100);

    let raw_pub = format!(
        "rule:gr-1|{}",
        EpisodeGroupingKey::get_title_part("Disk 91% full")
    );
    let raw_priv = format!(
        "rule:gr-1|{}",
        EpisodeGroupingKey::get_title_part("Disk 95% full")
    );
    let (pub_stored, _pub_lookups) = EpisodeGroupingKey::keys_for_record(
        &raw_pub,
        "enc-secret",
        PROJ_ID,
        "Disk 91% full",
        false,
    );
    let (priv_stored, priv_lookups) = EpisodeGroupingKey::keys_for_record(
        &raw_priv,
        "enc-secret",
        PROJ_ID,
        "Disk 95% full",
        true,
    );
    assert!(priv_stored.contains("titleHmac:"));
    assert!(!priv_stored.contains("disk"));
    assert!(priv_lookups.iter().any(|k| k == &pub_stored));

    let (resolver, _owner_jwt) = build_wave3_auth()?;
    let (state, inc_store, _oncall, _disp, _tr, clock, _members) =
        ou_domain_incidents::testing::bundle(resolver, "enc-secret");
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("dt")?;
    clock.set(t0);

    let mut proj = ProjectRecord::new(PROJ_ID, "Prod");
    proj.limit_incidents_to_one_episode = true;
    inc_store.upsert_project(proj).await?;
    seed_states(inc_store.as_ref(), StateTimelineRecordKind::IncidentEpisode).await?;

    let rule = GroupingRule {
        id: "6e000000-0000-4000-8000-000000000001".to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Disk alerts".to_string(),
        priority: 1,
        is_enabled: true,
        match_severity_ids: Vec::new(),
        match_monitor_ids: Vec::new(),
        group_by_monitor: false,
        group_by_severity: false,
        group_by_title: true,
        group_by_labels: false,
        group_by_services: false,
        group_by_affected_resource: false,
        group_by_series_fingerprint: false,
        time_window_minutes: Some(60),
        minimum_count: 2,
        reopen_window_minutes: Some(30),
        inactivity_timeout_minutes: Some(120),
        resolve_delay_minutes: Some(5),
        flapping_reopen_threshold: Some(2),
        flapping_window_minutes: Some(60),
        episode_title_template: None,
        episode_description_template: None,
    };

    let rec1 = GroupableRecord {
        id: INC_1.to_string(),
        project_id: PROJ_ID.to_string(),
        kind: EpisodeKind::Incident,
        title: "Disk 91% full".to_string(),
        description: None,
        is_private: false,
        monitor_id: None,
        monitor_name: None,
        severity_id: None,
        severity_name: None,
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        created_at: t0,
    };
    let rec2 = GroupableRecord {
        id: INC_2.to_string(),
        project_id: PROJ_ID.to_string(),
        kind: EpisodeKind::Incident,
        title: "Disk 95% full".to_string(),
        description: None,
        is_private: true,
        monitor_id: None,
        monitor_name: None,
        severity_id: None,
        severity_name: None,
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        created_at: t0 + Duration::minutes(1),
    };

    // First record hits waiting buffer (`minimum_count = 2`).
    let o1 = state
        .grouping_engine
        .process_record(std::slice::from_ref(&rule), rec1)
        .await?;
    assert!(matches!(
        o1,
        GroupingOutcome::WaitingForMinimumCount {
            buffered_count: 1,
            ..
        }
    ));

    // Second private record with matching normalized title reaches minimum_count -> creates episode!
    let o2 = state
        .grouping_engine
        .process_record(std::slice::from_ref(&rule), rec2)
        .await?;
    let ep_id = match o2 {
        GroupingOutcome::CreatedEpisode { episode_id, .. } => episode_id,
        other => return Err(format!("expected CreatedEpisode, got {other:?}").into()),
    };

    // Single-membership check blocks adding INC_1 to a DIFFERENT episode!
    let conflict = state
        .grouping_engine
        .assert_single_membership(PROJ_ID, EpisodeKind::Incident, INC_1, EP_1)
        .await;
    assert!(conflict.is_err());
    // Same episode is idempotent/allowed.
    state
        .grouping_engine
        .assert_single_membership(PROJ_ID, EpisodeKind::Incident, INC_1, &ep_id)
        .await?;
    Ok(())
}

// In memory only: it reads who was told and AI activity, which the Rust store does not read
// from Node's tables yet; the postmortem and approval tests in `domain` run over them.
#[tokio::test]
async fn postmortem_crdt_compaction_approval_and_wave3_http_routes() -> TestResult {
    let (resolver, owner_jwt) = build_wave3_auth()?;
    let (state, inc_store, _oncall, _disp, _tr, clock, _members) =
        ou_domain_incidents::testing::bundle(resolver, "enc-secret");
    let owner = Some(owner_jwt.as_str());
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("dt")?;
    clock.set(t0);

    inc_store
        .upsert_project(ProjectRecord::new(PROJ_ID, "Prod"))
        .await?;
    seed_states(inc_store.as_ref(), StateTimelineRecordKind::Incident).await?;
    seed_states(inc_store.as_ref(), StateTimelineRecordKind::Alert).await?;
    seed_states(inc_store.as_ref(), StateTimelineRecordKind::IncidentEpisode).await?;
    seed_states(inc_store.as_ref(), StateTimelineRecordKind::AlertEpisode).await?;

    inc_store
        .upsert_file(FileRecord {
            id: FILE_1.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "diagram.png".to_string(),
            file_type: "image/png".to_string(),
            bytes: vec![0x89, b'P', b'N', b'G'],
        })
        .await?;
    inc_store
        .upsert_incident(IncidentRecord {
            id: INC_1.to_string(),
            project_id: PROJ_ID.to_string(),
            title: "Checkout outage".to_string(),
            description: "500s on checkout".to_string(),
            current_incident_state_id: ST_CREATED.to_string(),
            incident_severity_id: Some(SEV_1.to_string()),
            incident_number: 1,
            incident_number_with_prefix: "INC-1".to_string(),
            declared_at: Some(t0),
            created_at: t0,
            root_cause: None,
            postmortem_note: "# Initial".to_string(),
            postmortem_attachment_ids: vec![FILE_1.to_string()],
            monitor_ids: vec![MON_1.to_string()],
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: vec![SP_1.to_string()],
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope::default(),
            is_visible_on_status_page: true,
        })
        .await?;
    inc_store
        .upsert_alert(AlertRecord {
            id: ALERT_1.to_string(),
            project_id: PROJ_ID.to_string(),
            title: "High CPU".to_string(),
            description: "CPU > 95%".to_string(),
            current_alert_state_id: ST_CREATED.to_string(),
            alert_severity_id: Some(SEV_1.to_string()),
            alert_number: 1,
            alert_number_with_prefix: "ALT-1".to_string(),
            monitor_id: Some(MON_1.to_string()),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            affected_resource_id: None,
            series_fingerprint: None,
            privacy: PrivacyScope::default(),
            created_at: t0,
        })
        .await?;
    inc_store
        .upsert_episode(EpisodeRecord {
            id: EP_1.to_string(),
            project_id: PROJ_ID.to_string(),
            kind: EpisodeKind::Incident,
            title: "Checkout Episode".to_string(),
            description: None,
            title_template: None,
            description_template: None,
            current_state_id: ST_CREATED.to_string(),
            episode_number: 1,
            episode_number_with_prefix: "IE-1".to_string(),
            grouping_key: None,
            grouping_rule_id: None,
            postmortem_note: String::new(),
            status_page_ids: vec![SP_1.to_string()],
            is_visible_on_status_page: true,
            last_activity_at: t0,
            resolved_at: None,
            reopen_timestamps: Vec::new(),
            is_flapping: false,
            privacy: PrivacyScope::default(),
            created_at: t0,
        })
        .await?;
    inc_store
        .upsert_episode(EpisodeRecord {
            id: ALERT_EP_1.to_string(),
            project_id: PROJ_ID.to_string(),
            kind: EpisodeKind::Alert,
            title: "Alert Episode".to_string(),
            description: None,
            title_template: None,
            description_template: None,
            current_state_id: ST_CREATED.to_string(),
            episode_number: 1,
            episode_number_with_prefix: "AE-1".to_string(),
            grouping_key: None,
            grouping_rule_id: None,
            postmortem_note: String::new(),
            status_page_ids: Vec::new(),
            is_visible_on_status_page: false,
            last_activity_at: t0,
            resolved_at: None,
            reopen_timestamps: Vec::new(),
            is_flapping: false,
            privacy: PrivacyScope::default(),
            created_at: t0,
        })
        .await?;
    inc_store
        .upsert_note(NoteRecord {
            id: NOTE_1.to_string(),
            project_id: PROJ_ID.to_string(),
            kind: NoteKind::IncidentPublicNote,
            parent_id: INC_1.to_string(),
            note: "We are investigating.".to_string(),
            pending_edit_note: None,
            attachment_ids: vec![FILE_1.to_string()],
            is_published: false,
            created_by_user_id: Some(USER_OTHER.to_string()),
        })
        .await?;
    inc_store
        .upsert_approval_policy(
            NoteKind::IncidentPublicNote,
            PublicNoteApprovalPolicy {
                project_id: PROJ_ID.to_string(),
                is_enabled: true,
                steps: vec![PublicNoteApprovalPolicyStep {
                    order: 1,
                    name: "Owner Sign-off".to_string(),
                    approver_user_ids: vec![USER_OWNER.to_string()],
                    approver_team_ids: Vec::new(),
                }],
            },
        )
        .await?;
    inc_store
        .upsert_approval_request(PublicNoteApprovalRequestRecord {
            id: "apr-1".to_string(),
            project_id: PROJ_ID.to_string(),
            note_kind: NoteKind::IncidentPublicNote,
            note_id: NOTE_1.to_string(),
            status: PublicNoteApprovalStatus::PendingApproval,
            current_step_order: 1,
            step_records: vec![PublicNoteApprovalStepRecord {
                order: 1,
                status: "Pending".to_string(),
                decided_by_user_id: None,
                text: None,
                decided_at: None,
            }],
            submitted_by_user_id: None,
        })
        .await?;
    inc_store
        .upsert_action_item(PostmortemActionItemRecord {
            id: ACTION_1.to_string(),
            project_id: PROJ_ID.to_string(),
            incident_id: INC_1.to_string(),
            title: "Add circuit breaker".to_string(),
            due_date: None,
            is_completed: false,
        })
        .await?;
    inc_store
        .upsert_video_call(IncidentVideoCallRecord {
            id: CALL_1.to_string(),
            project_id: PROJ_ID.to_string(),
            incident_id: INC_1.to_string(),
            provider: "Zoom".to_string(),
            title: "Bridge Call".to_string(),
            transcript: None,
            transcript_source: None,
            call_summary_status: CallSummaryStatus::NotStarted,
            call_summary: None,
            call_summary_text: None,
            suggested_root_cause: None,
            root_cause_suggestion_status: None,
            root_cause_suggestion_reviewed_at: None,
            root_cause_suggestion_reviewed_by_user_id: None,
            posted_channel_names: Vec::new(),
            undeletable_channel_names: Vec::new(),
        })
        .await?;
    inc_store
        .upsert_monitor(MonitorSummary {
            id: MON_1.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Checkout API".to_string(),
            monitor_type: "API".to_string(),
            monitor_group_ids: Vec::new(),
            on_call_policy_ids: Vec::new(),
            default_severity_id: Some(SEV_1.to_string()),
            status_page_ids: vec![SP_1.to_string()],
            monitor_steps: None,
        })
        .await?;
    inc_store
        .upsert_status_page(StatusPageSummary {
            id: SP_1.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Public Status".to_string(),
            email_subscriber_count: 40,
            sms_subscriber_count: 2,
            webhook_subscriber_count: 0,
            enable_notifications: true,
        })
        .await?;
    inc_store
        .upsert_affected_resource(AffectedResourceEntry {
            id: MON_1.to_string(),
            project_id: PROJ_ID.to_string(),
            kind: "monitor".to_string(),
            name: "Checkout API".to_string(),
            subtitle: Some("https://api.example.com".to_string()),
            ..AffectedResourceEntry::default()
        })
        .await?;
    inc_store
        .add_who_was_told(WhoWasToldEntry {
            id: "wwt-1".to_string(),
            project_id: PROJ_ID.to_string(),
            record_kind: "incident".to_string(),
            record_id: INC_1.to_string(),
            recipient_label: "Alice".to_string(),
            channel: "Push".to_string(),
            status: "Sent".to_string(),
            sent_at: t0,
            restricted: false,
            ..WhoWasToldEntry::default()
        })
        .await?;
    inc_store
        .add_ai_activity_log(AiActivityLogEntry {
            id: "ai-1".to_string(),
            project_id: PROJ_ID.to_string(),
            subject_kind: "incident".to_string(),
            subject_id: INC_1.to_string(),
            kind: "investigation".to_string(),
            outcome: "confirmedRootCause".to_string(),
            model: "gpt-4o".to_string(),
            summary: "Found pool exhaustion".to_string(),
            created_at: t0,
            ..AiActivityLogEntry::default()
        })
        .await?;

    // Postmortem CRDT open -> apply edits -> compact at threshold -> write-back -> close session (single feed!).
    let opened = state
        .postmortem_engine
        .open_document(INC_1)
        .await?
        .ok_or("opened")?;
    assert_eq!(opened.markdown, "# Initial");
    let mut saw_fold_due = false;
    for i in 0..POSTMORTEM_EDIT_LOG_FOLD_EDITS {
        let kept = state
            .postmortem_engine
            .apply_edit(
                INC_1,
                format!("upd-{i}").into_bytes(),
                Some(format!("# Settled Postmortem v{i}")),
                Some(USER_OWNER.to_string()),
                Vec::new(),
            )
            .await?;
        assert!(kept.is_changed);
        if kept.is_fold_due {
            saw_fold_due = true;
        }
    }
    assert!(saw_fold_due);
    let folded = state.postmortem_engine.compact(INC_1).await?;
    assert_eq!(folded, POSTMORTEM_EDIT_LOG_FOLD_EDITS);

    let wb = state.postmortem_engine.write_back(INC_1).await?;
    assert!(wb.is_note_written);
    assert_eq!(wb.write_source, WriteSource::PostmortemEditor);
    let closed = state
        .postmortem_engine
        .close_editing_session(INC_1, true)
        .await?
        .ok_or("closed")?;
    assert!(closed.feed_emitted);

    // Batched feed items helper.
    create_state_change_feed_items(
        inc_store.as_ref(),
        PROJ_ID,
        "Incident",
        vec![(
            INC_1.to_string(),
            "Resolved".to_string(),
            Some(USER_OWNER.to_string()),
        )],
        t0,
    )
    .await?;
    let feeds = inc_store.list_feed_items("Incident", INC_1).await?;
    assert!(!feeds.is_empty());

    // Exercise all Wave 3 HTTP routes via Axum router!
    let app = ou_domain_incidents::build_router(Arc::clone(&state));

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/incident/postmortem/attachment/{PROJ_ID}/{INC_1}/{FILE_1}"),
        owner,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, pm) = req_json(
        &app,
        Method::POST,
        &format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(pm["postmortemNote"].as_str().is_some());

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident/generate-note-from-ai/{INC_1}"),
        owner,
        Some(json!({ "noteType": "public" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, aud) = req_json(
        &app,
        Method::POST,
        "/incident/subscriber-audience",
        owner,
        Some(json!({ "monitorIds": [MON_1] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(aud.is_object());

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/incident/public-note-reach",
        owner,
        Some(json!({ "eventId": INC_1 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, active_list) = req_json(
        &app,
        Method::POST,
        "/incident/active/get-list",
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(active_list["count"], 1);

    let (st, active_count) = req_json(
        &app,
        Method::POST,
        "/incident/active/count",
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(active_count["count"], 1);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/incident-episode-member/add-incidents",
        owner,
        Some(json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/alert/generate-note-from-ai/{ALERT_1}"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/alert-episode-member/add-alerts",
        owner,
        Some(json!({ "alertEpisodeId": ALERT_EP_1, "alertIds": [ALERT_1] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/incident-public-note/attachment/{PROJ_ID}/{NOTE_1}/{FILE_1}"),
        owner,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-public-note/{NOTE_1}/approve"),
        owner,
        Some(json!({ "comment": "Looks good" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/incident-public-note/approval/policy",
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/track-from-postmortem",
        owner,
        Some(json!({ "incidentId": INC_1, "items": [{ "title": "Add alerts" }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/incident-postmortem-action-item/start-code-task",
        owner,
        Some(json!({
            "kind": "PullRequest",
            "actionItemId": ACTION_1,
            "repositoryId": "41111111-1111-4111-8111-111111111111"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-video-call/{CALL_1}/transcript"),
        owner,
        Some(json!({ "text": "Root cause: database connection pool exhaustion at 10:02 UTC." })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-video-call/{CALL_1}/call-summary"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
        owner,
        Some(json!({ "decision": "Accepted", "rootCause": "Database connection pool exhaustion" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/incident-video-call/{CALL_1}/transcript"),
        owner,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, search_val) = req_json(
        &app,
        Method::POST,
        "/affected-resources/search",
        owner,
        Some(json!({ "search": "Checkout", "kinds": ["Monitor"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(search_val["kinds"][0]["kind"], "Monitor");
    assert_eq!(search_val["kinds"][0]["count"], 1);
    assert_eq!(search_val["kinds"][0]["matches"][0]["name"], "Checkout API");

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/who-is-told/monitor/{MON_1}"),
        owner,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, wwt_val) = req_json(
        &app,
        Method::GET,
        &format!("/who-was-told/incident/{INC_1}"),
        owner,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(wwt_val["recordKind"], "Incident");
    assert!(wwt_val["people"].is_array());
    assert!(wwt_val["channels"].is_array());
    assert!(wwt_val["notPaged"].is_array());
    assert!(wwt_val["runs"].is_array());
    assert!(wwt_val["checkedAt"].is_string());
    assert_eq!(wwt_val["hiddenNotificationCount"], 0);

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/who-was-told/alert/{ALERT_1}"),
        owner,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/who-is-told/draft",
        owner,
        Some(json!({ "monitorType": "API", "monitorSteps": { "onCallPolicyIds": [] } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/incident-episode/public-note-reach",
        owner,
        Some(json!({ "eventId": EP_1 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-video-call/{CALL_1}/transcript/from-provider"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    for (path, payload) in [
        ("/ai-activity/incident/logs", json!({ "incidentId": INC_1 })),
        ("/ai-activity/alert/logs", json!({ "alertId": ALERT_1 })),
        (
            "/ai-activity/incident/insights",
            json!({ "incidentId": INC_1 }),
        ),
        ("/ai-activity/alert/insights", json!({ "alertId": ALERT_1 })),
        ("/ai-activity/outcomes", json!({})),
        (
            "/ai-activity/outcomes/records",
            json!({ "part": "rootCauses", "outcome": "confirmed", "skip": 0, "limit": 10 }),
        ),
        (
            "/incident-public-note/approval/notes",
            json!({ "noteIds": [NOTE_1] }),
        ),
    ] {
        let (st, _) = req_json(&app, Method::POST, path, owner, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "failed route {path}");
    }

    // Reject / resubmit / discard-edit approval lifecycle on a second pending note
    const NOTE_2: &str = "b2222222-2222-4222-8222-222222222222";
    inc_store
        .upsert_note(NoteRecord {
            id: NOTE_2.to_string(),
            project_id: PROJ_ID.to_string(),
            kind: NoteKind::IncidentPublicNote,
            parent_id: INC_1.to_string(),
            note: "Draft v1".to_string(),
            pending_edit_note: Some("Draft v2".to_string()),
            attachment_ids: Vec::new(),
            is_published: false,
            created_by_user_id: Some(USER_OWNER.to_string()),
        })
        .await?;
    inc_store
        .upsert_approval_request(PublicNoteApprovalRequestRecord {
            id: "apr-2".to_string(),
            project_id: PROJ_ID.to_string(),
            note_kind: NoteKind::IncidentPublicNote,
            note_id: NOTE_2.to_string(),
            status: PublicNoteApprovalStatus::PendingApproval,
            current_step_order: 1,
            step_records: vec![PublicNoteApprovalStepRecord {
                order: 1,
                status: "Pending".to_string(),
                decided_by_user_id: None,
                text: None,
                decided_at: None,
            }],
            submitted_by_user_id: None,
        })
        .await?;
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-public-note/{NOTE_2}/reject"),
        owner,
        Some(json!({ "reason": "Needs details" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-public-note/{NOTE_2}/resubmit"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/incident-public-note/{NOTE_2}/discard-edit"),
        owner,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Grouping flapping & auto-resolve evaluation
    let flap = ou_domain_incidents::grouping::EpisodeGroupingEngine::evaluate_episode_flapping(
        &[t0, t0 + Duration::minutes(10), t0 + Duration::minutes(20)],
        2,
        60,
        t0 + Duration::minutes(30),
    );
    assert!(flap.is_flapping);
    assert_eq!(flap.reopens_in_window, 3);

    Ok(())
}

ou_domain_incidents::twin_tests!(
    state_timeline_monotonicity_numbering_privacy_and_deletion_invariants,
    episode_grouping_private_hmac_interoperability_waiting_buffer_and_single_membership,
);
