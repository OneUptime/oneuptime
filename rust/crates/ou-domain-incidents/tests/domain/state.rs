//! Errors, clocks, the caller checks, permission reads, the providers and the
//! in-memory stores (src/state.rs).

use crate::common::{
    alert, api_key_in, at, episode, in_memory, incident, root, state, three_states, user_in,
    with_rows, TestResult, OTHER_PROJ, PROJ, ST_ACK, ST_CLOSED, ST_CREATED, ST_RES, TEAM_1, TEAM_2,
    USER_A, USER_B, USER_C,
};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{
    DbError, InteractionProps, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
};
use ou_domain_incidents::readiness::{assess, ReadinessFacts};
use ou_domain_incidents::schedule_math::{ScheduleLayersSaveUtil, UserOverrideRecord};
use ou_domain_incidents::state::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_credentials_present,
    assert_tenant_scoped, get_openable_project_ids, has_project_access, holds_any_permission,
    is_acknowledged_among, is_resolved_among, json_no_cache, parse_uuid, schedule_layers_state_of,
    AffectedResourceEntry, AiActivityLogEntry, AiDraftProvider, CallSummaryStatus, DomainClock,
    DomainError, DraftKind, DraftRequest, EpisodeKind, EscalationRuleRecord,
    IncidentVideoCallRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock,
    MonitorSummary, NoteAudience, NotificationDispatcher, OnCallPolicyRecord, OnCallScheduleRecord,
    PagingLadderStep, PostmortemActionItemRecord, ProjectReadinessSettings, ProjectRecord,
    ProviderTranscriptResult, RecordingNotificationDispatcher, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, StateTimelineRecordKind as Kind, StateTimelineRow,
    StoredUserOverride, SystemClock, TeamRecord, TranscriptProvider, UserReadinessProfile,
    AUTHENTICATION_REQUIRED_MESSAGE, READ_ONLY_CREDENTIAL_MESSAGE,
    SCHEDULE_LAYERS_CONFLICT_MESSAGE,
};
use ou_domain_incidents::twilio::{InMemoryTwilioAccounts, TwilioAccount};
use ou_runtime::testing::{answered, unexplained};
use ou_wire::error::ErrorField;
use serde_json::{json, Value};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

async fn body_of(response: axum::response::Response) -> Result<Value, crate::common::AnyError> {
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn each_error_is_answered_with_its_status_and_message() -> TestResult {
    let cases = [
        (DomainError::BadData("bad".into()), StatusCode::BAD_REQUEST),
        (
            DomainError::NotAuthenticated("who".into()),
            StatusCode::UNAUTHORIZED,
        ),
        (DomainError::Forbidden("no".into()), StatusCode::FORBIDDEN),
        (DomainError::NotFound("gone".into()), StatusCode::NOT_FOUND),
        (DomainError::Conflict("stale".into()), StatusCode::CONFLICT),
        (
            DomainError::NotAuthorized("nope".into()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            DomainError::TooManyRequests("slow".into()),
            StatusCode::TOO_MANY_REQUESTS,
        ),
        (
            DomainError::ServiceUnavailable("down".into()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            DomainError::Failed("boom".into()),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ];
    for (error, status) in cases {
        assert_eq!(error.status_code(), status);
        assert_eq!(error.exception_code().http_status(), status.as_u16());
        let message = error.to_string();
        let response = error.into_response();
        assert_eq!(response.status(), status);
        assert!(response.headers().get(header::RETRY_AFTER).is_none());
        assert_eq!(body_of(response).await?, json!({ "message": message }));
    }
    Ok(())
}

#[tokio::test]
async fn a_record_in_another_episode_says_so_in_its_error_code() -> TestResult {
    let error = DomainError::RecordInAnotherEpisode("Already in episode IE-4.".into());
    assert_eq!(error.status_code(), StatusCode::BAD_REQUEST);
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_of(response).await?,
        json!({ "message": "Already in episode IE-4.", "errorCode": "RecordInAnotherEpisode" })
    );
    Ok(())
}

#[test]
fn a_database_error_keeps_its_meaning() {
    let m = || "m".to_string();
    let cases = [
        (DbError::BadData(m()), DomainError::BadData(m())),
        (
            DbError::NotAuthenticated(m()),
            DomainError::NotAuthenticated(m()),
        ),
        (DbError::Forbidden(m()), DomainError::Forbidden(m())),
        (DbError::NotFound(m()), DomainError::NotFound(m())),
        (DbError::NotAuthorized(m()), DomainError::NotAuthorized(m())),
        (DbError::Conflict(m()), DomainError::Conflict(m())),
        (
            DbError::TooManyRequests(m()),
            DomainError::TooManyRequests(m()),
        ),
        (
            DbError::ServiceUnavailable(m()),
            DomainError::ServiceUnavailable(m()),
        ),
        (DbError::Database(m()), DomainError::Internal(m())),
    ];
    for (db, domain) in cases {
        assert_eq!(DomainError::from(db), domain);
    }
}

#[test]
fn a_taken_name_or_value_is_bad_data_with_its_message() {
    let taken = DbError::NameTaken {
        message: "A monitor with this name exists.".to_string(),
        key_columns: vec!["name".to_string()],
        constraint: None,
        taken_by: None,
    };
    assert_eq!(
        DomainError::from(taken),
        DomainError::BadData("A monitor with this name exists.".to_string())
    );
    let value = DbError::ValueTaken {
        message: "Taken.".to_string(),
        key_columns: vec!["slug".to_string()],
        constraint: None,
        field: Some("slug".to_string()),
        taken_by: None,
    };
    assert_eq!(
        DomainError::from(value),
        DomainError::BadData("Taken.".to_string())
    );
}

#[test]
fn a_response_body_is_sent_with_no_cache_headers() {
    let response = json_no_cache(&json!({ "count": 1 }));
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.as_bytes()),
        Some(&b"no-store, no-cache, must-revalidate, private"[..])
    );
    assert_eq!(
        response.headers().get(header::PRAGMA).map(|v| v.as_bytes()),
        Some(&b"no-cache"[..])
    );
}

// ---------------------------------------------------------------------------
// Clocks
// ---------------------------------------------------------------------------

#[test]
fn the_system_clock_reads_the_time_now() {
    let before = Utc::now();
    let read = SystemClock.now();
    assert!(read >= before && read <= Utc::now());
}

#[test]
fn a_manual_clock_moves_only_when_told() -> TestResult {
    let t0 = at(2026, 3, 1, 9, 0)?;
    let clock = ManualClock::new(t0);
    assert_eq!(clock.now(), t0);
    clock.advance(Duration::minutes(90));
    assert_eq!(clock.now(), t0 + Duration::minutes(90));
    clock.set(t0);
    assert_eq!(clock.now(), t0);
    Ok(())
}

// ---------------------------------------------------------------------------
// Caller checks (CommonAPI.ts)
// ---------------------------------------------------------------------------

#[test]
fn an_id_is_read_trimmed_and_lower_cased_or_refused_with_the_given_message() -> TestResult {
    assert_eq!(
        parse_uuid(&format!("  {}  ", USER_A.to_uppercase()), "Invalid user.")?,
        USER_A
    );
    assert_eq!(
        parse_uuid("not-a-uuid", "Invalid user."),
        Err(DomainError::BadData("Invalid user.".to_string()))
    );
    Ok(())
}

#[test]
fn a_caller_with_credentials_passes_the_credentials_check() {
    assert_eq!(assert_credentials_present(&root()), Ok(()));
    assert_eq!(
        assert_credentials_present(&InteractionProps::master_admin(None::<String>)),
        Ok(())
    );
    assert_eq!(
        assert_credentials_present(&user_in(USER_A, PROJ, &[])),
        Ok(())
    );
    assert_eq!(assert_credentials_present(&api_key_in(PROJ, &[])), Ok(()));
}

#[test]
fn a_caller_with_no_tenant_or_rights_in_it_is_refused() {
    let mut no_tenant = user_in(USER_A, PROJ, &["ProjectMember"]);
    no_tenant.tenant_id = Some("   ".to_string());
    assert!(matches!(
        assert_tenant_scoped(&no_tenant),
        Err(DomainError::BadData(_))
    ));
    assert_eq!(
        assert_tenant_scoped(&user_in(USER_A, &PROJ.to_uppercase(), &[])),
        Ok(PROJ.to_string())
    );

    // A member of another project only.
    let mut outsider = user_in(USER_A, OTHER_PROJ, &["ProjectMember"]);
    outsider.tenant_id = Some(PROJ.to_string());
    assert_eq!(
        assert_authenticated_project_principal(&outsider),
        Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string()
        ))
    );
    assert_eq!(
        assert_authenticated_project_member(&outsider),
        Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string()
        ))
    );

    // Members, keys of the project, root and master admins pass.
    assert_eq!(
        assert_authenticated_project_member(&user_in(USER_A, PROJ, &["ProjectMember"])),
        Ok((PROJ.to_string(), USER_A.to_string()))
    );
    assert_eq!(
        assert_authenticated_project_principal(&api_key_in(PROJ, &["ProjectMember"])),
        Ok(PROJ.to_string())
    );
    let mut root_in = root();
    root_in.tenant_id = Some(PROJ.to_string());
    assert_eq!(
        assert_authenticated_project_principal(&root_in),
        Ok(PROJ.to_string())
    );
    let mut admin = InteractionProps::master_admin(Some(USER_A));
    admin.tenant_id = Some(PROJ.to_string());
    assert_eq!(
        assert_authenticated_project_member(&admin),
        Ok((PROJ.to_string(), USER_A.to_string()))
    );
}

#[test]
fn a_signed_in_user_is_read_from_the_caller() {
    assert_eq!(
        assert_authenticated_user(&user_in(&USER_A.to_uppercase(), PROJ, &[]), "Users only."),
        Ok(USER_A.to_string())
    );
    assert_eq!(
        assert_authenticated_user(&api_key_in(PROJ, &[]), "Users only."),
        Err(DomainError::NotAuthorized("Users only.".to_string()))
    );
}

#[test]
fn a_write_needs_a_credential_that_may_write() {
    assert_eq!(
        assert_credential_can_write(&user_in(USER_A, PROJ, &[])),
        Ok(())
    );
}

#[test]
fn the_caller_checks_say_what_common_api_says() {
    // assertCredentialsPresent.
    assert_eq!(
        assert_credentials_present(&InteractionProps::public()),
        Err(DomainError::NotAuthenticated(
            "Authentication required. Please sign in to access this resource.".to_string()
        ))
    );
    assert_eq!(
        assert_tenant_scoped(&InteractionProps::public()),
        Err(DomainError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string()
        ))
    );
    // assertTenantScoped, and the shorter refusal of the member and principal checks.
    let mut no_tenant = user_in(USER_A, PROJ, &["ProjectMember"]);
    no_tenant.tenant_id = None;
    assert_eq!(
        assert_tenant_scoped(&no_tenant),
        Err(DomainError::BadData(
            "Project ID is required. Please pass the project ID in the 'tenantid' header."
                .to_string()
        ))
    );
    let required = Err(DomainError::BadData("Project ID is required".to_string()));
    assert_eq!(
        assert_authenticated_project_member(&no_tenant).map(|_| ()),
        required
    );
    assert_eq!(
        assert_authenticated_project_principal(&no_tenant).map(|_| ()),
        required
    );
    assert_eq!(
        assert_authenticated_project_member(&InteractionProps::public()),
        Err(DomainError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string()
        ))
    );
    assert_eq!(
        assert_authenticated_project_principal(&InteractionProps::public()),
        Err(DomainError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string()
        ))
    );
    // assertAuthenticatedProjectMember refuses an API key as it refuses anyone with no
    // user: not with assertAuthenticatedUser's message.
    assert_eq!(
        assert_authenticated_project_member(&api_key_in(PROJ, &["ProjectOwner"])),
        Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string()
        ))
    );
}

#[test]
fn a_caller_that_is_no_person_is_no_signed_in_user() {
    // A workflow's step has credentials but no user: refused with the route's message.
    let mut workflow = InteractionProps::for_user(USER_A, Some(PROJ));
    workflow.user_type = UserType::Workflow;
    workflow.user_id = None;
    workflow.user_tenant_access_permission =
        user_in(USER_A, PROJ, &["ProjectAdmin"]).user_tenant_access_permission;
    assert_eq!(
        assert_authenticated_user(&workflow, "Users only."),
        Err(DomainError::NotAuthorized("Users only.".to_string()))
    );
    // Nor is it a project principal: that is a person or an API key.
    assert_eq!(
        assert_authenticated_project_principal(&workflow),
        Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string()
        ))
    );
}

#[test]
fn a_project_in_the_callers_set_is_one_it_has_rights_in_whatever_its_rows() {
    // CommonAPI reads userTenantAccessPermission[projectId]: an entry whose every
    // row is gone still names a project of the caller's.
    let member = user_in(USER_A, PROJ, &[]);
    assert!(has_project_access(&member, PROJ));
    assert_eq!(
        assert_authenticated_project_member(&member),
        Ok((PROJ.to_string(), USER_A.to_string()))
    );
}

#[test]
fn a_read_only_credential_writes_nothing_unless_the_server_makes_it() {
    let mut read_only = user_in(USER_A, PROJ, &["ProjectOwner"]);
    read_only.is_read_only_credential = true;
    assert_eq!(
        assert_credential_can_write(&read_only),
        Err(DomainError::NotAuthorized(
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.".to_string()
        ))
    );
    assert_eq!(
        READ_ONLY_CREDENTIAL_MESSAGE,
        "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access."
    );
    let mut server = root();
    server.is_read_only_credential = true;
    assert_eq!(assert_credential_can_write(&server), Ok(()));
}

// ---------------------------------------------------------------------------
// Permission reads (CallerPermission.ts)
// ---------------------------------------------------------------------------

#[test]
fn a_permission_is_held_by_an_allow_row_in_the_project() {
    let member = user_in(
        USER_A,
        PROJ,
        &["ProjectMember", "CreateIncidentInternalNote"],
    );
    assert!(holds_any_permission(
        &member,
        &PROJ.to_uppercase(),
        &["ProjectOwner", "CreateIncidentInternalNote"]
    ));
    assert!(!holds_any_permission(&member, PROJ, &["ProjectOwner"]));
    assert!(!holds_any_permission(
        &member,
        OTHER_PROJ,
        &["ProjectMember"]
    ));
    assert!(!holds_any_permission(&member, PROJ, &[]));
    assert!(holds_any_permission(&root(), PROJ, &["ProjectOwner"]));
    assert!(holds_any_permission(
        &InteractionProps::master_admin(Some(USER_A)),
        PROJ,
        &["ProjectOwner"]
    ));
}

#[test]
fn a_block_with_no_labels_takes_its_permission_away() {
    let blocked = with_rows(
        user_in(USER_A, PROJ, &["ProjectMember"]),
        PROJ,
        vec![UserPermission::block("ProjectMember")],
    );
    assert!(!holds_any_permission(&blocked, PROJ, &["ProjectMember"]));
    // A block with labels takes it away from those records only.
    let labelled = with_rows(
        user_in(USER_A, PROJ, &["ProjectMember"]),
        PROJ,
        vec![UserPermission::block("ProjectMember").with_labels([TEAM_1])],
    );
    assert!(holds_any_permission(&labelled, PROJ, &["ProjectMember"]));
}

#[test]
fn a_block_on_any_accepted_permission_refuses_the_whole_check() {
    // HeldPermissionsUtil.holdsAnyOf: isBlockedFromAny comes first, so an
    // owner whose Project Admin is blocked holds neither.
    let owner_blocked_admin = with_rows(
        user_in(USER_A, PROJ, &[]),
        PROJ,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectAdmin"),
        ],
    );
    assert!(!holds_any_permission(
        &owner_blocked_admin,
        PROJ,
        &["ProjectOwner", "ProjectAdmin"]
    ));
    assert!(holds_any_permission(
        &owner_blocked_admin,
        PROJ,
        &["ProjectOwner"]
    ));
    // A block with labels refuses only on those records, not the check.
    let labelled = with_rows(
        user_in(USER_A, PROJ, &[]),
        PROJ,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectAdmin").with_labels([TEAM_1]),
        ],
    );
    assert!(holds_any_permission(
        &labelled,
        PROJ,
        &["ProjectOwner", "ProjectAdmin"]
    ));
}

#[test]
fn a_global_permission_is_held_unless_the_project_awaits_sso() {
    let mut caller = user_in(USER_A, PROJ, &["ProjectMember"]);
    caller.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJ.to_string()],
        global_permissions: vec!["User".to_string()],
    });
    assert!(holds_any_permission(&caller, PROJ, &["User"]));
    // Held in a project the caller has no rows in, too.
    assert!(holds_any_permission(&caller, OTHER_PROJ, &["User"]));
    assert!(!holds_any_permission(&caller, PROJ, &["ProjectOwner"]));
    // CallerPermission.getHeld: a project awaiting SSO sign-in gets no global permission.
    if let Some(entry) = caller.user_tenant_access_permission.get_mut(PROJ) {
        entry.is_sso_sign_in_awaited = true;
    }
    assert!(!holds_any_permission(&caller, PROJ, &["User"]));
    assert!(holds_any_permission(&caller, PROJ, &["ProjectMember"]));
}

#[test]
fn a_caller_has_access_to_the_projects_it_has_rights_in() {
    assert!(has_project_access(&root(), PROJ));
    assert!(has_project_access(
        &InteractionProps::master_admin(Some(USER_A)),
        PROJ
    ));
    assert!(has_project_access(
        &user_in(USER_A, PROJ, &["ProjectMember"]),
        &PROJ.to_uppercase()
    ));
    assert!(!has_project_access(
        &user_in(USER_A, PROJ, &["ProjectMember"]),
        OTHER_PROJ
    ));
}

#[test]
fn the_projects_a_caller_may_open_are_each_named_once_in_order() {
    let mut caller = user_in(USER_A, OTHER_PROJ, &["ProjectUser"]);
    caller.user_tenant_access_permission.insert(
        PROJ.to_uppercase(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectUser")],
            is_sso_sign_in_awaited: false,
        },
    );
    caller.user_tenant_access_permission.insert(
        "not-a-project".to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectUser")],
            is_sso_sign_in_awaited: false,
        },
    );
    // A project whose ProjectUser is blocked is left out.
    let third = "33333333-3333-4333-8333-333333333333";
    caller.user_tenant_access_permission.insert(
        third.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectUser"),
                UserPermission::block("ProjectUser"),
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    assert_eq!(
        get_openable_project_ids(&caller),
        vec![PROJ.to_string(), OTHER_PROJ.to_string()]
    );
}

#[test]
fn a_project_is_opened_by_project_user_alone() {
    // OnCallDutyPolicyAPI.getProjectsTheCallerMayOpen asks for ProjectUser
    // only: a project the caller holds Project Owner and Project Admin in,
    // but not Project User, is left out.
    let mut caller = user_in(USER_A, PROJ, &["ProjectOwner", "ProjectAdmin"]);
    caller.user_tenant_access_permission.insert(
        OTHER_PROJ.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectUser")],
            is_sso_sign_in_awaited: false,
        },
    );
    assert_eq!(
        get_openable_project_ids(&caller),
        vec![OTHER_PROJ.to_string()]
    );
    // Root and master admins open the projects they hold Project User in, like anyone.
    let mut admin = InteractionProps::master_admin(Some(USER_A));
    admin.user_tenant_access_permission = caller.user_tenant_access_permission.clone();
    assert_eq!(
        get_openable_project_ids(&admin),
        vec![OTHER_PROJ.to_string()]
    );
}

#[test]
fn a_project_listed_twice_in_two_cases_is_opened_once() {
    let mut caller = user_in(USER_A, PROJ, &["ProjectUser"]);
    caller.user_tenant_access_permission.insert(
        PROJ.to_uppercase(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectUser")],
            is_sso_sign_in_awaited: false,
        },
    );
    assert_eq!(get_openable_project_ids(&caller), vec![PROJ.to_string()]);
}

// ---------------------------------------------------------------------------
// The resolved-state rule (Common/Utils/ResolvedState.ts)
// ---------------------------------------------------------------------------

#[test]
fn a_state_is_resolved_when_flagged_or_placed_at_or_after_the_resolved_one() {
    let unplaced = "c5555555-5555-4555-8555-555555555555";
    let mut states = three_states();
    states.push(state(ST_CLOSED, "Closed", Some(4), false, false));
    states.push(state(unplaced, "Parked", None, false, false));
    assert!(!is_resolved_among(&states, ST_CREATED));
    assert!(!is_resolved_among(&states, ST_ACK));
    assert!(is_resolved_among(&states, ST_RES));
    assert!(is_resolved_among(
        &states,
        &format!(" {} ", ST_CLOSED.to_uppercase())
    ));
    // Unplaced, or not in the list: not resolved.
    assert!(!is_resolved_among(&states, unplaced));
    assert!(!is_resolved_among(
        &states,
        "c9999999-9999-4999-8999-999999999999"
    ));
    // With no state flagged resolved, no order reaches one.
    let unflagged: Vec<_> = states.into_iter().filter(|s| s.id != ST_RES).collect();
    assert!(!is_resolved_among(&unflagged, ST_CLOSED));
}

// ---------------------------------------------------------------------------
// The acknowledged-state rule (Common/Utils/AcknowledgedState.ts)
// ---------------------------------------------------------------------------

#[test]
fn a_state_is_acknowledged_when_flagged_or_placed_at_or_after_the_acknowledged_one() {
    let unplaced = "c5555555-5555-4555-8555-555555555555";
    let mut states = three_states();
    for state in states.iter_mut().filter(|state| state.id == ST_ACK) {
        state.is_acknowledged_state = true;
    }
    states.push(state(ST_CLOSED, "Closed", Some(4), false, false));
    states.push(state(unplaced, "Parked", None, false, false));
    assert!(!is_acknowledged_among(&states, ST_CREATED));
    assert!(is_acknowledged_among(&states, ST_ACK));
    // Resolved counts too, as does a state placed after either.
    assert!(is_acknowledged_among(&states, ST_RES));
    assert!(is_acknowledged_among(
        &states,
        &format!(" {} ", ST_CLOSED.to_uppercase())
    ));
    // Unplaced, or not in the list: not acknowledged.
    assert!(!is_acknowledged_among(&states, unplaced));
    assert!(!is_acknowledged_among(
        &states,
        "c9999999-9999-4999-8999-999999999999"
    ));
    // With no state flagged acknowledged, the resolved one is the mark; with neither flagged,
    // no order reaches one.
    let unflagged = three_states();
    assert!(!is_acknowledged_among(&unflagged, ST_ACK));
    assert!(is_acknowledged_among(&unflagged, ST_RES));
    let unresolved: Vec<_> = unflagged
        .into_iter()
        .map(|mut state| {
            state.is_resolved_state = false;
            state
        })
        .collect();
    assert!(!is_acknowledged_among(&unresolved, ST_RES));
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

fn video_call(id: &str) -> IncidentVideoCallRecord {
    IncidentVideoCallRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        incident_id: "d1111111-1111-4111-8111-111111111111".to_string(),
        provider: "Zoom".to_string(),
        title: "Bridge".to_string(),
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
    }
}

#[tokio::test]
async fn a_transcript_is_read_from_the_provider_once_it_has_one() -> TestResult {
    let provider = ReferenceTranscriptProvider::default();
    let call = video_call("91111111-1111-4111-8111-111111111111");
    assert_eq!(
        provider.fetch_from_provider(PROJ, &call).await?,
        ProviderTranscriptResult::Unavailable {
            reason: "NotReady".to_string(),
            message: "No transcript is available from Zoom yet.".to_string(),
        }
    );
    let found = ProviderTranscriptResult::Found {
        text: "We restarted the database.".to_string(),
        format: "txt".to_string(),
    };
    provider.set_response(call.id.to_uppercase(), found.clone());
    assert_eq!(provider.fetch_from_provider(PROJ, &call).await?, found);
    Ok(())
}

#[tokio::test]
async fn the_recording_dispatcher_can_fail_pages_and_reminders_per_person() -> TestResult {
    let dispatcher = RecordingNotificationDispatcher::default();
    dispatcher.set_user_undeliverable(USER_A.to_uppercase().as_str(), true);
    assert!(
        !dispatcher
            .dispatch_page(PROJ, "log-1", USER_A, "Paged")
            .await?
    );
    dispatcher.set_user_undeliverable(USER_A, false);
    assert!(
        dispatcher
            .dispatch_page(PROJ, "log-1", USER_A, "Paged")
            .await?
    );

    let facts = ReadinessFacts {
        profile: UserReadinessProfile {
            user_id: USER_B.to_string(),
            ..UserReadinessProfile::default()
        },
        ..ReadinessFacts::default()
    };
    let settings = ProjectReadinessSettings::default();
    let person = assess(&facts, &settings, Vec::new(), Vec::new());
    dispatcher.set_reminder_failure(USER_B.to_uppercase().as_str(), true);
    assert_eq!(
        dispatcher.dispatch_setup_reminder(PROJ, &person).await,
        Err(DomainError::ServiceUnavailable(
            "SMTP delivery failed".to_string()
        ))
    );
    dispatcher.set_reminder_failure(USER_B, false);
    dispatcher.dispatch_setup_reminder(PROJ, &person).await?;

    let kinds: Vec<(String, String)> = dispatcher
        .sent()
        .into_iter()
        .map(|n| (n.kind, n.target_id))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("page".to_string(), USER_A.to_string()),
            ("setupReminder".to_string(), USER_B.to_string())
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_reference_ai_drafts_name_their_subject() -> TestResult {
    let ai = ReferenceAiDraftProvider;
    let mut request = DraftRequest {
        project_id: PROJ.to_string(),
        kind: DraftKind::IncidentNote(NoteAudience::Public),
        record_id: PROJ.to_string(),
        record_title: "Checkout down".to_string(),
        template: None,
        reader: InteractionProps::root(),
        llm_provider_id: None,
    };
    assert_eq!(
        ai.generate_draft(&request).await?,
        "AI public note (Default) for Checkout down."
    );
    // An empty template is no template, as Node's `if (template)` reads it.
    request.kind = DraftKind::EpisodePostmortem;
    request.template = Some(String::new());
    assert_eq!(
        ai.generate_draft(&request).await?,
        "# Postmortem: Checkout down\n\nTemplate: Standard Postmortem\n\n## Summary\nAutomated draft generated for Checkout down."
    );
    request.kind = DraftKind::AlertNote;
    request.template = Some("Triage".to_string());
    assert_eq!(
        ai.generate_draft(&request).await?,
        "AI internal note (Triage) for Checkout down."
    );
    let out = ai
        .summarize_call_transcript(PROJ, "call", "\n  \nAll quiet here.", None)
        .await?;
    assert_eq!(
        out.summary_text,
        "Call summary based on transcript: All quiet here."
    );
    assert_eq!(out.suggested_root_cause, None);
    assert_eq!(out.summary["linesRead"], serde_json::json!(1));
    assert_eq!(out.summary["partsRead"], serde_json::json!(1));
    assert_eq!(
        out.summary["rootCause"]["outcome"],
        serde_json::json!("NotEnoughDiscussion")
    );
    let empty = ai.summarize_call_transcript(PROJ, "call", "", None).await?;
    assert_eq!(empty.suggested_root_cause, None);
    assert_eq!(empty.summary["linesRead"], serde_json::json!(0));
    assert_eq!(empty.summary["partsRead"], serde_json::json!(0));
    Ok(())
}

// ---------------------------------------------------------------------------
// The incidents store
// ---------------------------------------------------------------------------

fn row(
    id: &str,
    starts: chrono::DateTime<Utc>,
    ends: Option<chrono::DateTime<Utc>>,
) -> StateTimelineRow {
    StateTimelineRow {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        record_kind: Kind::Incident,
        record_id: "d1111111-1111-4111-8111-111111111111".to_string(),
        state_id: ST_CREATED.to_string(),
        state_name: "Created".to_string(),
        is_created_state: true,
        is_resolved_state: false,
        starts_at: starts,
        ends_at: ends,
        deleted_at: None,
    }
}

async fn timeline_rows_are_read_by_start_then_end_with_open_rows_last_then_id() -> TestResult {
    let (_, store, ..) = in_memory();
    let t0 = at(2026, 5, 1, 0, 0)?;
    let record = "d1111111-1111-4111-8111-111111111111";
    for r in [
        row("0000000a-0000-4000-8000-00000000000e", t0, None),
        row("0000000a-0000-4000-8000-00000000000d", t0, None),
        row(
            "0000000a-0000-4000-8000-00000000000c",
            t0,
            Some(t0 + Duration::hours(2)),
        ),
        row(
            "0000000a-0000-4000-8000-00000000000b",
            t0,
            Some(t0 + Duration::hours(1)),
        ),
        row(
            "0000000a-0000-4000-8000-00000000000a",
            t0 - Duration::hours(1),
            None,
        ),
    ] {
        store.save_timeline_row(r).await?;
    }
    let mut deleted = row("0000000a-0000-4000-8000-00000000000f", t0, None);
    deleted.deleted_at = Some(t0);
    store.save_timeline_row(deleted).await?;

    let ids: Vec<String> = store
        .list_timeline_rows(Kind::Incident, &record.to_uppercase())
        .await?
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        ids,
        vec![
            "0000000a-0000-4000-8000-00000000000a",
            "0000000a-0000-4000-8000-00000000000b",
            "0000000a-0000-4000-8000-00000000000c",
            "0000000a-0000-4000-8000-00000000000d",
            "0000000a-0000-4000-8000-00000000000e",
        ]
    );
    // Rows that start together: an ended row before the open ones, and two open rows
    // told apart by id.
    let other = "d2222222-2222-4222-8222-222222222222";
    for (id, ends_at) in [
        (
            "0000000b-0000-4000-8000-000000000000",
            Some(t0 + Duration::hours(1)),
        ),
        ("0000000b-0000-4000-8000-000000000002", None),
        ("0000000b-0000-4000-8000-000000000001", None),
    ] {
        let mut stored = row(id, t0, ends_at);
        stored.record_id = other.to_string();
        store.save_timeline_row(stored).await?;
    }
    let ids: Vec<String> = store
        .list_timeline_rows(Kind::Incident, other)
        .await?
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        ids,
        vec![
            "0000000b-0000-4000-8000-000000000000",
            "0000000b-0000-4000-8000-000000000001",
            "0000000b-0000-4000-8000-000000000002",
        ]
    );
    Ok(())
}

async fn records_are_listed_newest_first_per_project() -> TestResult {
    let (_, store, ..) = in_memory();
    let t0 = at(2026, 5, 1, 0, 0)?;
    let ids = [
        "d0000001-0000-4000-8000-000000000001",
        "d0000002-0000-4000-8000-000000000002",
        "d0000003-0000-4000-8000-000000000003",
    ];
    for (i, id) in ids.iter().enumerate() {
        let created = if i == 2 { t0 } else { t0 + Duration::hours(1) };
        store.upsert_incident(incident(id, created)).await?;
        store.upsert_alert(alert(id, created)).await?;
        store
            .upsert_episode(episode(id, EpisodeKind::Incident, created))
            .await?;
    }
    let mut elsewhere = alert("d0000009-0000-4000-8000-000000000009", t0);
    elsewhere.project_id = OTHER_PROJ.to_string();
    store.upsert_alert(elsewhere).await?;
    store
        .upsert_episode(episode(
            "d0000008-0000-4000-8000-000000000008",
            EpisodeKind::Alert,
            t0,
        ))
        .await?;

    let expected = vec![ids[0].to_string(), ids[1].to_string(), ids[2].to_string()];
    let incidents: Vec<String> = store
        .list_incidents(PROJ)
        .await?
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(incidents, expected);
    let alerts: Vec<String> = store
        .list_alerts(&PROJ.to_uppercase())
        .await?
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(alerts, expected);
    let episodes: Vec<String> = store
        .list_episodes(PROJ, EpisodeKind::Incident)
        .await?
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(episodes, expected);
    assert_eq!(
        store.get_alert(ids[0]).await?.map(|a| a.id),
        Some(ids[0].to_string())
    );
    Ok(())
}

async fn the_incidents_store_keeps_one_of_each_and_lists_in_a_stable_order() -> TestResult {
    let (_, store, ..) = in_memory();
    let incident_id = "d1111111-1111-4111-8111-111111111111";

    for id in [
        "51111111-1111-4111-8111-111111111112",
        "51111111-1111-4111-8111-111111111111",
    ] {
        store
            .upsert_action_item(PostmortemActionItemRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                incident_id: incident_id.to_string(),
                title: "Add an alert".to_string(),
                due_date: None,
                is_completed: false,
            })
            .await?;
    }
    let items: Vec<String> = store
        .list_action_items(incident_id)
        .await?
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(
        items,
        vec![
            "51111111-1111-4111-8111-111111111111",
            "51111111-1111-4111-8111-111111111112"
        ]
    );

    // A monitor starts in its project's first status: its projects come first, as in Node.
    for (project, name) in [(PROJ, "Prod"), (OTHER_PROJ, "Other")] {
        store
            .upsert_project(ProjectRecord::new(project, name))
            .await?;
    }
    let monitor = |id: &str, project: &str| MonitorSummary {
        id: id.to_string(),
        project_id: project.to_string(),
        name: "API".to_string(),
        monitor_type: "API".to_string(),
        status_page_ids: Vec::new(),
        on_call_policy_ids: Vec::new(),
        default_severity_id: None,
        monitor_group_ids: Vec::new(),
        monitor_steps: None,
    };
    store
        .upsert_monitor(monitor("81111111-1111-4111-8111-111111111111", PROJ))
        .await?;
    store
        .upsert_monitor(monitor("81111111-1111-4111-8111-111111111112", OTHER_PROJ))
        .await?;
    let monitors: Vec<String> = store
        .list_monitors(PROJ)
        .await?
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(monitors, vec!["81111111-1111-4111-8111-111111111111"]);

    Ok(())
}

// In memory only: Node finds affected resources across its resource tables and reads AI
// activity from its own logs; the Rust store reads neither yet.
#[tokio::test]
async fn affected_resources_and_ai_activity_are_kept_one_of_each_in_a_stable_order() -> TestResult {
    let (_, store, ..) = in_memory();
    let t0 = at(2026, 5, 1, 0, 0)?;
    let incident_id = "d1111111-1111-4111-8111-111111111111";
    let resource = |name: &str| AffectedResourceEntry {
        id: "a0000001-0000-4000-8000-000000000001".to_string(),
        project_id: PROJ.to_string(),
        kind: "host".to_string(),
        name: name.to_string(),
        subtitle: None,
        ..AffectedResourceEntry::default()
    };
    store.upsert_affected_resource(resource("web-1")).await?;
    store.upsert_affected_resource(resource("web-1b")).await?;
    let mut service = resource("checkout");
    service.kind = "service".to_string();
    store.upsert_affected_resource(service).await?;
    let names: Vec<String> = store
        .list_affected_resources(PROJ)
        .await?
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(names, vec!["web-1b".to_string(), "checkout".to_string()]);

    for (id, minutes) in [
        ("a1000001-0000-4000-8000-000000000001", 0),
        ("a1000002-0000-4000-8000-000000000002", 5),
        ("a1000000-0000-4000-8000-000000000000", 5),
    ] {
        store
            .add_ai_activity_log(AiActivityLogEntry {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                subject_kind: "incident".to_string(),
                subject_id: incident_id.to_string(),
                kind: "investigation".to_string(),
                outcome: "heldPage".to_string(),
                model: "m".to_string(),
                summary: "s".to_string(),
                created_at: t0 + Duration::minutes(minutes),
                ..AiActivityLogEntry::default()
            })
            .await?;
    }
    let logs: Vec<String> = store
        .list_ai_activity_logs(PROJ)
        .await?
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert_eq!(
        logs,
        vec![
            "a1000000-0000-4000-8000-000000000000",
            "a1000002-0000-4000-8000-000000000002",
            "a1000001-0000-4000-8000-000000000001"
        ]
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The on-call store
// ---------------------------------------------------------------------------

fn policy(id: &str, name: &str) -> OnCallPolicyRecord {
    OnCallPolicyRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        name: name.to_string(),
        repeat_policy_if_no_one_acknowledges: false,
        repeat_policy_if_no_one_acknowledges_no_of_times: 0,
        owner_team_ids: Vec::new(),
    }
}

fn schedule(id: &str, name: &str) -> OnCallScheduleRecord {
    OnCallScheduleRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        name: name.to_string(),
        timezone: None,
        layers: Vec::new(),
        owner_team_ids: Vec::new(),
        covers_only_active_hours: false,
        roster_off_hours_until: None,
        ..OnCallScheduleRecord::default()
    }
}

async fn policies_and_schedules_are_listed_by_name_then_id() -> TestResult {
    let (_, _, oncall, ..) = in_memory();
    for (id, name) in [
        ("e0000002-0000-4000-8000-000000000002", "Primary"),
        ("e0000001-0000-4000-8000-000000000001", "Primary"),
        ("e0000003-0000-4000-8000-000000000003", "Backup"),
    ] {
        oncall.upsert_policy(policy(id, name)).await?;
        oncall.upsert_schedule(schedule(id, name)).await?;
    }
    let expected = vec![
        "e0000003-0000-4000-8000-000000000003".to_string(),
        "e0000001-0000-4000-8000-000000000001".to_string(),
        "e0000002-0000-4000-8000-000000000002".to_string(),
    ];
    let policies: Vec<String> = oncall
        .list_policies(PROJ)
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(policies, expected);
    let schedules: Vec<String> = oncall
        .list_schedules(&PROJ.to_uppercase())
        .await?
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(schedules, expected);
    assert_eq!(
        oncall
            .compare_and_save_schedule_layers(
                "e0000009-0000-4000-8000-000000000009",
                "v",
                Vec::new()
            )
            .await
            .map(|_| ()),
        Err(DomainError::NotFound(
            "On-call schedule not found.".to_string()
        ))
    );
    Ok(())
}

/// Layers saved to a version they are no longer at are refused in Node's words
/// (`ScheduleLayersSave.CONFLICT_MESSAGE`), as a save another one beat to the lock is.
async fn layers_saved_to_a_version_they_left_are_refused_as_node_refuses_them() -> TestResult {
    let (_, _, oncall, ..) = in_memory();
    let schedule = schedule("e0000009-0000-4000-8000-000000000009", "Primary");
    oncall.upsert_schedule(schedule.clone()).await?;
    let version = ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&schedule));
    assert_eq!(
        oncall
            .compare_and_save_schedule_layers(&schedule.id, &format!("{version}-old"), Vec::new())
            .await
            .map(|_| ()),
        Err(DomainError::Conflict(
            SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string()
        ))
    );
    assert!(oncall
        .compare_and_save_schedule_layers(&schedule.id, &version, Vec::new())
        .await
        .is_ok());
    Ok(())
}

fn execution_log(id: &str, created_at: chrono::DateTime<Utc>) -> ExecutionLogRecord {
    ExecutionLogRecord {
        id: id.to_uppercase(),
        project_id: PROJ.to_uppercase(),
        on_call_duty_policy_id: "e0000001-0000-4000-8000-000000000001".to_string(),
        record_kind: TriggeredRecordKind::Incident,
        record_id: "d1111111-1111-4111-8111-111111111111".to_string(),
        trigger_title: "Checkout down".to_string(),
        status: OnCallDutyPolicyStatus::Executing,
        status_message: String::new(),
        last_executed_escalation_rule_order: 1,
        last_executed_escalation_rule_id: None,
        last_escalation_rule_executed_at: None,
        executed_policy_repeats: 0,
        user_notification_event_count: 0,
        wait_until: None,
        acknowledged_by_user_id: None,
        acknowledged_at: None,
        created_at,
        passed_on_user_ids: Vec::new(),
        is_test_page: false,
        test_page_record_kind: None,
        test_page_severity_id: None,
        started_by_user_id: None,
        execute_next_escalation_rule_in_minutes: 0,
        walks_escalation: false,
        is_observer_page: false,
        triggered_by_workflow_id: None,
        triggered_by_workflow_name: None,
        triggered_by_user_id: None,
        page_again_number: 0,
    }
}

async fn an_escalation_step_is_claimed_once_and_given_back_only_by_its_claim() -> TestResult {
    let (_, _, oncall, ..) = in_memory();
    let t0 = at(2026, 5, 1, 0, 0)?;
    let (a, b, c) = (
        "e2000002-0000-4000-8000-000000000002",
        "e2000001-0000-4000-8000-000000000001",
        "e2000003-0000-4000-8000-000000000003",
    );
    oncall.upsert_execution_log(execution_log(a, t0)).await?;
    oncall.upsert_execution_log(execution_log(b, t0)).await?;
    oncall
        .upsert_execution_log(execution_log(c, t0 + Duration::hours(1)))
        .await?;
    // Newest first, then by id; stored lower-cased.
    let ids: Vec<String> = oncall
        .list_execution_logs(PROJ)
        .await?
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert_eq!(ids, vec![c.to_string(), b.to_string(), a.to_string()]);

    let missing = "e2000009-0000-4000-8000-000000000009";
    let (t1, t2) = (t0 + Duration::minutes(5), t0 + Duration::minutes(6));
    assert!(!oncall.claim_escalation_advance(missing, None, t1).await?);
    assert!(
        oncall
            .claim_escalation_advance(&a.to_uppercase(), None, t1)
            .await?
    );
    // A second claim from the same step finds it taken.
    assert!(!oncall.claim_escalation_advance(a, None, t2).await?);
    // Given back only by the claim that took it.
    assert!(
        !oncall
            .give_back_escalation_advance(missing, t1, None)
            .await?
    );
    assert!(!oncall.give_back_escalation_advance(a, t2, None).await?);
    assert!(oncall.give_back_escalation_advance(a, t1, None).await?);
    let log = oncall.get_execution_log(a).await?.ok_or("log")?;
    assert_eq!(log.last_escalation_rule_executed_at, None);
    // A run that is over is never claimed.
    let mut done = execution_log(b, t0);
    done.status = OnCallDutyPolicyStatus::ExecutionCompleted;
    oncall.upsert_execution_log(done).await?;
    assert!(!oncall.claim_escalation_advance(b, None, t1).await?);
    Ok(())
}

async fn an_escalation_rule_is_deleted_from_its_own_policy_only() -> TestResult {
    let (_, _, oncall, ..) = in_memory();
    let policy_id = "e0000001-0000-4000-8000-000000000001";
    let rule_id = "e1000001-0000-4000-8000-000000000001";
    oncall
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: vec![USER_A.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    assert!(
        !oncall
            .delete_escalation_rule("e0000002-0000-4000-8000-000000000002", rule_id)
            .await?
    );
    assert!(
        !oncall
            .delete_escalation_rule(policy_id, "e1000009-0000-4000-8000-000000000009")
            .await?
    );
    assert!(
        oncall
            .delete_escalation_rule(&policy_id.to_uppercase(), &rule_id.to_uppercase())
            .await?
    );
    assert!(oncall.list_escalation_rules(policy_id).await?.is_empty());
    Ok(())
}

async fn overrides_are_listed_by_start_then_in_the_order_they_were_added() -> TestResult {
    // loadOverridesForProjects sorts by startsAt, then createdAt: the one added first.
    let (_, _, oncall, ..) = in_memory();
    let t0 = at(2026, 5, 1, 0, 0)?;
    let stored = |id: &str, hours: i64| StoredUserOverride {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        record: UserOverrideRecord {
            override_user_id: USER_A.to_uppercase(),
            route_alerts_to_user_id: Some(String::new()),
            on_call_duty_policy_id: Some(String::new()),
            starts_at: t0 + Duration::hours(hours),
            ends_at: t0 + Duration::hours(hours + 1),
        },
    };
    for (id, hours) in [
        ("0e000002-0000-4000-8000-000000000002", 0),
        ("0e000001-0000-4000-8000-000000000001", 0),
        ("0e000000-0000-4000-8000-000000000000", 3),
    ] {
        oncall.upsert_override(stored(id, hours)).await?;
    }
    // Changed after the others were added, it keeps the place it was added at.
    oncall
        .upsert_override(stored("0E000002-0000-4000-8000-000000000002", 0))
        .await?;
    let listed = oncall.list_overrides(PROJ).await?;
    let ids: Vec<&str> = listed.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "0e000002-0000-4000-8000-000000000002",
            "0e000001-0000-4000-8000-000000000001",
            "0e000000-0000-4000-8000-000000000000"
        ]
    );
    // Stored lower-cased, with a blank route or policy read as none.
    assert_eq!(listed[0].record.override_user_id, USER_A);
    assert_eq!(listed[0].record.route_alerts_to_user_id, None);
    assert_eq!(listed[0].record.on_call_duty_policy_id, None);
    Ok(())
}

async fn teams_and_paging_ladders_are_kept_per_project_and_person() -> TestResult {
    let (_, incidents, oncall, _, _, _, people) = in_memory();
    incidents
        .upsert_project(ProjectRecord::new(PROJ, "Acme"))
        .await?;
    people.add_methods(PROJ, USER_A, &["SMS"]).await?;
    let t0 = at(2026, 5, 1, 0, 0)?;
    for (id, project) in [(TEAM_1, PROJ), (TEAM_2, OTHER_PROJ)] {
        oncall
            .upsert_team(TeamRecord {
                id: id.to_uppercase(),
                project_id: project.to_string(),
                name: "SRE".to_string(),
                member_user_ids: vec![USER_A.to_uppercase()],
                created_at: t0,
            })
            .await?;
    }
    let team = oncall.get_team(TEAM_1).await?.ok_or("team")?;
    assert_eq!(team.member_user_ids, vec![USER_A.to_string()]);
    let teams: Vec<String> = oncall
        .list_teams(PROJ)
        .await?
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(teams, vec![TEAM_1.to_string()]);

    let step = |minutes: u32, method: &str| PagingLadderStep {
        start_after_minutes: minutes,
        method_type: method.to_string(),
        method_id: None,
    };
    assert!(oncall.get_default_paging_ladder(PROJ).await?.is_empty());
    oncall
        .set_default_paging_ladder(&PROJ.to_uppercase(), vec![step(0, "Push"), step(5, "Call")])
        .await?;
    assert_eq!(
        oncall.get_default_paging_ladder(PROJ).await?,
        vec![step(0, "Push"), step(5, "Call")]
    );
    assert!(oncall
        .get_user_paging_ladder(PROJ, USER_A)
        .await?
        .is_empty());
    oncall
        .set_user_paging_ladder(PROJ, &USER_A.to_uppercase(), vec![step(1, "SMS")])
        .await?;
    // Read from the rules, a step names the number it texts; in memory it stays as it was saved.
    let ladder = oncall
        .get_user_paging_ladder(&PROJ.to_uppercase(), USER_A)
        .await?;
    let steps: Vec<(u32, &str)> = ladder
        .iter()
        .map(|step| (step.start_after_minutes, step.method_type.as_str()))
        .collect();
    assert_eq!(steps, [(1, "SMS")]);
    assert!(oncall
        .get_user_paging_ladder(PROJ, USER_C)
        .await?
        .is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// The domain state
// ---------------------------------------------------------------------------

async fn a_product_switched_off_on_the_server_is_refused_as_node_refuses_it() -> TestResult {
    let (domain, store, ..) = in_memory();
    assert_eq!(
        domain.assert_product_enabled(Some(PROJ), "Incidents").await,
        Ok(())
    );
    // ServerProducts.assertProductIsOn: ProductSwitchedOffException, a 403, in
    // getProductOffMessage's words with the product's title.
    for (product, title) in [
        ("OnCall", "On-Call"),
        ("ScheduledMaintenance", "Scheduled Maintenance"),
        ("Incidents", "Incidents"),
    ] {
        domain
            .server_disabled_products
            .write()
            .insert(product.to_string());
        let refusal = domain.assert_product_enabled(Some(PROJ), product).await;
        assert_eq!(
            refusal,
            Err(DomainError::Forbidden(format!(
                "{title} is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted."
            )))
        );
        assert_eq!(
            refusal.map_err(|e| e.status_code()),
            Err(StatusCode::FORBIDDEN)
        );
    }
    // A project switches no product off: its product settings only hide one from its
    // menus, and a hidden product still works.
    store
        .upsert_project(ProjectRecord::new(PROJ, "Prod"))
        .await?;
    assert_eq!(
        domain.assert_product_enabled(Some(PROJ), "Alerts").await,
        Ok(())
    );
    Ok(())
}

#[test]
fn the_domain_state_debug_names_its_clock_and_no_secret() -> TestResult {
    let t0 = at(2026, 1, 2, 3, 4)?;
    let resolver = Arc::new(InMemoryAuthResolver::new("secret"));
    let (_, store, oncall, dispatcher, transcripts, _) =
        IncidentsDomainState::in_memory(resolver.clone(), "enc");
    let domain = IncidentsDomainState::new(
        resolver,
        store,
        oncall,
        Arc::new(ReferenceAiDraftProvider),
        transcripts,
        dispatcher,
        "a-very-secret-key",
        Arc::new(ManualClock::new(t0)),
        IncidentsSharedParts::in_process(),
    );
    let accounts = InMemoryTwilioAccounts::new();
    let account = TwilioAccount {
        account_sid: concat!("AC", "0123456789abcdef", "0123456789abcdef").to_string(),
        auth_token: "a-very-secret-auth-token".to_string(),
    };
    accounts.add_project_account(PROJ, account.clone());
    accounts.set_server_account(Some(account));
    domain.set_twilio_accounts(Arc::new(accounts));
    domain.set_public_base_url("https://oneuptime.example.com/");
    let debug = format!("{domain:?}");
    assert!(debug.starts_with("IncidentsDomainState { clock: ManualClock"));
    assert!(debug.contains("Twilio account AC…cdef"));
    // It also says which shared parts it was built with: here neither the server's
    // audit log nor Valkey.
    assert!(debug.ends_with(
        "public_base_url: Some(\"https://oneuptime.example.com\"), \
         has_audit_emitter: false, cache_in_valkey: false, .. }"
    ));
    assert!(!debug.contains("a-very-secret-key"));
    assert!(!debug.contains("a-very-secret-auth-token"));
    assert!(!debug.contains("0123456789abcdef0123456789abcdef"));
    Ok(())
}

#[tokio::test]
async fn payment_tenant_sso_and_timeout_errors_keep_their_own_status() -> TestResult {
    // Response.sendErrorResponse answers with the exception's own code.
    let m = || "m".to_string();
    let cases = [
        (DbError::PaymentRequired(m()), 402),
        (DbError::TenantNotFound(m()), 405),
        (DbError::SsoRequired(m()), 406),
        (DbError::QueryTimeout(m()), 504),
    ];
    for (db, status) in cases {
        let error = DomainError::from(db);
        assert_eq!(error.status_code().as_u16(), status);
        let response = error.into_response();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(body_of(response).await?, json!({ "message": "m" }));
    }
    Ok(())
}

/// A failure of the server's own tells the person nothing of the database, and gives the
/// reference by which its reason is found in the log. One in words meant for them keeps the words.
#[tokio::test]
async fn an_unexplained_failure_gives_a_reference_and_not_the_databases_words() -> TestResult {
    const WHY: &str = "error returned from database: canceling statement due to lock timeout";
    const SAID: &str = "The page could not be written. Try again.";
    let failed = answered(|| DomainError::from(DbError::Database(WHY.to_string()))).await?;
    assert_eq!(failed.status, 500);
    assert_eq!(failed.body, unexplained(ErrorField::Message));
    let line = "ERROR [ref 0f1e2d3c] GET /api/asked was answered";
    assert_eq!(failed.log, [format!("{line} 500: {WHY}")]);

    let explained: [(fn() -> DbError, u16); 3] = [
        (|| DbError::Failed(SAID.to_string()), 500),
        (|| DbError::ServiceUnavailable(SAID.to_string()), 503),
        (|| DbError::QueryTimeout(SAID.to_string()), 504),
    ];
    for (error, status) in explained {
        let told = answered(move || DomainError::from(error())).await?;
        assert_eq!(told.status, status);
        assert_eq!(
            told.body,
            json!({ "message": SAID, "reference": "0f1e2d3c" })
        );
        assert_eq!(told.log, [format!("{line} {status}: {SAID}")]);
    }

    // A refusal is told as it was.
    let refused = answered(|| DomainError::RecordInAnotherEpisode("Taken.".to_string())).await?;
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.body,
        json!({ "message": "Taken.", "errorCode": "RecordInAnotherEpisode" })
    );
    assert!(refused.log.is_empty(), "{:?}", refused.log);
    Ok(())
}

ou_domain_incidents::twin_tests!(
    timeline_rows_are_read_by_start_then_end_with_open_rows_last_then_id,
    records_are_listed_newest_first_per_project,
    the_incidents_store_keeps_one_of_each_and_lists_in_a_stable_order,
    policies_and_schedules_are_listed_by_name_then_id,
    layers_saved_to_a_version_they_left_are_refused_as_node_refuses_them,
    an_escalation_step_is_claimed_once_and_given_back_only_by_its_claim,
    an_escalation_rule_is_deleted_from_its_own_policy_only,
    overrides_are_listed_by_start_then_in_the_order_they_were_added,
    teams_and_paging_ladders_are_kept_per_project_and_person,
    a_product_switched_off_on_the_server_is_refused_as_node_refuses_it,
);
