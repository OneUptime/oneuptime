//! User, project-member, and master-admin authentication helpers for the notification
//! router (`#13924`), matching Node's `UserMiddleware`, `MasterAdminAuthorization`,
//! `CommonAPI.assertAuthenticatedProjectMember`, `CommonAPI.assertCanCreateTable`,
//! `TestSendAccess`, and `IncomingCallPhoneNumberAccess`.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::route_error_answer;
use ou_base_api::{
    resolve_user_middleware, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_wire::ExceptionCode;
use serde_json::{Map, Value};

use super::admin_email::{
    master_admin_answer, RequestSession, ACCESS_TOKEN_REQUIRED_MESSAGE,
    INVALID_ACCESS_TOKEN_MESSAGE, MASTER_ADMIN_ONLY_MESSAGE, USER_BLOCKED_MESSAGE,
};
use super::answers;
use super::NotificationRouterState;

/// Default refusal message when a user lacks permission in a project.
pub const PROJECT_PERMISSION_REFUSAL_MESSAGE: &str =
    "You do not have permission to access this project's data.";

/// Default refusal message for `TestSendAccess` (`TEST_NOTIFICATION_PERMISSION_MESSAGE`).
pub const TEST_NOTIFICATION_PERMISSION_MESSAGE: &str =
    "You do not have permission to send test notifications in this project.";

/// Refusal message for `GET /smtp-config/aws-role-setup`.
pub const AMAZON_SES_ROLE_SETUP_PERMISSION_MESSAGE: &str =
    "You do not have permission to create SMTP configs in this project.";

/// Refusal message for `/phone-number/search` and `/phone-number/list-owned`.
pub const PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE: &str =
    "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings.";

/// Refusal message for `/phone-number/{purchase,assign-existing,release}`.
pub const PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE: &str =
    "Adding or releasing a phone number needs permission to edit incoming call policies.";

/// Refusal message when a request carries a read-only credential for a mutating/sending route.
pub const READ_ONLY_CREDENTIAL_REFUSAL_MESSAGE: &str =
    "This credential is read-only and cannot perform this action.";

/// Authenticated user & project context resolved for a project-scoped notification route.
#[derive(Debug, Clone)]
pub struct AuthenticatedProjectCaller {
    /// Acting user's UUID.
    pub user_id: String,
    /// Authenticated project (tenant) UUID.
    pub project_id: String,
    /// Whether the caller is a master admin.
    pub is_master_admin: bool,
    /// Full database interaction props for downstream permission checks.
    pub props: InteractionProps,
}

/// Authenticated master admin caller (never a cluster key or API key).
#[derive(Debug, Clone)]
pub struct AuthenticatedMasterAdmin {
    /// Acting master admin user UUID when available from [`AuthResolver`].
    pub user_id: Option<String>,
}

/// Permission groups required for a project-scoped route. Every group in
/// `required_permission_groups` (project-wide, unlabelled) and
/// `record_scoped_permission_groups` (record-scoped, verified per-record by the handler)
/// must be satisfied (each group is an OR-list of acceptable tenant permissions, matching
/// Node's model permission arrays and `IncomingCallPhoneNumberAccess.getNeeds`).
#[derive(Debug, Clone)]
pub struct ProjectRouteAccess<'a> {
    /// Project-wide permission lists (e.g., `ProjectSMTPConfig`, `ProjectCallSMSConfig`);
    /// caller must hold an UNLABELLED allow grant (`label_ids.is_empty()`) and no unlabelled
    /// block for EVERY slice unless master admin.
    pub required_permission_groups: &'a [&'a [&'a str]],
    /// Record-scoped permission lists (e.g., `IncomingCallPolicy`, `Incident`, `StatusPage`);
    /// label-scoped allow grants are accepted at the route gate ONLY because the handler
    /// immediately enforces record-level `PgService` authorization on the target record(s).
    pub record_scoped_permission_groups: &'a [&'a [&'a str]],
    /// Whether read-only credentials (e.g., read-only MCP grant) must be refused.
    pub require_write: bool,
    /// Whether Project API keys / Master API keys are refused (Node's `TestSendAccess`
    /// requires a signed-in person, never an API key).
    pub require_human_user: bool,
    /// Refusal message when the caller is a member of the project but lacks permission.
    pub permission_refusal: &'a str,
}

/// Verifies that the request comes from a signed-in master admin (`MasterAdminAuthorization`).
///
/// Cluster keys, API keys, signed-out requests, blocked accounts, and non-master-admin users
/// are all refused with Node's exact status codes and error messages.
pub(crate) async fn require_master_admin(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    request_id: &str,
) -> Result<AuthenticatedMasterAdmin, Response> {
    // Check master-admin standing through `request_sessions` first (shared with broadcast email).
    if let Some(refused) = master_admin_answer(state, headers, request_id).await {
        return Err(refused);
    }

    // If an `AuthResolver` is also present, extract the signed-in master admin's `user_id`
    // (needed by `/server-test/push` and `/server-test/call` language lookup).
    let user_id = if let Some(resolver) = &state.auth_resolver {
        if let Some(token) = ou_base_api::extract_user_access_token(headers) {
            resolver
                .resolve_user_session(&token)
                .await
                .ok()
                .map(|claims| claims.user_id)
        } else {
            None
        }
    } else {
        None
    };

    Ok(AuthenticatedMasterAdmin { user_id })
}

/// Maps an [`ou_base_api::AuthRefusal`] into Node's exact HTTP response shape.
fn auth_refusal_response(refusal: AuthRefusal, request_id: &str) -> Response {
    let code = match &refusal.error {
        DbError::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
        DbError::NotAuthorized(_) | DbError::Forbidden(_) => ExceptionCode::NotAuthorizedException,
        DbError::BadData(_) => ExceptionCode::BadDataException,
        DbError::NotFound(_) => ExceptionCode::NotFoundException,
        DbError::TenantNotFound(_) => ExceptionCode::TenantNotFoundException,
        DbError::SsoRequired(_) => ExceptionCode::SsoAuthorizationException,
        DbError::PaymentRequired(_) => ExceptionCode::PaymentRequiredException,
        _ => ExceptionCode::ServerException,
    };
    let message = refusal.error.to_string();
    match refusal.refused_by {
        RefusedBy::Middleware => answers::error_response(code, &message, request_id),
        RefusedBy::ErrorHandler => answers::exception_answer(code, &message, request_id),
    }
}

/// Returns whether `tenant_perms` holds at least one **project-wide (unlabelled)** allow grant
/// from `allowed` AND has no unlabelled block row for any permission in `allowed`.
///
/// Label-scoped grants (`!perm.label_ids.is_empty()`) do NOT satisfy project-wide permission
/// checks such as `ProjectSMTPConfig` or `ProjectCallSMSConfig` (which carry no labels).
pub fn tenant_holds_permission_group(
    tenant_perms: &UserTenantAccessPermission,
    allowed: &[&str],
) -> bool {
    tenant_holds_permission_group_inner(tenant_perms, allowed, true)
}

/// Returns whether `tenant_perms` holds at least one allow grant (project-wide OR label-scoped)
/// from `allowed` AND has no unlabelled block row for any permission in `allowed`.
///
/// Callers using this at a route gate MUST immediately enforce record-level label/owner/privacy
/// authorization via `PgService` on every target record.
pub(crate) fn tenant_holds_record_permission_group(
    tenant_perms: &UserTenantAccessPermission,
    allowed: &[&str],
) -> bool {
    tenant_holds_permission_group_inner(tenant_perms, allowed, false)
}

fn tenant_holds_permission_group_inner(
    tenant_perms: &UserTenantAccessPermission,
    allowed: &[&str],
    require_unlabelled: bool,
) -> bool {
    if allowed.is_empty() {
        return false;
    }

    let matches_any = |perm: &UserPermission| -> bool {
        allowed
            .iter()
            .any(|candidate| perm.permission.eq_ignore_ascii_case(candidate))
    };

    // Any unlabelled block row on any permission in the operation's list overrides allows.
    let has_unlabelled_block = tenant_perms
        .permissions
        .iter()
        .any(|perm| perm.is_block_permission && perm.label_ids.is_empty() && matches_any(perm));
    if has_unlabelled_block {
        return false;
    }

    tenant_perms.permissions.iter().any(|perm| {
        !perm.is_block_permission
            && (!require_unlabelled || perm.label_ids.is_empty())
            && matches_any(perm)
    })
}

/// Refuses the request with HTTP 403 (`ProductSwitchedOffException`) while `product` is turned off
/// on the server (`ServerProductRoutes.refuseWhileOff`).
pub(crate) async fn refuse_while_product_off(
    state: &NotificationRouterState,
    product: ProductKey,
    request_id: &str,
) -> Result<(), Response> {
    let Some(products) = &state.server_products else {
        return Ok(());
    };
    if let Err(err) = products.assert_product_is_on(product).await {
        let wire = route_error_answer(&err, Some(request_id));
        let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::FORBIDDEN);
        return Err((status, Json(Value::Object(wire.body))).into_response());
    }
    Ok(())
}

/// Resolves and authorizes a signed-in project member (or master admin acting in a project)
/// using `state.auth_resolver`.
///
/// Refusals match Node:
/// - No `AuthResolver` or no session token (including cluster-key-only requests): `401`.
/// - Invalid/expired token or blocked user: `401`.
/// - Missing project/tenant ID: `400`.
/// - Non-member or lacking required permissions (or unlabelled team block): `403`.
/// - Read-only credential on a write/send route: `403`.
pub(crate) async fn require_authenticated_project_member(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    body_obj: Option<&Map<String, Value>>,
    access: &ProjectRouteAccess<'_>,
    request_id: &str,
) -> Result<AuthenticatedProjectCaller, Response> {
    let Some(resolver) = &state.auth_resolver else {
        // Check `request_sessions` if provided without a full `AuthResolver`, still failing closed
        // for missing/invalid sessions rather than letting cluster-key or anonymous callers in.
        if let Some(sessions) = &state.request_sessions {
            match sessions.read(headers).await {
                Err((code, msg)) => return Err(answers::error_response(code, &msg, request_id)),
                Ok(RequestSession::None) => {
                    return Err(answers::error_response(
                        ExceptionCode::NotAuthenticatedException,
                        ACCESS_TOKEN_REQUIRED_MESSAGE,
                        request_id,
                    ));
                }
                Ok(RequestSession::Invalid) => {
                    return Err(answers::error_response(
                        ExceptionCode::NotAuthenticatedException,
                        INVALID_ACCESS_TOKEN_MESSAGE,
                        request_id,
                    ));
                }
                Ok(RequestSession::Blocked) => {
                    return Err(answers::error_response(
                        ExceptionCode::NotAuthenticatedException,
                        USER_BLOCKED_MESSAGE,
                        request_id,
                    ));
                }
                Ok(RequestSession::User { .. }) => {
                    return Err(answers::exception_answer(
                        ExceptionCode::NotAuthorizedException,
                        PROJECT_PERMISSION_REFUSAL_MESSAGE,
                        request_id,
                    ));
                }
            }
        }
        return Err(answers::error_response(
            ExceptionCode::NotAuthenticatedException,
            ACCESS_TOKEN_REQUIRED_MESSAGE,
            request_id,
        ));
    };

    let input = AuthRequestInput {
        headers: headers.clone(),
        body: body_obj.cloned(),
        ..AuthRequestInput::default()
    };

    let props = resolve_user_middleware(resolver.as_ref(), &input)
        .await
        .map_err(|refusal| auth_refusal_response(refusal, request_id))?;

    // Require an authenticated caller (Node's `UserMiddleware.requireUserAuthentication`
    // rejects anonymous requests — including requests that only carry a cluster key).
    let Some(user_id) = props.user_id.clone() else {
        return Err(answers::error_response(
            ExceptionCode::NotAuthenticatedException,
            ACCESS_TOKEN_REQUIRED_MESSAGE,
            request_id,
        ));
    };

    // Routes using `TestSendAccess` require a human session, never a Project/Master API key.
    if access.require_human_user && props.api_key_id.is_some() {
        return Err(answers::exception_answer(
            ExceptionCode::NotAuthorizedException,
            PROJECT_PERMISSION_REFUSAL_MESSAGE,
            request_id,
        ));
    }

    if access.require_write && props.is_read_only_credential {
        return Err(answers::exception_answer(
            ExceptionCode::NotAuthorizedException,
            READ_ONLY_CREDENTIAL_REFUSAL_MESSAGE,
            request_id,
        ));
    }

    let Some(project_id) = props.tenant_id.clone() else {
        return Err(answers::exception_answer(
            ExceptionCode::BadDataException,
            "Project ID not found in request",
            request_id,
        ));
    };

    if props.is_master_admin {
        return Ok(AuthenticatedProjectCaller {
            user_id,
            project_id,
            is_master_admin: true,
            props,
        });
    }

    // Must be a member of the authenticated project (`user_tenant_access_permission`).
    let tenant_key = project_id.to_ascii_lowercase();
    let Some(tenant_perms) = props.user_tenant_access_permission.get(&tenant_key) else {
        return Err(answers::exception_answer(
            ExceptionCode::NotAuthorizedException,
            PROJECT_PERMISSION_REFUSAL_MESSAGE,
            request_id,
        ));
    };

    for group in access.required_permission_groups {
        if !tenant_holds_permission_group(tenant_perms, group) {
            return Err(answers::exception_answer(
                ExceptionCode::NotAuthorizedException,
                access.permission_refusal,
                request_id,
            ));
        }
    }

    for group in access.record_scoped_permission_groups {
        if !tenant_holds_record_permission_group(tenant_perms, group) {
            return Err(answers::exception_answer(
                ExceptionCode::NotAuthorizedException,
                access.permission_refusal,
                request_id,
            ));
        }
    }

    Ok(AuthenticatedProjectCaller {
        user_id,
        project_id,
        is_master_admin: false,
        props,
    })
}

/// Permissions that grant `Create` on `ProjectSMTPConfig` (`schema-ir`).
pub const PROJECT_SMTP_CONFIG_CREATE_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "CreateProjectSMTPConfig"];

/// Permissions that grant `Read` on `IncomingCallPolicy` (`schema-ir`).
pub const INCOMING_CALL_POLICY_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectIncomingCallPolicy",
];

/// Permissions that grant `Update` on `IncomingCallPolicy` (`schema-ir`).
pub const INCOMING_CALL_POLICY_UPDATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "EditProjectIncomingCallPolicy",
];

/// Permissions that grant `Read` on `ProjectCallSMSConfig` (`schema-ir`).
pub const PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectCallSMSConfig",
];

/// Permissions that grant seeing an incident's subscriber audience & previewing emails
/// (`IncidentSubscriberAudienceBuilder` / `StatusPage` read + `Incident` read).
pub const SUBSCRIBER_PREVIEW_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "IncidentViewer",
    "ReadProjectIncident",
    "StatusPageAdmin",
    "StatusPageMember",
    "StatusPageViewer",
    "ReadProjectStatusPage",
    "Viewer",
];

/// Helper to read `MASTER_ADMIN_ONLY_MESSAGE` in tests and error assertions.
pub fn master_admin_only_message() -> &'static str {
    MASTER_ADMIN_ONLY_MESSAGE
}

/// Builds an [`AuthResolver`]-backed session check helper cleanly when needed.
pub fn has_auth_resolver(state: &NotificationRouterState) -> bool {
    state.auth_resolver.is_some()
}

/// Verifies the resolver is wired (explicit re-export helper for tests).
pub fn as_auth_resolver(
    resolver: std::sync::Arc<dyn AuthResolver>,
) -> std::sync::Arc<dyn AuthResolver> {
    resolver
}
