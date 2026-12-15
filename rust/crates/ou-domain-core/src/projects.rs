//! Wave 1 (`#13739`) — `ProjectAPI`, companion project routers (`ProjectCanSendAPI`,
//! `ProjectProductsAPI`, `ProjectSsoAPI`, `ProjectOidcAPI`, `MemberOnboardingAPI`),
//! and `TeamMemberAPI`.

use crate::billing_projects;
use crate::state::{
    CoreDomainState, MemberOnboardingState, ProjectRecord, TeamMemberRecord, UserRecord,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_master_admin,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, holds_any_of, no_cache_json,
    no_store_json, parse_json_object, parse_uuid, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{SecondsFormat, TimeZone, Utc};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::invitation_sso_sign_in::{
    sign_expiring_invitation_token, INVITATION_SSO_SIGN_IN_EXPIRY_DAYS,
};
use ou_db_pg::server_products::{
    parse_server_products_settings, parse_server_products_starting_value, product_off_message,
    server_products_off, OffProduct, ProductKey, ServerProductOffReason,
};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Exact message returned when clearing saved sign-in settings without managed SSO enabled.
pub const CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE: &str = "This project does not manage its people's sign-in with SSO, so their passwords and second steps still sign them in. Turn on Require SSO to Sign In and Manage Sign-In with SSO first.";

/// Exact message returned when a non-owner attempts to clear saved sign-in settings.
pub const CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE: &str =
    "Only Project Owners can clear the sign-in settings this project's people saved.";

/// Exact message returned when trying to remove or leave as the last accepted member of a required team.
pub const LAST_TEAM_MEMBER_ERROR_MESSAGE: &str =
    "This team must have at least one accepted member. Add another member before removing the last one.";

/// Exact message returned when looking up an invitation link by project + email
/// for an address no longer invited to that project (`INVITATION_NOT_IN_PROJECT_MESSAGE`).
pub const INVITATION_NOT_IN_PROJECT_MESSAGE: &str =
    "This person is not invited to this project any more, so there is no invitation link to send. Invite them again from the project's Users page.";

/// Exact message refusing a member search or invite suggestion of fewer than
/// two letters (Node's `readProjectMemberSearchText`).
pub const MEMBER_SEARCH_TOO_SHORT_MESSAGE: &str =
    "Type at least 2 letters to search the project's members.";

/// Mounts all Project, Project companion, Onboarding, and TeamMember routes.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        // ProjectAPI
        .route("/project/list-user-projects", post(list_user_projects))
        .route(
            "/project/{id}/change-plan",
            put(billing_projects::change_plan),
        )
        .route(
            "/project/{id}/extend-trial",
            put(billing_projects::extend_trial),
        )
        .route(
            "/project/{id}/admin-change-plan",
            put(billing_projects::admin_change_plan),
        )
        .route(
            "/project/{id}/adjust-balance",
            put(billing_projects::adjust_balance),
        )
        .route(
            "/project/{id}/admin-invoices",
            get(billing_projects::admin_invoices),
        )
        .route(
            "/project/{id}/admin-void-invoice",
            put(billing_projects::admin_void_invoice),
        )
        .route("/project/{id}/numbering", get(get_numbering))
        .route(
            "/project/{id}/resolved-record-retention",
            get(get_resolved_record_retention),
        )
        .route(
            "/project/{id}/resolved-record-retention/count",
            post(count_resolved_record_retention),
        )
        .route(
            "/project/{id}/telemetry-retention-limits",
            get(get_telemetry_retention_limits),
        )
        .route(
            "/project/{id}/saved-sign-in-settings",
            get(get_saved_sign_in_settings),
        )
        .route(
            "/project/{id}/saved-sign-in-settings/clear",
            post(clear_saved_sign_in_settings),
        )
        .route(
            "/project/{id}/saved-sign-in-settings/people",
            post(get_saved_sign_in_settings_people),
        )
        .route(
            "/project/{id}/saved-sign-in-settings/people/{userId}/clear",
            post(clear_person_saved_sign_in_settings),
        )
        .route(
            "/project/{id}/delete-project",
            post(billing_projects::delete_project),
        )
        // Companion project routers
        .route("/project-can-send", get(project_can_send))
        .route("/project-products", get(get_project_products))
        .route(
            "/project-products/visibility",
            post(update_project_products_visibility),
        )
        .route("/project-products/pins", post(update_project_products_pins))
        .route("/project-sso/{projectId}/sso-list", post(list_project_sso))
        .route(
            "/project-oidc/{projectId}/oidc-list",
            post(list_project_oidc),
        )
        .route("/member-onboarding", get(get_member_onboarding))
        .route("/member-onboarding/config", post(update_onboarding_config))
        .route("/member-onboarding/complete", post(complete_onboarding))
        .route("/member-onboarding/defer", post(defer_onboarding))
        // TeamMemberAPI (intentionally NO `/team-member/is-user-registered` route!)
        .route("/team-member/search-members", post(search_members))
        .route("/team-member/invite-suggestions", post(invite_suggestions))
        .route(
            "/team-member/invite-suggestions-in-project/{id}",
            post(invite_suggestions_in_project),
        )
        .route("/team-member/invitation-link", post(invitation_link))
        .route("/team-member/not-signed-up", post(not_signed_up))
        .route(
            "/team-member/invitation-emails-not-sent",
            post(invitation_emails_not_sent),
        )
        .route(
            "/team-member/invitation-emails-not-sent-in-projects",
            post(invitation_emails_not_sent_in_projects),
        )
        .route(
            "/team-member/{id}/resend-invitation",
            post(resend_invitation),
        )
        .route(
            "/team-member/project-removal-reach",
            post(project_removal_reach),
        )
        .route(
            "/team-member/remove-user-from-project",
            post(remove_user_from_project),
        )
        .route("/team-member/{id}/leave", post(leave_team))
}

async fn require_project(
    state: &CoreDomainState,
    project_id: &str,
) -> Result<ProjectRecord, DomainError> {
    state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))
}

/// Shared invariant guard ensuring removing `removing_member_ids` from `project_id`
/// never leaves any team with `should_have_at_least_one_member == true` without an accepted member.
pub(crate) async fn enforce_team_minimum_member_invariant(
    state: &CoreDomainState,
    project_id: &str,
    removing_member_ids: &HashSet<String>,
) -> Result<(), DomainError> {
    let teams = state.store.list_teams_in_project(project_id).await?;
    let members = state.store.list_team_members_in_project(project_id).await?;

    for team in teams {
        if !team.should_have_at_least_one_member {
            continue;
        }
        let team_accepted: Vec<&TeamMemberRecord> = members
            .iter()
            .filter(|m| m.team_id.eq_ignore_ascii_case(&team.id) && m.has_accepted_invitation)
            .collect();
        let touching_accepted = team_accepted
            .iter()
            .any(|m| removing_member_ids.contains(&m.id.to_ascii_lowercase()));
        if !touching_accepted {
            continue;
        }
        let remaining = team_accepted
            .iter()
            .filter(|m| !removing_member_ids.contains(&m.id.to_ascii_lowercase()))
            .count();
        if remaining == 0 {
            return Err(DomainError::BadData(
                LAST_TEAM_MEMBER_ERROR_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// Removes a user from all teams in `project_id`, enforcing `shouldHaveAtLeastOneMember`.
pub(crate) async fn remove_user_memberships_in_project(
    state: &CoreDomainState,
    project_id: &str,
    target_user_id: &str,
) -> Result<usize, DomainError> {
    let members = state.store.list_team_members_in_project(project_id).await?;
    let to_remove: Vec<String> = members
        .iter()
        .filter(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(target_user_id))
        })
        .map(|m| m.id.to_ascii_lowercase())
        .collect();
    if to_remove.is_empty() {
        return Ok(0);
    }
    let set: HashSet<String> = to_remove.iter().cloned().collect();
    enforce_team_minimum_member_invariant(state, project_id, &set).await?;
    let mut removed = 0usize;
    for id in to_remove {
        removed += usize::from(state.store.delete_team_member(&id).await?);
    }
    Ok(removed)
}

// ============================================================================
// ProjectAPI Handlers (Numbering, Retention, Telemetry Limits, Saved Sign-In)
// ============================================================================

const NUMBERING_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadProject",
    "ProjectApiKey",
    "ProjectUser",
];

const RETENTION_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadProject",
    "ProjectApiKey",
    "ProjectUser",
];

const TELEMETRY_RETENTION_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadProject",
];

const CHOOSE_PRODUCTS_PERMISSIONS: &[&str] = &["ProjectOwner", "ProjectAdmin", "EditProject"];

const VALID_SERVER_MAX_RETENTION_DAYS: &[i32] = &[30, 60, 90, 180, 365, 730, 1095];

fn assert_path_project_matches_tenant(
    id_param: &str,
    tenant_project_id: &str,
) -> Result<String, DomainError> {
    let parsed = Uuid::parse_str(id_param.trim())
        .map(|u| u.to_string())
        .map_err(|_| {
            DomainError::NotAuthorized(
                "You are not authorized to access this project's data.".to_string(),
            )
        })?;
    if !parsed.eq_ignore_ascii_case(tenant_project_id) {
        return Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string(),
        ));
    }
    Ok(parsed)
}

fn next_number_of(highest: u64, starts_at: Option<u64>) -> u64 {
    highest.saturating_add(1).max(starts_at.unwrap_or(1))
}

fn opt_prefix(s: &str) -> Option<&str> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

async fn get_numbering(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let tenant_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &tenant_id)?;
    let project_id = assert_path_project_matches_tenant(&id, &tenant_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        NUMBERING_READ_PERMISSIONS,
        "You do not have permission to read this project's numbering.",
    )?;
    let project = require_project(&state, &project_id).await?;
    let n = &project.numbering;
    let entries = vec![
        json!({
            "kind": "Incident",
            "prefix": opt_prefix(&n.incident_prefix),
            "highestNumber": n.incident_counter,
            "nextNumber": next_number_of(n.incident_counter, n.incident_numbers_start_at),
            "numbersStartAt": n.incident_numbers_start_at,
        }),
        json!({
            "kind": "IncidentEpisode",
            "prefix": opt_prefix(&n.incident_episode_prefix),
            "highestNumber": n.incident_episode_counter,
            "nextNumber": next_number_of(n.incident_episode_counter, n.incident_episode_numbers_start_at),
            "numbersStartAt": n.incident_episode_numbers_start_at,
        }),
        json!({
            "kind": "Alert",
            "prefix": opt_prefix(&n.alert_prefix),
            "highestNumber": n.alert_counter,
            "nextNumber": next_number_of(n.alert_counter, n.alert_numbers_start_at),
            "numbersStartAt": n.alert_numbers_start_at,
        }),
        json!({
            "kind": "AlertEpisode",
            "prefix": opt_prefix(&n.alert_episode_prefix),
            "highestNumber": n.alert_episode_counter,
            "nextNumber": next_number_of(n.alert_episode_counter, n.alert_episode_numbers_start_at),
            "numbersStartAt": n.alert_episode_numbers_start_at,
        }),
        json!({
            "kind": "ScheduledMaintenance",
            "prefix": opt_prefix(&n.scheduled_maintenance_prefix),
            "highestNumber": n.scheduled_maintenance_counter,
            "nextNumber": next_number_of(n.scheduled_maintenance_counter, n.scheduled_maintenance_numbers_start_at),
            "numbersStartAt": n.scheduled_maintenance_numbers_start_at,
        }),
        json!({
            "kind": "SecurityCase",
            "prefix": opt_prefix(&n.security_case_prefix),
            "highestNumber": n.security_case_counter,
            "nextNumber": next_number_of(n.security_case_counter, n.security_case_numbers_start_at),
            "numbersStartAt": n.security_case_numbers_start_at,
        }),
    ];
    Ok(no_cache_json(json!({ "numbering": entries })))
}

fn normalized_server_max_retention(days: Option<i32>) -> Option<i32> {
    days.filter(|d| VALID_SERVER_MAX_RETENTION_DAYS.contains(d))
}

async fn get_resolved_record_retention(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let tenant_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &tenant_id)?;
    let project_id = assert_path_project_matches_tenant(&id, &tenant_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        RETENTION_READ_PERMISSIONS,
        "You do not have permission to read this project's retention settings.",
    )?;
    let _ = require_project(&state, &project_id).await?;
    let global = state.store.get_global_config().await?;
    Ok(no_cache_json(json!({
        "incidentMaximumInDays": normalized_server_max_retention(global.max_incident_retention_in_days),
        "alertMaximumInDays": normalized_server_max_retention(global.max_alert_retention_in_days),
    })))
}

async fn count_resolved_record_retention(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let tenant_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &tenant_id)?;
    let project_id = assert_path_project_matches_tenant(&id, &tenant_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only a Project Owner or Project Admin can count records due for retention.",
    )?;

    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| matches!(*k, "Incident" | "Alert"))
        .ok_or_else(|| {
            DomainError::BadData("kind must be either Incident or Alert.".to_string())
        })?;
    let retention_in_days = payload
        .get("retentionInDays")
        .and_then(Value::as_i64)
        .filter(|d| *d > 0)
        .ok_or_else(|| {
            DomainError::BadData("retentionInDays must be a positive whole number.".to_string())
        })?;
    let keep_completed_postmortem = payload
        .get("keepIncidentsWithCompletedPostmortem")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let keep_postmortem_status_ids: Vec<String> = payload
        .get("keepIncidentsInPostmortemStatusIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s.trim()).ok().map(|u| u.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let _ = require_project(&state, &project_id).await?;
    match state
        .store
        .count_due_resolved_records(
            &project_id,
            kind,
            retention_in_days,
            keep_completed_postmortem,
            &keep_postmortem_status_ids,
        )
        .await
    {
        Ok((count, is_at_least)) => Ok(no_cache_json(json!({
            "count": count,
            "isAtLeast": is_at_least,
        }))),
        Err(_) => Ok(no_cache_json(json!({
            "count": Value::Null,
            "isAtLeast": false,
        }))),
    }
}

async fn get_telemetry_retention_limits(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let tenant_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &tenant_id)?;
    let project_id = assert_path_project_matches_tenant(&id, &tenant_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        TELEMETRY_RETENTION_READ_PERMISSIONS,
        "You do not have permission to read this project's telemetry retention settings.",
    )?;
    let project = require_project(&state, &project_id).await?;
    let global = state.store.get_global_config().await?;
    let server_max = global.max_telemetry_retention_in_days.filter(|d| *d > 0);
    let project_override = project.max_telemetry_retention_in_days;
    let (effective, source): (Option<i32>, Option<&str>) = match project_override {
        Some(0) => (None, Some("project")),
        Some(n) if n > 0 => (Some(n), Some("project")),
        _ => match server_max {
            Some(n) => (Some(n), Some("instance")),
            None => (None, None),
        },
    };
    Ok(no_cache_json(json!({
        "effectiveMaxInDays": effective,
        "source": source,
        "serverMaxInDays": server_max,
        "projectMaxOverrideInDays": project_override,
    })))
}

/// The project's people, other than the caller and master administrators,
/// who saved a way to sign in of their own - as they were read, so the
/// callers change exactly the accounts they counted.
async fn eligible_local_sign_in_members(
    state: &CoreDomainState,
    project_id: &str,
    caller_user_id: &str,
) -> Result<Vec<UserRecord>, DomainError> {
    let members = state.store.list_team_members_in_project(project_id).await?;
    let mut seen = HashSet::new();
    let mut eligible = Vec::new();
    for m in members {
        let Some(uid) = m.user_id else { continue };
        let lower = uid.to_ascii_lowercase();
        if lower == caller_user_id.to_ascii_lowercase() || !seen.insert(lower.clone()) {
            continue;
        }
        if let Some(user) = state.store.get_user(&lower).await? {
            if !user.is_master_admin
                && (user.has_local_sign_in
                    || user.password_hash.is_some()
                    || user.enable_two_factor_auth)
            {
                eligible.push(user);
            }
        }
    }
    Ok(eligible)
}

/// Forgets every way `user` saved to sign in of their own.
fn clear_saved_sign_in(mut user: UserRecord) -> UserRecord {
    user.password_hash = None;
    user.password_salt = None;
    user.has_local_sign_in = false;
    user.enable_two_factor_auth = false;
    user.totp_authenticators.clear();
    user.backup_code_hashes.clear();
    user.webauthn_credentials.clear();
    user
}

async fn get_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::from([("projectId".to_string(), project_id.clone())]),
        qp,
        None,
    )
    .await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner"],
        CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
    )?;
    let project = require_project(&state, &project_id).await?;
    let managed = project.require_sso_for_login && project.manage_sign_in_with_sso;
    let eligible = if managed {
        eligible_local_sign_in_members(&state, &project_id, &caller_id).await?
    } else {
        Vec::new()
    };
    Ok(Json(json!({
        "projectId": project.id,
        "managedWithSso": managed,
        "clearableUserCount": eligible.len(),
    })))
}

async fn clear_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::from([("projectId".to_string(), project_id.clone())]),
        qp,
        None,
    )
    .await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner"],
        CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
    )?;
    let project = require_project(&state, &project_id).await?;
    if !(project.require_sso_for_login && project.manage_sign_in_with_sso) {
        return Err(DomainError::BadData(
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE.to_string(),
        ));
    }

    let eligible = eligible_local_sign_in_members(&state, &project_id, &caller_id).await?;
    let cleared = eligible.len();
    for user in eligible {
        state.store.upsert_user(clear_saved_sign_in(user)).await?;
    }
    Ok(Json(json!({
        "projectId": project_id,
        "clearedUserCount": cleared,
    })))
}

async fn get_saved_sign_in_settings_people(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::from([("projectId".to_string(), project_id.clone())]),
        qp,
        Some(payload.clone()),
    )
    .await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner"],
        CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
    )?;
    let requested: HashSet<String> = payload
        .get("userIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let people: Vec<Value> = eligible_local_sign_in_members(&state, &project_id, &caller_id)
        .await?
        .into_iter()
        .filter(|user| requested.is_empty() || requested.contains(&user.id.to_ascii_lowercase()))
        .map(|user| {
            json!({
                "userId": user.id,
                "hasPassword": user.password_hash.is_some() || user.has_local_sign_in,
                "hasTwoFactorAuth": user.enable_two_factor_auth,
                "passkeyCount": user.webauthn_credentials.len(),
            })
        })
        .collect();
    Ok(Json(json!({
        "projectId": project_id,
        "people": people,
    })))
}

async fn clear_person_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    Path((id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::from([("projectId".to_string(), project_id.clone())]),
        qp,
        None,
    )
    .await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner"],
        CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
    )?;
    let project = require_project(&state, &project_id).await?;
    if !(project.require_sso_for_login && project.manage_sign_in_with_sso) {
        return Err(DomainError::BadData(
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE.to_string(),
        ));
    }
    let user = eligible_local_sign_in_members(&state, &project_id, &caller_id)
        .await?
        .into_iter()
        .find(|u| u.id.eq_ignore_ascii_case(&target_uid))
        .ok_or_else(|| {
            DomainError::NotFound(
                "No clearable saved sign-in settings found for this member.".to_string(),
            )
        })?;
    state.store.upsert_user(clear_saved_sign_in(user)).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "userId": target_uid,
        "cleared": true,
    })))
}

async fn list_user_projects(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let skip: usize = qp
        .get("skip")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let limit: usize = qp
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .min(1000);
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let include_customer_support = state.config.billing_enabled && props.is_master_admin;
    let all_projects = state
        .store
        .list_user_projects_wire(&uid, include_customer_support)
        .await?;
    let count = all_projects.len();
    let page: Vec<Value> = all_projects.into_iter().skip(skip).take(limit).collect();
    Ok(Json(json!({
        "data": page,
        "count": count,
        "skip": skip,
        "limit": limit,
    })))
}

// ============================================================================
// Companion Project Routers (`ProjectCanSendAPI`, `ProjectProductsAPI`, ...)
// ============================================================================

fn server_health_channel_failing(health: Option<&Value>, channel: &str) -> bool {
    health
        .and_then(|h| h.get(channel))
        .and_then(|c| c.get("status"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("failing"))
}

async fn project_can_send(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    if state.config.billing_enabled {
        return Ok(no_cache_json(json!({
            "email": true,
            "sms": true,
            "call": true,
        })));
    }
    let global = state.store.get_global_config().await?;
    let server_email = global.email_configured
        && global.email_set_up_problem.is_none()
        && !server_health_channel_failing(global.server_sending_health.as_ref(), "email");
    let server_sms = global.twilio_configured
        && global.sms_set_up_problem.is_none()
        && !server_health_channel_failing(global.server_sending_health.as_ref(), "sms");
    let server_call = global.twilio_configured
        && global.call_set_up_problem.is_none()
        && !server_health_channel_failing(global.server_sending_health.as_ref(), "call");
    Ok(no_cache_json(json!({
        "email": server_email,
        "sms": project.project_twilio_can_send_sms || server_sms,
        "call": project.project_twilio_can_send_call || server_call,
    })))
}

fn preset_shown_products(preset: &str) -> Option<&'static [&'static str]> {
    match preset {
        "uptime-and-status-pages" => Some(&[
            "monitors",
            "incidents",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
        ]),
        "incident-and-on-call" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
            "slos",
            "workflows",
            "runbooks",
            "forms",
        ]),
        "full-stack-observability" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
            "slos",
            "logs",
            "metrics",
            "traces",
            "profiles",
            "exceptions",
            "llm",
            "topology",
            "ai-chat",
            "ai-insights",
            "services",
            "databases",
            "queues",
            "rum",
            "dashboards",
            "workflows",
        ]),
        "infrastructure-and-cloud" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
            "slos",
            "metrics",
            "topology",
            "inventory",
            "hosts",
            "kubernetes",
            "docker",
            "docker-swarm",
            "podman",
            "proxmox",
            "openstack",
            "vmware",
            "xcp-ng",
            "ceph",
            "storage-arrays",
            "network",
            "iot",
            "cloud",
            "app-platforms",
            "serverless",
            "dashboards",
        ]),
        "security-and-data" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "logs",
            "data-observability",
            "security-events",
            "data-security",
            "inventory",
            "databases",
            "cloud",
            "dashboards",
            "workflows",
            "runbooks",
        ]),
        "everything" => Some(&[]),
        _ => None,
    }
}

pub(crate) fn compute_server_products_off(
    state: &CoreDomainState,
    global: &crate::state::GlobalConfigState,
) -> BTreeMap<ProductKey, ServerProductOffReason> {
    let settings =
        parse_server_products_settings(global.server_products_raw.as_ref()).or_else(|| {
            if global.server_products.is_empty() {
                None
            } else {
                let off: Vec<ProductKey> = ProductKey::ALL
                    .iter()
                    .copied()
                    .filter(|p| {
                        p.is_switchable() && global.server_products.get(p.as_str()) == Some(&false)
                    })
                    .collect();
                Some(ou_db_pg::server_products::ServerProductsSettings {
                    off,
                    changed_at: None,
                    changed_by_user_id: None,
                })
            }
        });
    let starting = parse_server_products_starting_value(&state.server_products_env);
    server_products_off(
        settings.as_ref(),
        &starting.off,
        state.disable_telemetry_ingestion,
    )
}

fn parse_project_product_settings(
    project: &ProjectRecord,
) -> (Vec<ProductKey>, Vec<ProductKey>, Option<&'static str>) {
    let Some(raw) = project
        .product_settings_raw
        .as_ref()
        .and_then(Value::as_object)
    else {
        return (Vec::new(), Vec::new(), None);
    };
    let chosen_by = raw.get("chosenBy").and_then(Value::as_str);
    if chosen_by == Some("goals") {
        return (Vec::new(), Vec::new(), None);
    }
    let hidden_set: HashSet<ProductKey> = raw
        .get("hidden")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(ProductKey::parse)
                .filter(|k| k.is_switchable())
                .collect()
        })
        .unwrap_or_default();
    let hidden: Vec<ProductKey> = ProductKey::ALL
        .iter()
        .copied()
        .filter(|k| hidden_set.contains(k))
        .collect();
    let kept_set: HashSet<ProductKey> = raw
        .get("keptHiddenWithData")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(ProductKey::parse)
                .filter(|k| hidden_set.contains(k))
                .collect()
        })
        .unwrap_or_default();
    let kept: Vec<ProductKey> = ProductKey::ALL
        .iter()
        .copied()
        .filter(|k| kept_set.contains(k))
        .collect();
    let chosen = if chosen_by == Some("member") {
        Some("member")
    } else {
        None
    };
    (hidden, kept, chosen)
}

fn build_product_settings_json(
    hidden: &[ProductKey],
    kept_hidden_with_data: &[ProductKey],
    user_id: &str,
    now_ms: i64,
) -> Value {
    let changed_at = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    json!({
        "hidden": hidden.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "keptHiddenWithData": kept_hidden_with_data.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "chosenBy": "member",
        "changedAt": changed_at,
        "changedByUserId": user_id,
    })
}

async fn build_project_products_answer(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    user_id: &str,
) -> Result<Value, DomainError> {
    let project = require_project(state, project_id).await?;
    let global = state.store.get_global_config().await?;
    let off_map = compute_server_products_off(state, &global);
    let (hidden, kept_hidden_with_data, chosen_by) = parse_project_product_settings(&project);

    let pinned: Vec<String> = project
        .user_pinned_products
        .get(&user_id.to_ascii_lowercase())
        .map(|list| {
            let mut seen = HashSet::new();
            list.iter()
                .filter_map(|k| ProductKey::parse(k))
                .filter(|k| seen.insert(*k))
                .take(5)
                .map(|k| k.as_str().to_string())
                .collect()
        })
        .unwrap_or_default();

    let usage_map = state
        .store
        .get_project_product_usage(project_id)
        .await
        .unwrap_or_default();
    let mut usage_json = Map::new();
    for key in ProductKey::ALL {
        if usage_map.get(key.as_str()) == Some(&true) {
            usage_json.insert(key.as_str().to_string(), json!("in-use"));
        }
    }

    let can_choose =
        props.is_master_admin || holds_any_of(props, project_id, CHOOSE_PRODUCTS_PERMISSIONS);

    let hidden_with_data: Vec<&str> = if can_choose {
        hidden
            .iter()
            .filter(|k| {
                usage_map.get(k.as_str()) == Some(&true) && !kept_hidden_with_data.contains(k)
            })
            .map(|k| k.as_str())
            .collect()
    } else {
        Vec::new()
    };

    let mut off_json = Map::new();
    for (product, reason) in &off_map {
        off_json.insert(product.as_str().to_string(), json!(reason.as_str()));
    }

    Ok(json!({
        "hidden": hidden.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "chosenBy": chosen_by,
        "pinned": pinned,
        "usage": usage_json,
        "neededPlans": {},
        "canChooseProducts": can_choose,
        "hiddenWithData": hidden_with_data,
        "offOnServer": off_json,
    }))
}

async fn get_project_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let answer = build_project_products_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

async fn update_project_products_visibility(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        CHOOSE_PRODUCTS_PERMISSIONS,
        "Only someone who may edit the project can choose the products it shows.",
    )?;

    let global = state.store.get_global_config().await?;
    let off_map = compute_server_products_off(&state, &global);
    let mut project = require_project(&state, &project_id).await?;
    let (current_hidden, current_kept, _) = parse_project_product_settings(&project);
    let usage_map = state
        .store
        .get_project_product_usage(&project_id)
        .await
        .unwrap_or_default();

    let assert_not_off = |product: ProductKey| -> Result<(), DomainError> {
        if let Some(&reason) = off_map.get(&product) {
            return Err(DomainError::BadData(product_off_message(OffProduct {
                product,
                reason,
            })));
        }
        Ok(())
    };

    let (next_hidden, next_kept): (Vec<ProductKey>, Vec<ProductKey>) = if payload.get("showAll")
        == Some(&Value::Bool(true))
    {
        (Vec::new(), Vec::new())
    } else if let Some(preset_val) = payload.get("preset") {
        let preset_str = preset_val.as_str().ok_or_else(|| {
            DomainError::BadData("Choose one of the workspace presets.".to_string())
        })?;
        let shown = preset_shown_products(preset_str).ok_or_else(|| {
            DomainError::BadData("Choose one of the workspace presets.".to_string())
        })?;
        if preset_str == "everything" {
            (Vec::new(), Vec::new())
        } else {
            let shown_set: HashSet<&str> = shown.iter().copied().collect();
            let hidden: Vec<ProductKey> = ProductKey::ALL
                .iter()
                .copied()
                .filter(|k| k.is_switchable() && !shown_set.contains(k.as_str()))
                .collect();
            let kept: Vec<ProductKey> = hidden
                .iter()
                .copied()
                .filter(|k| usage_map.get(k.as_str()) == Some(&true))
                .collect();
            (hidden, kept)
        }
    } else if let Some(hidden_val) = payload.get("hidden") {
        let arr = hidden_val.as_array().ok_or_else(|| {
            DomainError::BadData("Send hidden as a list of products, by their keys.".to_string())
        })?;
        let mut seen = HashSet::new();
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            let Some(k) = ProductKey::parse(s) else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            if !k.is_switchable() {
                return Err(DomainError::BadData(
                    "Users, Teams and Project Settings are always shown.".to_string(),
                ));
            }
            seen.insert(k);
        }
        let hidden: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| seen.contains(k))
            .collect();
        let kept: Vec<ProductKey> = hidden
            .iter()
            .copied()
            .filter(|k| usage_map.get(k.as_str()) == Some(&true))
            .collect();
        (hidden, kept)
    } else if let Some(products_val) = payload.get("products") {
        let arr = products_val
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| {
                    DomainError::BadData(
                        "Send a non-empty list of products, by their keys, such as logs or status-pages."
                            .to_string(),
                    )
                })?;
        let is_shown = payload
            .get("isShown")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Say whether to show the products: isShown must be true or false.".to_string(),
                )
            })?;
        let mut batch = Vec::new();
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            let Some(k) = ProductKey::parse(s) else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            if !k.is_switchable() {
                return Err(DomainError::BadData(
                    "Users, Teams and Project Settings are always shown.".to_string(),
                ));
            }
            if is_shown {
                assert_not_off(k)?;
            }
            batch.push(k);
        }
        let mut hidden_set: HashSet<ProductKey> = current_hidden.into_iter().collect();
        let mut kept_set: HashSet<ProductKey> = current_kept.into_iter().collect();
        for k in batch {
            if is_shown {
                hidden_set.remove(&k);
                kept_set.remove(&k);
            } else {
                hidden_set.insert(k);
                if usage_map.get(k.as_str()) == Some(&true) {
                    kept_set.insert(k);
                }
            }
        }
        let hidden: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| hidden_set.contains(k))
            .collect();
        let kept: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| kept_set.contains(k) && hidden_set.contains(k))
            .collect();
        (hidden, kept)
    } else {
        let product = payload
            .get("product")
            .and_then(Value::as_str)
            .and_then(ProductKey::parse)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Choose one of the products, by its key, such as logs or status-pages."
                        .to_string(),
                )
            })?;
        let is_shown = payload
            .get("isShown")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Say whether to show the product: isShown must be true or false.".to_string(),
                )
            })?;
        if !product.is_switchable() {
            return Err(DomainError::BadData(
                "Users, Teams and Project Settings are always shown.".to_string(),
            ));
        }
        if is_shown {
            assert_not_off(product)?;
        }
        let mut hidden_set: HashSet<ProductKey> = current_hidden.into_iter().collect();
        let mut kept_set: HashSet<ProductKey> = current_kept.into_iter().collect();
        if is_shown {
            hidden_set.remove(&product);
            kept_set.remove(&product);
        } else {
            hidden_set.insert(product);
            if usage_map.get(product.as_str()) == Some(&true) {
                kept_set.insert(product);
            }
        }
        let hidden: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| hidden_set.contains(k))
            .collect();
        let kept: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| kept_set.contains(k) && hidden_set.contains(k))
            .collect();
        (hidden, kept)
    };

    let settings_json = build_product_settings_json(&next_hidden, &next_kept, &uid, state.now_ms());
    project.visible_products = crate::pg_store::visible_products_of(Some(&settings_json));
    project.product_settings_raw = Some(settings_json);
    state.store.upsert_project(project).await?;

    let answer = build_project_products_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

async fn update_project_products_pins(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;

    let raw_pins = payload
        .get("pinned")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("Send pinned as a list of product keys.".to_string())
        })?;
    let mut pins: Vec<ProductKey> = Vec::new();
    let mut seen = HashSet::new();
    for item in raw_pins {
        let Some(s) = item.as_str() else {
            return Err(DomainError::BadData(
                "Choose known products to pin, by their keys.".to_string(),
            ));
        };
        let Some(key) = ProductKey::parse(s) else {
            return Err(DomainError::BadData(
                "Choose known products to pin, by their keys.".to_string(),
            ));
        };
        if seen.insert(key) {
            pins.push(key);
        }
    }
    if pins.len() > 5 {
        return Err(DomainError::BadData(
            "You can pin at most 5 products.".to_string(),
        ));
    }

    let global = state.store.get_global_config().await?;
    let off_map = compute_server_products_off(&state, &global);
    let mut project = require_project(&state, &project_id).await?;
    let before: Vec<ProductKey> = project
        .user_pinned_products
        .get(&uid.to_ascii_lowercase())
        .map(|l| l.iter().filter_map(|s| ProductKey::parse(s)).collect())
        .unwrap_or_default();
    for &pin in &pins {
        if !before.contains(&pin) {
            if let Some(&reason) = off_map.get(&pin) {
                return Err(DomainError::BadData(product_off_message(OffProduct {
                    product: pin,
                    reason,
                })));
            }
        }
    }
    project.user_pinned_products.insert(
        uid.to_ascii_lowercase(),
        pins.iter().map(|k| k.as_str().to_string()).collect(),
    );
    state.store.upsert_project(project).await?;

    let answer = build_project_products_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

async fn list_project_sso(
    State(state): State<Arc<CoreDomainState>>,
    Path(project_id_raw): Path<String>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Invalid project ID.")?;
    let project = state.store.get_project(&project_id).await?;
    Ok(Json(sign_in_provider_listing(
        project.as_ref().map_or(&[], |p| p.sso_providers.as_slice()),
    )))
}

async fn list_project_oidc(
    State(state): State<Arc<CoreDomainState>>,
    Path(project_id_raw): Path<String>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Invalid project ID.")?;
    let project = state.store.get_project(&project_id).await?;
    Ok(Json(sign_in_provider_listing(
        project
            .as_ref()
            .map_or(&[], |p| p.oidc_providers.as_slice()),
    )))
}

/// What the sign-in page may know of a project's SSO or OIDC providers,
/// asked before anyone has signed in: the enabled ones, each by its id, name
/// and description only (Node's ProjectSsoAPI / ProjectOidcAPI select those
/// three where `isEnabled`), never the rest of the configuration - an OIDC
/// provider's client secret, say. A project that does not exist has none,
/// as in Node, rather than telling an anonymous caller which ids are taken.
fn sign_in_provider_listing(providers: &[Value]) -> Value {
    let listed: Vec<Value> = providers
        .iter()
        .filter(|p| p.get("isEnabled").and_then(Value::as_bool) == Some(true))
        .map(|p| {
            json!({
                "_id": p.get("_id").or_else(|| p.get("id")).cloned().unwrap_or(Value::Null),
                "name": p.get("name").cloned().unwrap_or(Value::Null),
                "description": p.get("description").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    json!({
        "data": listed,
        "count": listed.len(),
    })
}

async fn get_member_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    let progress = state.store.get_member_onboarding(&project_id, &uid).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "config": project.onboarding_config,
        "state": progress,
    })))
}

async fn update_onboarding_config(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can configure member onboarding.",
    )?;
    let mut project = require_project(&state, &project_id).await?;
    project.onboarding_config = Value::Object(payload);
    state.store.upsert_project(project.clone()).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "config": project.onboarding_config,
    })))
}

async fn complete_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let next = MemberOnboardingState {
        completed: true,
        deferred: false,
        updated_at_ms: Some(state.now_ms()),
    };
    state
        .store
        .set_member_onboarding(&project_id, &uid, next.clone())
        .await?;
    Ok(Json(json!({ "state": next })))
}

async fn defer_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let next = MemberOnboardingState {
        completed: false,
        deferred: true,
        updated_at_ms: Some(state.now_ms()),
    };
    state
        .store
        .set_member_onboarding(&project_id, &uid, next.clone())
        .await?;
    Ok(Json(json!({ "state": next })))
}

// ============================================================================
// TeamMemberAPI Handlers
// ============================================================================

async fn search_members(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let query = payload
        .get("query")
        .or_else(|| payload.get("search"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if query.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    let needle = query.to_ascii_lowercase();
    let members = state
        .store
        .list_team_members_in_project(&project_id)
        .await?;
    let mut seen = HashSet::new();
    let mut matches = Vec::new();
    for m in members {
        if m.has_accepted_invitation
            && (m.email.to_ascii_lowercase().contains(&needle)
                || m.name.to_ascii_lowercase().contains(&needle))
            && seen.insert(m.email.to_ascii_lowercase())
        {
            matches.push(json!({
                "id": m.id,
                "userId": m.user_id,
                "name": m.name,
                "email": m.email,
            }));
        }
    }
    Ok(Json(json!({
        "data": matches,
        "count": matches.len(),
    })))
}

fn parse_invite_suggestions_request(
    payload: &Map<String, Value>,
) -> Result<(String, Option<String>), DomainError> {
    let raw_text = payload
        .get("text")
        .or_else(|| payload.get("query"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            DomainError::BadData("Send what was typed as text, a string.".to_string())
        })?;
    let trimmed: String = raw_text.trim().chars().take(100).collect();
    let text = trimmed.trim().to_string();
    if text.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    let team_id = match payload.get("teamId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => {
            let parsed = Uuid::parse_str(s.trim()).map_err(|_| {
                DomainError::BadData(
                    "The team to suggest people for must be a team's ID. Leave it out to suggest people for the project."
                        .to_string(),
                )
            })?;
            Some(parsed.to_string())
        }
        Some(_) => {
            return Err(DomainError::BadData(
                "The team to suggest people for must be a team's ID. Leave it out to suggest people for the project."
                    .to_string(),
            ))
        }
    };
    Ok((text, team_id))
}

fn compute_invite_standing(
    memberships: &[&TeamMemberRecord],
    team_id: Option<&str>,
) -> &'static str {
    if memberships.is_empty() {
        return "NotInProject";
    }
    if let Some(tid) = team_id {
        let in_team: Vec<&&TeamMemberRecord> = memberships
            .iter()
            .filter(|m| m.team_id.eq_ignore_ascii_case(tid))
            .collect();
        if in_team.iter().any(|m| m.has_accepted_invitation) {
            return "InThisTeam";
        }
        if !in_team.is_empty() {
            return "InvitedToThisTeam";
        }
    }
    if memberships.iter().any(|m| m.has_accepted_invitation) {
        "Member"
    } else {
        "Invited"
    }
}

async fn build_invite_suggestions(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    query: &str,
    team_id: Option<&str>,
) -> Result<Value, DomainError> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    let members = state.store.list_team_members_in_project(project_id).await?;
    let mut by_user: HashMap<String, Vec<&TeamMemberRecord>> = HashMap::new();
    let mut project_order: Vec<String> = Vec::new();
    for m in &members {
        let uid = m
            .user_id
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| m.email.to_ascii_lowercase());
        if !by_user.contains_key(&uid) {
            project_order.push(uid.clone());
        }
        by_user.entry(uid).or_default().push(m);
    }

    let mut seen_emails = HashSet::new();
    let mut seen_user_ids = HashSet::new();
    let mut people: Vec<Value> = Vec::new();
    for uid_key in project_order {
        if people.len() >= 10 {
            break;
        }
        let Some(rows) = by_user.get(&uid_key) else {
            continue;
        };
        let Some(first) = rows.first() else {
            continue;
        };
        let email = first.email.trim().to_ascii_lowercase();
        let name = first.name.trim().to_string();
        if email.is_empty() {
            continue;
        }
        if !email.contains(&needle) && !name.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        if !seen_emails.insert(email.clone()) {
            continue;
        }
        let user_id = first.user_id.clone().unwrap_or_else(|| first.id.clone());
        seen_user_ids.insert(user_id.to_ascii_lowercase());
        let standing = compute_invite_standing(rows, team_id);
        people.push(json!({
            "userId": user_id,
            "name": name,
            "email": email,
            "standing": standing,
        }));
    }

    // On self-hosted servers (never Cloud), suggest other server accounts for
    // master admins, or for anyone who may invite when the server allows it (#9744).
    if !state.config.billing_enabled && people.len() < 10 {
        let global = state.store.get_global_config().await?;
        let may_invite = props.is_master_admin
            || holds_any_of(
                props,
                project_id,
                &["ProjectOwner", "ProjectAdmin", "CreateTeamMember"],
            );
        if props.is_master_admin || (may_invite && global.suggest_server_accounts_when_inviting) {
            let mut added_server = 0usize;
            for user in state.store.list_users().await? {
                if people.len() >= 10 || added_server >= 5 {
                    break;
                }
                let uid_lower = user.id.to_ascii_lowercase();
                let email = user.email.trim().to_ascii_lowercase();
                if email.is_empty()
                    || seen_user_ids.contains(&uid_lower)
                    || seen_emails.contains(&email)
                {
                    continue;
                }
                let name = user.name.trim().to_string();
                if !email.contains(&needle) && !name.to_ascii_lowercase().contains(&needle) {
                    continue;
                }
                seen_user_ids.insert(uid_lower);
                seen_emails.insert(email.clone());
                added_server += 1;
                people.push(json!({
                    "userId": user.id,
                    "name": name,
                    "email": email,
                    "standing": "NotInProject",
                }));
            }
        }
    }

    Ok(json!({ "people": people }))
}

async fn invite_suggestions(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // Any principal of the project, a project API key too (Node's
    // `TeamMemberAPI`).
    assert_authenticated_project_principal(&props, &project_id)?;
    let (text, team_id) = parse_invite_suggestions_request(&payload)?;
    Ok(no_cache_json(
        build_invite_suggestions(&state, &props, &project_id, &text, team_id.as_deref()).await?,
    ))
}

async fn invite_suggestions_in_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let project_id = Uuid::parse_str(id.trim())
        .map(|u| u.to_string())
        .map_err(|_| {
            DomainError::BadData(
                "The project to suggest people for must be a project's ID. Open the project from the Projects list, then try again."
                    .to_string(),
            )
        })?;
    let payload = parse_json_object(&body)?;
    // The Admin Dashboard's invitation forms, which work in no project: the
    // project is the one the path names and never the request's tenant (as
    // a tenant, a project that is gone would answer 405), and the caller is
    // a master administrator (Node's TeamMemberAPI).
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let (text, team_id) = parse_invite_suggestions_request(&payload)?;
    if state.store.get_project(&project_id).await?.is_none() {
        return Err(DomainError::NotFound(
            "This project does not exist. It may have been deleted: open another one from the Projects list."
                .to_string(),
        ));
    }
    Ok(no_cache_json(
        build_invite_suggestions(&state, &props, &project_id, &text, team_id.as_deref()).await?,
    ))
}

async fn invitation_link(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // The link claims the account at the invited address, so it is a master
    // administrator's to hand out and nobody else's - not even a project
    // owner's (Node's TeamMemberAPI: MasterAdminAuthorization, works with or
    // without a tenant header).
    assert_master_admin(&props)?;

    let team_member_id = payload
        .get("teamMemberId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let requested_project_id = payload
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let requested_email = payload
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let member = if team_member_id.is_empty()
        && !requested_project_id.is_empty()
        && Uuid::parse_str(requested_project_id).is_ok()
        && !requested_email.is_empty()
        && requested_email.contains('@')
    {
        let project_id = parse_uuid(requested_project_id, "Invalid projectId.")?;
        let user = state
            .store
            .find_user_by_email(requested_email)
            .await?
            .ok_or_else(|| DomainError::BadData(INVITATION_NOT_IN_PROJECT_MESSAGE.to_string()))?;
        let members = state
            .store
            .list_team_members_in_project(&project_id)
            .await?;
        let pending = members.iter().find(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&user.id))
                && !m.has_accepted_invitation
        });
        let accepted = members.iter().find(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&user.id))
                && m.has_accepted_invitation
        });
        pending
            .or(accepted)
            .cloned()
            .ok_or_else(|| DomainError::BadData(INVITATION_NOT_IN_PROJECT_MESSAGE.to_string()))?
    } else {
        if team_member_id.is_empty() {
            return Err(DomainError::BadData(
                "Team member ID is required.".to_string(),
            ));
        }
        let member_uuid = parse_uuid(team_member_id, "Team member ID is required.")?;
        state
            .store
            .get_team_member(&member_uuid)
            .await?
            .ok_or_else(|| DomainError::BadData("This invitation was not found.".to_string()))?
    };

    let user_id = member
        .user_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("This invitation was not found.".to_string()))?;
    let user = state
        .store
        .get_user(user_id)
        .await?
        .filter(|u| !u.email.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("This invitation was not found.".to_string()))?;

    let is_registered = user.password_hash.as_deref().is_some_and(|h| !h.is_empty());
    let is_accepted = member.has_accepted_invitation;
    let email = user.email.trim().to_ascii_lowercase();
    let origin = format!(
        "{}{}",
        state.config.http_protocol.as_prefix(),
        state.config.host
    );

    let link = if is_registered {
        format!("{origin}/accounts")
    } else {
        let token = Uuid::new_v4().to_string();
        let now_ms = state.now_ms();
        let expires_at_ms =
            now_ms.saturating_add(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS.saturating_mul(86_400_000));
        state
            .store
            .save_registration_token(&user.id, &email, &token, expires_at_ms)
            .await?;
        let expires_at_unix = expires_at_ms / 1_000;
        let signing_key =
            TokenSigningKey::from_encryption_secret(Some(&state.config.encryption_secret));
        let signature = sign_expiring_invitation_token(
            &signing_key,
            &token,
            &member.project_id,
            expires_at_unix,
        );
        let encoded_email = utf8_percent_encode(&email, NON_ALPHANUMERIC);
        format!(
            "{origin}/accounts/register?email={encoded_email}&token={token}&expires={expires_at_unix}&signature={signature}"
        )
    };

    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "link": link,
            "isRegistered": is_registered,
            "isAccepted": is_accepted,
            "email": email,
        }),
    ))
}

async fn not_signed_up(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // Whether an address has an account on this server is the server's to
    // tell, not a project's: master administrators only, like the link
    // itself (Node's TeamMemberAPI: MasterAdminAuthorization).
    assert_master_admin(&props)?;
    let members = state
        .store
        .list_team_members_in_project(&project_id)
        .await?;
    let pending: Vec<Value> = members
        .into_iter()
        .filter(|m| !m.has_signed_up)
        .map(|m| json!({ "id": m.id, "email": m.email, "teamId": m.team_id }))
        .collect();
    Ok(Json(json!({
        "data": pending,
        "count": pending.len(),
    })))
}

async fn invitation_emails_not_sent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let members = state
        .store
        .list_team_members_in_project(&project_id)
        .await?;
    let unsent: Vec<Value> = members
        .into_iter()
        .filter(|m| !m.has_accepted_invitation && !m.invitation_email_sent)
        .map(|m| json!({ "id": m.id, "email": m.email, "teamId": m.team_id }))
        .collect();
    Ok(Json(json!({
        "data": unsent,
        "count": unsent.len(),
    })))
}

async fn invitation_emails_not_sent_in_projects(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // The Admin Dashboard's question, across every project: master
    // administrators only (Node's TeamMemberAPI: MasterAdminAuthorization).
    assert_master_admin(&props)?;

    let requested: HashSet<String> = payload
        .get("projectIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let all = state.store.list_all_team_members().await?;
    let mut unsent = Vec::new();
    for m in all {
        if m.has_accepted_invitation || m.invitation_email_sent {
            continue;
        }
        let pid = m.project_id.to_ascii_lowercase();
        if !requested.is_empty() && !requested.contains(&pid) {
            continue;
        }
        unsent.push(json!({
            "id": m.id,
            "projectId": m.project_id,
            "email": m.email,
        }));
    }
    Ok(Json(json!({
        "data": unsent,
        "count": unsent.len(),
    })))
}

async fn resend_invitation(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let member_id = parse_uuid(&id, "Invalid team member ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "CreateTeamMember"],
        "You do not have permission to resend team invitations.",
    )?;
    let mut member = state
        .store
        .get_team_member(&member_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Team member invitation not found.".to_string()))?;
    if member.has_accepted_invitation {
        return Err(DomainError::BadData(
            "This user has already accepted the invitation.".to_string(),
        ));
    }
    member.invitation_email_sent = true;
    state.store.upsert_team_member(member.clone()).await?;
    Ok(Json(json!({
        "teamMemberId": member.id,
        "email": member.email,
        "sent": true,
    })))
}

async fn project_removal_reach(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let user_id_raw = payload
        .get("userId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("userId is required.".to_string()))?;
    let target_uid = parse_uuid(user_id_raw, "Invalid userId.")?;

    let members = state
        .store
        .list_team_members_in_project(&project_id)
        .await?;
    let target_members: Vec<&TeamMemberRecord> = members
        .iter()
        .filter(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&target_uid))
        })
        .collect();
    let removing_ids: HashSet<String> = target_members
        .iter()
        .map(|m| m.id.to_ascii_lowercase())
        .collect();
    let blocked_by_last_member =
        enforce_team_minimum_member_invariant(&state, &project_id, &removing_ids)
            .await
            .is_err();
    let team_ids: Vec<String> = target_members.iter().map(|m| m.team_id.clone()).collect();
    Ok(Json(json!({
        "projectId": project_id,
        "userId": target_uid,
        "teamCount": team_ids.len(),
        "teamIds": team_ids,
        "canRemove": !blocked_by_last_member,
    })))
}

async fn remove_user_from_project(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "DeleteTeamMember"],
        "You do not have permission to remove users from this project.",
    )?;

    let user_id_raw = payload
        .get("userId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("userId is required.".to_string()))?;
    let target_uid = parse_uuid(user_id_raw, "Invalid userId.")?;
    let removed = remove_user_memberships_in_project(&state, &project_id, &target_uid).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "userId": target_uid,
        "removedMemberships": removed,
    })))
}

async fn leave_team(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let member_id = parse_uuid(&id, "Invalid team member ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;

    let member = state
        .store
        .get_team_member(&member_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Team membership not found.".to_string()))?;
    if !member
        .user_id
        .as_deref()
        .is_some_and(|u| u.eq_ignore_ascii_case(&caller_id))
    {
        return Err(DomainError::NotAuthorized(
            "You can only leave your own team membership.".to_string(),
        ));
    }

    let mut set = HashSet::new();
    set.insert(member.id.to_ascii_lowercase());
    enforce_team_minimum_member_invariant(&state, &member.project_id, &set).await?;
    state.store.delete_team_member(&member.id).await?;
    Ok(Json(json!({
        "teamMemberId": member.id,
        "left": true,
    })))
}
