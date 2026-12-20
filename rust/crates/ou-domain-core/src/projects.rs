//! Wave 1 (`#13739`) — `ProjectAPI`, companion project routers (`ProjectCanSendAPI`,
//! `ProjectProductsAPI`, `ProjectSsoAPI`, `ProjectOidcAPI`, `MemberOnboardingAPI`),
//! and `TeamMemberAPI`.

use crate::billing_projects;
use crate::hooks::SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE;
use crate::reauthentication;
use crate::sign_in_clearing;
use crate::state::{
    CoreDomainState, MemberOnboardingState, ProjectRecord, TeamMemberRecord, UserRecord,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_master_admin,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, domain_error_from_auth,
    holds_any_of, no_cache_json, no_store_json, parse_json_object, parse_uuid, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::invitation_sso_sign_in::{
    sign_expiring_invitation_token, INVITATION_SSO_SIGN_IN_EXPIRY_DAYS,
};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::{
    parse_server_products_starting_value, product_off_message, server_products_off, OffProduct,
    ProductKey, ServerProductOffReason,
};
use ou_db_pg::unique_constraints::{
    all_unique_when_required_specs, normalize_unique_name_key, unique_column_by_specs,
    unique_when_required_spec,
};
use ou_db_pg::{
    find_column, find_table, quote_ident, quote_table_ident, InteractionProps,
    PermissionRefresher as _, PermissionScope, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_senders::{send_team_member_invitation, TeamInvitationEmail};
use ou_notifications::email_service::{EmailSendOptions, MailService, ProviderMailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_workers::executors::sign_in_settings_cleared::{
    LocalSignInSettings, SignInSettingsClearedBy,
};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Exact message returned when clearing saved sign-in settings without managed SSO enabled.
pub const CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE: &str = "This project does not manage its people's sign-in with SSO, so their passwords and second steps still sign them in. Turn on Require SSO to Sign In and Manage Sign-In with SSO first.";

/// Exact message returned when a non-owner attempts to clear saved sign-in settings.
pub const CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE: &str =
    "Only Project Owners can clear the sign-in settings this project's people saved.";

/// Why one person's clear was refused: the rule, never which part of it
/// (`CLEAR_PROJECT_PERSON_SIGN_IN_NOT_CLEARABLE_MESSAGE`).
pub const CLEAR_PROJECT_PERSON_SIGN_IN_NOT_CLEARABLE_MESSAGE: &str = "You can't clear this person's sign-in settings from this project. You can clear them only for a member whose every project is one you own that manages sign-in with SSO, and who still has some saved.";

/// The most people one ask of the project's Users list may name
/// (`MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK`): a list's largest page.
pub const MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK: usize = 100;

/// An ask that names its people any other way than by user id
/// (`SAVED_SIGN_IN_SETTINGS_OF_PEOPLE_BAD_REQUEST_MESSAGE`).
pub const SAVED_SIGN_IN_SETTINGS_OF_PEOPLE_BAD_REQUEST_MESSAGE: &str =
    "Name the people to ask about by user ID.";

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
        // Wave 4G (#14411): duplicate-name checks, delete impact, server impact, OSS check-in
        .route("/shared-names/{kind}", get(get_shared_names))
        .route("/unique-names/check", get(check_unique_name))
        .route("/unique-names/duplicates", get(get_unique_name_duplicates))
        .route("/project-server-impact", get(get_project_server_impact))
        .route(
            "/open-source-deployment/register",
            post(register_open_source_deployment),
        )
        .route(
            "/open-source-deployment/check-in",
            post(check_in_open_source_deployment),
        )
        .route("/used-by/{recordKind}/{recordId}", get(get_used_by_summary))
        .route(
            "/used-by/{recordKind}/{recordId}/{relation}",
            get(get_used_by_relation_page),
        )
        .route("/used-by/{recordKind}", post(get_used_by_bulk_summary))
    // NOTE: Do NOT merge `archivable_usage_routes()` here — `ou-base-api/src/router.rs`
    // already mounts `GET|POST /<model>/{id}/usage` and `POST /<model>/usage` for all 11
    // archivable value models under `/api` (via `ou_base_api::archivable_usage`). Merging
    // them again here would cause an Axum overlapping-route panic in `ou-app`.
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

/// Removes a user from all teams in `project_id`, enforcing SCIM Push Groups
/// (`TeamMemberService.onBeforeDelete`) and `shouldHaveAtLeastOneMember`,
/// and runs leave-project cleanup (`#14486` Finding 5, `#14498`) on PostgreSQL.
pub(crate) async fn remove_user_memberships_in_project(
    state: &CoreDomainState,
    project_id: &str,
    target_user_id: &str,
    is_root: bool,
) -> Result<usize, DomainError> {
    let members = state.store.list_team_members_in_project(project_id).await?;
    let matching: Vec<&TeamMemberRecord> = members
        .iter()
        .filter(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(target_user_id))
        })
        .collect();
    if matching.is_empty() {
        return Ok(0);
    }
    if !is_root {
        if let (Some(pool), Ok(project_uuid)) =
            (state.store.pg_pool(), Uuid::parse_str(project_id.trim()))
        {
            let push_groups_enabled: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (
                       SELECT 1 FROM "ProjectSCIM"
                       WHERE "projectId" = $1
                         AND "enablePushGroups" = true
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(project_uuid)
            .fetch_one(pool)
            .await
            .map_err(|err| DomainError::Internal(err.to_string()))?;
            if push_groups_enabled {
                return Err(DomainError::BadData(
                    SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE.to_string(),
                ));
            }
        }
    }
    let to_remove: Vec<String> = matching.iter().map(|m| m.id.to_ascii_lowercase()).collect();
    let team_ids: Vec<String> = matching
        .iter()
        .filter(|m| !m.team_id.is_empty())
        .map(|m| m.team_id.clone())
        .collect();
    let had_accepted = matching.iter().any(|m| m.has_accepted_invitation);
    let set: HashSet<String> = to_remove.iter().cloned().collect();
    enforce_team_minimum_member_invariant(state, project_id, &set).await?;
    let mut removed = 0usize;
    for id in to_remove {
        removed += usize::from(state.store.delete_team_member(&id).await?);
    }
    if removed > 0 {
        refresh_permissions_of_leaver(state, target_user_id, project_id).await;
        if let Some(pool) = state.store.pg_pool() {
            for team_id in &team_ids {
                crate::project_defaults::end_on_call_time_logs_for_team(
                    pool,
                    project_id,
                    target_user_id,
                    team_id,
                )
                .await;
            }
            crate::project_defaults::leave_project(pool, target_user_id, project_id, had_accepted)
                .await;
        }
    }
    Ok(removed)
}

/// What a member is told who would leave a team while SCIM Push Groups manages the project's
/// teams (Node's `TeamMemberAPI` leave route).
pub const LEAVE_MANAGED_BY_SCIM_MESSAGE: &str = "Team membership is managed by SCIM Push Groups for this project. Please contact your administrator to be removed.";

/// What leaving `member`'s team is held to, as Node's leave route held it:
///
/// - While SCIM Push Groups manages the project's teams, only the identity provider takes people
///   out of them.
/// - Leaving lifts the team's blocks from the person who leaves, so it is held to what anybody
///   else's removal of them is (`TeamMemberService.assertRemoverMayLiftBlocks`), with the
///   leaver's own permissions in the team's project, whatever project the request names. A
///   pending invitation holds no permissions, a master admin may lift any block, and somebody
///   who keeps no other accepted membership of the project leaves it, and its blocks with it.
async fn assert_may_leave_team(
    state: &CoreDomainState,
    pool: &PgPool,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    props: &InteractionProps,
    member: &TeamMemberRecord,
) -> Result<(), DomainError> {
    let Ok(project) = Uuid::parse_str(member.project_id.trim()) else {
        return Ok(());
    };
    let push_groups: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ProjectSCIM" WHERE "projectId" = $1
           AND "enablePushGroups" = true AND "deletedAt" IS NULL)"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(|err| DomainError::Internal(err.to_string()))?;
    if push_groups {
        return Err(DomainError::BadData(
            LEAVE_MANAGED_BY_SCIM_MESSAGE.to_string(),
        ));
    }
    if !member.has_accepted_invitation || props.is_master_admin || member.team_id.is_empty() {
        return Ok(());
    }
    let Ok(leaver) = Uuid::parse_str(member.user_id.as_deref().unwrap_or_default().trim()) else {
        return Ok(());
    };
    let Ok(membership) = Uuid::parse_str(member.id.trim()) else {
        return Ok(());
    };
    let keeps_another: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
           AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL AND "_id" <> $3)"#,
    )
    .bind(project)
    .bind(leaver)
    .bind(membership)
    .fetch_one(pool)
    .await
    .map_err(|err| DomainError::Internal(err.to_string()))?;
    if !keeps_another {
        return Ok(());
    }
    // The leaver's permissions in the team's project.
    let mut in_project = headers.clone();
    in_project.remove("tenantid");
    let project_header = axum::http::HeaderValue::from_str(&member.project_id)
        .map_err(|_| DomainError::BadData("Invalid team member ID.".to_string()))?;
    in_project.insert(ou_base_api::HEADER_PROJECT_ID, project_header);
    let leaver_props = authenticate(state, &in_project, HashMap::new(), query, None).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    ou_db_pg::grant_ceiling::assert_can_lift_team_blocks(
        &service,
        std::slice::from_ref(&member.team_id),
        &member.project_id,
        &leaver_props,
        true,
    )
    .await?;
    Ok(())
}

/// Builds `user_id`'s permissions in `project_id` again once a route here ended a membership of
/// theirs, before anything else of their leaving (`TeamMemberService.refreshTokens`, as the
/// membership's own delete hook does): what they may do there ends now, on every server, and not
/// when the set kept of them runs out hours later. When that fails, the sets kept of them are
/// dropped instead, to be built from their memberships at their next request; the membership
/// stays removed either way.
async fn refresh_permissions_of_leaver(state: &CoreDomainState, user_id: &str, project_id: &str) {
    if let Err(err) = state
        .permissions
        .refresh_permissions_in_project(user_id, project_id)
        .await
    {
        tracing::warn!(
            project_id,
            user_id,
            error = %err,
            "failed to build permissions again after a membership was removed: dropping the kept ones"
        );
        state
            .permissions
            .forget_permissions_in_projects(&[(user_id, project_id)])
            .await;
    }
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

/// Who may clear their people's saved sign-in settings in `project_id`
/// (`assertSignInClearingOwner`): a signed-in Project Owner of it by their own permission
/// rows - never an API key, never by master-admin standing. Answers the owner's id.
fn assert_sign_in_clearing_owner(
    props: &InteractionProps,
    project_id: &str,
) -> Result<String, DomainError> {
    let caller_id = assert_authenticated_user(props)?;
    if !sign_in_clearing::is_sign_in_clearing_owner(props, project_id) {
        return Err(DomainError::NotAuthorized(
            CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE.to_string(),
        ));
    }
    Ok(caller_id)
}

/// A clear, which strips people of their passwords, passkeys and second steps and cannot
/// be undone, waits until the owner's own session confirmed it's theirs
/// (`assertSignInClearingOwnerConfirmed`, #10775): asked after the owner check, before
/// anything is read or cleared, in the words of a change to how someone else signs in.
async fn assert_sign_in_clearing_owner_confirmed(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<String, DomainError> {
    let owner_id = assert_sign_in_clearing_owner(props, project_id)?;
    reauthentication::assert_session_confirmed(state, props).await?;
    Ok(owner_id)
}

/// Clears `people`, whom the rule has just let through, as an owner of `project_id`'s clear
/// clears them (`clearBatch`): what each had, forgotten, recorded in the audit log of every
/// project of theirs as the owner's, and emailed as cleared by an owner of the project.
/// Answers how many it cleared: anybody another clear emptied meanwhile is left alone.
async fn clear_for_owner(
    state: &CoreDomainState,
    project_id: &str,
    owner_id: &str,
    people: Vec<(UserRecord, LocalSignInSettings)>,
) -> Result<usize, DomainError> {
    let clearer = sign_in_clearing::Clearer {
        user_id: owner_id.to_string(),
        by: SignInSettingsClearedBy::ProjectOwner {
            project_id: Uuid::parse_str(project_id)
                .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?,
        },
    };
    let mut user_ids: Vec<String> = people.into_iter().map(|(user, _)| user.id).collect();
    user_ids.sort();
    sign_in_clearing::clear_people(state, &user_ids, &clearer).await
}

/// `GET /project/:id/saved-sign-in-settings`: how many of the project's people the signed-in
/// owner may clear the saved sign-in settings of (`countClearablePeople`): nobody while the
/// project does not manage sign-in with SSO, or is not there. Only reads.
async fn get_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::from([("projectId".to_string(), project_id.clone())]),
        qp,
        None,
    )
    .await?;
    let owner_id = assert_sign_in_clearing_owner(&props, &project_id)?;
    let people_count = if sign_in_clearing::manages_sign_in(&state, &project_id).await? {
        let members = sign_in_clearing::members_of(&state, &project_id, &owner_id, None).await?;
        sign_in_clearing::find_clearable(&state, &props, &owner_id, &members)
            .await?
            .len()
    } else {
        0
    };
    Ok(no_cache_json(json!({ "peopleCount": people_count })))
}

/// `POST /project/:id/saved-sign-in-settings/clear`: the owner clearing the saved sign-in
/// settings of everyone they may clear in the project (`clearForProject`), each emailed.
/// Refused while the project does not manage sign-in with SSO. Takes no body.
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
    assert_credential_can_write(&props)?;
    let owner_id = assert_sign_in_clearing_owner_confirmed(&state, &props, &project_id).await?;
    require_project(&state, &project_id).await?;
    if !sign_in_clearing::manages_sign_in(&state, &project_id).await? {
        return Err(DomainError::BadData(
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE.to_string(),
        ));
    }
    let members = sign_in_clearing::members_of(&state, &project_id, &owner_id, None).await?;
    // The rule, read right before the clear.
    let clearable = sign_in_clearing::find_clearable(&state, &props, &owner_id, &members).await?;
    let people_cleared = clear_for_owner(&state, &project_id, &owner_id, clearable).await?;
    tracing::info!(
        "An owner ({owner_id}) of project {project_id} cleared the saved sign-in settings of {people_cleared} of its people."
    );
    Ok(Json(json!({ "peopleCleared": people_cleared })))
}

/// The people asked about, as the server takes them (`readSavedSignInSettingsOfPeopleRequest`):
/// their user ids, each once, at most [`MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK`];
/// anything else is refused rather than guessed at.
fn read_people_asked_about(payload: &Map<String, Value>) -> Result<HashSet<String>, DomainError> {
    let refused =
        || DomainError::BadData(SAVED_SIGN_IN_SETTINGS_OF_PEOPLE_BAD_REQUEST_MESSAGE.to_string());
    let user_ids = payload
        .get("userIds")
        .and_then(Value::as_array)
        .ok_or_else(refused)?;
    let mut asked = HashSet::new();
    for user_id in user_ids {
        let user_id = user_id
            .as_str()
            .filter(|id| sign_in_clearing::is_uuid(id))
            .ok_or_else(refused)?;
        asked.insert(user_id.to_ascii_lowercase());
    }
    if asked.len() > MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK {
        return Err(DomainError::BadData(format!(
            "Ask about at most {MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK} people at a time."
        )));
    }
    Ok(asked)
}

/// `POST /project/:id/saved-sign-in-settings/people`: of the people the project's Users list
/// shows (`userIds`), those the signed-in owner may clear, with what each has saved
/// (`readSavedSettingsOfMembers`). Only members of this project who were asked about, by
/// their ids alone; nobody while the project does not manage sign-in with SSO. Only reads.
async fn get_saved_sign_in_settings_people(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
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
    // Who may ask, before anything of the body is read.
    let owner_id = assert_sign_in_clearing_owner(&props, &project_id)?;
    let asked = read_people_asked_about(&payload)?;
    let people: Vec<Value> = if sign_in_clearing::manages_sign_in(&state, &project_id).await? {
        let members =
            sign_in_clearing::members_of(&state, &project_id, &owner_id, Some(&asked)).await?;
        sign_in_clearing::find_clearable(&state, &props, &owner_id, &members)
            .await?
            .into_iter()
            .map(|(user, settings)| {
                json!({
                    "userId": user.id.to_ascii_lowercase(),
                    "settings": settings.to_json(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(no_cache_json(json!({ "people": people })))
}

/// `POST /project/:id/saved-sign-in-settings/people/:userId/clear`: the signed-in owner
/// clearing one member's saved sign-in settings (`clearMember`), under the rule of the list,
/// read again right before the clear, and exactly as the bulk clear clears a person. Refused,
/// with the rule and never which part of it, for anybody else. Takes no body.
async fn clear_person_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    Path((id, user_id)): Path<(String, String)>,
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
    let owner_id = assert_sign_in_clearing_owner_confirmed(&state, &props, &project_id).await?;
    let not_clearable =
        || DomainError::BadData(CLEAR_PROJECT_PERSON_SIGN_IN_NOT_CLEARABLE_MESSAGE.to_string());
    if !sign_in_clearing::is_uuid(&user_id) {
        return Err(not_clearable());
    }
    let target = user_id.to_ascii_lowercase();
    require_project(&state, &project_id).await?;
    if !sign_in_clearing::manages_sign_in(&state, &project_id).await? {
        return Err(DomainError::BadData(
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE.to_string(),
        ));
    }
    let asked = HashSet::from([target.clone()]);
    let members =
        sign_in_clearing::members_of(&state, &project_id, &owner_id, Some(&asked)).await?;
    // The rule, read right before the clear.
    let clearable = sign_in_clearing::find_clearable(&state, &props, &owner_id, &members).await?;
    if clearable.len() != 1 {
        return Err(not_clearable());
    }
    let people_cleared = clear_for_owner(&state, &project_id, &owner_id, clearable).await?;
    tracing::info!(
        "An owner ({owner_id}) of project {project_id} cleared the saved sign-in settings of user {target}."
    );
    Ok(Json(json!({ "peopleCleared": people_cleared })))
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
    let settings = global.saved_server_products();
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
    if let Some(pool) = state.store.pg_pool() {
        let pid_uuid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        sqlx::query(
            r#"UPDATE "Project"
               SET "productSettings" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid_uuid)
        .bind(&settings_json)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        project.visible_products = crate::pg_store::visible_products_of(Some(&settings_json));
        project.product_settings_raw = Some(settings_json);
        state.store.upsert_project(project).await?;
    }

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
    let pin_strings: Vec<String> = pins.iter().map(|k| k.as_str().to_string()).collect();
    if let Some(pool) = state.store.pg_pool() {
        let (pid_uuid, uid_uuid) = (
            Uuid::parse_str(&project_id)
                .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?,
            Uuid::parse_str(&uid)
                .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?,
        );
        // Narrow write: touch ONLY ProjectUserPreference, never Project (`#14486` Finding 7).
        sqlx::query(
            r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "pinnedProducts", "version")
               VALUES ($1, $2, $3, 1)
               ON CONFLICT ("projectId", "userId") DO UPDATE SET
                 "pinnedProducts" = EXCLUDED."pinnedProducts",
                 "updatedAt" = now(),
                 "version" = "ProjectUserPreference"."version" + 1
               WHERE "ProjectUserPreference"."pinnedProducts" IS DISTINCT FROM EXCLUDED."pinnedProducts""#,
        )
        .bind(pid_uuid)
        .bind(uid_uuid)
        .bind(json!(pin_strings))
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        project
            .user_pinned_products
            .insert(uid.to_ascii_lowercase(), pin_strings);
        state.store.upsert_project(project).await?;
    }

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

const MEMBER_ONBOARDING_EDIT_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "EditProject"];
const MEMBER_ONBOARDING_TITLE_MAX_LENGTH: usize = 120;
const MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH: usize = 8_000;
const MEMBER_ONBOARDING_EDIT_DENIED_MESSAGE: &str = "Only a Project Owner, Project Admin, or someone with Edit Project permission can change member onboarding settings.";
const MEMBER_ONBOARDING_INVALID_STEP_MODE_MESSAGE: &str =
    "Each onboarding step must be set to Required, Optional, or Off.";
const MEMBER_ONBOARDING_TITLE_TOO_LONG_MESSAGE: &str =
    "The instructions heading can be at most 120 characters.";
const MEMBER_ONBOARDING_TITLE_HTML_MESSAGE: &str =
    "The instructions heading is plain text and cannot contain < or >.";
const MEMBER_ONBOARDING_TITLE_CONTROL_MESSAGE: &str =
    "The instructions heading can hold letters, numbers, and punctuation only.";
const MEMBER_ONBOARDING_INSTRUCTIONS_TOO_LONG_MESSAGE: &str =
    "Custom instructions can be at most 8000 characters.";
const MEMBER_ONBOARDING_INSTRUCTIONS_HTML_MESSAGE: &str = "Custom instructions use Markdown rather than raw HTML. Remove HTML tags and use Markdown formatting or [label](https://...) links instead.";
const MEMBER_ONBOARDING_INSTRUCTIONS_UNSAFE_LINK_MESSAGE: &str = "Links in custom instructions must start with https://, http://, or mailto:. Other link schemes are refused for security.";
const MEMBER_ONBOARDING_INSTRUCTIONS_CONTROL_MESSAGE: &str =
    "Custom instructions can hold text, punctuation, and line breaks only.";
const MEMBER_ONBOARDING_INSTRUCTIONS_MISSING_MESSAGE: &str = "Write custom instructions before turning on the team instructions step, or set that step to Off.";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedOnboardingConfig {
    open_for_new_members_on_join: bool,
    enabled_at: Option<String>,
    phone_step_mode: String,
    workspace_step_mode: String,
    test_page_step_mode: String,
    custom_instructions_step_mode: String,
    custom_instructions_title: String,
    custom_instructions_markdown: String,
}

impl Default for ParsedOnboardingConfig {
    fn default() -> Self {
        Self {
            open_for_new_members_on_join: false,
            enabled_at: None,
            phone_step_mode: "optional".to_string(),
            workspace_step_mode: "optional".to_string(),
            test_page_step_mode: "optional".to_string(),
            custom_instructions_step_mode: "off".to_string(),
            custom_instructions_title: String::new(),
            custom_instructions_markdown: String::new(),
        }
    }
}

impl ParsedOnboardingConfig {
    fn to_json(&self) -> Value {
        json!({
            "openForNewMembersOnJoin": self.open_for_new_members_on_join,
            "enabledAt": self.enabled_at,
            "phoneStepMode": self.phone_step_mode,
            "workspaceStepMode": self.workspace_step_mode,
            "testPageStepMode": self.test_page_step_mode,
            "customInstructionsStepMode": self.custom_instructions_step_mode,
            "customInstructionsTitle": self.custom_instructions_title,
            "customInstructionsMarkdown": self.custom_instructions_markdown,
        })
    }
}

fn is_step_mode(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| matches!(*s, "required" | "optional" | "off"))
}

fn has_control_character(value: &str, allow_line_breaks: bool) -> bool {
    value.chars().any(|ch| {
        let code = ch as u32;
        if allow_line_breaks && (code == 0x0a || code == 0x09) {
            return false;
        }
        code < 0x20 || (0x7f..=0x9f).contains(&code)
    })
}

fn normalize_instructions_markdown(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

fn contains_raw_html_tag(markdown: &str) -> bool {
    let bytes = markdown.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let tail = &markdown[i..];
            let rest = &tail[1..];
            let starts_tag_or_comment = rest.starts_with("!--")
                || rest
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_alphabetic())
                || (rest.starts_with('/')
                    && rest
                        .as_bytes()
                        .get(1)
                        .is_some_and(|b| b.is_ascii_alphabetic()));
            if starts_tag_or_comment {
                let lower_rest = rest.to_ascii_lowercase();
                let is_safe_autolink = lower_rest.starts_with("http://")
                    || lower_rest.starts_with("https://")
                    || lower_rest.starts_with("mailto:");
                if !is_safe_autolink {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn has_unsafe_markdown_link(markdown: &str) -> bool {
    let lower = markdown.to_ascii_lowercase();
    for bad_scheme in ["javascript:", "vbscript:", "data:"] {
        if lower.contains(bad_scheme) {
            return true;
        }
    }
    let is_safe_target = |raw: &str| -> bool {
        let cleaned = raw
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim()
            .to_ascii_lowercase();
        cleaned.starts_with("https://")
            || cleaned.starts_with("http://")
            || cleaned.starts_with("mailto:")
    };
    // Check inline links: [label](target...)
    let mut rest = markdown;
    while let Some(bracket_close) = rest.find("](") {
        let after = &rest[bracket_close + 2..];
        if let Some(paren_close) = after.find(')') {
            let inside = after[..paren_close].trim();
            let target = inside.split_whitespace().next().unwrap_or("");
            if target.is_empty() || !is_safe_target(target) {
                return true;
            }
            rest = &after[paren_close + 1..];
        } else {
            break;
        }
    }
    // Check reference link definitions: [id]: target
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            if let Some(colon_pos) = trimmed.find("]:") {
                let target = trimmed[colon_pos + 2..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if target.is_empty() || !is_safe_target(target) {
                    return true;
                }
            }
        }
    }
    false
}

fn validate_custom_instructions_title(value: &Value) -> Option<&'static str> {
    if value.is_null() {
        return None;
    }
    let Some(s) = value.as_str() else {
        return Some(MEMBER_ONBOARDING_TITLE_CONTROL_MESSAGE);
    };
    if s.is_empty() {
        return None;
    }
    let trimmed = s.trim();
    if trimmed.chars().count() > MEMBER_ONBOARDING_TITLE_MAX_LENGTH {
        return Some(MEMBER_ONBOARDING_TITLE_TOO_LONG_MESSAGE);
    }
    if trimmed.contains('<') || trimmed.contains('>') {
        return Some(MEMBER_ONBOARDING_TITLE_HTML_MESSAGE);
    }
    if has_control_character(trimmed, false) {
        return Some(MEMBER_ONBOARDING_TITLE_CONTROL_MESSAGE);
    }
    None
}

fn validate_custom_instructions_markdown(value: &Value) -> Option<&'static str> {
    if value.is_null() {
        return None;
    }
    let Some(s) = value.as_str() else {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_CONTROL_MESSAGE);
    };
    if s.is_empty() {
        return None;
    }
    let normalized = normalize_instructions_markdown(s);
    if normalized.chars().count() > MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_TOO_LONG_MESSAGE);
    }
    if has_control_character(&normalized, true) {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_CONTROL_MESSAGE);
    }
    if contains_raw_html_tag(&normalized) {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_HTML_MESSAGE);
    }
    if has_unsafe_markdown_link(&normalized) {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_UNSAFE_LINK_MESSAGE);
    }
    None
}

fn parse_member_onboarding_config(raw: Option<&Value>) -> ParsedOnboardingConfig {
    let defaults = ParsedOnboardingConfig::default();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return defaults;
    };
    let open = obj
        .get("openForNewMembersOnJoin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled_at = if open {
        obj.get("enabledAt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };
    let phone_step_mode = obj
        .get("phoneStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.phone_step_mode);
    let workspace_step_mode = obj
        .get("workspaceStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.workspace_step_mode);
    let test_page_step_mode = obj
        .get("testPageStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.test_page_step_mode);
    let title = obj
        .get("customInstructionsTitle")
        .filter(|v| validate_custom_instructions_title(v).is_none())
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let markdown = obj
        .get("customInstructionsMarkdown")
        .filter(|v| validate_custom_instructions_markdown(v).is_none())
        .and_then(Value::as_str)
        .map(normalize_instructions_markdown)
        .unwrap_or_default();
    let raw_custom_mode = obj
        .get("customInstructionsStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.custom_instructions_step_mode);
    let custom_mode = if markdown.is_empty() {
        "off".to_string()
    } else {
        raw_custom_mode
    };
    ParsedOnboardingConfig {
        open_for_new_members_on_join: open,
        enabled_at,
        phone_step_mode,
        workspace_step_mode,
        test_page_step_mode,
        custom_instructions_step_mode: custom_mode,
        custom_instructions_title: title,
        custom_instructions_markdown: markdown,
    }
}

fn apply_member_onboarding_config_update(
    current: &ParsedOnboardingConfig,
    body: &Map<String, Value>,
    now_iso: &str,
) -> Result<ParsedOnboardingConfig, DomainError> {
    for field in [
        "phoneStepMode",
        "workspaceStepMode",
        "testPageStepMode",
        "customInstructionsStepMode",
    ] {
        if let Some(val) = body.get(field) {
            if is_step_mode(val).is_none() {
                return Err(DomainError::BadData(
                    MEMBER_ONBOARDING_INVALID_STEP_MODE_MESSAGE.to_string(),
                ));
            }
        }
    }
    if let Some(val) = body.get("customInstructionsTitle") {
        if let Some(err) = validate_custom_instructions_title(val) {
            return Err(DomainError::BadData(err.to_string()));
        }
    }
    if let Some(val) = body.get("customInstructionsMarkdown") {
        if let Some(err) = validate_custom_instructions_markdown(val) {
            return Err(DomainError::BadData(err.to_string()));
        }
    }

    let next_open = body
        .get("openForNewMembersOnJoin")
        .and_then(Value::as_bool)
        .unwrap_or(current.open_for_new_members_on_join);
    let next_enabled_at = if next_open {
        if current.open_for_new_members_on_join {
            current
                .enabled_at
                .clone()
                .or_else(|| Some(now_iso.to_string()))
        } else {
            Some(now_iso.to_string())
        }
    } else {
        None
    };

    let next_title = match body.get("customInstructionsTitle") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(_) => String::new(),
        None => current.custom_instructions_title.clone(),
    };
    let next_markdown = match body.get("customInstructionsMarkdown") {
        Some(Value::String(s)) => normalize_instructions_markdown(s),
        Some(_) => String::new(),
        None => current.custom_instructions_markdown.clone(),
    };
    let next_custom_mode = body
        .get("customInstructionsStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or_else(|| current.custom_instructions_step_mode.clone());
    if next_custom_mode != "off" && next_markdown.is_empty() {
        return Err(DomainError::BadData(
            MEMBER_ONBOARDING_INSTRUCTIONS_MISSING_MESSAGE.to_string(),
        ));
    }

    Ok(ParsedOnboardingConfig {
        open_for_new_members_on_join: next_open,
        enabled_at: next_enabled_at,
        phone_step_mode: body
            .get("phoneStepMode")
            .and_then(is_step_mode)
            .map(ToString::to_string)
            .unwrap_or_else(|| current.phone_step_mode.clone()),
        workspace_step_mode: body
            .get("workspaceStepMode")
            .and_then(is_step_mode)
            .map(ToString::to_string)
            .unwrap_or_else(|| current.workspace_step_mode.clone()),
        test_page_step_mode: body
            .get("testPageStepMode")
            .and_then(is_step_mode)
            .map(ToString::to_string)
            .unwrap_or_else(|| current.test_page_step_mode.clone()),
        custom_instructions_step_mode: next_custom_mode,
        custom_instructions_title: next_title,
        custom_instructions_markdown: next_markdown,
    })
}

async fn read_member_onboarding_user_state_iso(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
) -> Result<(Option<String>, Option<String>), DomainError> {
    if let Some(pool) = state.store.pg_pool() {
        let (Ok(pid), Ok(uid)) = (Uuid::parse_str(project_id), Uuid::parse_str(user_id)) else {
            return Ok((None, None));
        };
        let raw: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "memberOnboardingState" FROM "ProjectUserPreference"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let obj = raw.flatten();
        let read_iso = |key: &str| -> Option<String> {
            obj.as_ref()
                .and_then(|v| v.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        return Ok((read_iso("completedAt"), read_iso("deferredAt")));
    }

    let progress = state
        .store
        .get_member_onboarding(project_id, user_id)
        .await?;
    let iso = progress
        .updated_at_ms
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true));
    let completed_at = if progress.completed {
        iso.clone()
    } else {
        None
    };
    let deferred_at = if progress.deferred { iso } else { None };
    Ok((completed_at, deferred_at))
}

async fn build_member_onboarding_answer(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    user_id: &str,
) -> Result<Value, DomainError> {
    let (raw_config, is_require_phone_for_on_call_on, created_by_user_id, member_joined_at) =
        if let Some(pool) = state.store.pg_pool() {
            let (pid, uid) = (
                Uuid::parse_str(project_id)
                    .map_err(|_| DomainError::NotFound("Project not found.".to_string()))?,
                Uuid::parse_str(user_id)
                    .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?,
            );
            let row = sqlx::query(
                r#"SELECT "memberOnboardingConfig", "requirePhoneMethodForOnCall", "createdByUserId"
                   FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
            .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;
            let raw_cfg: Option<Value> = row.try_get("memberOnboardingConfig").ok().flatten();
            let req_phone = row
                .try_get::<Option<bool>, _>("requirePhoneMethodForOnCall")
                .ok()
                .flatten()
                .unwrap_or(false);
            let creator: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
            let joined: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT COALESCE("invitationAcceptedAt", "createdAt")
                   FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC LIMIT 1"#,
            )
            .bind(pid)
            .bind(uid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            (raw_cfg, req_phone, creator.map(|u| u.to_string()), joined)
        } else {
            let project = require_project(state, project_id).await?;
            let raw_cfg = if project.onboarding_config.is_null() {
                None
            } else {
                Some(project.onboarding_config.clone())
            };
            (raw_cfg, false, None, None)
        };

    let config = parse_member_onboarding_config(raw_config.as_ref());
    let has_explicit_phone = raw_config
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|o| o.get("phoneStepMode"))
        .and_then(is_step_mode)
        .is_some();
    let effective_phone_step_mode = if !has_explicit_phone && is_require_phone_for_on_call_on {
        "required".to_string()
    } else {
        config.phone_step_mode.clone()
    };

    let (completed_at, deferred_at) =
        read_member_onboarding_user_state_iso(state, project_id, user_id).await?;

    let is_project_creator = created_by_user_id
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(user_id));
    let has_any_step = effective_phone_step_mode != "off"
        || config.workspace_step_mode != "off"
        || config.test_page_step_mode != "off"
        || (config.custom_instructions_step_mode != "off"
            && !config.custom_instructions_markdown.trim().is_empty());

    let mut should_auto_open = config.open_for_new_members_on_join
        && !is_project_creator
        && completed_at.is_none()
        && deferred_at.is_none()
        && has_any_step;
    if should_auto_open {
        if let (Some(enabled_str), Some(joined)) = (config.enabled_at.as_deref(), member_joined_at)
        {
            if let Ok(enabled_dt) = DateTime::parse_from_rfc3339(enabled_str) {
                if joined.timestamp_millis() < enabled_dt.timestamp_millis() {
                    should_auto_open = false;
                }
            }
        }
    }

    let can_edit_config = props.is_master_admin
        || holds_any_of(props, project_id, MEMBER_ONBOARDING_EDIT_PERMISSIONS);

    Ok(json!({
        "config": config.to_json(),
        "effectivePhoneStepMode": effective_phone_step_mode,
        "isRequirePhoneForOnCallOn": is_require_phone_for_on_call_on,
        "userState": {
            "completedAt": completed_at,
            "deferredAt": deferred_at,
        },
        "shouldAutoOpen": should_auto_open,
        "canEditConfig": can_edit_config,
    }))
}

async fn get_member_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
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
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        MEMBER_ONBOARDING_EDIT_PERMISSIONS,
        MEMBER_ONBOARDING_EDIT_DENIED_MESSAGE,
    )?;

    let now_iso = Utc
        .timestamp_millis_opt(state.now_ms())
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::NotFound("Project not found.".to_string()))?;
        let raw_cfg: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "memberOnboardingConfig" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(existing_raw) = raw_cfg else {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        };
        let current = parse_member_onboarding_config(existing_raw.as_ref());
        let next = apply_member_onboarding_config_update(&current, &payload, &now_iso)?;
        let next_json = next.to_json();
        sqlx::query(
            r#"UPDATE "Project"
               SET "memberOnboardingConfig" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&next_json)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        let mut project = require_project(&state, &project_id).await?;
        let current = parse_member_onboarding_config(Some(&project.onboarding_config));
        let next = apply_member_onboarding_config_update(&current, &payload, &now_iso)?;
        project.onboarding_config = next.to_json();
        state.store.upsert_project(project).await?;
    }

    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

async fn update_member_onboarding_user_timestamp(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
    mark_completed: bool,
) -> Result<(), DomainError> {
    let now_ms = state.now_ms();
    let now_iso = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    if let Some(pool) = state.store.pg_pool() {
        let (pid, uid) = (
            Uuid::parse_str(project_id)
                .map_err(|_| DomainError::NotFound("Project not found.".to_string()))?,
            Uuid::parse_str(user_id)
                .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?,
        );
        let (cur_completed, cur_deferred) =
            read_member_onboarding_user_state_iso(state, project_id, user_id).await?;
        let next_json = if mark_completed {
            json!({
                "completedAt": now_iso,
                "deferredAt": cur_deferred,
            })
        } else {
            json!({
                "completedAt": cur_completed,
                "deferredAt": now_iso,
            })
        };
        sqlx::query(
            r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "memberOnboardingState", "version")
               VALUES ($1, $2, $3, 1)
               ON CONFLICT ("projectId", "userId") DO UPDATE SET
                 "memberOnboardingState" = EXCLUDED."memberOnboardingState",
                 "updatedAt" = now(),
                 "version" = "ProjectUserPreference"."version" + 1"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(next_json)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        let cur = state
            .store
            .get_member_onboarding(project_id, user_id)
            .await?;
        let next = MemberOnboardingState {
            completed: if mark_completed { true } else { cur.completed },
            deferred: if mark_completed { cur.deferred } else { true },
            updated_at_ms: Some(now_ms),
        };
        state
            .store
            .set_member_onboarding(project_id, user_id, next)
            .await?;
    }
    Ok(())
}

async fn complete_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let _ = require_project(&state, &project_id).await?;
    update_member_onboarding_user_timestamp(&state, &project_id, &uid, true).await?;
    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

async fn defer_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let _ = require_project(&state, &project_id).await?;
    update_member_onboarding_user_timestamp(&state, &project_id, &uid, false).await?;
    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

// ============================================================================
// TeamMemberAPI Handlers
// ============================================================================

const TEAM_MEMBER_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ProjectUser",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectTeam",
    "ReadTeamMember",
    "ReadAllProjectResources",
    "ProjectApiKey",
];

const EMAIL_LOG_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadEmailLog",
    "ReadAllProjectResources",
    "ProjectApiKey",
];

const MAX_MEMBERSHIPS_PER_SIGN_UP_READ: usize = 100;
const MAX_PEOPLE_PER_INVITATION_EMAILS_READ: usize = 100;
const MAX_PEOPLE_PER_PROJECT_REMOVAL_REACH: usize = 100;
const PROJECT_MEMBER_SEARCH_LIMIT: usize = 5;

fn read_project_member_search_text(payload: &Map<String, Value>) -> Result<String, DomainError> {
    let raw = payload.get("text").and_then(Value::as_str).ok_or_else(|| {
        DomainError::BadData("Send what was typed as text, a string.".to_string())
    })?;
    let cut: String = raw.trim().chars().take(100).collect();
    let text = cut.trim().to_string();
    if text.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    Ok(text)
}

fn rank_project_member_match(name: &str, email: Option<&str>, needle: &str) -> (u8, String) {
    let n_lower = name.to_ascii_lowercase();
    let e_lower = email.map(str::to_ascii_lowercase).unwrap_or_default();
    let score = if n_lower == needle || (!e_lower.is_empty() && e_lower == needle) {
        0
    } else if n_lower.starts_with(needle) || (!e_lower.is_empty() && e_lower.starts_with(needle)) {
        1
    } else {
        2
    };
    let sort_key = if !n_lower.is_empty() {
        n_lower
    } else {
        e_lower
    };
    (score, sort_key)
}

async fn search_members(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let text = read_project_member_search_text(&payload)?;

    let can_see = props.is_root
        || props.is_master_admin
        || holds_any_of(&props, &project_id, TEAM_MEMBER_READ_PERMISSIONS);
    if !can_see {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to see this project's members.".to_string(),
        ));
    }

    let needle = text.to_ascii_lowercase();
    let mut best_by_user: HashMap<String, (String, String, Option<String>)> = HashMap::new();

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let rows = sqlx::query(
            r#"SELECT tm."userId",
                      tm."hasAcceptedInvitation",
                      tm."inviteeName",
                      tm."inviteeEmail",
                      u."name" AS "userName",
                      u."email" AS "userEmail"
               FROM "TeamMember" tm
               LEFT JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        for row in rows {
            let Some(uid): Option<Uuid> = row.try_get("userId").ok().flatten() else {
                continue;
            };
            let accepted = row
                .try_get::<Option<bool>, _>("hasAcceptedInvitation")
                .ok()
                .flatten()
                .unwrap_or(false);
            let visible_name = if accepted {
                row.try_get::<Option<String>, _>("userName")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            } else {
                row.try_get::<Option<String>, _>("inviteeName")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            let visible_email = if accepted {
                row.try_get::<Option<String>, _>("userEmail").ok().flatten()
            } else {
                row.try_get::<Option<String>, _>("inviteeEmail")
                    .ok()
                    .flatten()
                    .or_else(|| row.try_get::<Option<String>, _>("userEmail").ok().flatten())
            };
            let name_trim = visible_name.trim().to_string();
            let email_trim = visible_email
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty());
            let name_matches = name_trim.to_ascii_lowercase().contains(&needle);
            let email_matches = email_trim
                .as_deref()
                .is_some_and(|e| e.to_ascii_lowercase().contains(&needle));
            if !name_matches && !email_matches {
                continue;
            }
            let uid_str = uid.to_string();
            let key = uid_str.to_ascii_lowercase();
            best_by_user
                .entry(key)
                .and_modify(|(_, existing_name, existing_email)| {
                    if existing_name.is_empty() && !name_trim.is_empty() {
                        *existing_name = name_trim.clone();
                    }
                    if existing_email.is_none() && email_trim.is_some() {
                        *existing_email = email_trim.clone();
                    }
                })
                .or_insert((uid_str, name_trim, email_trim));
        }
    } else {
        let members = state
            .store
            .list_team_members_in_project(&project_id)
            .await?;
        for m in members {
            let Some(uid) = m.user_id.as_deref().filter(|u| !u.trim().is_empty()) else {
                continue;
            };
            let name_trim = m.name.trim().to_string();
            let email_trim = (!m.email.trim().is_empty()).then(|| m.email.trim().to_string());
            let name_matches = name_trim.to_ascii_lowercase().contains(&needle);
            let email_matches = email_trim
                .as_deref()
                .is_some_and(|e| e.to_ascii_lowercase().contains(&needle));
            if !name_matches && !email_matches {
                continue;
            }
            let key = uid.to_ascii_lowercase();
            best_by_user
                .entry(key)
                .or_insert((uid.to_string(), name_trim, email_trim));
        }
    }

    let mut ranked: Vec<(String, String, Option<String>)> = best_by_user.into_values().collect();
    ranked.sort_by(|a, b| {
        rank_project_member_match(&a.1, a.2.as_deref(), &needle).cmp(&rank_project_member_match(
            &b.1,
            b.2.as_deref(),
            &needle,
        ))
    });
    ranked.truncate(PROJECT_MEMBER_SEARCH_LIMIT);

    let members_json: Vec<Value> = ranked
        .into_iter()
        .map(|(user_id, name, email)| {
            let mut obj = Map::new();
            obj.insert("userId".to_string(), json!(user_id));
            obj.insert("name".to_string(), json!(name));
            if let Some(em) = email {
                obj.insert("email".to_string(), json!(em));
            }
            Value::Object(obj)
        })
        .collect();

    Ok(no_cache_json(json!({ "members": members_json })))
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

fn read_uuid_list_field(
    payload: &Map<String, Value>,
    field: &str,
    max: usize,
    invalid_message: &str,
    too_many_message: &str,
) -> Result<Vec<String>, DomainError> {
    let arr = payload
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| DomainError::BadData(invalid_message.to_string()))?;
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(DomainError::BadData(invalid_message.to_string()));
        };
        let Ok(u) = Uuid::parse_str(s.trim()) else {
            return Err(DomainError::BadData(invalid_message.to_string()));
        };
        let lower = u.to_string().to_ascii_lowercase();
        if seen.insert(lower.clone()) {
            unique.push(lower);
        }
    }
    if unique.len() > max {
        return Err(DomainError::BadData(too_many_message.to_string()));
    }
    Ok(unique)
}

async fn not_signed_up(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // Whether an address has an account on this server is the server's to
    // tell, not a project's: master administrators only, works with or without
    // a tenant header (Node's TeamMemberAPI: MasterAdminAuthorization).
    assert_master_admin(&props)?;

    let team_member_ids = read_uuid_list_field(
        &payload,
        "teamMemberIds",
        MAX_MEMBERSHIPS_PER_SIGN_UP_READ,
        "Team member IDs are required.",
        "Ask about at most 100 memberships at a time.",
    )?;
    if team_member_ids.is_empty() {
        return Ok(no_cache_json(json!({ "teamMemberIds": [] })));
    }

    let mut not_signed_up_ids: Vec<String> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let parsed: Vec<Uuid> = team_member_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        let rows: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT tm."_id"
               FROM "TeamMember" tm
               INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."_id" = ANY($1::uuid[])
                 AND tm."deletedAt" IS NULL
                 AND (u."password" IS NULL OR btrim(u."password") = '')"#,
        )
        .bind(&parsed)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let match_set: HashSet<String> = rows
            .into_iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        for id in &team_member_ids {
            if match_set.contains(id) {
                not_signed_up_ids.push(id.clone());
            }
        }
    } else {
        for id in &team_member_ids {
            if let Some(m) = state.store.get_team_member(id).await? {
                let has_password = if let Some(uid) = m.user_id.as_deref() {
                    state
                        .store
                        .get_user(uid)
                        .await?
                        .and_then(|u| u.password_hash)
                        .is_some_and(|h| !h.trim().is_empty())
                } else {
                    m.has_signed_up
                };
                if !has_password && !m.has_signed_up {
                    not_signed_up_ids.push(m.id.to_ascii_lowercase());
                }
            }
        }
    }

    Ok(no_cache_json(json!({ "teamMemberIds": not_signed_up_ids })))
}

async fn invitation_emails_not_sent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let user_ids = read_uuid_list_field(
        &payload,
        "userIds",
        MAX_PEOPLE_PER_INVITATION_EMAILS_READ,
        "Name the people to ask about by user ID.",
        "Ask about at most 100 people at a time.",
    )?;
    if user_ids.is_empty() {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    let can_read_email_logs = props.is_root
        || props.is_master_admin
        || holds_any_of(&props, &project_id, EMAIL_LOG_READ_PERMISSIONS);
    if !can_read_email_logs {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    let mut people: Vec<Value> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let uids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        let limit = i64::try_from(uids.len().saturating_mul(10)).unwrap_or(1_000);
        let rows = sqlx::query(
            r#"SELECT "userId", "status", "statusMessage"
               FROM "EmailLog"
               WHERE "projectId" = $1
                 AND "userId" = ANY($2::uuid[])
                 AND ("templateType" IS NULL OR "templateType" IN ('InviteMember', 'InviteMember.hbs'))
                 AND "incidentId" IS NULL
                 AND "alertId" IS NULL
                 AND "monitorId" IS NULL
                 AND "scheduledMaintenanceId" IS NULL
                 AND "statusPageId" IS NULL
                 AND "statusPageAnnouncementId" IS NULL
                 AND "onCallDutyPolicyId" IS NULL
                 AND "onCallDutyPolicyEscalationRuleId" IS NULL
                 AND "onCallDutyPolicyScheduleId" IS NULL
                 AND "teamId" IS NULL
                 AND "userOnCallLogTimelineId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
        )
        .bind(pid)
        .bind(&uids)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let mut seen: HashSet<String> = HashSet::new();
        for row in rows {
            let Some(uid): Option<Uuid> = row.try_get("userId").ok().flatten() else {
                continue;
            };
            let uid_lower = uid.to_string().to_ascii_lowercase();
            if !seen.insert(uid_lower.clone()) {
                continue;
            }
            let status: String = row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default();
            if status != "Error" && status != "Bounced" {
                continue;
            }
            let status_message = row
                .try_get::<Option<String>, _>("statusMessage")
                .ok()
                .flatten()
                .unwrap_or_default()
                .trim()
                .to_string();
            let mut obj = Map::new();
            obj.insert("userId".to_string(), json!(uid_lower));
            obj.insert("statusMessage".to_string(), json!(status_message));
            if status == "Bounced" {
                obj.insert("isBounced".to_string(), json!(true));
            }
            people.push(Value::Object(obj));
        }
    } else {
        let asked: HashSet<String> = user_ids.iter().cloned().collect();
        let members = state
            .store
            .list_team_members_in_project(&project_id)
            .await?;
        let mut seen: HashSet<String> = HashSet::new();
        for m in members {
            let Some(uid) = m.user_id.as_deref().map(str::to_ascii_lowercase) else {
                continue;
            };
            if !asked.contains(&uid) || m.has_accepted_invitation || m.invitation_email_sent {
                continue;
            }
            if seen.insert(uid.clone()) {
                people.push(json!({
                    "userId": uid,
                    "statusMessage": "",
                }));
            }
        }
    }

    Ok(no_cache_json(json!({ "people": people })))
}

async fn invitation_emails_not_sent_in_projects(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // The Admin Dashboard's question, across every project: master
    // administrators only (Node's TeamMemberAPI: MasterAdminAuthorization).
    assert_master_admin(&props)?;

    let raw_invitees = payload
        .get("invitees")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            )
        })?;
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for entry in raw_invitees {
        let Some(obj) = entry.as_object() else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let Some(pid_raw) = obj.get("projectId").and_then(Value::as_str) else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let Some(uid_raw) = obj.get("userId").and_then(Value::as_str) else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let (Ok(pid), Ok(uid)) = (
            Uuid::parse_str(pid_raw.trim()),
            Uuid::parse_str(uid_raw.trim()),
        ) else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let pair = (
            pid.to_string().to_ascii_lowercase(),
            uid.to_string().to_ascii_lowercase(),
        );
        if seen_pairs.insert(pair.clone()) {
            pairs.push(pair);
        }
    }
    if pairs.len() > MAX_PEOPLE_PER_INVITATION_EMAILS_READ {
        return Err(DomainError::BadData(
            "Ask about at most 100 people at a time.".to_string(),
        ));
    }
    if pairs.is_empty() {
        return Ok(no_cache_json(json!({ "invitees": [] })));
    }

    let mut invitees: Vec<Value> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let mut pids: Vec<Uuid> = Vec::new();
        let mut uids: Vec<Uuid> = Vec::new();
        let mut pid_set: HashSet<Uuid> = HashSet::new();
        let mut uid_set: HashSet<Uuid> = HashSet::new();
        for (p, u) in &pairs {
            if let Ok(pu) = Uuid::parse_str(p) {
                if pid_set.insert(pu) {
                    pids.push(pu);
                }
            }
            if let Ok(uu) = Uuid::parse_str(u) {
                if uid_set.insert(uu) {
                    uids.push(uu);
                }
            }
        }
        let limit = i64::try_from(
            pids.len()
                .saturating_mul(uids.len())
                .min(MAX_PEOPLE_PER_INVITATION_EMAILS_READ)
                .saturating_mul(10),
        )
        .unwrap_or(1_000);
        let rows = sqlx::query(
            r#"SELECT "projectId", "userId", "status", "statusMessage"
               FROM "EmailLog"
               WHERE "projectId" = ANY($1::uuid[])
                 AND "userId" = ANY($2::uuid[])
                 AND ("templateType" IS NULL OR "templateType" IN ('InviteMember', 'InviteMember.hbs'))
                 AND "incidentId" IS NULL
                 AND "alertId" IS NULL
                 AND "monitorId" IS NULL
                 AND "scheduledMaintenanceId" IS NULL
                 AND "statusPageId" IS NULL
                 AND "statusPageAnnouncementId" IS NULL
                 AND "onCallDutyPolicyId" IS NULL
                 AND "onCallDutyPolicyEscalationRuleId" IS NULL
                 AND "onCallDutyPolicyScheduleId" IS NULL
                 AND "teamId" IS NULL
                 AND "userOnCallLogTimelineId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
        )
        .bind(&pids)
        .bind(&uids)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let mut seen: HashSet<(String, String)> = HashSet::new();
        for row in rows {
            let (Some(pid), Some(uid)): (Option<Uuid>, Option<Uuid>) = (
                row.try_get("projectId").ok().flatten(),
                row.try_get("userId").ok().flatten(),
            ) else {
                continue;
            };
            let key = (
                pid.to_string().to_ascii_lowercase(),
                uid.to_string().to_ascii_lowercase(),
            );
            if !seen_pairs.contains(&key) || !seen.insert(key.clone()) {
                continue;
            }
            let status: String = row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default();
            if status != "Error" && status != "Bounced" {
                continue;
            }
            let status_message = row
                .try_get::<Option<String>, _>("statusMessage")
                .ok()
                .flatten()
                .unwrap_or_default()
                .trim()
                .to_string();
            let mut obj = Map::new();
            obj.insert("projectId".to_string(), json!(key.0));
            obj.insert("userId".to_string(), json!(key.1));
            obj.insert("statusMessage".to_string(), json!(status_message));
            if status == "Bounced" {
                obj.insert("isBounced".to_string(), json!(true));
            }
            invitees.push(Value::Object(obj));
        }
    } else {
        let all = state.store.list_all_team_members().await?;
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for m in all {
            if m.has_accepted_invitation || m.invitation_email_sent {
                continue;
            }
            let Some(uid) = m.user_id.as_deref().map(str::to_ascii_lowercase) else {
                continue;
            };
            let key = (m.project_id.to_ascii_lowercase(), uid);
            if seen_pairs.contains(&key) && seen.insert(key.clone()) {
                invitees.push(json!({
                    "projectId": key.0,
                    "userId": key.1,
                    "statusMessage": "",
                }));
            }
        }
    }

    Ok(no_cache_json(json!({ "invitees": invitees })))
}

fn build_invitation_mail_service(
    state: &CoreDomainState,
    pool: &PgPool,
    home_url: &str,
) -> Arc<MailService> {
    let pg_cfg = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        ..PgServiceConfig::default()
    };
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        pg_cfg,
    ));
    let store = Arc::new(
        PgEmailStore::new(pg_service)
            .with_enterprise_features(Arc::clone(&state.enterprise_features)),
    );
    let transports = Arc::new(ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(true),
    ));
    let env = EnvSource::from_process_env().unwrap_or_default();
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let env_reading = read_server_email_environment(&values);
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: state.config.billing_enabled,
        server_support_email: None,
        year: None,
    };
    Arc::new(MailService::new(
        store,
        transports,
        env_reading,
        render_settings,
        format!("{home_url}/admin"),
    ))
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
    // Held to what inviting them to that team is held to (Node's
    // `TeamMemberService.resendInvitation`): the inviter could grant every row of the team,
    // which joining it hands the invitee. The in-memory store keeps no team permissions.
    if let Some(pool) = state.store.pg_pool() {
        let service = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        ou_db_pg::grant_ceiling::assert_can_grant_team_permissions(
            &service,
            &member.team_id,
            &project_id,
            &props,
        )
        .await?;
    }
    if member.has_accepted_invitation {
        return Err(DomainError::BadData(
            "This user has already accepted the invitation.".to_string(),
        ));
    }

    let user = match member.user_id.as_deref() {
        Some(uid) if !uid.trim().is_empty() => state.store.get_user(uid).await?,
        _ => None,
    };
    let to_email = if !member.email.trim().is_empty() {
        member.email.trim().to_ascii_lowercase()
    } else {
        user.as_ref()
            .map(|u| u.email.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };

    // Enforce Node's per-project and global invitation limits (`assertTeamMaySend`)
    // before sending or marking the resend sent.
    let invitation_permit = if to_email.is_empty() {
        None
    } else {
        Some(
            state
                .message_limits
                .assert_project_may_invite(&project_id, &to_email)
                .await
                .map_err(domain_error_from_auth)?,
        )
    };

    let Some(pool) = state.store.pg_pool() else {
        // In-memory unit tests without a live PG/mail configuration preserve the legacy
        // local state update.
        member.invitation_email_sent = true;
        if let Err(err) = state.store.upsert_team_member(member.clone()).await {
            if let Some(permit) = invitation_permit {
                state.message_limits.give_back_invitation(permit).await;
            }
            return Err(err);
        }
        return Ok(Json(json!({
            "teamMemberId": member.id,
            "email": member.email,
            "sent": true,
        })));
    };

    let sent = if to_email.is_empty() {
        false
    } else {
        let project_name = match state.store.get_project(&project_id).await {
            Ok(project) => project
                .map(|p| p.name)
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "OneUptime".to_string()),
            Err(err) => {
                if let Some(permit) = invitation_permit {
                    state.message_limits.give_back_invitation(permit).await;
                }
                return Err(err);
            }
        };
        let invited_by_name = match props.user_id.as_deref() {
            Some(uid) if !uid.trim().is_empty() => match state.store.get_user(uid).await {
                Ok(inviter) => inviter.map(|u| u.name).filter(|n| !n.trim().is_empty()),
                Err(err) => {
                    if let Some(permit) = invitation_permit {
                        state.message_limits.give_back_invitation(permit).await;
                    }
                    return Err(err);
                }
            },
            _ => None,
        };
        let home_url = format!(
            "{}{}",
            state.config.http_protocol.as_prefix(),
            state.config.host.trim_end_matches('/')
        );
        let is_registered = user
            .as_ref()
            .and_then(|u| u.password_hash.as_deref())
            .is_some_and(|h| !h.is_empty());
        let register_link = if is_registered {
            format!("{home_url}/accounts")
        } else {
            let token = Uuid::new_v4().to_string();
            let now_ms = state.now_ms();
            let expires_at_ms = now_ms
                .saturating_add(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS.saturating_mul(86_400_000));
            if let Some(ref uid) = member.user_id {
                if let Err(err) = state
                    .store
                    .save_registration_token(uid, &to_email, &token, expires_at_ms)
                    .await
                {
                    if let Some(permit) = invitation_permit {
                        state.message_limits.give_back_invitation(permit).await;
                    }
                    return Err(err);
                }
            }
            let expires_at_unix = expires_at_ms / 1_000;
            let signing_key =
                TokenSigningKey::from_encryption_secret(Some(&state.config.encryption_secret));
            let signature = sign_expiring_invitation_token(
                &signing_key,
                &token,
                &member.project_id,
                expires_at_unix,
            );
            let encoded_email = utf8_percent_encode(&to_email, NON_ALPHANUMERIC);
            format!(
                "{home_url}/accounts/register?email={encoded_email}&token={token}&expires={expires_at_unix}&signature={signature}"
            )
        };

        let mail = build_invitation_mail_service(&state, pool, &home_url);
        let options = EmailSendOptions {
            project_id: Some(project_id.clone()),
            about: EmailAbout {
                user_id: member.user_id.clone(),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        let params = TeamInvitationEmail {
            to_email: &to_email,
            project_name: &project_name,
            register_link: &register_link,
            home_url: &home_url,
            invited_by_name: invited_by_name.as_deref(),
        };
        match send_team_member_invitation(&mail, &params, &options).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    team_member_id = %member.id,
                    project_id = %project_id,
                    error = %err,
                    "Failed to deliver resent team member invitation email"
                );
                false
            }
        }
    };

    member.invitation_email_sent = sent;
    state.store.upsert_team_member(member.clone()).await?;
    Ok(Json(json!({
        "teamMemberId": member.id,
        "email": to_email,
        "sent": sent,
    })))
}

const TEAM_MEMBER_DELETE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "DeleteProjectTeam",
    "RemoveProjectTeamMembers",
    "DeleteTeamMember",
];

async fn project_removal_reach(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let user_ids = read_uuid_list_field(
        &payload,
        "userIds",
        MAX_PEOPLE_PER_PROJECT_REMOVAL_REACH,
        "Name the people to ask about by user ID.",
        "Ask about at most 100 people at a time.",
    )?;
    if user_ids.is_empty() || props.is_root || props.is_master_admin {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    // Check caller's delete permissions in this project: unscoped allow covers every team.
    let project_perms = props
        .user_tenant_access_permission
        .get(&project_id)
        .or_else(|| {
            props
                .user_tenant_access_permission
                .get(&project_id.to_ascii_lowercase())
        });
    let mut has_unscoped_delete = false;
    let mut has_owned_delete = false;
    let mut owned_grant_team_ids: Vec<Uuid> = Vec::new();
    if let Some(tp) = project_perms {
        for perm in &tp.permissions {
            if perm.is_block_permission {
                continue;
            }
            if TEAM_MEMBER_DELETE_PERMISSIONS.contains(&perm.permission.as_str()) {
                if perm.scope == Some(PermissionScope::Owned) {
                    has_owned_delete = true;
                    if let Some(tid) = perm
                        .team_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s.trim()).ok())
                    {
                        owned_grant_team_ids.push(tid);
                    }
                } else if perm.label_ids.is_empty() {
                    has_unscoped_delete = true;
                }
            }
        }
    }
    if has_unscoped_delete {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    // Determine which teams the caller owns (when delete is scoped to owned teams)
    // and which teams the caller may read (for naming out-of-reach teams).
    let can_read_teams = holds_any_of(&props, &project_id, TEAM_MEMBER_READ_PERMISSIONS);
    let owned_team_ids: HashSet<String> = if has_owned_delete {
        let mut set: HashSet<String> = HashSet::new();
        if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
            if let Some(caller_uid) = props
                .user_id
                .as_deref()
                .and_then(|u| Uuid::parse_str(u.trim()).ok())
            {
                let direct: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "ownedTeamId" FROM "TeamOwnerUser"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(caller_uid)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for u in direct {
                    set.insert(u.to_string().to_ascii_lowercase());
                }
            }
            if !owned_grant_team_ids.is_empty() {
                let via_teams: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "ownedTeamId" FROM "TeamOwnerTeam"
                       WHERE "projectId" = $1 AND "teamId" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(&owned_grant_team_ids)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for u in via_teams {
                    set.insert(u.to_string().to_ascii_lowercase());
                }
            }
        }
        set
    } else {
        HashSet::new()
    };

    let asked_set: HashSet<String> = user_ids.iter().cloned().collect();
    let teams = state.store.list_teams_in_project(&project_id).await?;
    let team_name_by_id: HashMap<String, String> = teams
        .into_iter()
        .map(|t| (t.id.to_ascii_lowercase(), t.name))
        .collect();
    let members = state
        .store
        .list_team_members_in_project(&project_id)
        .await?;

    struct ReachAccum {
        team_names: Vec<String>,
        team_ids_seen: HashSet<String>,
        hidden_team_count: usize,
        has_team_in_reach: bool,
    }
    let mut by_user: HashMap<String, ReachAccum> = HashMap::new();
    for m in members {
        let Some(uid) = m.user_id.as_deref().map(str::to_ascii_lowercase) else {
            continue;
        };
        if !asked_set.contains(&uid) {
            continue;
        }
        let acc = by_user.entry(uid).or_insert_with(|| ReachAccum {
            team_names: Vec::new(),
            team_ids_seen: HashSet::new(),
            hidden_team_count: 0,
            has_team_in_reach: false,
        });
        let tid_lower = m.team_id.to_ascii_lowercase();
        let reachable = has_owned_delete && owned_team_ids.contains(&tid_lower);
        if reachable {
            acc.has_team_in_reach = true;
        } else if tid_lower.is_empty() {
            acc.hidden_team_count += 1;
        } else if acc.team_ids_seen.insert(tid_lower.clone()) {
            if can_read_teams {
                if let Some(name) = team_name_by_id
                    .get(&tid_lower)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    acc.team_names.push(name.to_string());
                } else {
                    acc.hidden_team_count += 1;
                }
            } else {
                acc.hidden_team_count += 1;
            }
        }
    }

    let mut people: Vec<Value> = Vec::new();
    for uid in &user_ids {
        let Some(mut acc) = by_user.remove(uid) else {
            continue;
        };
        if acc.team_names.is_empty() && acc.hidden_team_count == 0 {
            continue;
        }
        acc.team_names.sort();
        acc.team_names.dedup();
        people.push(json!({
            "userId": uid,
            "teamNames": acc.team_names,
            "hiddenTeamCount": acc.hidden_team_count,
            "hasTeamInReach": acc.has_team_in_reach,
        }));
    }

    Ok(no_cache_json(json!({ "people": people })))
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
        TEAM_MEMBER_DELETE_PERMISSIONS,
        "You do not have permission to remove users from this project.",
    )?;

    let user_id_raw = payload
        .get("userId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("userId is required.".to_string()))?;
    let target_uid = parse_uuid(user_id_raw, "Invalid userId.")?;
    let removed =
        remove_user_memberships_in_project(&state, &project_id, &target_uid, props.is_root).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "userId": target_uid,
        "removedMemberships": removed,
        "numberOfMembershipsDeleted": removed,
    })))
}

async fn leave_team(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let member_id = parse_uuid(&id, "Invalid team member ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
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
    if let Some(pool) = state.store.pg_pool() {
        assert_may_leave_team(&state, pool, &headers, qp, &props, &member).await?;
    }

    let mut set = HashSet::new();
    set.insert(member.id.to_ascii_lowercase());
    enforce_team_minimum_member_invariant(&state, &member.project_id, &set).await?;
    let deleted = state.store.delete_team_member(&member.id).await?;
    if deleted {
        refresh_permissions_of_leaver(&state, &caller_id, &member.project_id).await;
        if let Some(pool) = state.store.pg_pool() {
            if !member.team_id.is_empty() {
                crate::project_defaults::end_on_call_time_logs_for_team(
                    pool,
                    &member.project_id,
                    &caller_id,
                    &member.team_id,
                )
                .await;
            }
            crate::project_defaults::leave_project(
                pool,
                &caller_id,
                &member.project_id,
                member.has_accepted_invitation,
            )
            .await;
        }
    }
    Ok(Json(json!({
        "teamMemberId": member.id,
        "left": true,
    })))
}

// ============================================================================
// ArchivableValueAPI — Generic Usage Routes (`#14406` Finding 2)
// ============================================================================

const ARCHIVABLE_VALUE_TABLES: &[(&str, &str)] = &[
    ("/incident-state", "IncidentState"),
    ("/incident-severity", "IncidentSeverity"),
    ("/alert-state", "AlertState"),
    ("/alert-severity", "AlertSeverity"),
    ("/monitor-status", "MonitorStatus"),
    ("/scheduled-maintenance-state", "ScheduledMaintenanceState"),
    ("/label", "Label"),
    ("/incident-role", "IncidentRole"),
    ("/incident-postmortem-status", "IncidentPostmortemStatus"),
    ("/security-case-status", "SecurityCaseStatus"),
    ("/security-case-priority", "SecurityCasePriority"),
];

const ARCHIVABLE_USAGE_COUNT_CAP: i64 = 10_000;
const ARCHIVABLE_VALUES_USAGE_MAX_IDS: usize = 100;

const SETTINGS_TABLE_SUFFIXES: &[&str] = &[
    "Rule",
    "Template",
    "Setting",
    "Measurement",
    "Feed",
    "Connection",
    "Permission",
];

const SETTINGS_REFERENCES: &[(&str, &str)] = &[
    ("Project", "incidentInvestigationMinimumSeverity"),
    ("Project", "alertInvestigationMinimumSeverity"),
    ("StatusPage", "downtimeMonitorStatuses"),
    ("ServiceLevelObjective", "downtimeMonitorStatuses"),
    ("ServiceLevelObjective", "monitorLabels"),
    ("Monitor", "suppressAlertsWhenParentMonitorStatuses"),
    ("NetworkSite", "alertSeverity"),
    ("SecurityPlaybook", "minimumSecurityCasePriority"),
    ("HostCollectorConfig", "labels"),
];

struct JsonUsageSpec {
    table_name: &'static str,
    column: &'static str,
    value_tables: &'static [&'static str],
    title: &'static str,
    singular_title: &'static str,
}

const JSON_USAGE_COLUMNS: &[JsonUsageSpec] = &[
    JsonUsageSpec {
        table_name: "Monitor",
        column: "monitorSteps",
        value_tables: &[
            "MonitorStatus",
            "IncidentSeverity",
            "AlertSeverity",
            "Label",
            "IncidentRole",
        ],
        title: "Monitors",
        singular_title: "Monitor",
    },
    JsonUsageSpec {
        table_name: "MonitorTemplate",
        column: "monitorSteps",
        value_tables: &[
            "MonitorStatus",
            "IncidentSeverity",
            "AlertSeverity",
            "Label",
            "IncidentRole",
        ],
        title: "Monitor Templates",
        singular_title: "Monitor Template",
    },
    JsonUsageSpec {
        table_name: "IncidentGroupingRule",
        column: "episodeMemberRoleAssignments",
        value_tables: &["IncidentRole"],
        title: "Incident Grouping Rules",
        singular_title: "Incident Grouping Rule",
    },
    JsonUsageSpec {
        table_name: "Workflow",
        column: "graph",
        value_tables: &[
            "IncidentState",
            "IncidentSeverity",
            "AlertState",
            "AlertSeverity",
            "MonitorStatus",
            "ScheduledMaintenanceState",
            "Label",
            "IncidentRole",
        ],
        title: "Workflows",
        singular_title: "Workflow",
    },
    JsonUsageSpec {
        table_name: "SecurityPlaybook",
        column: "steps",
        value_tables: &["SecurityCasePriority", "SecurityCaseStatus"],
        title: "Security Playbooks",
        singular_title: "Security Playbook",
    },
];

/// Mounts `GET|POST /<model>/{id}/usage` and `POST /<model>/usage` for all 11
/// archivable value tables (`packages/Common/Server/API/ArchivableValueAPI.ts`).
pub fn archivable_usage_routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new();
    for &(api_path, table_name) in ARCHIVABLE_VALUE_TABLES {
        let single_path = format!("{api_path}/{{id}}/usage");
        let bulk_path = format!("{api_path}/usage");
        router = router
            .route(
                &single_path,
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        archivable_single_usage(st, table_name, id, headers, qp).await
                    },
                )
                .post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        archivable_single_usage(st, table_name, id, headers, qp).await
                    },
                ),
            )
            .route(
                &bulk_path,
                post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        archivable_bulk_usage(st, table_name, headers, qp, body).await
                    },
                ),
            );
    }
    router
}

fn check_may_manage_archivable_value(
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    table_name: &str,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(table) = ou_schema_ir::find_pg_table(table_name) else {
        return Err(DomainError::Internal(format!(
            "Unknown archivable value table {table_name}"
        )));
    };
    let can_update = holds_any_of(props, project_id, table.update_permissions());
    let can_delete = holds_any_of(props, project_id, table.delete_permissions());
    if can_update || can_delete {
        Ok(())
    } else {
        Err(DomainError::NotAuthorized(format!(
            "You do not have permission to manage {} in this project.",
            table.plural_name
        )))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum UsageDeleteEffect {
    Refused,
    Deleted,
    Cleared,
    RemovedFromList,
    LeftDangling,
}

impl UsageDeleteEffect {
    fn as_str(self) -> &'static str {
        match self {
            Self::Refused => "Refused",
            Self::Deleted => "Deleted",
            Self::Cleared => "Cleared",
            Self::RemovedFromList => "RemovedFromList",
            Self::LeftDangling => "LeftDangling",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum UsageKind {
    Records,
    Settings,
    Personal,
}

impl UsageKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Records => "Records",
            Self::Settings => "Settings",
            Self::Personal => "Personal",
        }
    }
}

#[derive(Debug, Clone)]
enum UsageSourceQuery {
    DirectFk {
        record_table: &'static str,
        fk_column: String,
        project_column: Option<&'static str>,
        has_deleted_at: bool,
        person_column: Option<&'static str>,
    },
    ManyToMany {
        record_table: &'static str,
        join_table: &'static str,
        join_record_col: String,
        join_value_col: String,
        project_column: Option<&'static str>,
        has_deleted_at: bool,
        person_column: Option<&'static str>,
    },
    JsonColumn {
        record_table: &'static str,
        json_column: &'static str,
        project_column: Option<&'static str>,
        has_deleted_at: bool,
    },
}

#[derive(Debug, Clone)]
struct UsageSource {
    record_table: &'static str,
    title: &'static str,
    singular_title: &'static str,
    effect: UsageDeleteEffect,
    kind: UsageKind,
    is_list: bool,
    is_personal: bool,
    query: UsageSourceQuery,
}

fn is_settings_reference(table_name: &str, property_name: &str) -> bool {
    SETTINGS_TABLE_SUFFIXES
        .iter()
        .any(|suffix| table_name.ends_with(suffix))
        || SETTINGS_REFERENCES
            .iter()
            .any(|&(t, p)| t == table_name && p == property_name)
}

fn effect_of_on_delete(on_delete: Option<&str>) -> UsageDeleteEffect {
    match on_delete.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("CASCADE") => UsageDeleteEffect::Deleted,
        Some("SET NULL") | Some("SET DEFAULT") => UsageDeleteEffect::Cleared,
        _ => UsageDeleteEffect::Refused,
    }
}

fn project_column_of(table: &ou_schema_ir::PgTableDescriptor) -> Option<&'static str> {
    if let Some(tc) = table.tenant_column {
        if table.columns().iter().any(|c| c.name == tc) {
            return Some(tc);
        }
    }
    if table.columns().iter().any(|c| c.name == "projectId") {
        return Some("projectId");
    }
    None
}

fn person_column_of(table: &ou_schema_ir::PgTableDescriptor) -> Option<&'static str> {
    let col = ou_db_pg::metadata::current_user_column(table.table_name)?;
    let has_col = table.columns().iter().any(|c| c.name == col);
    let has_project = table.columns().iter().any(|c| c.name == "projectId");
    if has_col && has_project {
        Some(col)
    } else {
        None
    }
}

fn collect_archivable_usage_sources(value_table: &str) -> Vec<UsageSource> {
    let mut sources: Vec<UsageSource> = Vec::new();
    for table in ou_schema_ir::pg_tables() {
        if table.table_name == value_table {
            continue;
        }
        let project_column = project_column_of(table);
        let has_deleted_at = table.columns().iter().any(|c| c.name == "deletedAt");
        let person_column = person_column_of(table);
        let title = if table.plural_name.is_empty() {
            table.table_name
        } else {
            table.plural_name
        };
        let singular_title = if table.singular_name.is_empty() {
            table.table_name
        } else {
            table.singular_name
        };

        for rel in table.relations() {
            if rel.target_table != value_table {
                continue;
            }
            let kind = if person_column.is_some() {
                UsageKind::Personal
            } else if is_settings_reference(table.table_name, rel.property_name) {
                UsageKind::Settings
            } else {
                UsageKind::Records
            };
            if rel.relation_type == "many-to-many" {
                let Some(join_table) = rel.join_table else {
                    continue;
                };
                let (join_record_col, join_value_col) =
                    ou_db_pg::metadata::join_table_columns(table, rel);
                sources.push(UsageSource {
                    record_table: table.table_name,
                    title,
                    singular_title,
                    effect: UsageDeleteEffect::RemovedFromList,
                    kind,
                    is_list: true,
                    is_personal: person_column.is_some(),
                    query: UsageSourceQuery::ManyToMany {
                        record_table: table.table_name,
                        join_table,
                        join_record_col,
                        join_value_col,
                        project_column,
                        has_deleted_at,
                        person_column,
                    },
                });
            } else if rel.relation_type == "many-to-one" {
                let fk_col = rel
                    .join_column
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{}Id", rel.property_name));
                if !table.columns().iter().any(|c| c.name == fk_col) {
                    continue;
                }
                sources.push(UsageSource {
                    record_table: table.table_name,
                    title,
                    singular_title,
                    effect: effect_of_on_delete(rel.on_delete),
                    kind,
                    is_list: false,
                    is_personal: person_column.is_some(),
                    query: UsageSourceQuery::DirectFk {
                        record_table: table.table_name,
                        fk_column: fk_col,
                        project_column,
                        has_deleted_at,
                        person_column,
                    },
                });
            }
        }
    }

    for spec in JSON_USAGE_COLUMNS {
        if !spec.value_tables.contains(&value_table) {
            continue;
        }
        let Some(table) = ou_schema_ir::find_pg_table(spec.table_name) else {
            continue;
        };
        if !table.columns().iter().any(|c| c.name == spec.column) {
            continue;
        }
        sources.push(UsageSource {
            record_table: spec.table_name,
            title: spec.title,
            singular_title: spec.singular_title,
            effect: UsageDeleteEffect::LeftDangling,
            kind: UsageKind::Settings,
            is_list: false,
            is_personal: false,
            query: UsageSourceQuery::JsonColumn {
                record_table: spec.table_name,
                json_column: spec.column,
                project_column: project_column_of(table),
                has_deleted_at: table.columns().iter().any(|c| c.name == "deletedAt"),
            },
        });
    }

    sources
}

fn build_record_conditions_sql(
    project_column: Option<&str>,
    has_deleted_at: bool,
    person_column: Option<&str>,
) -> Vec<String> {
    let mut conds = Vec::new();
    if let Some(pcol) = project_column {
        conds.push(format!(r#""record"."{pcol}" = $2"#));
    }
    if has_deleted_at {
        conds.push(r#""record"."deletedAt" IS NULL"#.to_string());
    }
    if let Some(ucol) = person_column {
        conds.push(format!(
            r#"EXISTS (SELECT 1 FROM "TeamMember" AS "tm" WHERE "tm"."projectId" = $2 AND "tm"."userId" = "record"."{ucol}" AND "tm"."hasAcceptedInvitation" = true AND "tm"."deletedAt" IS NULL)"#
        ));
    }
    conds
}

fn source_select_sql(source: &UsageSource) -> String {
    match &source.query {
        UsageSourceQuery::DirectFk {
            record_table,
            fk_column,
            project_column,
            has_deleted_at,
            person_column,
        } => {
            let counted = person_column.unwrap_or("_id");
            let mut conds = vec![format!(r#""record"."{fk_column}" = ANY($1::uuid[])"#)];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                *person_column,
            ));
            format!(
                r#"SELECT "record"."{counted}" AS "countedId" FROM "{record_table}" AS "record" WHERE {}"#,
                conds.join(" AND ")
            )
        }
        UsageSourceQuery::ManyToMany {
            record_table,
            join_table,
            join_record_col,
            join_value_col,
            project_column,
            has_deleted_at,
            person_column,
        } => {
            let counted = person_column.unwrap_or("_id");
            let mut conds = vec![format!(r#""join"."{join_value_col}" = ANY($1::uuid[])"#)];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                *person_column,
            ));
            format!(
                r#"SELECT "record"."{counted}" AS "countedId" FROM "{join_table}" AS "join" INNER JOIN "{record_table}" AS "record" ON "record"."_id" = "join"."{join_record_col}" WHERE {}"#,
                conds.join(" AND ")
            )
        }
        UsageSourceQuery::JsonColumn {
            record_table,
            json_column,
            project_column,
            has_deleted_at,
        } => {
            let mut conds = vec![format!(
                r#""record"."{json_column}" IS NOT NULL AND "record"."{json_column}"::text LIKE ANY($3::text[])"#
            )];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                None,
            ));
            format!(
                r#"SELECT "record"."_id" AS "countedId" FROM "{record_table}" AS "record" WHERE {}"#,
                conds.join(" AND ")
            )
        }
    }
}

async fn count_distinct_usage(
    pool: &sqlx::PgPool,
    sources: &[&UsageSource],
    value_ids: &[Uuid],
    project_id: Uuid,
    patterns: &[String],
) -> Result<i64, DomainError> {
    if sources.is_empty() || value_ids.is_empty() {
        return Ok(0);
    }
    let is_personal = sources.iter().any(|s| s.is_personal);
    let rows_per_record: usize = sources
        .iter()
        .map(|s| if s.is_list { value_ids.len() } else { 1 })
        .sum();
    let selects: Vec<String> = sources.iter().map(|s| source_select_sql(s)).collect();
    let cap_plus_one = ARCHIVABLE_USAGE_COUNT_CAP + 1;

    let sql = if !is_personal && rows_per_record == 1 {
        format!(
            r#"SELECT COUNT(*)::bigint AS "count" FROM ({} LIMIT {cap_plus_one}) AS "uses""#,
            selects[0]
        )
    } else {
        let union = selects.join(" UNION ALL ");
        let bounded = if is_personal {
            union
        } else {
            let inner_limit =
                cap_plus_one.saturating_mul(i64::try_from(rows_per_record).unwrap_or(1));
            format!("{union} LIMIT {inner_limit}")
        };
        format!(
            r#"SELECT COUNT(*)::bigint AS "count" FROM (SELECT DISTINCT "countedId" FROM ({bounded}) AS "rows" LIMIT {cap_plus_one}) AS "uses""#
        )
    };

    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(value_ids)
        .bind(project_id)
        .bind(patterns)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(count)
}

async fn count_archivable_uses(
    pool: &sqlx::PgPool,
    value_table: &str,
    value_ids: &[Uuid],
    project_id: Uuid,
    effects_filter: Option<&[UsageDeleteEffect]>,
) -> Result<Vec<Value>, DomainError> {
    if value_ids.is_empty() {
        return Ok(Vec::new());
    }
    let all_sources = collect_archivable_usage_sources(value_table);
    let patterns: Vec<String> = value_ids
        .iter()
        .map(|id| format!("%{}%", id.to_string().to_ascii_lowercase()))
        .collect();

    // Group sources by (record_table, kind, effect) in deterministic order.
    let mut group_order: Vec<(&'static str, UsageKind, UsageDeleteEffect)> = Vec::new();
    let mut grouped: HashMap<(&'static str, UsageKind, UsageDeleteEffect), Vec<&UsageSource>> =
        HashMap::new();
    for src in &all_sources {
        if let Some(allowed) = effects_filter {
            if !allowed.contains(&src.effect) {
                continue;
            }
        }
        let key = (src.record_table, src.kind, src.effect);
        if !grouped.contains_key(&key) {
            group_order.push(key);
        }
        grouped.entry(key).or_default().push(src);
    }

    struct RawItem {
        table_name: &'static str,
        title: &'static str,
        singular_title: &'static str,
        count: i64,
        is_count_capped: bool,
        total_count: Option<i64>,
        is_total_count_capped: bool,
        effect: UsageDeleteEffect,
        kind: UsageKind,
    }

    let mut raw_items: Vec<RawItem> = Vec::new();
    for key in group_order {
        let Some(srcs) = grouped.get(&key) else {
            continue;
        };
        let raw_count = count_distinct_usage(pool, srcs, value_ids, project_id, &patterns).await?;
        if raw_count <= 0 {
            continue;
        }
        let first = srcs[0];
        raw_items.push(RawItem {
            table_name: first.record_table,
            title: first.title,
            singular_title: first.singular_title,
            count: raw_count.min(ARCHIVABLE_USAGE_COUNT_CAP),
            is_count_capped: raw_count > ARCHIVABLE_USAGE_COUNT_CAP,
            total_count: None,
            is_total_count_capped: false,
            effect: first.effect,
            kind: first.kind,
        });
    }

    // Compute combined totalCount when a (table, kind) appears with >= 2 effects.
    let mut table_kind_counts: HashMap<(&'static str, UsageKind), usize> = HashMap::new();
    for item in &raw_items {
        *table_kind_counts
            .entry((item.table_name, item.kind))
            .or_insert(0) += 1;
    }
    for ((table_name, kind), n) in table_kind_counts {
        if n < 2 {
            continue;
        }
        let combined_sources: Vec<&UsageSource> = all_sources
            .iter()
            .filter(|s| {
                s.record_table == table_name
                    && s.kind == kind
                    && effects_filter.is_none_or(|allowed| allowed.contains(&s.effect))
            })
            .collect();
        let total =
            count_distinct_usage(pool, &combined_sources, value_ids, project_id, &patterns).await?;
        for item in &mut raw_items {
            if item.table_name == table_name && item.kind == kind {
                item.total_count = Some(total.min(ARCHIVABLE_USAGE_COUNT_CAP).max(item.count));
                item.is_total_count_capped = total > ARCHIVABLE_USAGE_COUNT_CAP;
            }
        }
    }

    Ok(raw_items
        .into_iter()
        .map(|item| {
            let mut obj = Map::new();
            obj.insert("tableName".to_string(), json!(item.table_name));
            obj.insert("title".to_string(), json!(item.title));
            obj.insert("singularTitle".to_string(), json!(item.singular_title));
            obj.insert("count".to_string(), json!(item.count));
            obj.insert("isCountCapped".to_string(), json!(item.is_count_capped));
            obj.insert("effect".to_string(), json!(item.effect.as_str()));
            obj.insert("kind".to_string(), json!(item.kind.as_str()));
            if let Some(tc) = item.total_count {
                obj.insert("totalCount".to_string(), json!(tc));
                obj.insert(
                    "isTotalCountCapped".to_string(),
                    json!(item.is_total_count_capped),
                );
            }
            Value::Object(obj)
        })
        .collect())
}

async fn get_refused_archivable_value_ids(
    pool: &sqlx::PgPool,
    value_table: &str,
    value_ids: &[Uuid],
    project_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    if value_ids.is_empty() {
        return Ok(Vec::new());
    }
    let all_sources = collect_archivable_usage_sources(value_table);
    let mut refused_set: HashSet<Uuid> = HashSet::new();
    for src in &all_sources {
        if src.effect != UsageDeleteEffect::Refused || src.is_list {
            continue;
        }
        if let UsageSourceQuery::DirectFk {
            record_table,
            fk_column,
            project_column,
            has_deleted_at,
            person_column,
        } = &src.query
        {
            let mut conds = vec![format!(r#""record"."{fk_column}" = "asked"."valueId""#)];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                *person_column,
            ));
            let sql = format!(
                r#"SELECT "asked"."valueId" AS "valueId"
                   FROM unnest($1::uuid[]) AS "asked"("valueId")
                   WHERE EXISTS (SELECT 1 FROM "{record_table}" AS "record" WHERE {})"#,
                conds.join(" AND ")
            );
            let matched: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(value_ids)
                .bind(project_id)
                .fetch_all(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            for id in matched {
                refused_set.insert(id);
            }
        }
    }
    Ok(value_ids
        .iter()
        .copied()
        .filter(|id| refused_set.contains(id))
        .collect())
}

async fn archivable_single_usage(
    state: Arc<CoreDomainState>,
    table_name: &'static str,
    id_raw: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let value_id_str = parse_uuid(&id_raw, "Invalid value ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    check_may_manage_archivable_value(&props, &project_id, table_name)?;

    let singular = ou_schema_ir::find_pg_table(table_name)
        .map(|t| t.singular_name)
        .filter(|s| !s.is_empty())
        .unwrap_or("Value");

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({ "usage": [] })));
    };
    let (val_uuid, pid_uuid) = (
        Uuid::parse_str(&value_id_str)
            .map_err(|_| DomainError::BadData("Invalid value ID.".to_string()))?,
        Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?,
    );
    let exists: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table_name}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#
    )))
    .bind(val_uuid)
    .bind(pid_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if exists.is_none() {
        return Err(DomainError::NotFound(format!("{singular} not found.")));
    }

    let usage = count_archivable_uses(pool, table_name, &[val_uuid], pid_uuid, None).await?;
    Ok(no_cache_json(json!({ "usage": usage })))
}

async fn archivable_bulk_usage(
    state: Arc<CoreDomainState>,
    table_name: &'static str,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let purpose_delete = payload.get("purpose").and_then(Value::as_str) == Some("Delete");
    let raw_ids = payload
        .get("ids")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| DomainError::BadData("ids should be a list of value ids.".to_string()))?;
    if raw_ids.len() > ARCHIVABLE_VALUES_USAGE_MAX_IDS {
        return Err(DomainError::BadData(format!(
            "Ask about at most {ARCHIVABLE_VALUES_USAGE_MAX_IDS} values at once."
        )));
    }
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut asked_uuids: Vec<Uuid> = Vec::new();
    for entry in raw_ids {
        let Some(s) = entry.as_str() else {
            return Err(DomainError::BadData(
                "ids should be a list of value ids.".to_string(),
            ));
        };
        let parsed_str = parse_uuid(s, "ids should be a list of value ids.")?;
        let u = Uuid::parse_str(&parsed_str)
            .map_err(|_| DomainError::BadData("ids should be a list of value ids.".to_string()))?;
        if seen.insert(u) {
            asked_uuids.push(u);
        }
    }

    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    check_may_manage_archivable_value(&props, &project_id, table_name)?;

    let plural = ou_schema_ir::find_pg_table(table_name)
        .map(|t| t.plural_name)
        .filter(|s| !s.is_empty())
        .unwrap_or("Values");

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({
            "usage": [],
            "refusedValueIds": [],
            "refusedUsage": [],
        })));
    };
    let pid_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;

    let existing_rows: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table_name}" WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(&asked_uuids)
    .bind(pid_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if existing_rows.is_empty() {
        return Err(DomainError::NotFound(format!("{plural} not found.")));
    }
    let existing_set: HashSet<Uuid> = existing_rows.into_iter().collect();
    let value_ids: Vec<Uuid> = asked_uuids
        .into_iter()
        .filter(|u| existing_set.contains(u))
        .collect();

    if !purpose_delete {
        let usage = count_archivable_uses(pool, table_name, &value_ids, pid_uuid, None).await?;
        return Ok(no_cache_json(json!({
            "usage": usage,
            "refusedValueIds": [],
            "refusedUsage": [],
        })));
    }

    let refused_ids =
        get_refused_archivable_value_ids(pool, table_name, &value_ids, pid_uuid).await?;
    let refused_set: HashSet<Uuid> = refused_ids.iter().copied().collect();
    let deletable_ids: Vec<Uuid> = value_ids
        .iter()
        .copied()
        .filter(|u| !refused_set.contains(u))
        .collect();

    let usage = if deletable_ids.is_empty() {
        Vec::new()
    } else {
        count_archivable_uses(pool, table_name, &deletable_ids, pid_uuid, None).await?
    };
    let refused_usage = if refused_ids.is_empty() {
        Vec::new()
    } else {
        count_archivable_uses(
            pool,
            table_name,
            &refused_ids,
            pid_uuid,
            Some(&[UsageDeleteEffect::Refused]),
        )
        .await?
    };
    let refused_id_strings: Vec<String> = refused_ids
        .into_iter()
        .map(|u| u.to_string().to_ascii_lowercase())
        .collect();

    Ok(no_cache_json(json!({
        "usage": usage,
        "refusedValueIds": refused_id_strings,
        "refusedUsage": refused_usage,
    })))
}

// ============================================================================
// Wave 4G (#14411): Shared Names, Unique Names, Project Server Impact,
// Open Source Deployment check-in, and Used-By delete-impact routes
// ============================================================================

const MAX_DUPLICATE_GROUPS_PER_KIND: usize = 50;
const MAX_DUPLICATE_RECORDS_PER_GROUP: usize = 10;
const MAX_CHECKED_NAME_LENGTH: usize = 200;
const USED_BY_PREVIEW_ROW_COUNT: usize = 3;
const USED_BY_PAGE_SIZE: usize = 50;
const USED_BY_MAX_PAGE_SIZE: usize = 100;
const USED_BY_BULK_MAX_RECORDS: usize = 1000;

/// `GET /shared-names/{kind}` (`SharedNamesAPI.ts`, #14411).
async fn get_shared_names(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path(kind): Path<String>,
) -> Result<Response, DomainError> {
    let (table_name, name_col, leave_out_archived, include_created_at): (&str, &str, bool, bool) =
        match kind.as_str() {
            "team" => ("Team", "name", false, false),
            "label" => ("Label", "name", true, false),
            "on-call-policy" => ("OnCallDutyPolicy", "name", true, false),
            "on-call-schedule" => ("OnCallDutyPolicySchedule", "name", false, false),
            other => match unique_when_required_spec(other) {
                Some(spec) => (spec.table_name, spec.column, false, true),
                None => {
                    return Err(DomainError::NotFound(
                        "There is no list of records with names of their own by that name. Ask for team, label, on-call-policy or on-call-schedule, or for a kind a project can require unique names for by its table's name, such as Monitor."
                            .to_string(),
                    ));
                }
            },
        };

    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(if include_created_at {
            json!({ "groups": [], "createdAt": {} })
        } else {
            json!({ "groups": [] })
        }));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let Some(table_desc) = find_table(table_name) else {
        return Ok(no_cache_json(json!({ "groups": [] })));
    };
    let has_archived = find_column(table_desc, "isArchived").is_some();
    let tbl_sql =
        quote_table_ident(table_name).map_err(|e| DomainError::Internal(e.to_string()))?;
    let col_sql = quote_ident(name_col).map_err(|e| DomainError::Internal(e.to_string()))?;
    let archived_expr = if has_archived {
        r#"COALESCE("isArchived", false)"#
    } else {
        "false"
    };
    let archived_where = if leave_out_archived && has_archived {
        r#" AND COALESCE("isArchived", false) = false"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT "_id", {col_sql}::text, "createdAt", {archived_expr}
           FROM {tbl_sql}
           WHERE "projectId" = $1 AND "deletedAt" IS NULL{archived_where}
           ORDER BY "createdAt" ASC"#
    );
    let rows: Vec<(Uuid, Option<String>, DateTime<Utc>, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut by_group: BTreeMap<(bool, String), Vec<(String, String)>> = BTreeMap::new();
    for (id, raw_name, created_at, is_archived) in rows {
        let Some(name) = raw_name else { continue };
        let key = normalize_unique_name_key(&name);
        if key.is_empty() {
            continue;
        }
        let bucket = (include_created_at && is_archived, key);
        by_group.entry(bucket).or_default().push((
            id.to_string().to_ascii_lowercase(),
            created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        ));
    }

    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut created_at_map = Map::new();
    for entries in by_group.into_values() {
        if entries.len() < 2 {
            continue;
        }
        let mut ids = Vec::with_capacity(entries.len());
        for (id, created) in entries {
            if include_created_at {
                created_at_map.insert(id.clone(), Value::String(created));
            }
            ids.push(id);
        }
        groups.push(ids);
    }

    if include_created_at {
        Ok(no_cache_json(json!({
            "groups": groups,
            "createdAt": created_at_map,
        })))
    } else {
        Ok(no_cache_json(json!({ "groups": groups })))
    }
}

/// `GET /unique-names/check?tableName=...&name=...&exceptId=...` (`UniqueNamesAPI.ts`, #14411).
async fn check_unique_name(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let table_name = qp
        .get("tableName")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let raw_name: String = qp
        .get("name")
        .map(|s| s.chars().take(MAX_CHECKED_NAME_LENGTH).collect())
        .unwrap_or_default();
    let except_id = qp
        .get("exceptId")
        .map(|s| s.trim())
        .and_then(|s| Uuid::parse_str(s).ok());

    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let (name_col, always_required): (&str, bool) = if let Some(spec) =
        unique_when_required_spec(&table_name)
    {
        (spec.column, false)
    } else if let Some(ub) = unique_column_by_specs(&table_name)
        .find(|s| s.column == "name" && s.scope_columns == ["projectId"])
    {
        (ub.column, true)
    } else {
        return Err(DomainError::NotFound(
                "Names of that kind of record may repeat in a project, so there is nothing to check. Ask for a kind whose names are unique in a project, such as Monitor."
                    .to_string(),
            ));
    };

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({
            "isRequired": always_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let is_required = if always_required {
        true
    } else {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT COALESCE("requireUniqueNames", false) FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?
        .unwrap_or(false)
    };

    let norm_key = normalize_unique_name_key(&raw_name);
    if norm_key.is_empty() {
        return Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    }

    let Some(table_desc) = find_table(&table_name) else {
        return Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    };
    let has_archived = find_column(table_desc, "isArchived").is_some();
    let tbl_sql =
        quote_table_ident(&table_name).map_err(|e| DomainError::Internal(e.to_string()))?;
    let col_sql = quote_ident(name_col).map_err(|e| DomainError::Internal(e.to_string()))?;
    let archived_expr = if has_archived {
        r#"COALESCE("isArchived", false)"#
    } else {
        "false"
    };
    let sql = if except_id.is_some() {
        format!(
            r#"SELECT "_id", {col_sql}::text, {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND lower(btrim(regexp_replace({col_sql}::text, '\s+', ' ', 'g'))) = $2
                 AND "_id" != $3
               ORDER BY 3 ASC, "createdAt" ASC LIMIT 1"#
        )
    } else {
        format!(
            r#"SELECT "_id", {col_sql}::text, {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND lower(btrim(regexp_replace({col_sql}::text, '\s+', ' ', 'g'))) = $2
               ORDER BY 3 ASC, "createdAt" ASC LIMIT 1"#
        )
    };
    let hit: Option<(Uuid, Option<String>, bool)> = if let Some(ex) = except_id {
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(&norm_key)
            .bind(ex)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    } else {
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(&norm_key)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    };

    let taken_by = hit.map(|(id, name, is_archived)| {
        json!({
            "id": id.to_string().to_ascii_lowercase(),
            "name": name.unwrap_or_default(),
            "isArchived": is_archived,
        })
    });

    Ok(no_cache_json(json!({
        "isRequired": is_required,
        "takenBy": taken_by,
        "isTakenByUnreadable": false,
    })))
}

/// `GET /unique-names/duplicates` (`UniqueNamesAPI.ts`, #14411).
async fn get_unique_name_duplicates(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({
            "requireUniqueNames": false,
            "kinds": [],
        })));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let require_unique_names = sqlx::query_scalar::<_, bool>(
        r#"SELECT COALESCE("requireUniqueNames", false) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?
    .unwrap_or(false);

    let mut kinds: Vec<Value> = Vec::new();
    for spec in all_unique_when_required_specs() {
        let Some(table_desc) = find_table(spec.table_name) else {
            continue;
        };
        if find_column(table_desc, "projectId").is_none()
            || find_column(table_desc, spec.column).is_none()
        {
            continue;
        }
        let has_archived = find_column(table_desc, "isArchived").is_some();
        let Ok(tbl_sql) = quote_table_ident(spec.table_name) else {
            continue;
        };
        let Ok(col_sql) = quote_ident(spec.column) else {
            continue;
        };
        let archived_expr = if has_archived {
            r#"COALESCE("isArchived", false)"#
        } else {
            "false"
        };
        let sql = format!(
            r#"SELECT "_id", {col_sql}::text, "createdAt", {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#
        );
        let rows: Vec<(Uuid, Option<String>, DateTime<Utc>, bool)> =
            match sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .fetch_all(pool)
                .await
            {
                Ok(r) => r,
                Err(_) => continue,
            };

        let mut by_key: BTreeMap<String, Vec<(String, String, String, bool)>> = BTreeMap::new();
        for (id, raw_name, created_at, is_archived) in rows {
            let Some(name) = raw_name else { continue };
            let key = normalize_unique_name_key(&name);
            if key.is_empty() {
                continue;
            }
            by_key.entry(key).or_default().push((
                id.to_string().to_ascii_lowercase(),
                name,
                created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                is_archived,
            ));
        }

        let dup_groups: Vec<Vec<(String, String, String, bool)>> =
            by_key.into_values().filter(|v| v.len() >= 2).collect();
        if dup_groups.is_empty() {
            continue;
        }
        let group_count = dup_groups.len();
        let groups_json: Vec<Value> = dup_groups
            .into_iter()
            .take(MAX_DUPLICATE_GROUPS_PER_KIND)
            .map(|recs| {
                let count = recs.len();
                let first_name = recs
                    .first()
                    .map(|(_, n, _, _)| n.clone())
                    .unwrap_or_default();
                let records_json: Vec<Value> = recs
                    .into_iter()
                    .take(MAX_DUPLICATE_RECORDS_PER_GROUP)
                    .map(|(id, name, created_at, is_archived)| {
                        json!({
                            "id": id,
                            "name": name,
                            "createdAt": created_at,
                            "isArchived": is_archived,
                        })
                    })
                    .collect();
                json!({
                    "name": first_name,
                    "count": count,
                    "records": records_json,
                })
            })
            .collect();
        kinds.push(json!({
            "tableName": spec.table_name,
            "pluralName": table_desc.plural_name,
            "groupCount": group_count,
            "groups": groups_json,
        }));
    }

    Ok(no_cache_json(json!({
        "requireUniqueNames": require_unique_names,
        "kinds": kinds,
    })))
}

/// `GET /project-server-impact` (`ProjectServerImpactAPI.ts`, #14411).
async fn get_project_server_impact(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    Ok(no_cache_json(json!({
        "telemetryDelayed": null,
        "notificationsDelayed": null,
        "monitorsCheckedLate": null,
    })))
}

fn is_reserved_or_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h == "127.0.0.1"
        || h == "[::1]"
        || h == "::1"
        || h == "0.0.0.0"
        || h == "example.com"
        || h == "example.org"
        || h == "example.net"
    {
        return true;
    }
    h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".test")
        || h.ends_with(".invalid")
        || h.ends_with(".example")
        || h.ends_with(".example.com")
        || h.ends_with(".example.org")
        || h.ends_with(".example.net")
}

fn is_valid_install_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .map(|s| format!("{s}]"))
            .unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    !is_reserved_or_loopback_host(&host)
}

fn is_reserved_email(email: &str) -> bool {
    email
        .rsplit_once('@')
        .is_some_and(|(_, domain)| is_reserved_or_loopback_host(domain))
}

async fn record_open_source_deployment_pg(
    pool: &sqlx::PgPool,
    instance_url: &str,
    version: &str,
    email: Option<&str>,
    name: Option<&str>,
    company_name: Option<&str>,
    company_phone: Option<&str>,
) -> Result<(), DomainError> {
    let trimmed = instance_url.trim();
    let alt = if let Some(stripped) = trimmed.strip_suffix('/') {
        stripped.to_string()
    } else {
        format!("{trimmed}/")
    };
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OpenSourceDeployment"
           WHERE "instanceUrl" IN ($1, $2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(trimmed)
    .bind(&alt)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let ver: String = version.trim().chars().take(100).collect();
    let ver = if ver.is_empty() {
        "unknown".to_string()
    } else {
        ver
    };

    if let Some(id) = existing {
        sqlx::query(
            r#"UPDATE "OpenSourceDeployment"
               SET "oneuptimeVersion" = $1,
                   "lastSeenAt" = now(),
                   "updatedAt" = now(),
                   email = COALESCE(NULLIF($2, ''), email),
                   name = COALESCE(NULLIF($3, ''), name),
                   "companyName" = COALESCE(NULLIF($4, ''), "companyName"),
                   "companyPhoneNumber" = COALESCE(NULLIF($5, ''), "companyPhoneNumber")
               WHERE "_id" = $6 AND "deletedAt" IS NULL"#,
        )
        .bind(&ver)
        .bind(email.unwrap_or("").chars().take(100).collect::<String>())
        .bind(name.unwrap_or("").chars().take(100).collect::<String>())
        .bind(
            company_name
                .unwrap_or("")
                .chars()
                .take(100)
                .collect::<String>(),
        )
        .bind(
            company_phone
                .unwrap_or("")
                .chars()
                .take(30)
                .collect::<String>(),
        )
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        sqlx::query(
            r#"INSERT INTO "OpenSourceDeployment"
               ("_id", "createdAt", "updatedAt", version, email, name, "companyName", "companyPhoneNumber", "oneuptimeVersion", "instanceUrl", "lastSeenAt")
               VALUES ($1, now(), now(), 1, $2, $3, $4, $5, $6, $7, now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(email.map(|s| s.chars().take(100).collect::<String>()))
        .bind(name.map(|s| s.chars().take(100).collect::<String>()))
        .bind(company_name.map(|s| s.chars().take(100).collect::<String>()))
        .bind(company_phone.map(|s| s.chars().take(30).collect::<String>()))
        .bind(&ver)
        .bind(trimmed.chars().take(100).collect::<String>())
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    }
    Ok(())
}

/// `POST /open-source-deployment/register` (`OpenSourceDeploymentAPI.ts`, #14411).
async fn register_open_source_deployment(
    State(state): State<Arc<CoreDomainState>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body).unwrap_or_default();
    let str_field = |k: &str| {
        payload
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let instance_url = str_field("instanceUrl").unwrap_or_default();
    let email = str_field("email").unwrap_or_default();
    if !is_valid_install_url(&instance_url) || is_reserved_email(&email) {
        return Ok(no_cache_json(json!({})));
    }
    let version = str_field("oneuptimeVersion").unwrap_or_else(|| "unknown".to_string());
    let name = str_field("name");
    let company_name = str_field("companyName");
    let company_phone = str_field("companyPhoneNumber");
    if let Some(pool) = state.store.pg_pool() {
        record_open_source_deployment_pg(
            pool,
            &instance_url,
            &version,
            (!email.is_empty()).then_some(email.as_str()),
            name.as_deref(),
            company_name.as_deref(),
            company_phone.as_deref(),
        )
        .await?;
    }
    if let Some(webhook_url) = state.config.open_source_deployment_webhook_url.clone() {
        let payload = json!({
            "email": email,
            "name": name.unwrap_or_default(),
            "companyName": company_name.unwrap_or_default(),
            "companyPhoneNumber": company_phone.unwrap_or_default(),
            "oneuptimeVersion": version,
            "instanceUrl": instance_url,
        });
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                    .timeout(std::time::Duration::from_secs(15))
                    .build()
                    .unwrap_or_else(|_| {
                        ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                            .build()
                            .unwrap_or_default()
                    });
                match http.post(&webhook_url).json(&payload).send().await {
                    Ok(resp) if !resp.status().is_success() => {
                        tracing::error!(
                            status = resp.status().as_u16(),
                            "OpenSourceDeployment webhook delivery returned non-2xx"
                        );
                    }
                    Err(err) => {
                        tracing::error!(
                            error = %err.without_url(),
                            "OpenSourceDeployment webhook delivery failed"
                        );
                    }
                    Ok(_) => {}
                }
            });
        }
    }
    Ok(no_cache_json(json!({})))
}

/// `POST /open-source-deployment/check-in` (`OpenSourceDeploymentAPI.ts`, #14411).
async fn check_in_open_source_deployment(
    State(state): State<Arc<CoreDomainState>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body).unwrap_or_default();
    let instance_url = payload
        .get("instanceUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_install_url(instance_url) {
        return Ok(no_cache_json(json!({})));
    }
    if let Some(pool) = state.store.pg_pool() {
        let version = payload
            .get("oneuptimeVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        record_open_source_deployment_pg(pool, instance_url, version, None, None, None, None)
            .await?;
    }
    Ok(no_cache_json(json!({})))
}

#[derive(Clone, Copy)]
struct UsedByQuerySpec {
    relation: &'static str,
    row_kind: &'static str,
    sql_rows: &'static str,
    sql_count: &'static str,
    is_one_record_only: bool,
}

fn used_by_specs_for_kind(kind: &str) -> Option<&'static [UsedByQuerySpec]> {
    static MONITOR_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "MonitorStatusPages",
            row_kind: "StatusPage",
            sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT spr."statusPageId") FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "MonitorGroups",
            row_kind: "MonitorGroup",
            sql_rows: r#"SELECT DISTINCT mg."_id", COALESCE(mg."name", '') FROM "MonitorGroupResource" mgr JOIN "MonitorGroup" mg ON mg."_id" = mgr."monitorGroupId" WHERE mgr."monitorId" = ANY($1::uuid[]) AND mgr."projectId" = $2 AND mgr."deletedAt" IS NULL AND mg."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT mgr."monitorGroupId") FROM "MonitorGroupResource" mgr JOIN "MonitorGroup" mg ON mg."_id" = mgr."monitorGroupId" WHERE mgr."monitorId" = ANY($1::uuid[]) AND mgr."projectId" = $2 AND mgr."deletedAt" IS NULL AND mg."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "MonitorSlos",
            row_kind: "ServiceLevelObjective",
            sql_rows: r#"SELECT DISTINCT slo."_id", COALESCE(slo."name", '') FROM "ServiceLevelObjective" slo WHERE slo."monitorId" = ANY($1::uuid[]) AND slo."projectId" = $2 AND slo."deletedAt" IS NULL AND COALESCE(slo."isArchived", false) = false ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT slo."_id") FROM "ServiceLevelObjective" slo WHERE slo."monitorId" = ANY($1::uuid[]) AND slo."projectId" = $2 AND slo."deletedAt" IS NULL AND COALESCE(slo."isArchived", false) = false"#,
            is_one_record_only: false,
        },
    ];
    static SCHEDULE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "ScheduleOnCallPolicies",
        row_kind: "OnCallDutyPolicy",
        sql_rows: r#"SELECT DISTINCT p."_id", COALESCE(p."name", '') FROM "OnCallDutyPolicyEscalationRuleSchedule" ers JOIN "OnCallDutyPolicy" p ON p."_id" = ers."onCallDutyPolicyId" WHERE ers."onCallDutyPolicyScheduleId" = ANY($1::uuid[]) AND ers."projectId" = $2 AND ers."deletedAt" IS NULL AND p."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT ers."onCallDutyPolicyId") FROM "OnCallDutyPolicyEscalationRuleSchedule" ers JOIN "OnCallDutyPolicy" p ON p."_id" = ers."onCallDutyPolicyId" WHERE ers."onCallDutyPolicyScheduleId" = ANY($1::uuid[]) AND ers."projectId" = $2 AND ers."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static SERVICE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "ServiceMonitors",
        row_kind: "Monitor",
        sql_rows: r#"SELECT DISTINCT m."_id", COALESCE(m."name", '') FROM "ServiceMonitor" sm JOIN "Monitor" m ON m."_id" = sm."monitorId" WHERE sm."serviceId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL AND m."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT sm."monitorId") FROM "ServiceMonitor" sm JOIN "Monitor" m ON m."_id" = sm."monitorId" WHERE sm."serviceId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL AND m."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static STATUS_PAGE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "StatusPageMaintenance",
        row_kind: "ScheduledMaintenance",
        sql_rows: r#"SELECT DISTINCT sm."_id", COALESCE(sm."title", '') FROM "ScheduledMaintenanceStatusPage" smsp JOIN "ScheduledMaintenance" sm ON sm."_id" = smsp."scheduledMaintenanceId" WHERE smsp."statusPageId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT sm."_id") FROM "ScheduledMaintenanceStatusPage" smsp JOIN "ScheduledMaintenance" sm ON sm."_id" = smsp."scheduledMaintenanceId" WHERE smsp."statusPageId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static TEAM_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "TeamOnCallPolicies",
            row_kind: "OnCallDutyPolicy",
            sql_rows: r#"SELECT DISTINCT p."_id", COALESCE(p."name", '') FROM "OnCallDutyPolicyEscalationRuleTeam" ert JOIN "OnCallDutyPolicy" p ON p."_id" = ert."onCallDutyPolicyId" WHERE ert."teamId" = ANY($1::uuid[]) AND ert."projectId" = $2 AND ert."deletedAt" IS NULL AND p."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ert."onCallDutyPolicyId") FROM "OnCallDutyPolicyEscalationRuleTeam" ert JOIN "OnCallDutyPolicy" p ON p."_id" = ert."onCallDutyPolicyId" WHERE ert."teamId" = ANY($1::uuid[]) AND ert."projectId" = $2 AND ert."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedMonitors",
            row_kind: "Monitor",
            sql_rows: r#"SELECT DISTINCT m."_id", COALESCE(m."name", '') FROM "MonitorOwnerTeam" ot JOIN "Monitor" m ON m."_id" = ot."monitorId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND m."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ot."monitorId") FROM "MonitorOwnerTeam" ot JOIN "Monitor" m ON m."_id" = ot."monitorId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND m."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedStatusPages",
            row_kind: "StatusPage",
            sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageOwnerTeam" ot JOIN "StatusPage" sp ON sp."_id" = ot."statusPageId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ot."statusPageId") FROM "StatusPageOwnerTeam" ot JOIN "StatusPage" sp ON sp."_id" = ot."statusPageId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedServices",
            row_kind: "Service",
            sql_rows: r#"SELECT DISTINCT s."_id", COALESCE(s."name", '') FROM "ServiceOwnerTeam" ot JOIN "Service" s ON s."_id" = ot."serviceId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND s."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ot."serviceId") FROM "ServiceOwnerTeam" ot JOIN "Service" s ON s."_id" = ot."serviceId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND s."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];
    static LABEL_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "LabelMonitors",
            row_kind: "Monitor",
            sql_rows: r#"SELECT DISTINCT m."_id", COALESCE(m."name", '') FROM "MonitorLabel" ml JOIN "Monitor" m ON m."_id" = ml."monitorId" WHERE ml."labelId" = ANY($1::uuid[]) AND m."projectId" = $2 AND m."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT m."_id") FROM "MonitorLabel" ml JOIN "Monitor" m ON m."_id" = ml."monitorId" WHERE ml."labelId" = ANY($1::uuid[]) AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "LabelStatusPages",
            row_kind: "StatusPage",
            sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageLabel" spl JOIN "StatusPage" sp ON sp."_id" = spl."statusPageId" WHERE spl."labelId" = ANY($1::uuid[]) AND sp."projectId" = $2 AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT sp."_id") FROM "StatusPageLabel" spl JOIN "StatusPage" sp ON sp."_id" = spl."statusPageId" WHERE spl."labelId" = ANY($1::uuid[]) AND sp."projectId" = $2 AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "LabelIncidents",
            row_kind: "Incident",
            sql_rows: r#"SELECT DISTINCT i."_id", COALESCE(i."title", '') FROM "IncidentLabel" il JOIN "Incident" i ON i."_id" = il."incidentId" WHERE il."labelId" = ANY($1::uuid[]) AND i."projectId" = $2 AND i."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT i."_id") FROM "IncidentLabel" il JOIN "Incident" i ON i."_id" = il."incidentId" WHERE il."labelId" = ANY($1::uuid[]) AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];
    static POLICY_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "OnCallPolicyRules",
        row_kind: "IncidentOnCallRule",
        sql_rows: r#"SELECT DISTINCT r."_id", COALESCE(r."name", '') FROM "IncidentOnCallRuleOnCallDutyPolicy" j JOIN "IncidentOnCallRule" r ON r."_id" = j."incidentOnCallRuleId" WHERE j."onCallDutyPolicyId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT r."_id") FROM "IncidentOnCallRuleOnCallDutyPolicy" j JOIN "IncidentOnCallRule" r ON r."_id" = j."incidentOnCallRuleId" WHERE j."onCallDutyPolicyId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static MONITOR_GROUP_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "MonitorGroupStatusPages",
        row_kind: "StatusPage",
        sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorGroupId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT spr."statusPageId") FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorGroupId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static SLO_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "SloBurnRateRules",
            row_kind: "SloBurnRateRule",
            sql_rows: r#"SELECT DISTINCT r."_id", COALESCE(r."name", '') FROM "ServiceLevelObjectiveBurnRateRule" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT r."_id") FROM "ServiceLevelObjectiveBurnRateRule" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "SloErrorBudgetPolicies",
            row_kind: "SloErrorBudgetPolicyTier",
            sql_rows: r#"SELECT DISTINCT r."_id", COALESCE(r."name", '') FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT r."_id") FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];

    match kind {
        "monitor" => Some(MONITOR_SPECS),
        "on-call-schedule" => Some(SCHEDULE_SPECS),
        "service" => Some(SERVICE_SPECS),
        "status-page" => Some(STATUS_PAGE_SPECS),
        "team" => Some(TEAM_SPECS),
        "label" => Some(LABEL_SPECS),
        "on-call-policy" => Some(POLICY_SPECS),
        "monitor-group" => Some(MONITOR_GROUP_SPECS),
        "slo" => Some(SLO_SPECS),
        _ => None,
    }
}

fn used_by_unknown_kind_error() -> DomainError {
    DomainError::BadData(
        "This kind of record does not show what uses it. Ask about a monitor, an on-call schedule, an on-call policy, a service, a status page, a team, a label, a monitor group or an SLO."
            .to_string(),
    )
}

/// `GET /used-by/{recordKind}/{recordId}` (`UsedByAPI.ts`, #14411).
async fn get_used_by_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id)): Path<(String, String)>,
) -> Result<Response, DomainError> {
    let specs =
        used_by_specs_for_kind(record_kind.trim()).ok_or_else(used_by_unknown_kind_error)?;
    let parsed_id = Uuid::parse_str(record_id.trim()).map_err(|_| {
        DomainError::BadData(
            "The record's ID is missing or is not an ID. Open the record's page again and retry."
                .to_string(),
        )
    })?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let mut groups = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let ids = vec![parsed_id];
        for spec in specs {
            let count: i64 = sqlx::query_scalar(spec.sql_count)
                .bind(&ids)
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            let rows: Vec<(Uuid, String)> = if count > 0 {
                sqlx::query_as(spec.sql_rows)
                    .bind(&ids)
                    .bind(pid)
                    .bind(USED_BY_PREVIEW_ROW_COUNT as i64)
                    .bind(0_i64)
                    .fetch_all(pool)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let rows_json: Vec<Value> = rows
                .into_iter()
                .map(
                    |(id, name)| json!({ "id": id.to_string().to_ascii_lowercase(), "name": name }),
                )
                .collect();
            groups.push(json!({
                "relation": spec.relation,
                "rowKind": spec.row_kind,
                "count": count,
                "hiddenCount": 0,
                "rows": rows_json,
            }));
        }
    }
    Ok(no_cache_json(json!({
        "recordKind": record_kind.trim(),
        "recordId": parsed_id.to_string().to_ascii_lowercase(),
        "groups": groups,
    })))
}

/// `GET /used-by/{recordKind}/{recordId}/{relation}` (`UsedByAPI.ts`, #14411).
async fn get_used_by_relation_page(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id, relation)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    let specs =
        used_by_specs_for_kind(record_kind.trim()).ok_or_else(used_by_unknown_kind_error)?;
    let parsed_id = Uuid::parse_str(record_id.trim()).map_err(|_| {
        DomainError::BadData(
            "The record's ID is missing or is not an ID. Open the record's page again and retry."
                .to_string(),
        )
    })?;
    let spec = specs
        .iter()
        .find(|s| s.relation == relation.trim())
        .ok_or_else(|| {
            DomainError::BadData(
                "This is not something that can refer to a record. Ask for one of the relations the record's summary lists."
                    .to_string(),
            )
        })?;
    let skip = qp
        .get("skip")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = qp
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(USED_BY_PAGE_SIZE)
        .clamp(1, USED_BY_MAX_PAGE_SIZE);

    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let (count, rows_json) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let ids = vec![parsed_id];
        let count: i64 = sqlx::query_scalar(spec.sql_count)
            .bind(&ids)
            .bind(pid)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        let rows: Vec<(Uuid, String)> = sqlx::query_as(spec.sql_rows)
            .bind(&ids)
            .bind(pid)
            .bind(limit as i64)
            .bind(skip as i64)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        let mapped: Vec<Value> = rows
            .into_iter()
            .map(|(id, name)| json!({ "id": id.to_string().to_ascii_lowercase(), "name": name }))
            .collect();
        (count, mapped)
    } else {
        (0, Vec::new())
    };

    Ok(no_cache_json(json!({
        "relation": spec.relation,
        "rowKind": spec.row_kind,
        "count": count,
        "hiddenCount": 0,
        "skip": skip,
        "limit": limit,
        "rows": rows_json,
    })))
}

/// `POST /used-by/{recordKind}` (`UsedByAPI.ts`, #14411).
async fn get_used_by_bulk_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path(record_kind): Path<String>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let specs =
        used_by_specs_for_kind(record_kind.trim()).ok_or_else(used_by_unknown_kind_error)?;
    let payload = parse_json_object(&body)?;
    let raw_ids = payload
        .get("recordIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("recordIds must be a non-empty list of IDs.".to_string())
        })?;
    if raw_ids.is_empty() || raw_ids.len() > USED_BY_BULK_MAX_RECORDS {
        return Err(DomainError::BadData(format!(
            "recordIds must contain between 1 and {USED_BY_BULK_MAX_RECORDS} IDs."
        )));
    }
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for entry in raw_ids {
        let Some(s) = entry.as_str() else {
            return Err(DomainError::BadData(
                "recordIds must contain valid UUIDs.".to_string(),
            ));
        };
        let u = Uuid::parse_str(s.trim())
            .map_err(|_| DomainError::BadData("recordIds must contain valid UUIDs.".to_string()))?;
        if seen.insert(u) {
            ids.push(u);
        }
    }

    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let mut groups = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        for spec in specs.iter().filter(|s| !s.is_one_record_only) {
            let count: i64 = sqlx::query_scalar(spec.sql_count)
                .bind(&ids)
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            groups.push(json!({
                "relation": spec.relation,
                "rowKind": spec.row_kind,
                "count": count,
                "hiddenCount": 0,
            }));
        }
    }
    Ok(no_cache_json(json!({
        "recordKind": record_kind.trim(),
        "recordCount": ids.len(),
        "groups": groups,
    })))
}
