//! Workspace connect, settings, and provider integration handlers split by provider
//! (`slack_teams`, `matrix`, `mattermost`, `video_call`).

mod matrix;
mod mattermost;
mod slack_teams;
mod test_notification;
#[cfg(test)]
mod tests;
mod video_call;

pub(super) use matrix::{matrix_appservice_transaction, matrix_connect, matrix_test_connection};
pub(super) use mattermost::{
    mattermost_account_suggestion, mattermost_connect, mattermost_connected_teams,
    mattermost_dialog, mattermost_interactive, mattermost_list_channels, mattermost_list_teams,
    mattermost_set_default_team, parse_mattermost_connection,
};
pub(super) use slack_teams::{
    slack_app_manifest, slack_auth_callback, slack_channel_cache, slack_install_url,
    slack_list_channels, slack_list_workspaces, slack_replace_channel_cache,
    slack_set_default_workspace, slack_sign_in_url, slack_user_auth_callback,
    teams_admin_consent_callback, teams_admin_consent_url, teams_app_manifest,
    teams_connector_config, teams_list_channels, teams_list_chats, teams_list_teams,
    teams_refresh_chats, teams_refresh_teams, teams_sign_in_url, teams_user_auth_callback,
};
pub(super) use test_notification::{test_of, Destination};
pub(super) use video_call::{video_call_connection_test, video_call_zoom_transcript_reconnect};

use super::*;
use crate::caller_guard::{CallerGuard, Check, Envelope, Permissions, TableRead};
use crate::slack_connect;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_crypto::read_stored_value;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::proxy::{routes_domain_through_outbound_proxy, send_through_outbound_proxy};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::smtp_egress::SystemResolver;
use ou_notifications::webhook_target::allowed_webhook_target;
use ou_runtime::requests::answer_unexplained;
use ou_wire::ErrorField;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

/// What the Slack, Microsoft Teams and Matrix routes ask of their caller
/// before their work, as Node's routes asked it (each answers what it
/// refuses itself, `Response.sendErrorResponse`). Their refusals are the
/// only answers these give: a caller who passes goes on to the route.
pub(super) mod workspace_callers {
    use super::*;

    /// `CommonAPI.assertAuthenticatedProjectMember`: a person of the
    /// project. Signing in with Slack or Microsoft Teams, and the reads of
    /// the project's workspaces, teams, channels and chats.
    pub(crate) static MEMBER: CallerGuard = CallerGuard::sent(&[Check::Member]);

    /// A member who may manage the project's workspace connections
    /// (`WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS`), refused in
    /// the words of the route.
    macro_rules! managing {
        ($refusal:expr) => {
            CallerGuard::sent(&[
                Check::Member,
                Check::Permitted(Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS), $refusal),
            ])
        };
    }

    /// `GET /slack/install-url`.
    pub(super) static SLACK_INSTALL: CallerGuard =
        managing!(slack_connect::SLACK_CONNECT_PERMISSION_MESSAGE);

    /// `PUT /slack/channel-cache`.
    pub(super) static SLACK_CHANNEL_CACHE: CallerGuard = managing!(SLACK_CHANNEL_CACHE_REFUSED);

    /// `PUT /slack/default-workspace`.
    pub(super) static SLACK_DEFAULT_WORKSPACE: CallerGuard =
        managing!(SLACK_DEFAULT_WORKSPACE_REFUSED);

    /// `GET /microsoft-teams/admin-consent`.
    pub(super) static TEAMS_ADMIN_CONSENT: CallerGuard = managing!(TEAMS_CONNECT_REFUSED);

    /// `POST /matrix/test` and `POST /matrix/connect`.
    pub(super) static MATRIX_CONNECTING: CallerGuard = managing!(MATRIX_CONNECT_REFUSED);

    /// `POST /slack/channels/test`, `/microsoft-teams/channels/test`,
    /// `/microsoft-teams/chats/test` and `/mattermost/channels/test`.
    pub(super) static TEST_SEND: CallerGuard = CallerGuard::sent(TEST_SEND_CHECKS);
}

/// What a press of a Mattermost button, or a form it opened, is answered with when its context
/// is not one OneUptime signed (`MattermostActions.UNVERIFIED_PRESS_MESSAGE`).
pub const MATTERMOST_UNVERIFIED_PRESS: &str =
    "This button could not be verified, so nothing was done. Open the record in OneUptime instead.";

/// `/mattermost/interactive`: a press of a button in Mattermost.
pub(super) static MATTERMOST_PRESS: CallerGuard = CallerGuard {
    checks: &[],
    unavailable: MATTERMOST_UNVERIFIED_PRESS,
    envelope: Envelope::MattermostPress,
};

/// `/mattermost/dialog`: a dialog submitted in Mattermost.
pub(super) static MATTERMOST_DIALOG: CallerGuard = CallerGuard {
    checks: &[],
    unavailable: MATTERMOST_UNVERIFIED_PRESS,
    envelope: Envelope::MattermostDialog,
};

/// `VideoCallConnectionAPI`'s `/test`: whoever may create or update a
/// connection (`assertCanTest`).
pub(super) static VIDEO_CALL_CONNECTION_TEST: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::Member,
    Check::Permitted(
        Permissions::Listed(&[
            "ProjectOwner",
            "ProjectAdmin",
            "SettingsAdmin",
            "CreateVideoCallConnection",
            "EditVideoCallConnection",
        ]),
        "Project Owners, Project Admins and Settings Admins can test video call connections.",
    ),
]);

/// `VideoCallConnectionAPI`'s `/zoom-transcript-reconnect`: whoever may
/// read a connection's settings (`getSetupReadPermissions`).
pub(super) static ZOOM_TRANSCRIPT_RECONNECT: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::Member,
    Check::Permitted(
        Permissions::Listed(&[
            "ProjectOwner",
            "ProjectAdmin",
            "SettingsAdmin",
            "SettingsMember",
            "SettingsViewer",
            "ReadVideoCallConnection",
        ]),
        "Only people who can read the project's settings can see which video call connections to reconnect.",
    ),
]);

/// Who may read inventory items and their relationships, as both models
/// declare it.
pub(super) const INVENTORY_READERS: &[(&str, &str)] = &[
    ("ProjectOwner", "Project Owner"),
    ("ProjectAdmin", "Project Admin"),
    ("ProjectMember", "Project Member"),
    ("Viewer", "Viewer"),
    ("TelemetryAdmin", "Telemetry Admin"),
    ("TelemetryMember", "Telemetry Member"),
    ("TelemetryViewer", "Telemetry Viewer"),
    ("ReadTelemetryService", "Read Inventory Item"),
    ("InventoryAdmin", "Inventory Admin"),
    ("InventoryViewer", "Inventory Viewer"),
];

/// `authorizeTopologyRead`'s read of the project's inventory items.
pub static INVENTORY_ITEM_READ: TableRead = TableRead {
    table: "InventoryItem",
    columns: &[],
    singular_name: "Inventory Item",
    records: "inventory items",
    permissions: INVENTORY_READERS,
};

/// `authorizeTopologyRead`'s read of the relationships between them.
pub static INVENTORY_ITEM_RELATIONSHIP_READ: TableRead = TableRead {
    table: "InventoryItemRelationship",
    columns: &[],
    singular_name: "Inventory Item Relationship",
    records: "inventory item relationships",
    permissions: INVENTORY_READERS,
};

// ============================================================================
// Workspace Connect & Settings Handlers: Slack, Microsoft Teams, Matrix,
// Mattermost, and VideoCallConnection (#14449 F1/F3/F5, #14450 F2)
// ============================================================================

pub(super) const WORKSPACE_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn platform_origin(state: &PlatformDomainState) -> String {
    let scheme = state.config.http_protocol.trim().trim_end_matches("://");
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}")
}

/// The name the installation goes by (`ProductBrandingText.getProductName`).
pub(crate) async fn product_name(state: &PlatformDomainState) -> String {
    match &state.workspace_user_groups {
        Some(groups) => groups.product_name().await,
        None => "OneUptime".to_owned(),
    }
}

pub(crate) fn decrypt_platform_secret(state: &PlatformDomainState, raw: &str) -> String {
    read_stored_value(
        raw.trim(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )
    .unwrap_or_default()
}

fn workspace_json_headers(bearer_token: Option<&str>, content_type: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(ct) = content_type {
        if let Ok(v) = HeaderValue::from_str(ct) {
            headers.insert(header::CONTENT_TYPE, v);
        }
    }
    if let Some(tok) = bearer_token {
        if let Ok(v) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(header::AUTHORIZATION, v);
        }
    }
    headers
}

/// Asks the server of a project's workspace, whose address is `called` this when `policy` refuses
/// it.
pub(crate) async fn pinned_json_call(
    policy: &SsrfPolicy,
    called: &str,
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    content_type: Option<&str>,
    body: Option<Bytes>,
) -> Result<(StatusCode, Value), String> {
    let (_, ips) = allowed_webhook_target(policy, &SystemResolver, called, url).await?;
    let headers = workspace_json_headers(bearer_token, content_type);
    let retry = RetryConfig {
        max_attempts: 1,
        ..RetryConfig::default()
    };
    let resp = tokio::time::timeout(
        WORKSPACE_HTTP_TIMEOUT,
        send_pinned_request(policy, &retry, method, url, ips, headers, body),
    )
    .await
    .map_err(|_| {
        let waited = WORKSPACE_HTTP_TIMEOUT.as_secs();
        format!("No answer came within {waited} seconds.")
    })?
    .map_err(|e| e.to_string())?;
    let json_val = serde_json::from_slice::<Value>(&resp.body).unwrap_or_else(|_| json!({}));
    Ok((resp.status, json_val))
}

/// Asks a fixed cloud provider endpoint (Slack Web API, Microsoft Entra/Graph).
///
/// When an outbound proxy is configured for the URL's domain host, skips local
/// DNS resolution so the proxy looks the name up itself (#21680); otherwise
/// runs the same DNS-pinned SSRF check as [`pinned_json_call`].
pub(crate) async fn fixed_provider_json_call(
    policy: &SsrfPolicy,
    called: &str,
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    content_type: Option<&str>,
    body: Option<Bytes>,
) -> Result<(StatusCode, Value), String> {
    if !routes_domain_through_outbound_proxy(url) {
        return pinned_json_call(
            policy,
            called,
            method,
            url,
            bearer_token,
            content_type,
            body,
        )
        .await;
    }
    let headers = workspace_json_headers(bearer_token, content_type);
    let retry = RetryConfig {
        max_attempts: 1,
        ..RetryConfig::default()
    };
    let resp = tokio::time::timeout(
        WORKSPACE_HTTP_TIMEOUT,
        send_through_outbound_proxy(policy, &retry, method, url, headers, body),
    )
    .await
    .map_err(|_| {
        let waited = WORKSPACE_HTTP_TIMEOUT.as_secs();
        format!("No answer came within {waited} seconds.")
    })?
    .map_err(|e| e.to_string())?;
    let json_val = serde_json::from_slice::<Value>(&resp.body).unwrap_or_else(|_| json!({}));
    Ok((resp.status, json_val))
}

pub(super) fn parse_json_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

pub(crate) fn json_error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "message": message.into() }))).into_response()
}

pub(super) fn db_error_response(context: &str, err: &impl std::fmt::Display) -> Response {
    answer_unexplained(format!("{context} {err}"), ErrorField::Message)
}

pub(super) fn extract_project_and_user_from_headers(
    headers: &RequestHeaders,
) -> Result<(Uuid, Uuid), Response> {
    let props = headers.props().map_err(|e| e.into_response())?;
    let project_id = props
        .tenant_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| json_error_response(StatusCode::BAD_REQUEST, "Project ID is required."))?;
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| {
            json_error_response(
                StatusCode::UNAUTHORIZED,
                "Authentication required. Please sign in to access this resource.",
            )
        })?;
    Ok((project_id, user_id))
}

/// The address of a chat server as somebody typed it: `https` unless it says otherwise. None when
/// it is no web address.
pub(super) fn typed_address(typed: &str) -> Option<reqwest::Url> {
    if has_url_scheme(typed) {
        reqwest::Url::parse(typed).ok()
    } else {
        reqwest::Url::parse(&format!("https://{typed}")).ok()
    }
}

fn has_url_scheme(value: &str) -> bool {
    let Some(idx) = value.find("://") else {
        return false;
    };
    let scheme = &value[..idx];
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The server at `url`, with the path it is under: no slash at the end, no query, no fragment.
/// None without a host.
pub(super) fn server_address(url: &reqwest::Url) -> Option<String> {
    let host = url.host_str()?;
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    Some(format!("{}://{host}{port}{path}", url.scheme()))
}
