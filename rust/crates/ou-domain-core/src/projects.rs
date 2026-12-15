//! Wave 1 (`#13739`) — `ProjectAPI`, companion project routers (`ProjectCanSendAPI`,
//! `ProjectProductsAPI`, `ProjectSsoAPI`, `ProjectOidcAPI`, `MemberOnboardingAPI`),
//! and `TeamMemberAPI`.

use crate::state::{
    CoreDomainState, MemberOnboardingState, ProjectRecord, TeamMemberRecord, UserRecord,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_master_admin,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, no_store_json,
    parse_json_object, parse_uuid, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::invitation_sso_sign_in::{
    sign_expiring_invitation_token, INVITATION_SSO_SIGN_IN_EXPIRY_DAYS,
};
use ou_db_pg::PlanType;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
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
        .route("/project/{id}/change-plan", put(change_plan))
        .route("/project/{id}/extend-trial", put(extend_trial))
        .route("/project/{id}/admin-change-plan", put(admin_change_plan))
        .route("/project/{id}/adjust-balance", put(adjust_balance))
        .route("/project/{id}/admin-invoices", get(admin_invoices))
        .route("/project/{id}/admin-void-invoice", put(admin_void_invoice))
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
        .route("/project/{id}/delete-project", post(delete_project))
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
// ProjectAPI Handlers
// ============================================================================

async fn change_plan(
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
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ManageProjectBilling"],
        "You do not have permission to change this project's billing plan.",
    )?;

    let plan_name = payload
        .get("planName")
        .or_else(|| payload.get("plan"))
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("planName is required.".to_string()))?;
    let new_plan = PlanType::parse(plan_name)
        .ok_or_else(|| DomainError::BadData(format!("Unknown plan '{plan_name}'.")))?;

    let mut project = require_project(&state, &project_id).await?;
    project.plan = new_plan;
    if let Some(yearly) = payload.get("isYearly").and_then(Value::as_bool) {
        project.is_yearly = yearly;
    }
    state.store.upsert_project(project.clone()).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "plan": project.plan.as_str(),
        "isYearly": project.is_yearly,
    })))
}

async fn extend_trial(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    let days = payload
        .get("days")
        .and_then(Value::as_i64)
        .filter(|d| *d > 0 && *d <= 365)
        .ok_or_else(|| DomainError::BadData("days must be between 1 and 365.".to_string()))?;

    let mut project = require_project(&state, &project_id).await?;
    let base = project
        .trial_ends_at_ms
        .unwrap_or_else(|| state.now_ms())
        .max(state.now_ms());
    let new_end = base.saturating_add(days.saturating_mul(86_400_000));
    project.trial_ends_at_ms = Some(new_end);
    state.store.upsert_project(project).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "trialEndsAtMs": new_end,
    })))
}

async fn admin_change_plan(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    let plan_name = payload
        .get("planName")
        .or_else(|| payload.get("plan"))
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("planName is required.".to_string()))?;
    let new_plan = PlanType::parse(plan_name)
        .ok_or_else(|| DomainError::BadData(format!("Unknown plan '{plan_name}'.")))?;

    let mut project = require_project(&state, &project_id).await?;
    project.plan = new_plan;
    state.store.upsert_project(project.clone()).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "plan": project.plan.as_str(),
    })))
}

async fn adjust_balance(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    let delta_cents = payload
        .get("amountInCents")
        .or_else(|| payload.get("deltaCents"))
        .and_then(Value::as_i64)
        .ok_or_else(|| DomainError::BadData("amountInCents is required.".to_string()))?;

    let mut project = require_project(&state, &project_id).await?;
    // Node keeps the balance in an `integer` column: it holds no more and no
    // less than an `i32` does.
    project.sms_or_call_balance_cents = project
        .sms_or_call_balance_cents
        .saturating_add(delta_cents)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    state.store.upsert_project(project.clone()).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "balanceInCents": project.sms_or_call_balance_cents,
    })))
}

async fn admin_invoices(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let project = require_project(&state, &project_id).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "invoices": project.invoices,
    })))
}

async fn admin_void_invoice(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    let invoice_id = payload
        .get("invoiceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("invoiceId is required.".to_string()))?;

    let mut project = require_project(&state, &project_id).await?;
    let invoice = project
        .invoices
        .iter_mut()
        .find(|inv| inv.id == invoice_id)
        .ok_or_else(|| DomainError::NotFound("Invoice not found.".to_string()))?;
    invoice.status = "void".to_string();
    state.store.upsert_project(project).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "invoiceId": invoice_id,
        "status": "void",
    })))
}

async fn get_numbering(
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
    assert_authenticated_project_principal(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "numbering": project.numbering,
    })))
}

async fn get_resolved_record_retention(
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
    assert_authenticated_project_principal(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "retention": project.retention,
    })))
}

async fn count_resolved_record_retention(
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
        Some(payload),
    )
    .await?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "incidents": project.retention.eligible_incidents,
        "alerts": project.retention.eligible_alerts,
        "total": project.retention.eligible_incidents.saturating_add(project.retention.eligible_alerts),
    })))
}

async fn get_telemetry_retention_limits(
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
    assert_authenticated_project_principal(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "limits": project.telemetry_limits,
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

async fn delete_project(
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
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "DeleteProject"],
        "Only Project Owners can delete a project.",
    )?;
    let mut project = require_project(&state, &project_id).await?;
    project.is_deleted = true;
    state.store.upsert_project(project).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "deleted": true,
    })))
}

async fn list_user_projects(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let memberships = state.store.list_team_members_for_user(&uid).await?;
    let mut project_ids = HashSet::new();
    for m in memberships {
        if m.has_accepted_invitation {
            project_ids.insert(m.project_id.to_ascii_lowercase());
        }
    }
    let mut projects = Vec::new();
    for pid in project_ids {
        if let Some(p) = state.store.get_project(&pid).await? {
            projects.push(json!({
                "id": p.id,
                "name": p.name,
                "plan": p.plan.as_str(),
            }));
        }
    }
    Ok(Json(json!({
        "data": projects,
        "count": projects.len(),
    })))
}

// ============================================================================
// Companion Project Routers
// ============================================================================

async fn project_can_send(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    Ok(Json(json!({
        "projectId": project.id,
        "canSendEmail": project.can_send_email,
        "canSendSms": project.can_send_sms,
        "canSendCall": project.can_send_call,
        "canSendWhatsApp": project.can_send_whatsapp,
    })))
}

async fn get_project_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    let pinned = props
        .user_id
        .as_deref()
        .and_then(|u| project.user_pinned_products.get(&u.to_ascii_lowercase()))
        .cloned()
        .unwrap_or_default();
    Ok(Json(json!({
        "projectId": project.id,
        "visibleProducts": project.visible_products,
        "pinnedProducts": pinned,
    })))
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
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can change project product visibility.",
    )?;
    let requested: Vec<&str> = payload
        .get("visibleProducts")
        .and_then(Value::as_array)
        .ok_or_else(|| DomainError::BadData("visibleProducts array is required.".to_string()))?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    // What Node keeps is which products are hidden, of the ones a project can
    // hide: the products shown are those, in the menu's order.
    let hidden = crate::pg_store::hidden_products_of(
        &requested
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
    );
    let products: Vec<String> =
        crate::pg_store::visible_products_of(Some(&json!({ "hidden": hidden })));
    let mut project = require_project(&state, &project_id).await?;
    project.visible_products = products.clone();
    state.store.upsert_project(project).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "visibleProducts": products,
    })))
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
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let pins: Vec<String> = payload
        .get("pinnedProducts")
        .and_then(Value::as_array)
        .ok_or_else(|| DomainError::BadData("pinnedProducts array is required.".to_string()))?
        .iter()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect();
    let mut project = require_project(&state, &project_id).await?;
    project
        .user_pinned_products
        .insert(uid.to_ascii_lowercase(), pins.clone());
    state.store.upsert_project(project).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "pinnedProducts": pins,
    })))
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

async fn build_invite_suggestions(
    state: &CoreDomainState,
    project_id: &str,
    query: &str,
) -> Result<Value, DomainError> {
    // Fewer than two letters are refused rather than answered with everyone
    // (Node's readProjectMemberSearchText).
    let needle = query.trim().to_ascii_lowercase();
    if needle.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    let members = state.store.list_team_members_in_project(project_id).await?;
    let mut seen = HashSet::new();
    let mut suggestions = Vec::new();
    for m in members {
        if (m.email.to_ascii_lowercase().contains(&needle)
            || m.name.to_ascii_lowercase().contains(&needle))
            && seen.insert(m.email.to_ascii_lowercase())
        {
            suggestions.push(json!({
                "email": m.email,
                "name": m.name,
                "userId": m.user_id,
            }));
        }
    }
    Ok(json!({
        "data": suggestions,
        "count": suggestions.len(),
    }))
}

async fn invite_suggestions(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // Any principal of the project, a project API key too (Node's
    // `TeamMemberAPI`).
    assert_authenticated_project_principal(&props, &project_id)?;
    let q = payload.get("query").and_then(Value::as_str).unwrap_or("");
    Ok(Json(
        build_invite_suggestions(&state, &project_id, q).await?,
    ))
}

async fn invite_suggestions_in_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    // The Admin Dashboard's invitation forms, which work in no project: the
    // project is the one the path names and never the request's tenant (as
    // a tenant, a project that is gone would answer 405), and the caller is
    // a master administrator (Node's TeamMemberAPI).
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    if state.store.get_project(&project_id).await?.is_none() {
        return Err(DomainError::NotFound(
            "This project does not exist. It may have been deleted: open another one from the Projects list."
                .to_string(),
        ));
    }
    let q = payload.get("query").and_then(Value::as_str).unwrap_or("");
    Ok(Json(
        build_invite_suggestions(&state, &project_id, q).await?,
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
