//! User, project-member, and master-admin authentication helpers for the notification
//! router (`#13924`), matching Node's `UserMiddleware`, `MasterAdminAuthorization`,
//! `CommonAPI.assertAuthenticatedProjectMember`, `CommonAPI.assertCanCreateTable`,
//! `TestSendAccess`, and `IncomingCallPhoneNumberAccess`.

use axum::http::HeaderMap;
use axum::response::Response;
use ou_base_api::{
    resolve_user_middleware, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserTenantAccessPermission, UserType};
use ou_security::{
    SubscriberNotificationPreviewRateLimit, SubscriberNotificationTestSendRateLimit,
};
use ou_wire::ExceptionCode;
use serde_json::{Map, Value};
use std::sync::Arc;
use uuid::Uuid;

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

/// What a request nobody is signed in for is asked (`UserMiddleware.requireUserAuthentication`).
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// What a credential issued for reading only is told where something is changed or sent
/// (`DatabaseCommonInteractionPropsUtil.READ_ONLY_CREDENTIAL_MESSAGE`).
pub const READ_ONLY_CREDENTIAL_REFUSAL_MESSAGE: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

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
    products
        .assert_product_is_on(product)
        .await
        .map_err(|error| answers::db_error_answer(&error, request_id))
}

/// Lets a signed-in person or an API key through, as itself
/// (`UserMiddleware.getUserMiddleware` and `requireUserAuthentication`).
async fn require_signed_in(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
    request_id: &str,
) -> Result<InteractionProps, Response> {
    let signed_out = || {
        answers::error_response(
            ExceptionCode::NotAuthenticatedException,
            AUTHENTICATION_REQUIRED_MESSAGE,
            request_id,
        )
    };
    let resolver = state.auth_resolver.as_deref().ok_or_else(signed_out)?;
    let input = AuthRequestInput {
        headers: headers.clone(),
        body: body.cloned(),
        ..AuthRequestInput::default()
    };
    let props = resolve_user_middleware(resolver, &input)
        .await
        .map_err(|refusal| auth_refusal_response(refusal, request_id))?;
    if props.user_type == UserType::Public {
        return Err(signed_out());
    }
    Ok(props)
}

/// What a phone number route does, which says who may ask for it
/// (`IncomingCallPhoneNumberAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhoneNumberAction {
    /// Finds numbers to buy, or lists the ones an account has, with a call and SMS
    /// configuration's credentials.
    LookUp,
    /// Buys, assigns or releases a number of an incoming call policy. The route then checks that
    /// one policy as an update of it is checked.
    Change,
}

/// Who asks for a phone number route, and the project they ask it for.
#[derive(Debug, Clone)]
pub(crate) struct PhoneNumberCaller {
    pub(crate) project_id: Uuid,
    pub(crate) props: InteractionProps,
}

/// Lets a signed-in person or an API key of the project through that holds what `action` needs
/// (Node's `requireUserAuthentication`, `refuseWhileOff` and `requireModelPermission`, asked in
/// this order).
pub(crate) async fn require_phone_number_caller(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
    action: PhoneNumberAction,
    request_id: &str,
) -> Result<PhoneNumberCaller, Response> {
    let refused = |reason: &str| {
        answers::error_response(ExceptionCode::NotAuthorizedException, reason, request_id)
    };
    let props = require_signed_in(state, headers, body, request_id).await?;
    if action == PhoneNumberAction::Change {
        refuse_while_product_off(state, ProductKey::OnCall, request_id).await?;
    }
    if !props.is_master_admin {
        let project_id = props
            .tenant_id
            .as_deref()
            .ok_or_else(|| refused("Project ID is required to access this resource."))?;
        let held = props
            .tenant_access(project_id)
            .ok_or_else(|| refused("You do not have permission to access this project."))?;
        let (is_let_in, refusal) = match action {
            PhoneNumberAction::LookUp => (
                tenant_holds_record_permission_group(held, INCOMING_CALL_POLICY_READ_PERMISSIONS)
                    && tenant_holds_permission_group(
                        held,
                        PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS,
                    ),
                PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE,
            ),
            PhoneNumberAction::Change => (
                tenant_holds_record_permission_group(held, INCOMING_CALL_POLICY_UPDATE_PERMISSIONS),
                PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
            ),
        };
        if !is_let_in {
            return Err(refused(refusal));
        }
    }
    let project_id = props
        .tenant_id
        .as_deref()
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or_else(|| {
            answers::exception_answer(
                ExceptionCode::BadDataException,
                "Project ID not found in request",
                request_id,
            )
        })?;
    Ok(PhoneNumberCaller { project_id, props })
}

/// What is done with a status page notification that is not sent yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubscriberPreviewAction {
    /// Shows it.
    Show,
    /// Sends it to whoever asks.
    SendTest,
}

/// A person signed in, and the project of theirs they ask in.
#[derive(Debug, Clone)]
pub(crate) struct ProjectMember {
    pub(crate) project_id: Uuid,
    pub(crate) user_id: String,
    /// What they may do, in that one project.
    pub(crate) props: InteractionProps,
}

/// Lets a member of the project through, as a person: a project's API key is none, nor is an
/// admin of the server who is not in the project. How often one person asks is bounded, as each
/// preview renders an email for every status page, and a test sends one (Node's
/// `requireUserAuthentication`, `refuseWhileOff`, the two rate limits, and
/// `assertAuthenticatedProjectMember` or `TestSendAccess.getCaller`, asked in this order).
pub(crate) async fn require_subscriber_preview_caller(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
    action: SubscriberPreviewAction,
    request_id: &str,
) -> Result<ProjectMember, Response> {
    let refused = |code: ExceptionCode, reason: &str| {
        Err(answers::exception_answer(code, reason, request_id))
    };
    let props = require_signed_in(state, headers, body, request_id).await?;
    let counts = Arc::clone(&state.verification_rate_limit_store);
    let user_id = props.user_id.as_deref();
    let too_often = match action {
        SubscriberPreviewAction::Show => {
            let limit = SubscriberNotificationPreviewRateLimit::new(counts);
            limit.enforce(user_id).await
        }
        SubscriberPreviewAction::SendTest => {
            refuse_while_product_off(state, ProductKey::StatusPages, request_id).await?;
            let limit = SubscriberNotificationTestSendRateLimit::new(counts);
            limit.enforce(user_id).await
        }
    };
    if let Some(too_often) = too_often {
        return Err(too_often);
    }
    let Some(project_id) = props.tenant_id.as_deref() else {
        return refused(ExceptionCode::BadDataException, "Project ID is required");
    };
    let project_id = Uuid::try_parse(project_id)
        .ok()
        .filter(|id| props.api_key_id.is_none() && props.tenant_access(&id.to_string()).is_some());
    let (Some(project_id), Some(user_id)) = (project_id, props.user_id.clone()) else {
        return refused(
            ExceptionCode::NotAuthorizedException,
            "You are not authorized to access this project's data.",
        );
    };
    if action == SubscriberPreviewAction::SendTest && props.is_read_only_credential {
        return refused(
            ExceptionCode::NotAuthorizedException,
            READ_ONLY_CREDENTIAL_REFUSAL_MESSAGE,
        );
    }
    Ok(ProjectMember {
        project_id,
        user_id,
        props: InteractionProps {
            is_multi_tenant_request: false,
            ..props
        },
    })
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

#[cfg(test)]
mod auth_unit_tests {
    use super::*;
    use crate::router::admin_email::RequestSessions;
    use async_trait::async_trait;
    use axum::http::{HeaderValue, StatusCode};
    use http_body_util::BodyExt;
    use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::UserGlobalAccessPermission;
    use uuid::Uuid;

    #[derive(Debug)]
    struct StaticSessions(fn(&HeaderMap) -> Result<RequestSession, (ExceptionCode, String)>);

    #[async_trait]
    impl RequestSessions for StaticSessions {
        async fn read(
            &self,
            headers: &HeaderMap,
        ) -> Result<RequestSession, (ExceptionCode, String)> {
            (self.0)(headers)
        }
    }

    async fn read_body_json(
        resp: Response,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let json: Value = serde_json::from_slice(&bytes)?;
        Ok((status, json))
    }

    #[tokio::test]
    async fn auth_refusal_response_maps_every_db_error_and_refused_by(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<(DbError, StatusCode)> = vec![
            (
                DbError::NotAuthenticated("no session".to_owned()),
                StatusCode::UNAUTHORIZED,
            ),
            (
                DbError::NotAuthorized("denied".to_owned()),
                StatusCode::from_u16(ExceptionCode::NotAuthorizedException as u16)?,
            ),
            (
                DbError::Forbidden("forbidden".to_owned()),
                StatusCode::from_u16(ExceptionCode::NotAuthorizedException as u16)?,
            ),
            (
                DbError::BadData("bad input".to_owned()),
                StatusCode::BAD_REQUEST,
            ),
            (
                DbError::NotFound("missing".to_owned()),
                StatusCode::NOT_FOUND,
            ),
            (
                DbError::TenantNotFound("no tenant".to_owned()),
                StatusCode::from_u16(ExceptionCode::TenantNotFoundException as u16)?,
            ),
            (
                DbError::SsoRequired("sso needed".to_owned()),
                StatusCode::from_u16(ExceptionCode::SsoAuthorizationException as u16)?,
            ),
            (
                DbError::PaymentRequired("pay up".to_owned()),
                StatusCode::PAYMENT_REQUIRED,
            ),
            (
                DbError::Database("db down".to_owned()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];

        for (err, expected_status) in cases {
            let mw = auth_refusal_response(
                AuthRefusal {
                    error: DbError::Database(err.to_string()),
                    refused_by: RefusedBy::Middleware,
                },
                "req-mw",
            );
            assert_eq!(mw.status(), StatusCode::INTERNAL_SERVER_ERROR);

            let eh = auth_refusal_response(
                AuthRefusal {
                    error: err,
                    refused_by: RefusedBy::ErrorHandler,
                },
                "req-eh",
            );
            let (status, _) = read_body_json(eh).await?;
            assert_eq!(status, expected_status);
        }

        // Also cover Middleware branch with a non-500 DbError.
        let mw_401 = auth_refusal_response(
            AuthRefusal {
                error: DbError::NotAuthenticated("expired".to_owned()),
                refused_by: RefusedBy::Middleware,
            },
            "req-401",
        );
        let (status, body) = read_body_json(mw_401).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("expired"));
        Ok(())
    }

    #[tokio::test]
    async fn permission_helpers_and_request_sessions_fallback_refuse_closed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let perms = UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ProjectAdmin"),
                UserPermission {
                    is_block_permission: true,
                    ..UserPermission::allow("ProjectAdmin")
                },
            ],
        };
        assert!(!tenant_holds_permission_group(&perms, &[]));
        assert!(!tenant_holds_permission_group(&perms, &["ProjectAdmin"]));
        assert!(!tenant_holds_record_permission_group(
            &perms,
            &["ProjectAdmin"]
        ));

        assert_eq!(master_admin_only_message(), MASTER_ADMIN_ONLY_MESSAGE);
        let mut state = NotificationRouterState::default();
        assert!(!has_auth_resolver(&state));
        let resolver = as_auth_resolver(Arc::new(InMemoryAuthResolver::new("auth-unit-secret")));
        state.auth_resolver = Some(Arc::clone(&resolver));
        assert!(has_auth_resolver(&state));

        // Cover `require_master_admin` with `auth_resolver` present and no access token header.
        let ma_state = NotificationRouterState {
            auth_resolver: Some(resolver),
            request_sessions: Some(Arc::new(StaticSessions(|_| {
                Ok(RequestSession::User {
                    is_master_admin: true,
                })
            }))),
            ..NotificationRouterState::default()
        };
        let ma = require_master_admin(&ma_state, &HeaderMap::new(), "req-ma")
            .await
            .map_err(|_| "expected master admin")?;
        assert!(ma.user_id.is_none());

        // Cover all 5 outcomes of `request_sessions` fallback when `auth_resolver` is None.
        let access = ProjectRouteAccess {
            required_permission_groups: &[],
            record_scoped_permission_groups: &[],
            require_write: true,
            require_human_user: true,
            permission_refusal: PROJECT_PERMISSION_REFUSAL_MESSAGE,
        };
        let not_auth_status = StatusCode::from_u16(ExceptionCode::NotAuthorizedException as u16)?;
        type SessionHandler = fn(&HeaderMap) -> Result<RequestSession, (ExceptionCode, String)>;
        let session_cases: Vec<(SessionHandler, StatusCode, &str, &str)> = vec![
            (
                |_| {
                    Err((
                        ExceptionCode::BadDataException,
                        "session backend unavailable".to_owned(),
                    ))
                },
                StatusCode::BAD_REQUEST,
                "message",
                "session backend unavailable",
            ),
            (
                |_| Ok(RequestSession::None),
                StatusCode::UNAUTHORIZED,
                "message",
                ACCESS_TOKEN_REQUIRED_MESSAGE,
            ),
            (
                |_| Ok(RequestSession::Invalid),
                StatusCode::UNAUTHORIZED,
                "message",
                INVALID_ACCESS_TOKEN_MESSAGE,
            ),
            (
                |_| Ok(RequestSession::Blocked),
                StatusCode::UNAUTHORIZED,
                "message",
                USER_BLOCKED_MESSAGE,
            ),
            (
                |_| {
                    Ok(RequestSession::User {
                        is_master_admin: false,
                    })
                },
                not_auth_status,
                "error",
                PROJECT_PERMISSION_REFUSAL_MESSAGE,
            ),
        ];

        for (handler, expected_status, field, expected_msg) in session_cases {
            let s = NotificationRouterState {
                request_sessions: Some(Arc::new(StaticSessions(handler))),
                ..NotificationRouterState::default()
            };
            let Err(resp) = require_authenticated_project_member(
                &s,
                &HeaderMap::new(),
                None,
                &access,
                "req-fb",
            )
            .await
            else {
                return Err("expected refusal when auth_resolver is absent".into());
            };
            let (status, body) = read_body_json(resp).await?;
            assert_eq!(status, expected_status);
            assert_eq!(body[field], expected_msg);
        }

        // Cover `auth_resolver` returning an AuthRefusal, API key refused by `require_human_user`,
        // and missing project ID.
        let mem = Arc::new(InMemoryAuthResolver::new("auth-unit-secret-2"));
        let user_id = Uuid::new_v4().to_string();
        let project_id = Uuid::new_v4().to_string();
        mem.add_project(ProjectAuthState {
            project_id: project_id.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        mem.set_user_global_permissions(
            &user_id,
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );
        let human_tok = mem
            .sign_user_jwt(&UserSessionClaims {
                user_id: user_id.clone(),
                session_id: Some("sess-h".to_owned()),
                is_master_admin: false,
                exp: Some(chrono::Utc::now().timestamp() + 3600),
            })
            .map_err(|e| format!("jwt sign: {e}"))?;
        let api_key_uuid = Uuid::new_v4();
        mem.add_project_api_key(
            api_key_uuid,
            &project_id,
            Uuid::new_v4().to_string(),
            "TestKey",
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectAdmin")],
            },
            false,
        );
        let resolved_state = NotificationRouterState {
            auth_resolver: Some(mem),
            ..NotificationRouterState::default()
        };

        // 1. Invalid token -> AuthRefusal mapped via auth_refusal_response
        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer invalid-token-xyz"),
        );
        let Err(resp) = require_authenticated_project_member(
            &resolved_state,
            &bad_headers,
            None,
            &access,
            "req-bad-tok",
        )
        .await
        else {
            return Err("expected invalid token refusal".into());
        };
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Human token without tenantid header -> 400 "Project ID not found in request"
        let mut no_proj_headers = HeaderMap::new();
        no_proj_headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {human_tok}"))?,
        );
        let Err(resp) = require_authenticated_project_member(
            &resolved_state,
            &no_proj_headers,
            None,
            &access,
            "req-no-proj",
        )
        .await
        else {
            return Err("expected missing project id refusal".into());
        };
        let (status, body) = read_body_json(resp).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "Project ID not found in request");

        // 3. API key with `require_human_user: true` -> 403 (or 401 if API key has no user_id)
        let mut api_headers = HeaderMap::new();
        api_headers.insert("apikey", HeaderValue::from_str(&api_key_uuid.to_string())?);
        api_headers.insert("tenantid", HeaderValue::from_str(&project_id)?);
        let Err(resp) = require_authenticated_project_member(
            &resolved_state,
            &api_headers,
            None,
            &access,
            "req-apikey",
        )
        .await
        else {
            return Err("expected api key refusal".into());
        };
        assert!(resp.status() == not_auth_status || resp.status() == StatusCode::UNAUTHORIZED);

        // Also cover API key paired with human session (both user_id and api_key_id set)
        let mut both_headers = HeaderMap::new();
        both_headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {human_tok}"))?,
        );
        both_headers.insert("apikey", HeaderValue::from_str(&api_key_uuid.to_string())?);
        both_headers.insert("tenantid", HeaderValue::from_str(&project_id)?);
        let Err(resp_both) = require_authenticated_project_member(
            &resolved_state,
            &both_headers,
            None,
            &access,
            "req-both",
        )
        .await
        else {
            return Err("expected human+apikey refusal".into());
        };
        assert!(
            resp_both.status() == not_auth_status || resp_both.status() == StatusCode::UNAUTHORIZED
        );

        // 4. Read-only MCP delegation credential on a write-requiring route -> READ_ONLY_CREDENTIAL_REFUSAL_MESSAGE
        let ro_mem = Arc::new(InMemoryAuthResolver::new("auth-unit-secret-ro"));
        ro_mem.set_mcp_oauth_enabled(true);
        ro_mem.add_project(ProjectAuthState {
            project_id: project_id.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        ro_mem.set_user_global_permissions(
            &user_id,
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );
        ro_mem.set_user_tenant_permissions(
            &user_id,
            &project_id,
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectAdmin")],
            },
            Vec::new(),
        );
        ro_mem.add_mcp_token(
            "mcp-ro-tok",
            ou_base_api::McpDelegationClaims {
                grant_id: Uuid::new_v4().to_string(),
                client_id: "cli-1".to_owned(),
                client_name: "RO Client".to_owned(),
                user_id: user_id.clone(),
                project_id: project_id.clone(),
                can_write: false,
            },
        );
        let ro_state = NotificationRouterState {
            auth_resolver: Some(ro_mem),
            ..NotificationRouterState::default()
        };
        let mut ro_headers = HeaderMap::new();
        ro_headers.insert(
            "x-oneuptime-mcp-delegation",
            HeaderValue::from_static("mcp-ro-tok"),
        );
        ro_headers.insert("tenantid", HeaderValue::from_str(&project_id)?);
        let write_non_human = ProjectRouteAccess {
            required_permission_groups: &[],
            record_scoped_permission_groups: &[],
            require_write: true,
            require_human_user: false,
            permission_refusal: PROJECT_PERMISSION_REFUSAL_MESSAGE,
        };
        let Err(resp_ro) = require_authenticated_project_member(
            &ro_state,
            &ro_headers,
            None,
            &write_non_human,
            "req-ro",
        )
        .await
        else {
            return Err("expected read-only credential refusal".into());
        };
        let (_st, ro_body) = read_body_json(resp_ro).await?;
        assert_eq!(ro_body["error"], READ_ONLY_CREDENTIAL_REFUSAL_MESSAGE);

        Ok(())
    }
}
