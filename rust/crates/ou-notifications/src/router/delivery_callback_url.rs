//! Authorized lookup of the finished SMS delivery-report callback URL for AWS End User Messaging,
//! Amazon SNS, and Azure Communication Services (#21683).
//!
//! Those providers require the administrator to paste the callback URL (ending in the provider's
//! delivery report secret) into AWS SNS or Azure Event Grid by hand. Because provider secrets live
//! encrypted in `providerSecrets` / `smsProviderSecrets` and are never returned by general reads,
//! these routes expose the callback URL only to Master Admins (for the server's own provider) or
//! Project Owners / Admins / Call-SMS config editors (for a project's own configuration).

use super::alt_callbacks::{
    parse_telephony_provider_kind, provider_kind_db_name, provider_kind_of, webhook_secret,
};
use super::answers::{self, exception_answer};
use super::auth::{
    require_authenticated_project_member, require_master_admin, tenant_holds_permission_group,
    ProjectRouteAccess,
};
use super::NotificationRouterState;
use crate::email_settings::js_text;
use crate::voice_sms::TelephonyProviderKind;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::DbError;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Project roles allowed to view or edit a project's call and SMS provider delivery callback URL.
const PROJECT_CALLBACK_URL_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectCallSMSConfig",
    "EditProjectCallSMSConfig",
];

const PERMISSION_REFUSAL: &str =
    "You need project owner, project admin, or Call & SMS edit permission to view the delivery report callback URL.";

const NOT_THE_PROJECTS: &str = "You are not authorized to access this project's data.";

const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it has no saved provider configuration.";

fn callback_path_prefix(kind: TelephonyProviderKind) -> Option<&'static str> {
    match kind {
        TelephonyProviderKind::AwsEndUserMessaging | TelephonyProviderKind::AmazonSns => {
            Some("/sms/aws-status-callback")
        }
        TelephonyProviderKind::AzureAcs => Some("/sms/azure-acs-events"),
        _ => None,
    }
}

fn format_response(
    state: &NotificationRouterState,
    kind: TelephonyProviderKind,
    secret: Option<String>,
) -> Value {
    let secret = secret
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let prefix = callback_path_prefix(kind);
    let callback_path = match (prefix, &secret) {
        (Some(prefix), Some(token)) => Some(format!("{prefix}/{token}")),
        _ => None,
    };
    let base = state.twilio_public_base_url.trim().trim_end_matches('/');
    let callback_url = callback_path.as_ref().and_then(|path| {
        if base.is_empty() {
            None
        } else {
            Some(format!("{base}/notification{path}"))
        }
    });
    json!({
        "provider": provider_kind_db_name(kind),
        "hasSecret": secret.is_some(),
        "secret": secret,
        "callbackPath": callback_path,
        "callbackUrl": callback_url,
    })
}

/// `GET /server-provider/delivery-callback-url?provider=<provider>` (Master Admins only, #21683).
pub(super) async fn handle_server_delivery_callback_url(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let raw_provider = query
        .get("provider")
        .map(String::as_str)
        .unwrap_or_default();
    let Some(kind) =
        parse_telephony_provider_kind(raw_provider).filter(|k| callback_path_prefix(*k).is_some())
    else {
        return exception_answer(
            ExceptionCode::BadDataException,
            "Provider must be AWS End User Messaging, Amazon SNS, or Azure Communication Services.",
            &request_id,
        );
    };

    let mut secret: Option<String> = None;
    if let Some(store) = &state.data_store {
        match store.server_webhook_secret(kind, false).await {
            Ok(found) => secret = found,
            Err(error) => return answers::db_error_answer(&error, &request_id),
        }
    }
    if secret.is_none() {
        secret = match kind {
            TelephonyProviderKind::AwsEndUserMessaging | TelephonyProviderKind::AmazonSns => state
                .alt_callback_secrets
                .aws_webhook_verify_tokens
                .first()
                .cloned(),
            TelephonyProviderKind::AzureAcs => state
                .alt_callback_secrets
                .azure_webhook_secrets
                .first()
                .cloned(),
            _ => None,
        };
    }

    (StatusCode::OK, Json(format_response(&state, kind, secret))).into_response()
}

/// `POST /call-sms-config/delivery-callback-url` (Project Owners / Admins / Call & SMS editors, #21683).
pub(super) async fn handle_project_delivery_callback_url(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    project_delivery_callback_url(&state, &headers, &raw)
        .await
        .unwrap_or_else(|refused| refused)
}

async fn project_delivery_callback_url(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    raw: &[u8],
) -> Result<Response, Response> {
    let request_id = answers::request_id(headers);
    let body = answers::express_body(headers, raw, &request_id)?;
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[],
        require_write: false,
        require_human_user: false,
        permission_refusal: PERMISSION_REFUSAL,
    };
    let caller = require_authenticated_project_member(
        state,
        headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await?;

    let may_view = caller.is_master_admin
        || caller
            .props
            .user_tenant_access_permission
            .get(&caller.project_id.to_ascii_lowercase())
            .is_some_and(|held| {
                tenant_holds_permission_group(held, PROJECT_CALLBACK_URL_PERMISSIONS)
            });
    if !may_view {
        return Err(exception_answer(
            ExceptionCode::NotAuthorizedException,
            PERMISSION_REFUSAL,
            &request_id,
        ));
    }

    let store = state.data_store.as_deref().ok_or_else(|| {
        exception_answer(ExceptionCode::ServerException, NO_POSTGRES, &request_id)
    })?;
    let failed = |error: DbError| answers::db_error_answer(&error, &request_id);
    let config_id = body.get("callSMSConfigId").map(js_text).unwrap_or_default();
    if config_id.trim().is_empty() {
        return Err(exception_answer(
            ExceptionCode::BadDataException,
            "callSMSConfigId is required.",
            &request_id,
        ));
    }
    let config = store
        .call_sms_config_to_test(&config_id, &caller.props)
        .await
        .map_err(failed)?
        .filter(|config| config.project_id.eq_ignore_ascii_case(&caller.project_id))
        .ok_or_else(|| {
            exception_answer(
                ExceptionCode::NotAuthorizedException,
                NOT_THE_PROJECTS,
                &request_id,
            )
        })?;

    let kind = provider_kind_of(&config);
    if callback_path_prefix(kind).is_none() {
        return Ok((StatusCode::OK, Json(format_response(state, kind, None))).into_response());
    }
    let secret = webhook_secret(&config);
    Ok((StatusCode::OK, Json(format_response(state, kind, secret))).into_response())
}
