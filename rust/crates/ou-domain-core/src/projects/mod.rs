//! Wave 1 (`#13739`) — `ProjectAPI`, companion project routers (`ProjectCanSendAPI`,
//! `ProjectProductsAPI`, `ProjectSsoAPI`, `ProjectOidcAPI`, `MemberOnboardingAPI`),
//! and `TeamMemberAPI`.

mod companion;
mod invite_suggestions;
mod names_impact;
mod resend_invitation;
pub(crate) mod server_impact;
mod team_members;
mod used_by;
mod used_by_catalog;

pub(crate) use companion::*;
use invite_suggestions::{invite_suggestions, invite_suggestions_in_project};
use names_impact::*;
use resend_invitation::resend_invitation;
use team_members::*;
use used_by::*;

pub(super) use crate::billing_projects;
use crate::hooks::comes_back_without;
pub(super) use crate::hooks::{ProjectBillingConfig, ProjectHooks, TeamMemberHooks, SCIM_FEATURE};
pub(super) use crate::reauthentication;
pub(super) use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid};
pub(super) use crate::sign_in_clearing;
pub(super) use crate::state::{
    CoreDomainState, MemberOnboardingState, ProjectRecord, TeamMemberRecord,
};
pub(super) use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_master_admin,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, domain_error_from_auth,
    holds_any_of, no_cache_json, no_store_json, parse_json_object, parse_uuid, DomainError,
};
pub(super) use axum::body::Bytes;
pub(super) use axum::extract::{Path, Query, State};
pub(super) use axum::http::{HeaderMap, StatusCode};
pub(super) use axum::response::Response;
pub(super) use axum::routing::{get, post, put};
pub(super) use axum::{Json, Router};
pub(super) use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
pub(super) use ou_auth::account_links::REGISTRATION_LINK_EXPIRY_DAYS;
use ou_base_api::projects_awaiting_sso_sign_in;
pub(super) use ou_billing::BillingSettings;
use ou_db_pg::grant_ceiling::{assert_can_lift_team_blocks, team_rows};
pub(super) use ou_db_pg::server_products::{
    parse_server_products_starting_value, product_off_message, server_products_off, OffProduct,
    ProductKey, ServerProductOffReason,
};
pub(super) use ou_db_pg::unique_constraints::{
    all_unique_when_required_specs, name_key_sql, normalize_unique_name_key,
    unique_column_by_specs, unique_when_required_spec,
};
pub(super) use ou_db_pg::{
    find_column, find_table, quote_ident, quote_table_ident, DatabaseRequestType, DbError,
    DeleteBy, InteractionProps, PermissionRefresher as _, PermissionScope, PgHookRegistry, PgRow,
    PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor,
};
pub(super) use ou_schema_ir::PgTableDescriptor;
pub(super) use ou_workers::executors::sign_in_settings_cleared::{
    LocalSignInSettings, SignInSettingsClearedBy,
};
pub(super) use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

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

/// Exact message returned when a caller whose delete permission does not reach
/// every team of the target user in the project attempts to remove them from
/// the project (`Errors.TeamMemberService.REMOVE_FROM_SOME_TEAMS_ONLY`).
pub const REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE: &str = "You can remove this person from only some of their teams, so you can't remove them from the project. Remove them from those teams on their Teams page instead.";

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
}

pub(super) async fn require_project(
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

/// Returns the shared `PgService` (carrying all community + Enterprise hooks) when wired,
/// or builds a fallback `PgService` on `pool` with `ProjectHooks` registered so project
/// deletion always enforces Slack notices, realtime `AccessChange` invalidation, and
/// post-delete subscription cancellation.
pub(crate) fn pg_service_for_project_delete(
    state: &CoreDomainState,
    pool: &PgPool,
) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    let mut registry = PgHookRegistry::new();
    let hooks = ProjectHooks::with_billing_config(ProjectBillingConfig {
        billing_enabled: state.config.billing_enabled,
        billing_settings: BillingSettings {
            enabled: state.config.billing_enabled,
            ..BillingSettings::default()
        },
        subscription_plans: state.subscription_plans.clone(),
        billing_provider: state.billing_provider.clone(),
        balance_recharges: state.balance_recharges.clone(),
        cache: state.cache.clone(),
        pool: Some(pool.clone()),
        saas_analytics: Arc::clone(&state.saas_analytics),
        operator_slack: state.config.operator_slack.clone(),
    });
    if let Err(err) = registry.register("Project", Arc::new(hooks)) {
        tracing::warn!(error = %err, "failed to register fallback ProjectHooks");
    }
    let cfg = PgServiceConfig {
        hooks: registry,
        rbac: RbacEngine::new().with_billing_enabled(state.config.billing_enabled),
        encryption_secret: state.config.encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ))
}

/// Returns the shared `PgService` (carrying all community + Enterprise hooks) when wired,
/// or builds a fallback `PgService` on `pool` with `TeamMemberHooks` registered so
/// membership deletes always enforce SCIM locks, block-lifting, `shouldHaveAtLeastOneMember`,
/// permission refresh, and leave-project cleanup.
pub(super) fn pg_service_for_team_member(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    let mut registry = PgHookRegistry::new();
    let hooks = TeamMemberHooks::default()
        .with_permissions(state.permissions.clone())
        .with_enterprise_features(Arc::clone(&state.enterprise_features));
    if let Err(err) = registry.register("TeamMember", Arc::new(hooks)) {
        tracing::warn!(error = %err, "failed to register fallback TeamMemberHooks");
    }
    let cfg = PgServiceConfig {
        hooks: registry,
        rbac: RbacEngine::new().with_billing_enabled(state.config.billing_enabled),
        encryption_secret: state.config.encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ))
}

/// Ensures `caller_props` may delete EVERY `TeamMember` row of `target_user_id`
/// in `project_id` before any membership is removed (`TeamMemberService.assertCallerMayRemoveUserFromProject`).
async fn assert_caller_may_remove_user_from_project_pg(
    service: &PgService,
    tm_table: &'static PgTableDescriptor,
    project_id: &str,
    target_user_id: &str,
    caller_props: &InteractionProps,
) -> Result<(), DomainError> {
    if caller_props.is_root || caller_props.is_master_admin {
        return Ok(());
    }
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert(
        "userId".to_string(),
        Value::String(target_user_id.to_string()),
    );

    // Evaluate caller's delete permissions and record reach (Owned / label scopes / blocks).
    let mut probe = DeleteBy::new(query.clone(), caller_props.clone());
    probe.limit = 10_000;
    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let removable = service
        .find_rows_and_hold_delete_to_them(tm_table, &mut probe, &id_select)
        .await?;

    let mut root_no_hooks = InteractionProps::root();
    root_no_hooks.ignore_hooks = true;
    let total = service
        .count_by(tm_table, query, None, &root_no_hooks, false)
        .await?
        .count;

    if (removable.len() as u64) < total {
        return Err(DomainError::BadData(
            REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Removes `target_user_id` from all teams in `project_id` on behalf of `props`:
/// - On PostgreSQL, verifies caller delete reach across every target team/member
///   (`PermissionScope::Owned` and label scopes) and executes deletion through
///   `PgService::delete_by` so `TeamMemberHooks` and Enterprise `TeamMemberBillingHooks`
///   (`TeamMember:SyncSubscriptionSeats`) always run.
/// - On in-memory stores (unit tests without PostgreSQL), enforces unscoped delete
///   reach and `shouldHaveAtLeastOneMember` before removing memberships.
pub(super) async fn remove_user_memberships_for_caller(
    state: &CoreDomainState,
    project_id: &str,
    target_user_id: &str,
    props: &InteractionProps,
) -> Result<usize, DomainError> {
    if let Some(pool) = state.store.pg_pool() {
        let tm_table = find_table("TeamMember").ok_or_else(|| {
            DomainError::Internal("TeamMember table missing from schema.".to_string())
        })?;
        let caller_props = if props.is_root {
            props.clone()
        } else {
            enrich_props_for_project(pool, props, project_id).await?
        };
        let service = pg_service_for_team_member(state, pool);
        assert_caller_may_remove_user_from_project_pg(
            &service,
            tm_table,
            project_id,
            target_user_id,
            &caller_props,
        )
        .await?;

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert(
            "userId".to_string(),
            Value::String(target_user_id.to_string()),
        );
        let mut delete_by = DeleteBy::new(query, caller_props);
        delete_by.limit = 10_000;
        let removed = service.delete_by(tm_table, delete_by).await?;
        return Ok(usize::try_from(removed).unwrap_or(usize::MAX));
    }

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
    if !props.is_root && !props.is_master_admin {
        let has_unscoped_delete = props.tenant_access(project_id).is_some_and(|tp| {
            let blocked = tp.permissions.iter().any(|p| {
                p.is_block_row()
                    && !p.has_labels()
                    && TEAM_MEMBER_DELETE_PERMISSIONS.contains(&p.permission.as_str())
            });
            let unscoped_allow = tp.permissions.iter().any(|p| {
                p.is_allow_row()
                    && p.scope != Some(PermissionScope::Owned)
                    && !p.has_labels()
                    && TEAM_MEMBER_DELETE_PERMISSIONS.contains(&p.permission.as_str())
            });
            !blocked && unscoped_allow
        });
        if !has_unscoped_delete {
            return Err(DomainError::BadData(
                REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE.to_string(),
            ));
        }
    }
    let to_remove: Vec<String> = matching.iter().map(|m| m.id.to_ascii_lowercase()).collect();
    let set: HashSet<String> = to_remove.iter().cloned().collect();
    enforce_team_minimum_member_invariant(state, project_id, &set).await?;
    let mut removed = 0usize;
    for id in to_remove {
        removed += usize::from(state.store.delete_team_member(&id).await?);
    }
    if removed > 0 {
        refresh_permissions_of_leaver(state, target_user_id, project_id).await;
    }
    Ok(removed)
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
    let props = if is_root {
        InteractionProps::root()
    } else {
        InteractionProps {
            is_master_admin: true,
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::default()
        }
    };
    remove_user_memberships_for_caller(state, project_id, target_user_id, &props).await
}

/// What a member is told who would leave a team while SCIM Push Groups manages the project's
/// teams (Node's `TeamMemberAPI` leave route).
pub const LEAVE_MANAGED_BY_SCIM_MESSAGE: &str = "Team membership is managed by SCIM Push Groups for this project. Please contact your administrator to be removed.";

/// What leaving `member`'s team is held to, as Node's leave route held it, answering the
/// memberships that go. Of somebody who was only invited, those are all the invitations to the
/// project that wait: accepting one accepts them all, so turning one down turns them all down, and
/// nobody joins only the teams that block nothing for them.
///
/// - While SCIM Push Groups manages the project's teams, only the identity provider takes people
///   out of them.
/// - Leaving lifts the team's blocks from the person who leaves, so it is held to what anybody
///   else's removal of them is (`assert_remover_may_lift_blocks`), with the leaver's own
///   permissions in the team's project, whatever project the request names. A master admin may
///   lift any block, and somebody who keeps nothing else of the project leaves it, and its blocks
///   with it, unless they were in it and come back by themselves ([`comes_back_without`]).
pub(super) async fn assert_may_leave_team(
    state: &CoreDomainState,
    pool: &PgPool,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    props: &InteractionProps,
    member: &TeamMemberRecord,
) -> Result<HashSet<String>, DomainError> {
    let invalid = || DomainError::BadData("Invalid team member ID.".to_string());
    let project = Uuid::parse_str(member.project_id.trim()).map_err(|_| invalid())?;
    let push_groups: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ProjectSCIM" WHERE "projectId" = $1
           AND "enablePushGroups" = true AND "deletedAt" IS NULL)"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(|err| DomainError::Internal(err.to_string()))?;
    if push_groups && state.enterprise_features.is_feature_active(SCIM_FEATURE) {
        return Err(DomainError::BadData(
            LEAVE_MANAGED_BY_SCIM_MESSAGE.to_string(),
        ));
    }
    let leaver = member.user_id.as_deref().unwrap_or_default();
    let theirs: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "_id"::text, "teamId"::text, "hasAcceptedInvitation" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(Uuid::parse_str(leaver.trim()).map_err(|_| invalid())?)
    .fetch_all(pool)
    .await
    .map_err(|err| DomainError::Internal(err.to_string()))?;
    let is_this = |id: &str| id.eq_ignore_ascii_case(member.id.trim());
    let was_in_it = member.has_accepted_invitation
        || theirs
            .iter()
            .any(|(id, _, is_accepted)| is_this(id) && *is_accepted);
    let (goes, kept): (Vec<_>, Vec<_>) = theirs
        .into_iter()
        .partition(|(id, _, is_accepted)| is_this(id) || !(was_in_it || *is_accepted));
    let (memberships, teams): (HashSet<_>, Vec<_>) =
        goes.into_iter().map(|(id, team, _)| (id, team)).unzip();
    let teams: Vec<String> = teams.into_iter().flatten().collect();
    if props.is_master_admin {
        return Ok(memberships);
    }
    let is_lifted = match teams.first() {
        _ if !kept.is_empty() => true,
        Some(team) if was_in_it => {
            let features = Some(state.enterprise_features.as_ref());
            let is_billed = state.config.billing_enabled;
            comes_back_without(Some(pool), &member.project_id, team, features, is_billed).await?
        }
        _ => false,
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    if !is_lifted
        || team_rows(&service, &teams, &member.project_id, true)
            .await?
            .is_empty()
    {
        return Ok(memberships);
    }
    // The leaver's permissions in the team's project.
    let mut in_project = headers.clone();
    in_project.remove("tenantid");
    let project_header =
        axum::http::HeaderValue::from_str(&member.project_id).map_err(|_| invalid())?;
    in_project.insert(ou_base_api::HEADER_PROJECT_ID, project_header);
    let leaver_props = authenticate(state, &in_project, HashMap::new(), query, None).await?;
    assert_can_lift_team_blocks(&service, &teams, &member.project_id, &leaver_props, true).await?;
    Ok(memberships)
}

/// Builds `user_id`'s permissions in `project_id` again once a route here ended a membership of
/// theirs, before anything else of their leaving (`TeamMemberService.refreshTokens`, as the
/// membership's own delete hook does): what they may do there ends now, on every server, and not
/// when the set kept of them runs out hours later. When that fails, the sets kept of them are
/// dropped instead, to be built from their memberships at their next request; the membership
/// stays removed either way.
pub(super) async fn refresh_permissions_of_leaver(
    state: &CoreDomainState,
    user_id: &str,
    project_id: &str,
) {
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

fn project_column_read_permissions(column_name: &str) -> &'static [&'static str] {
    find_table("Project")
        .and_then(|table| find_column(table, column_name))
        .map(|column| column.read_permissions())
        .unwrap_or(&[])
}

pub(super) const CHOOSE_PRODUCTS_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "EditProject"];

pub(super) const VALID_SERVER_MAX_RETENTION_DAYS: &[i32] = &[30, 60, 90, 180, 365, 730, 1095];

pub(super) fn assert_path_project_matches_tenant(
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

pub(super) fn next_number_of(highest: u64, starts_at: Option<u64>) -> u64 {
    highest.saturating_add(1).max(starts_at.unwrap_or(1))
}

pub(super) fn opt_prefix(s: &str) -> Option<&str> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

pub(super) async fn get_numbering(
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
        project_column_read_permissions("incidentNumbersStartAt"),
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

pub(super) fn normalized_server_max_retention(days: Option<i32>) -> Option<i32> {
    days.filter(|d| VALID_SERVER_MAX_RETENTION_DAYS.contains(d))
}

pub(super) async fn get_resolved_record_retention(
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
        project_column_read_permissions("incidentRetentionInDays"),
        "You do not have permission to read this project's retention settings.",
    )?;
    let _ = require_project(&state, &project_id).await?;
    let global = state.store.get_global_config().await?;
    Ok(no_cache_json(json!({
        "incidentMaximumInDays": normalized_server_max_retention(global.max_incident_retention_in_days),
        "alertMaximumInDays": normalized_server_max_retention(global.max_alert_retention_in_days),
    })))
}

pub(super) async fn count_resolved_record_retention(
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

pub(super) async fn get_telemetry_retention_limits(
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
        project_column_read_permissions("defaultTelemetryRetentionInDays"),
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
pub(super) fn assert_sign_in_clearing_owner(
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
pub(super) async fn assert_sign_in_clearing_owner_confirmed(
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
pub(super) async fn clear_for_owner(
    state: &CoreDomainState,
    project_id: &str,
    owner_id: &str,
    people: Vec<(String, LocalSignInSettings)>,
) -> Result<usize, DomainError> {
    let clearer = sign_in_clearing::Clearer {
        user_id: owner_id.to_string(),
        by: SignInSettingsClearedBy::ProjectOwner {
            project_id: Uuid::parse_str(project_id)
                .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?,
        },
    };
    let mut user_ids: Vec<String> = people.into_iter().map(|(user_id, _)| user_id).collect();
    user_ids.sort();
    sign_in_clearing::clear_people(state, &user_ids, &clearer).await
}

/// `GET /project/:id/saved-sign-in-settings`: how many of the project's people the signed-in
/// owner may clear the saved sign-in settings of (`countClearablePeople`): nobody while the
/// project does not manage sign-in with SSO, or is not there. Only reads.
pub(super) async fn get_saved_sign_in_settings(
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
pub(super) async fn clear_saved_sign_in_settings(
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
pub(super) fn read_people_asked_about(
    payload: &Map<String, Value>,
) -> Result<HashSet<String>, DomainError> {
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
pub(super) async fn get_saved_sign_in_settings_people(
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
            .map(|(user_id, settings)| {
                json!({
                    "userId": user_id.to_ascii_lowercase(),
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
pub(super) async fn clear_person_saved_sign_in_settings(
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

/// Everything the person's projects are drawn from, every project of theirs in one answer whatever
/// `limit` says (`ProjectAPI`'s `list-user-projects`). Of a project whose single sign-on this
/// session has not gone through, it says only what its project picker draws.
pub(super) async fn list_user_projects(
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
    let mut projects = state
        .store
        .list_user_projects_wire(&uid, include_customer_support)
        .await?;
    let ids: Vec<String> = projects.iter().map(id_of_listed_project).collect();
    let awaiting = projects_awaiting_sso_sign_in(state.auth.as_ref(), &uid, &ids, &headers).await?;
    for (project, id) in projects.iter_mut().zip(&ids) {
        if awaiting.contains(id) {
            keep_what_is_told_before_sso(project);
        }
    }
    let count = projects.len();
    let listed: Vec<Value> = projects.into_iter().skip(skip).collect();
    Ok(Json(json!({
        "data": listed,
        "count": count,
        "skip": skip,
        "limit": limit,
    })))
}

/// The ID of a project of that list, in small letters.
fn id_of_listed_project(project: &Value) -> String {
    let id = project.get("_id").and_then(Value::as_str);
    id.unwrap_or_default().to_ascii_lowercase()
}

/// `getProjectBeforeSsoSignIn`: what sends the person to sign in with the project's single
/// sign-on, and nothing else of the project.
fn keep_what_is_told_before_sso(project: &mut Value) {
    if let Some(columns) = project.as_object_mut() {
        columns.retain(|name, _| matches!(name.as_str(), "_id" | "name" | "isBlocked"));
    }
}
