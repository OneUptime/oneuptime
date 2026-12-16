//! Production `VideoCallOAuthAPI` implementation (#14134) for one-click
//! Zoom, Google Meet, and Microsoft Teams OAuth sign-in plus Zoom webhook
//! verification (`endpoint.url_validation`) and deauthorization (`removeSignIn`).
//!
//! Ported from Node's:
//! - `packages/Common/Server/API/VideoCallOAuthAPI.ts`
//! - `packages/Common/Server/API/VideoCallConnectAccess.ts`
//! - `packages/Common/Server/Utils/VideoCall/OAuth/VideoCallOAuthApps.ts`
//! - `packages/Common/Server/Utils/VideoCall/OAuth/{Zoom,GoogleMeet,MicrosoftTeamsMeetings}OAuthApp.ts`
//! - `packages/Common/Server/Utils/VideoCall/OAuth/ZoomOAuthEvents.ts`
//! - `packages/Common/Server/Services/VideoCallConnectionService.ts` (`connectWithSignIn` / `removeSignIn`)

use crate::caller::RequestHeaders;
use crate::live_data_source::resolve_and_validate_url;
use crate::not_served::ZOOM_EVENTS_NOT_SET_UP;
use crate::oauth_state::{
    consume_oauth_state, create_oauth_state, page_url, provider_error_from_query,
    redirect_response, redirect_with_error, redirect_with_notice, ConnectCallbackError,
    ConnectProvider, ConnectProviderNotice, ConnectStartPage, WorkspaceOAuthFlow,
    WorkspaceOAuthStateRecord,
};
use crate::state::{CredentialKind, OAuthProvider, PlatformConfig, PlatformDomainState};
use crate::{assert_credentials_present, PlatformError};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::{js, EnvSource};
use ou_crypto::timing_safe_equal;
use ou_db_pg::table_permission::{assert_may_change_every_record, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType};
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

/// Unified refusal message returned by `VideoCallConnectAccess` so callers
/// never learn which specific authorization rule failed.
pub const VIDEO_CALL_CONNECT_PERMISSION_MESSAGE: &str =
    "You do not have permission to connect video call providers in this project.";

/// Query parameter naming an existing OAuth connection to reconnect.
pub const VIDEO_CALL_RECONNECT_QUERY_PARAM: &str = "connectionId";

/// State payload key carrying whether the project records & transcribes incident calls.
pub const RECORD_AND_TRANSCRIBE_PAYLOAD_KEY: &str = "recordAndTranscribe";

/// Zoom webhook signature header (`v0=<hex>`).
pub const ZOOM_SIGNATURE_HEADER: &str = "x-zm-signature";

/// Zoom webhook request timestamp header (digits, seconds or milliseconds).
pub const ZOOM_TIMESTAMP_HEADER: &str = "x-zm-request-timestamp";

/// Zoom webhook URL validation event type.
pub const ZOOM_URL_VALIDATION_EVENT: &str = "endpoint.url_validation";

/// Zoom webhook app deauthorization event type.
pub const ZOOM_DEAUTHORIZED_EVENT: &str = "app_deauthorized";

/// Maximum accepted age/skew for a Zoom webhook timestamp (5 minutes).
pub const ZOOM_EVENT_MAX_AGE_IN_SECONDS: i64 = 5 * 60;

/// Exact message written to `VideoCallConnection.lastError` when Zoom reports
/// `app_deauthorized` (`ZOOM_SIGN_IN_REMOVED_MESSAGE`).
pub const ZOOM_SIGN_IN_REMOVED_MESSAGE: &str =
    "OneUptime was removed from the Zoom account this connection signed in with, so its sign-in was deleted. Reconnect Zoom in Project Settings > Workspace > Video Calls to start calls again.";

/// Personal Microsoft consumer tenant ID (refused for Teams meetings).
pub const MICROSOFT_CONSUMER_TENANT_ID: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";

/// Google Meet OAuth scope required to create meeting spaces.
pub const GOOGLE_MEET_SCOPE: &str = "https://www.googleapis.com/auth/meetings.space.created";

/// Microsoft Graph delegated permission required to create Teams meetings.
pub const MICROSOFT_TEAMS_MEETING_PERMISSION: &str = "OnlineMeetings.ReadWrite";

/// Additional Microsoft Graph delegated permissions requested when incident call
/// recording & transcription is enabled.
pub const MICROSOFT_TEAMS_RECORDING_PERMISSIONS: &[&str] =
    &["Calendars.ReadWrite", "OnlineMeetingTranscript.Read.All"];

const DEFAULT_ZOOM_AUTHORIZE_URL: &str = "https://zoom.us/oauth/authorize";
const DEFAULT_ZOOM_TOKEN_URL: &str = "https://zoom.us/oauth/token";
const DEFAULT_ZOOM_REVOKE_URL: &str = "https://zoom.us/oauth/revoke";
const DEFAULT_ZOOM_API_BASE_URL: &str = "https://api.zoom.us/v2";
const DEFAULT_GOOGLE_AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const DEFAULT_GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_GOOGLE_REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const ACCESS_TOKEN_REFRESH_MARGIN_SECS: i64 = 120;
const REVOKE_ACCESS_TOKEN_MARGIN_SECS: i64 = 60;

/// Supported one-click OAuth video call providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCallOAuthProviderKind {
    /// Zoom (`zoom`, DB value `"Zoom"`).
    Zoom,
    /// Google Meet (`google-meet`, DB value `"GoogleMeet"`).
    GoogleMeet,
    /// Microsoft Teams (`microsoft-teams`, DB value `"MicrosoftTeams"`).
    MicrosoftTeams,
}

impl VideoCallOAuthProviderKind {
    /// Parses a URL path slug (`zoom`, `google-meet`, `microsoft-teams`).
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "zoom" => Some(Self::Zoom),
            "google-meet" => Some(Self::GoogleMeet),
            "microsoft-teams" => Some(Self::MicrosoftTeams),
            _ => None,
        }
    }

    /// Parses a database `VideoCallConnection.provider` value (`Zoom`, `GoogleMeet`, `MicrosoftTeams`).
    pub fn from_db_value(raw: &str) -> Option<Self> {
        match raw.trim() {
            "Zoom" | "zoom" => Some(Self::Zoom),
            "GoogleMeet" | "Google Meet" | "google-meet" => Some(Self::GoogleMeet),
            "MicrosoftTeams" | "Microsoft Teams" | "microsoft-teams" => Some(Self::MicrosoftTeams),
            _ => None,
        }
    }

    /// URL path slug.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Zoom => "zoom",
            Self::GoogleMeet => "google-meet",
            Self::MicrosoftTeams => "microsoft-teams",
        }
    }

    /// Database `VideoCallConnection.provider` value (`VideoCallProvider` enum).
    pub const fn db_value(self) -> &'static str {
        match self {
            Self::Zoom => "Zoom",
            Self::GoogleMeet => "GoogleMeet",
            Self::MicrosoftTeams => "MicrosoftTeams",
        }
    }

    /// Human-readable brand name (`getVideoCallProviderDisplayName`).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Zoom => "Zoom",
            Self::GoogleMeet => "Google Meet",
            Self::MicrosoftTeams => "Microsoft Teams",
        }
    }

    /// Dedicated `WorkspaceOAuthFlow` so a state minted for one provider cannot
    /// be spent on another provider's callback.
    pub const fn oauth_flow(self) -> WorkspaceOAuthFlow {
        match self {
            Self::Zoom => WorkspaceOAuthFlow::VideoCallZoomConnect,
            Self::GoogleMeet => WorkspaceOAuthFlow::VideoCallGoogleMeetConnect,
            Self::MicrosoftTeams => WorkspaceOAuthFlow::VideoCallMicrosoftTeamsConnect,
        }
    }

    /// Corresponding `ConnectProvider` for Dashboard callback redirects.
    pub const fn connect_provider(self) -> ConnectProvider {
        match self {
            Self::Zoom => ConnectProvider::Zoom,
            Self::GoogleMeet => ConnectProvider::GoogleMeet,
            Self::MicrosoftTeams => ConnectProvider::MicrosoftTeamsMeetings,
        }
    }

    /// Exact refusal message when this server has not set up the provider's app.
    pub fn not_configured_message(self) -> String {
        let title = self.display_name();
        format!(
            "Connecting {title} by signing in is not set up on this OneUptime server. Ask your server administrator to set up its {title} app, or connect your own {title} app instead."
        )
    }
}

/// App credentials for one video call provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoCallAppCredentials {
    /// OAuth client ID (trimmed, non-empty).
    pub client_id: String,
    /// OAuth client secret (non-empty).
    pub client_secret: String,
    /// Optional single-tenant Entra ID for Microsoft Teams.
    pub tenant_id: Option<String>,
}

/// Server-wide configuration for Zoom, Google Meet, and Microsoft Teams OAuth.
#[derive(Debug, Clone)]
pub struct VideoCallOAuthConfig {
    /// Zoom OAuth app credentials (`ZOOM_APP_CLIENT_ID`, `ZOOM_APP_CLIENT_SECRET`).
    pub zoom: Option<VideoCallAppCredentials>,
    /// Zoom webhook client ID (`ZOOM_APP_CLIENT_ID`, non-empty).
    pub zoom_events_client_id: Option<String>,
    /// Zoom webhook secret token (`ZOOM_APP_WEBHOOK_SECRET_TOKEN`).
    pub zoom_webhook_secret_token: Option<String>,
    /// Google Meet OAuth app credentials (`GOOGLE_MEET_APP_CLIENT_ID`, `GOOGLE_MEET_APP_CLIENT_SECRET`).
    pub google_meet: Option<VideoCallAppCredentials>,
    /// Microsoft Teams OAuth app credentials (`MICROSOFT_TEAMS_MEETINGS_APP_*`).
    pub microsoft_teams: Option<VideoCallAppCredentials>,
    /// Zoom authorize endpoint.
    pub zoom_authorize_url: String,
    /// Zoom token endpoint.
    pub zoom_token_url: String,
    /// Zoom OAuth revoke endpoint (`https://zoom.us/oauth/revoke`).
    pub zoom_revoke_url: String,
    /// Zoom REST API base URL (default `https://api.zoom.us/v2`).
    pub zoom_api_base_url: String,
    /// Google OAuth authorize endpoint.
    pub google_authorize_url: String,
    /// Google OAuth token endpoint.
    pub google_token_url: String,
    /// Google OAuth revoke endpoint (`https://oauth2.googleapis.com/revoke`).
    pub google_revoke_url: String,
    /// Microsoft Entra sign-in origin (Commercial / GCC High / DoD).
    pub microsoft_sign_in_origin: String,
    /// Microsoft Graph origin (Commercial / GCC High / DoD).
    pub microsoft_graph_origin: String,
    /// Invalid `MICROSOFT_TEAMS_CLOUD` error message (if misconfigured).
    pub microsoft_cloud_error: Option<String>,
    /// SSRF policy applied to outbound OAuth token/userinfo HTTP requests.
    pub ssrf_policy: SsrfPolicy,
}

impl Default for VideoCallOAuthConfig {
    fn default() -> Self {
        Self {
            zoom: None,
            zoom_events_client_id: None,
            zoom_webhook_secret_token: None,
            google_meet: None,
            microsoft_teams: None,
            zoom_authorize_url: DEFAULT_ZOOM_AUTHORIZE_URL.to_string(),
            zoom_token_url: DEFAULT_ZOOM_TOKEN_URL.to_string(),
            zoom_revoke_url: DEFAULT_ZOOM_REVOKE_URL.to_string(),
            zoom_api_base_url: DEFAULT_ZOOM_API_BASE_URL.to_string(),
            google_authorize_url: DEFAULT_GOOGLE_AUTHORIZE_URL.to_string(),
            google_token_url: DEFAULT_GOOGLE_TOKEN_URL.to_string(),
            google_revoke_url: DEFAULT_GOOGLE_REVOKE_URL.to_string(),
            microsoft_sign_in_origin: "https://login.microsoftonline.com".to_string(),
            microsoft_graph_origin: "https://graph.microsoft.com".to_string(),
            microsoft_cloud_error: None,
            ssrf_policy: SsrfPolicy::default(),
        }
    }
}

impl VideoCallOAuthConfig {
    /// Parses `ZOOM_APP_*`, `GOOGLE_MEET_APP_*`, `MICROSOFT_TEAMS_MEETINGS_APP_*`,
    /// and `MICROSOFT_TEAMS_CLOUD` from `env` using JavaScript trimming parity.
    pub fn from_env(env: &EnvSource) -> Self {
        let non_empty = |name: &str| {
            env.get(name)
                .filter(|v| !v.is_empty())
                .map(ToString::to_string)
        };
        let trimmed_non_empty = |name: &str| {
            env.get(name).and_then(|v| {
                let t = js::trim(v);
                (!t.is_empty()).then(|| t.to_string())
            })
        };

        let zoom = match (
            trimmed_non_empty("ZOOM_APP_CLIENT_ID"),
            non_empty("ZOOM_APP_CLIENT_SECRET"),
        ) {
            (Some(client_id), Some(client_secret)) => Some(VideoCallAppCredentials {
                client_id,
                client_secret,
                tenant_id: None,
            }),
            _ => None,
        };
        let zoom_events_client_id = non_empty("ZOOM_APP_CLIENT_ID");
        let zoom_webhook_secret_token = non_empty("ZOOM_APP_WEBHOOK_SECRET_TOKEN");

        let google_meet = match (
            trimmed_non_empty("GOOGLE_MEET_APP_CLIENT_ID"),
            non_empty("GOOGLE_MEET_APP_CLIENT_SECRET"),
        ) {
            (Some(client_id), Some(client_secret)) => Some(VideoCallAppCredentials {
                client_id,
                client_secret,
                tenant_id: None,
            }),
            _ => None,
        };

        let microsoft_teams = match (
            trimmed_non_empty("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID"),
            non_empty("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET"),
        ) {
            (Some(client_id), Some(client_secret)) => Some(VideoCallAppCredentials {
                client_id,
                client_secret,
                tenant_id: trimmed_non_empty("MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID"),
            }),
            _ => None,
        };

        let (microsoft_sign_in_origin, microsoft_graph_origin, microsoft_cloud_error) =
            resolve_microsoft_cloud_hosts(env.get("MICROSOFT_TEAMS_CLOUD"));

        Self {
            zoom,
            zoom_events_client_id,
            zoom_webhook_secret_token,
            google_meet,
            microsoft_teams,
            microsoft_sign_in_origin,
            microsoft_graph_origin,
            microsoft_cloud_error,
            ..Self::default()
        }
    }

    /// Returns credentials for `provider` if configured.
    pub fn credentials(
        &self,
        provider: VideoCallOAuthProviderKind,
    ) -> Option<&VideoCallAppCredentials> {
        match provider {
            VideoCallOAuthProviderKind::Zoom => self.zoom.as_ref(),
            VideoCallOAuthProviderKind::GoogleMeet => self.google_meet.as_ref(),
            VideoCallOAuthProviderKind::MicrosoftTeams => self.microsoft_teams.as_ref(),
        }
    }

    /// Returns `(client_id, webhook_secret_token)` when Zoom webhook events are configured.
    pub fn zoom_events_credentials(&self) -> Option<(&str, &str)> {
        match (
            self.zoom_events_client_id.as_deref(),
            self.zoom_webhook_secret_token.as_deref(),
        ) {
            (Some(cid), Some(secret)) if !cid.is_empty() && !secret.is_empty() => {
                Some((cid, secret))
            }
            _ => None,
        }
    }
}

fn resolve_microsoft_cloud_hosts(raw: Option<&str>) -> (String, String, Option<String>) {
    let trimmed = raw.map(js::trim).unwrap_or("");
    if trimmed.is_empty() {
        return (
            "https://login.microsoftonline.com".to_string(),
            "https://graph.microsoft.com".to_string(),
            None,
        );
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "commercial" | "gcc" => (
            "https://login.microsoftonline.com".to_string(),
            "https://graph.microsoft.com".to_string(),
            None,
        ),
        "gcc-high" => (
            "https://login.microsoftonline.us".to_string(),
            "https://graph.microsoft.us".to_string(),
            None,
        ),
        "dod" => (
            "https://login.microsoftonline.us".to_string(),
            "https://dod-graph.microsoft.us".to_string(),
            None,
        ),
        other => (
            "https://login.microsoftonline.com".to_string(),
            "https://graph.microsoft.com".to_string(),
            Some(format!(
                "MICROSOFT_TEAMS_CLOUD is \"{other}\", which names no Microsoft cloud. Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud."
            )),
        ),
    }
}

/// Production `OAuthProvider` backing `PlatformDomainState::for_server` for
/// Zoom, Google Meet, Microsoft Teams, and Zoom webhook events.
#[derive(Debug, Clone)]
pub struct LiveVideoCallOAuthProvider {
    /// Configured provider apps and endpoints.
    pub config: VideoCallOAuthConfig,
}

impl LiveVideoCallOAuthProvider {
    /// Constructs a live provider from explicit [`VideoCallOAuthConfig`].
    pub fn new(config: VideoCallOAuthConfig) -> Self {
        Self { config }
    }

    /// Constructs a live provider from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(VideoCallOAuthConfig::from_env(env))
    }

    /// Computes the provider redirect URI registered with the OAuth app:
    /// `{http_protocol}://{host}/api/video-call-oauth/{slug}/callback`.
    pub fn redirect_uri(platform: &PlatformConfig, provider: VideoCallOAuthProviderKind) -> String {
        let base = format!(
            "{}://{}",
            platform.http_protocol.trim_end_matches(':'),
            platform.host.trim_end_matches('/')
        );
        format!("{base}/api/video-call-oauth/{}/callback", provider.slug())
    }

    /// Builds the provider's OAuth authorization URL for `state`.
    pub fn build_authorization_url(
        &self,
        platform: &PlatformConfig,
        provider: VideoCallOAuthProviderKind,
        state: &str,
        record_and_transcribe: bool,
    ) -> Result<String, PlatformError> {
        let creds = self
            .config
            .credentials(provider)
            .ok_or_else(|| PlatformError::BadData(provider.not_configured_message()))?;
        let redirect_uri = Self::redirect_uri(platform, provider);

        let mut url = match provider {
            VideoCallOAuthProviderKind::Zoom => {
                let mut u = Url::parse(&self.config.zoom_authorize_url)
                    .map_err(|err| PlatformError::Internal(err.to_string()))?;
                u.query_pairs_mut()
                    .append_pair("response_type", "code")
                    .append_pair("client_id", &creds.client_id)
                    .append_pair("redirect_uri", &redirect_uri)
                    .append_pair("state", state);
                u
            }
            VideoCallOAuthProviderKind::GoogleMeet => {
                let mut u = Url::parse(&self.config.google_authorize_url)
                    .map_err(|err| PlatformError::Internal(err.to_string()))?;
                let scope = format!("openid email {GOOGLE_MEET_SCOPE}");
                u.query_pairs_mut()
                    .append_pair("client_id", &creds.client_id)
                    .append_pair("redirect_uri", &redirect_uri)
                    .append_pair("response_type", "code")
                    .append_pair("scope", &scope)
                    .append_pair("access_type", "offline")
                    .append_pair("prompt", "select_account consent")
                    .append_pair("include_granted_scopes", "false")
                    .append_pair("state", state);
                u
            }
            VideoCallOAuthProviderKind::MicrosoftTeams => {
                if let Some(ref cloud_err) = self.config.microsoft_cloud_error {
                    return Err(PlatformError::BadData(cloud_err.clone()));
                }
                let authority = self.microsoft_sign_in_authority(creds);
                let mut u = Url::parse(&format!("{authority}/oauth2/v2.0/authorize"))
                    .map_err(|err| PlatformError::Internal(err.to_string()))?;
                let scopes = self.microsoft_sign_in_scopes(record_and_transcribe);
                u.query_pairs_mut()
                    .append_pair("client_id", &creds.client_id)
                    .append_pair("redirect_uri", &redirect_uri)
                    .append_pair("response_type", "code")
                    .append_pair("response_mode", "query")
                    .append_pair("scope", &scopes.join(" "))
                    .append_pair("prompt", "select_account")
                    .append_pair("state", state);
                u
            }
        };
        // Ensure no stray fragment
        url.set_fragment(None);
        Ok(url.to_string())
    }

    fn microsoft_sign_in_authority(&self, creds: &VideoCallAppCredentials) -> String {
        let origin = self.config.microsoft_sign_in_origin.trim_end_matches('/');
        match creds.tenant_id.as_deref().map(str::trim) {
            Some(tid) if !tid.is_empty() => format!("{origin}/{tid}"),
            _ => format!("{origin}/organizations"),
        }
    }

    fn microsoft_sign_in_scopes(&self, record_and_transcribe: bool) -> Vec<String> {
        let graph = self.config.microsoft_graph_origin.trim_end_matches('/');
        let mut scopes = vec![
            "openid".to_string(),
            "profile".to_string(),
            "email".to_string(),
            "offline_access".to_string(),
            format!("{graph}/{MICROSOFT_TEAMS_MEETING_PERMISSION}"),
        ];
        if record_and_transcribe {
            for perm in MICROSOFT_TEAMS_RECORDING_PERMISSIONS {
                scopes.push(format!("{graph}/{perm}"));
            }
        }
        scopes
    }

    async fn exchange_code(
        &self,
        platform: &PlatformConfig,
        provider: VideoCallOAuthProviderKind,
        code: &str,
        record_and_transcribe: bool,
    ) -> Result<VideoCallOAuthGrant, ExchangeFailure> {
        let creds = self
            .config
            .credentials(provider)
            .ok_or(ExchangeFailure::NotConfigured)?;
        let redirect_uri = Self::redirect_uri(platform, provider);

        match provider {
            VideoCallOAuthProviderKind::Zoom => {
                self.exchange_zoom_code(creds, code, &redirect_uri, platform.now())
                    .await
            }
            VideoCallOAuthProviderKind::GoogleMeet => {
                self.exchange_google_code(creds, code, &redirect_uri, platform.now())
                    .await
            }
            VideoCallOAuthProviderKind::MicrosoftTeams => {
                if self.config.microsoft_cloud_error.is_some() {
                    return Err(ExchangeFailure::CouldNotFinish(
                        "Invalid MICROSOFT_TEAMS_CLOUD configuration".to_string(),
                    ));
                }
                self.exchange_microsoft_code(
                    creds,
                    code,
                    &redirect_uri,
                    record_and_transcribe,
                    platform.now(),
                )
                .await
            }
        }
    }

    async fn exchange_zoom_code(
        &self,
        creds: &VideoCallAppCredentials,
        code: &str,
        redirect_uri: &str,
        now: DateTime<Utc>,
    ) -> Result<VideoCallOAuthGrant, ExchangeFailure> {
        let basic = BASE64_STANDARD.encode(format!("{}:{}", creds.client_id, creds.client_secret));
        let body = form_urlencoded_body(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
        ]);
        let mut hdrs = HeaderMap::new();
        insert_header(&mut hdrs, header::AUTHORIZATION, &format!("Basic {basic}"));
        insert_header(
            &mut hdrs,
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        );
        insert_header(&mut hdrs, header::ACCEPT, "application/json");

        let token_json = self
            .post_json(&self.config.zoom_token_url, hdrs, body)
            .await?;
        let mut tokens = parse_token_response(&token_json, now)?;

        // Check meeting:write* scope if Zoom reported scopes.
        if let Some(ref scope_str) = tokens.scope {
            if !scope_str
                .split_whitespace()
                .any(|s| s.starts_with("meeting:write"))
            {
                return Err(ExchangeFailure::PermissionNotGranted);
            }
        }

        // Only allow a Zoom API host (or test-configured api_base_url).
        let api_base = resolve_zoom_api_base(
            token_json.get("api_url").and_then(Value::as_str),
            &self.config.zoom_api_base_url,
        );
        tokens.api_base_url = Some(api_base.clone());

        // Fetch `/users/me` to learn who signed in.
        let mut user_hdrs = HeaderMap::new();
        insert_header(
            &mut user_hdrs,
            header::AUTHORIZATION,
            &format!("Bearer {}", tokens.access_token),
        );
        insert_header(&mut user_hdrs, header::ACCEPT, "application/json");

        let user_url = format!("{}/users/me", api_base.trim_end_matches('/'));
        let user_json = self.get_json(&user_url, user_hdrs).await?;
        let user_id = user_json
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ExchangeFailure::CouldNotFinish("Zoom did not say who signed in.".to_string())
            })?
            .to_string();
        let email = user_json
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let account_id = user_json
            .get("account_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        Ok(VideoCallOAuthGrant {
            tokens,
            account: VideoCallOAuthAccount {
                label: email.unwrap_or_else(|| user_id.clone()),
                external_user_id: user_id,
                external_account_id: account_id,
            },
        })
    }

    async fn exchange_google_code(
        &self,
        creds: &VideoCallAppCredentials,
        code: &str,
        redirect_uri: &str,
        now: DateTime<Utc>,
    ) -> Result<VideoCallOAuthGrant, ExchangeFailure> {
        let body = form_urlencoded_body(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", &creds.client_id),
            ("client_secret", &creds.client_secret),
        ]);
        let mut hdrs = HeaderMap::new();
        insert_header(
            &mut hdrs,
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        );
        insert_header(&mut hdrs, header::ACCEPT, "application/json");

        let token_json = self
            .post_json(&self.config.google_token_url, hdrs, body)
            .await?;
        let tokens = parse_token_response(&token_json, now)?;

        let has_meet_scope = tokens
            .scope
            .as_deref()
            .is_some_and(|s| s.split_whitespace().any(|tok| tok == GOOGLE_MEET_SCOPE));
        if !has_meet_scope {
            return Err(ExchangeFailure::PermissionNotGranted);
        }

        let claims = decode_id_token_claims(
            token_json.get("id_token").and_then(Value::as_str),
            &creds.client_id,
            "Google",
        )?;
        let sub = claims
            .get("sub")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ExchangeFailure::CouldNotFinish("Google did not say who signed in.".to_string())
            })?
            .to_string();
        let email = claims
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let hd = claims
            .get("hd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        Ok(VideoCallOAuthGrant {
            tokens,
            account: VideoCallOAuthAccount {
                label: email.unwrap_or_else(|| sub.clone()),
                external_user_id: sub,
                external_account_id: hd,
            },
        })
    }

    async fn exchange_microsoft_code(
        &self,
        creds: &VideoCallAppCredentials,
        code: &str,
        redirect_uri: &str,
        record_and_transcribe: bool,
        now: DateTime<Utc>,
    ) -> Result<VideoCallOAuthGrant, ExchangeFailure> {
        let authority = self.microsoft_sign_in_authority(creds);
        let scopes = self
            .microsoft_sign_in_scopes(record_and_transcribe)
            .join(" ");
        let body = form_urlencoded_body(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", &creds.client_id),
            ("client_secret", &creds.client_secret),
            ("scope", &scopes),
        ]);
        let mut hdrs = HeaderMap::new();
        insert_header(
            &mut hdrs,
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        );
        insert_header(&mut hdrs, header::ACCEPT, "application/json");

        let token_url = format!("{authority}/oauth2/v2.0/token");
        let token_json = self.post_json(&token_url, hdrs, body).await?;
        let tokens = parse_token_response(&token_json, now)?;

        let claims = decode_id_token_claims(
            token_json.get("id_token").and_then(Value::as_str),
            &creds.client_id,
            "Microsoft",
        )?;

        let tid = claims
            .get("tid")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| Uuid::parse_str(s).is_ok())
            .ok_or_else(|| {
                ExchangeFailure::CouldNotFinish(
                    "Microsoft did not say which work or school account signed in.".to_string(),
                )
            })?
            .to_ascii_lowercase();
        let oid = claims
            .get("oid")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ExchangeFailure::CouldNotFinish(
                    "Microsoft did not say which work or school account signed in.".to_string(),
                )
            })?
            .to_string();

        if tid == MICROSOFT_CONSUMER_TENANT_ID {
            return Err(ExchangeFailure::WorkAccountRequired);
        }

        let granted_meetings = tokens.scope.as_deref().is_some_and(|scope| {
            scope.split_whitespace().any(|tok| {
                tok.eq_ignore_ascii_case(MICROSOFT_TEAMS_MEETING_PERMISSION)
                    || tok.rsplit('/').next().is_some_and(|tail| {
                        tail.eq_ignore_ascii_case(MICROSOFT_TEAMS_MEETING_PERMISSION)
                    })
            })
        });
        if !granted_meetings {
            return Err(ExchangeFailure::PermissionNotGranted);
        }

        let label = claims
            .get("preferred_username")
            .or_else(|| claims.get("email"))
            .or_else(|| claims.get("upn"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| oid.clone());

        Ok(VideoCallOAuthGrant {
            tokens,
            account: VideoCallOAuthAccount {
                label,
                external_user_id: oid,
                external_account_id: Some(tid),
            },
        })
    }

    async fn post_json(
        &self,
        url: &str,
        headers: HeaderMap,
        body: String,
    ) -> Result<Value, ExchangeFailure> {
        let (_parsed, ips) = resolve_and_validate_url(url, &self.config.ssrf_policy)
            .await
            .map_err(ExchangeFailure::CouldNotFinish)?;
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let resp = tokio::time::timeout(
            HTTP_TIMEOUT,
            send_pinned_request_direct(
                &self.config.ssrf_policy,
                &retry,
                Method::POST,
                url,
                ips,
                headers,
                Some(Bytes::from(body)),
            ),
        )
        .await
        .map_err(|_| ExchangeFailure::CouldNotFinish("OAuth provider request timed out.".into()))?
        .map_err(|err| ExchangeFailure::CouldNotFinish(err.to_string()))?;
        if !resp.status.is_success() {
            return Err(ExchangeFailure::CouldNotFinish(format!(
                "OAuth provider returned HTTP {}",
                resp.status.as_u16()
            )));
        }
        serde_json::from_slice::<Value>(&resp.body)
            .map_err(|err| ExchangeFailure::CouldNotFinish(format!("Invalid JSON response: {err}")))
    }

    async fn get_json(&self, url: &str, headers: HeaderMap) -> Result<Value, ExchangeFailure> {
        let (_parsed, ips) = resolve_and_validate_url(url, &self.config.ssrf_policy)
            .await
            .map_err(ExchangeFailure::CouldNotFinish)?;
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let resp = tokio::time::timeout(
            HTTP_TIMEOUT,
            send_pinned_request_direct(
                &self.config.ssrf_policy,
                &retry,
                Method::GET,
                url,
                ips,
                headers,
                None,
            ),
        )
        .await
        .map_err(|_| ExchangeFailure::CouldNotFinish("OAuth userinfo request timed out.".into()))?
        .map_err(|err| ExchangeFailure::CouldNotFinish(err.to_string()))?;
        if !resp.status.is_success() {
            return Err(ExchangeFailure::CouldNotFinish(format!(
                "OAuth userinfo returned HTTP {}",
                resp.status.as_u16()
            )));
        }
        serde_json::from_slice::<Value>(&resp.body)
            .map_err(|err| ExchangeFailure::CouldNotFinish(format!("Invalid JSON response: {err}")))
    }

    async fn post_allow_empty(
        &self,
        url: &str,
        headers: HeaderMap,
        body: String,
    ) -> Result<(), String> {
        let (_parsed, ips) = resolve_and_validate_url(url, &self.config.ssrf_policy).await?;
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let resp = tokio::time::timeout(
            HTTP_TIMEOUT,
            send_pinned_request_direct(
                &self.config.ssrf_policy,
                &retry,
                Method::POST,
                url,
                ips,
                headers,
                Some(Bytes::from(body)),
            ),
        )
        .await
        .map_err(|_| "OAuth revoke request timed out.".to_string())?
        .map_err(|err| err.to_string())?;
        if !resp.status.is_success() {
            return Err(format!(
                "OAuth revoke returned HTTP {}",
                resp.status.as_u16()
            ));
        }
        Ok(())
    }

    /// Refreshes an OAuth access token using `refresh_token` (`#14449` F5, `#14454` F6).
    pub async fn refresh_tokens(
        &self,
        provider: VideoCallOAuthProviderKind,
        refresh_token: &str,
        scope: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<VideoCallOAuthTokens, String> {
        let creds = self
            .config
            .credentials(provider)
            .ok_or_else(|| provider.not_configured_message())?;
        match provider {
            VideoCallOAuthProviderKind::Zoom => {
                let basic =
                    BASE64_STANDARD.encode(format!("{}:{}", creds.client_id, creds.client_secret));
                let body = form_urlencoded_body(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                ]);
                let mut hdrs = HeaderMap::new();
                insert_header(&mut hdrs, header::AUTHORIZATION, &format!("Basic {basic}"));
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let token_json = self
                    .post_json(&self.config.zoom_token_url, hdrs, body)
                    .await
                    .map_err(|err| format!("{err:?}"))?;
                let mut tokens =
                    parse_token_response_with_fallback(&token_json, Some(refresh_token), now)
                        .map_err(|err| format!("{err:?}"))?;
                let api_base = resolve_zoom_api_base(
                    token_json.get("api_url").and_then(Value::as_str),
                    &self.config.zoom_api_base_url,
                );
                tokens.api_base_url = Some(api_base);
                Ok(tokens)
            }
            VideoCallOAuthProviderKind::GoogleMeet => {
                let body = form_urlencoded_body(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                    ("client_id", &creds.client_id),
                    ("client_secret", &creds.client_secret),
                ]);
                let mut hdrs = HeaderMap::new();
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let token_json = self
                    .post_json(&self.config.google_token_url, hdrs, body)
                    .await
                    .map_err(|err| format!("{err:?}"))?;
                parse_token_response_with_fallback(&token_json, Some(refresh_token), now)
                    .map_err(|err| format!("{err:?}"))
            }
            VideoCallOAuthProviderKind::MicrosoftTeams => {
                if let Some(ref cloud_err) = self.config.microsoft_cloud_error {
                    return Err(cloud_err.clone());
                }
                let authority = self.microsoft_sign_in_authority(creds);
                let token_url = format!("{authority}/oauth2/v2.0/token");
                let default_scopes = self.microsoft_sign_in_scopes(false).join(" ");
                let scope_val = scope
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&default_scopes);
                let body = form_urlencoded_body(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                    ("client_id", &creds.client_id),
                    ("client_secret", &creds.client_secret),
                    ("scope", scope_val),
                ]);
                let mut hdrs = HeaderMap::new();
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let token_json = self
                    .post_json(&token_url, hdrs, body)
                    .await
                    .map_err(|err| format!("{err:?}"))?;
                parse_token_response_with_fallback(&token_json, Some(refresh_token), now)
                    .map_err(|err| format!("{err:?}"))
            }
        }
    }

    /// Withdraws an OAuth sign-in at the provider when a `VideoCallConnection` is deleted
    /// (`#14454` Finding 6, matching Node's `ZoomOAuthApp.revoke` / `GoogleMeetOAuthApp.revoke` /
    /// `MicrosoftTeamsMeetingsOAuthApp.revoke`).
    pub async fn revoke_tokens(
        &self,
        provider: VideoCallOAuthProviderKind,
        secrets: &Value,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        match provider {
            VideoCallOAuthProviderKind::MicrosoftTeams => Ok(()),
            VideoCallOAuthProviderKind::GoogleMeet => {
                let token = secrets
                    .get("refreshToken")
                    .or_else(|| secrets.get("accessToken"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Missing Google token to revoke.".to_string())?;
                let mut hdrs = HeaderMap::new();
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let body = form_urlencoded_body(&[("token", token)]);
                self.post_allow_empty(&self.config.google_revoke_url, hdrs, body)
                    .await
            }
            VideoCallOAuthProviderKind::Zoom => {
                let creds = self
                    .config
                    .credentials(VideoCallOAuthProviderKind::Zoom)
                    .ok_or_else(|| VideoCallOAuthProviderKind::Zoom.not_configured_message())?;
                let fresh_access =
                    has_fresh_access_token(secrets, now, REVOKE_ACCESS_TOKEN_MARGIN_SECS)
                        .then(|| {
                            secrets
                                .get("accessToken")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                        })
                        .flatten();
                let access_token = match fresh_access {
                    Some(tok) => tok,
                    None => {
                        let refresh_token = secrets
                            .get("refreshToken")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| "Missing Zoom refreshToken to revoke.".to_string())?;
                        let refreshed = self
                            .refresh_tokens(
                                VideoCallOAuthProviderKind::Zoom,
                                refresh_token,
                                None,
                                now,
                            )
                            .await?;
                        refreshed.access_token
                    }
                };
                let basic =
                    BASE64_STANDARD.encode(format!("{}:{}", creds.client_id, creds.client_secret));
                let mut hdrs = HeaderMap::new();
                insert_header(&mut hdrs, header::AUTHORIZATION, &format!("Basic {basic}"));
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let body = form_urlencoded_body(&[("token", &access_token)]);
                self.post_allow_empty(&self.config.zoom_revoke_url, hdrs, body)
                    .await
            }
        }
    }

    /// Acquires an access token for a project's own app credentials (`authMethod = 'AppCredentials'`,
    /// `#14449` Finding 5): Zoom Server-to-Server OAuth or Microsoft Entra `client_credentials`.
    pub async fn fetch_app_credentials_token(
        &self,
        provider: VideoCallOAuthProviderKind,
        config: &Value,
        secrets: &Value,
        now: DateTime<Utc>,
    ) -> Result<VideoCallOAuthTokens, String> {
        let read_str = |v: &Value, key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        match provider {
            VideoCallOAuthProviderKind::Zoom => {
                let account_id = read_str(config, "accountId")
                    .or_else(|| read_str(secrets, "accountId"))
                    .ok_or_else(|| "Zoom Server-to-Server app is missing accountId.".to_string())?;
                let client_id = read_str(config, "clientId")
                    .or_else(|| read_str(secrets, "clientId"))
                    .ok_or_else(|| "Zoom Server-to-Server app is missing clientId.".to_string())?;
                let client_secret = read_str(secrets, "clientSecret").ok_or_else(|| {
                    "Zoom Server-to-Server app is missing clientSecret.".to_string()
                })?;
                let basic = BASE64_STANDARD.encode(format!("{client_id}:{client_secret}"));
                let mut hdrs = HeaderMap::new();
                insert_header(&mut hdrs, header::AUTHORIZATION, &format!("Basic {basic}"));
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let body = form_urlencoded_body(&[
                    ("grant_type", "account_credentials"),
                    ("account_id", &account_id),
                ]);
                let token_json = self
                    .post_json(&self.config.zoom_token_url, hdrs, body)
                    .await
                    .map_err(|err| format!("{err:?}"))?;
                let mut tokens = parse_token_response_with_fallback(&token_json, Some(""), now)
                    .map_err(|err| format!("{err:?}"))?;
                tokens.api_base_url = Some(resolve_zoom_api_base(
                    token_json.get("api_url").and_then(Value::as_str),
                    &self.config.zoom_api_base_url,
                ));
                Ok(tokens)
            }
            VideoCallOAuthProviderKind::MicrosoftTeams => {
                let tenant_id = read_str(config, "tenantId")
                    .or_else(|| read_str(secrets, "tenantId"))
                    .ok_or_else(|| "Microsoft Teams app is missing tenantId.".to_string())?;
                let client_id = read_str(config, "clientId")
                    .or_else(|| read_str(secrets, "clientId"))
                    .ok_or_else(|| "Microsoft Teams app is missing clientId.".to_string())?;
                let client_secret = read_str(secrets, "clientSecret")
                    .ok_or_else(|| "Microsoft Teams app is missing clientSecret.".to_string())?;
                let origin = self.config.microsoft_sign_in_origin.trim_end_matches('/');
                let graph = self.config.microsoft_graph_origin.trim_end_matches('/');
                let token_url = format!("{origin}/{tenant_id}/oauth2/v2.0/token");
                let scope = format!("{graph}/.default");
                let mut hdrs = HeaderMap::new();
                insert_header(
                    &mut hdrs,
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                );
                insert_header(&mut hdrs, header::ACCEPT, "application/json");
                let body = form_urlencoded_body(&[
                    ("grant_type", "client_credentials"),
                    ("client_id", &client_id),
                    ("client_secret", &client_secret),
                    ("scope", &scope),
                ]);
                let token_json = self
                    .post_json(&token_url, hdrs, body)
                    .await
                    .map_err(|err| format!("{err:?}"))?;
                parse_token_response_with_fallback(&token_json, Some(""), now)
                    .map_err(|err| format!("{err:?}"))
            }
            VideoCallOAuthProviderKind::GoogleMeet => {
                if let Some(refresh_token) = read_str(secrets, "refreshToken") {
                    let client_id = read_str(config, "clientId")
                        .or_else(|| read_str(secrets, "clientId"))
                        .ok_or_else(|| "Google Meet app is missing clientId.".to_string())?;
                    let client_secret = read_str(secrets, "clientSecret")
                        .ok_or_else(|| "Google Meet app is missing clientSecret.".to_string())?;
                    let mut hdrs = HeaderMap::new();
                    insert_header(
                        &mut hdrs,
                        header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded",
                    );
                    insert_header(&mut hdrs, header::ACCEPT, "application/json");
                    let body = form_urlencoded_body(&[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", &refresh_token),
                        ("client_id", &client_id),
                        ("client_secret", &client_secret),
                    ]);
                    let token_json = self
                        .post_json(&self.config.google_token_url, hdrs, body)
                        .await
                        .map_err(|err| format!("{err:?}"))?;
                    return parse_token_response_with_fallback(
                        &token_json,
                        Some(&refresh_token),
                        now,
                    )
                    .map_err(|err| format!("{err:?}"));
                }
                if let Some(access_token) = read_str(secrets, "accessToken") {
                    return Ok(VideoCallOAuthTokens {
                        access_token,
                        access_token_expires_at: now + ChronoDuration::hours(1),
                        refresh_token: String::new(),
                        scope: None,
                        api_base_url: None,
                    });
                }
                Err(
                    "Google Meet connection has no OAuth refresh token or access token configured."
                        .to_string(),
                )
            }
        }
    }
}

#[async_trait]
impl OAuthProvider for LiveVideoCallOAuthProvider {
    fn as_video_call_oauth(&self) -> Option<&LiveVideoCallOAuthProvider> {
        Some(self)
    }

    async fn authorize_url(&self, provider: &str, state_token: &str) -> Result<String, String> {
        let kind = VideoCallOAuthProviderKind::from_slug(provider)
            .ok_or_else(|| format!("Unsupported video call OAuth provider: {provider}"))?;
        self.build_authorization_url(&PlatformConfig::default(), kind, state_token, false)
            .map_err(|err| err.to_string())
    }

    async fn handle_callback(
        &self,
        provider: &str,
        _code: &str,
        _state_token: Option<&str>,
    ) -> Result<Value, String> {
        let kind = VideoCallOAuthProviderKind::from_slug(provider)
            .ok_or_else(|| format!("Unsupported video call OAuth provider: {provider}"))?;
        if self.config.credentials(kind).is_none() {
            return Err(kind.not_configured_message());
        }
        Ok(json!({ "provider": kind.slug(), "handled": true }))
    }

    async fn handle_webhook_event(
        &self,
        _provider: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let Some((_cid, secret)) = self.config.zoom_events_credentials() else {
            return Err(ZOOM_EVENTS_NOT_SET_UP.to_string());
        };
        if payload.get("event").and_then(Value::as_str) == Some(ZOOM_URL_VALIDATION_EVENT) {
            let plain = payload
                .get("payload")
                .and_then(|p| p.get("plainToken"))
                .and_then(Value::as_str);
            return zoom_url_validation_answer(secret, plain)
                .ok_or_else(|| "The validation request has no token.".to_string());
        }
        Ok(json!({ "received": true }))
    }
}

// ============================================================================
// OAuth Token & Account Models
// ============================================================================

/// OAuth access + refresh token bundle returned by Zoom, Google Meet, or Microsoft Teams.
#[derive(Debug, Clone)]
pub struct VideoCallOAuthTokens {
    /// Bearer access token.
    pub access_token: String,
    /// Access token expiry timestamp (UTC).
    pub access_token_expires_at: DateTime<Utc>,
    /// Refresh token (may be empty for client-credentials grants).
    pub refresh_token: String,
    /// Space-delimited granted scope string.
    pub scope: Option<String>,
    /// Provider-reported API base URL (e.g. Zoom regional host).
    pub api_base_url: Option<String>,
}

#[derive(Debug, Clone)]
struct VideoCallOAuthAccount {
    label: String,
    external_user_id: String,
    external_account_id: Option<String>,
}

#[derive(Debug, Clone)]
struct VideoCallOAuthGrant {
    tokens: VideoCallOAuthTokens,
    account: VideoCallOAuthAccount,
}

#[derive(Debug)]
enum ExchangeFailure {
    NotConfigured,
    PermissionNotGranted,
    WorkAccountRequired,
    CouldNotFinish(String),
}

// ============================================================================
// HTTP Route Handlers (Authorize URL, Callback Redirect, Zoom Webhook Events)
// ============================================================================

/// Handles `GET /api/video-call-oauth/{provider}/authorize-url` with Node's
/// exact check ordering: `assertMayStart` BEFORE the provider set-up check,
/// then minting `WorkspaceOAuthState` with `Set-Cookie` + `{ authorizationUrl }`.
pub async fn handle_authorize_url(
    state: &PlatformDomainState,
    live: &LiveVideoCallOAuthProvider,
    headers: &RequestHeaders,
    provider_slug: &str,
    query: &HashMap<String, String>,
) -> Result<Response, PlatformError> {
    let provider = VideoCallOAuthProviderKind::from_slug(provider_slug).ok_or_else(|| {
        PlatformError::NotFound(format!(
            "Unknown video call OAuth provider: {provider_slug}"
        ))
    })?;

    // 1. `assertMayStart` checks BEFORE the provider set-up check so callers who
    //    cannot connect never learn how the server is configured.
    let start = assert_may_start(state, headers, provider, query).await?;

    // 2. Provider app set-up check.
    if live.config.credentials(provider).is_none() {
        return Err(PlatformError::BadData(provider.not_configured_message()));
    }

    // 3. For Microsoft Teams, check if project records & transcribes incident calls.
    let record_and_transcribe = if provider == VideoCallOAuthProviderKind::MicrosoftTeams {
        is_recording_incident_calls(state, &start.project_id).await
    } else {
        false
    };

    let mut payload_map = Map::new();
    if let Some(ref conn_id) = start.reconnect_connection_id {
        payload_map.insert("connectionId".to_string(), Value::String(conn_id.clone()));
    }
    if record_and_transcribe {
        payload_map.insert(
            RECORD_AND_TRANSCRIBE_PAYLOAD_KEY.to_string(),
            Value::Bool(true),
        );
    }
    let payload = (!payload_map.is_empty()).then_some(payload_map);

    let created = create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        provider.oauth_flow(),
        &start.project_id,
        &start.user_id,
        ConnectStartPage::ProjectSettings,
        false,
        payload,
    )
    .await
    .map_err(PlatformError::Internal)?;

    let authorization_url = live.build_authorization_url(
        &state.config,
        provider,
        &created.state,
        record_and_transcribe,
    )?;

    let mut resp_headers = HeaderMap::new();
    if let Ok(cookie_val) = HeaderValue::from_str(&created.set_cookie) {
        resp_headers.insert(header::SET_COOKIE, cookie_val);
    }

    let body = json!({
        "authorizationUrl": authorization_url,
        "authorizeUrl": authorization_url,
        "provider": provider.slug(),
        "state": created.state,
    });
    Ok((StatusCode::OK, resp_headers, Json(body)).into_response())
}

/// Handles `GET /api/video-call-oauth/{provider}/callback`: ALWAYS redirects
/// the browser (`302 Found` + `no-store`) back to the Dashboard Video Calls
/// page or `/dashboard/connect-return`.
pub async fn handle_callback(
    state: &PlatformDomainState,
    live: &LiveVideoCallOAuthProvider,
    req_headers: &HeaderMap,
    provider_slug: &str,
    query: &HashMap<String, String>,
) -> Result<Response, PlatformError> {
    let provider = VideoCallOAuthProviderKind::from_slug(provider_slug).ok_or_else(|| {
        PlatformError::NotFound(format!(
            "Unknown video call OAuth provider: {provider_slug}"
        ))
    })?;
    let connect_provider = provider.connect_provider();

    // Zoom App Marketplace-initiated sign-in: `code` present, NO `state` key, NO `error` key.
    if provider == VideoCallOAuthProviderKind::Zoom
        && !query.contains_key("state")
        && !query.contains_key("error")
        && query.get("code").is_some_and(|c| !c.trim().is_empty())
    {
        return Ok(redirect_with_notice(
            &state.config,
            connect_provider,
            ConnectProviderNotice::ZoomAdded,
        ));
    }

    // Consume single-use, browser-bound WorkspaceOAuthState for THIS provider's flow only.
    let state_token = query.get("state").map(String::as_str);
    let Some(record) = consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        req_headers,
        state_token,
        &[provider.oauth_flow()],
        state.config.now(),
    )
    .await
    else {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            None,
            ConnectCallbackError::LinkInvalid,
        ));
    };

    let reconnect_id = record
        .payload
        .as_ref()
        .and_then(|p| p.get("connectionId"))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());

    // Re-check permissions as the user is NOW (`VideoCallConnectAccess.assertMayFinish`).
    if !assert_may_finish(state, &record, reconnect_id.is_some()).await {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            ConnectCallbackError::NoPermission,
        ));
    }

    // Provider-reported error (`?error=access_denied`, etc.).
    if let Some(provider_err) = provider_error_from_query(query) {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            provider_err,
        ));
    }

    if live.config.credentials(provider).is_none() {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            ConnectCallbackError::NotConfigured,
        ));
    }

    let Some(code) = query
        .get("code")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            ConnectCallbackError::CouldNotFinish,
        ));
    };

    let record_and_transcribe = record
        .payload
        .as_ref()
        .and_then(|p| p.get(RECORD_AND_TRANSCRIBE_PAYLOAD_KEY))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let grant = match live
        .exchange_code(&state.config, provider, code, record_and_transcribe)
        .await
    {
        Ok(g) => g,
        Err(ExchangeFailure::NotConfigured) => {
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::NotConfigured,
            ));
        }
        Err(ExchangeFailure::PermissionNotGranted) => {
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::VideoCallPermissionNotGranted,
            ));
        }
        Err(ExchangeFailure::WorkAccountRequired) => {
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::VideoCallWorkAccountRequired,
            ));
        }
        Err(ExchangeFailure::CouldNotFinish(reason)) => {
            tracing::warn!(provider = provider.slug(), %reason, "Video call OAuth code exchange failed");
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            ));
        }
    };

    let connection_id = match connect_with_sign_in(state, &record, provider, &grant, reconnect_id)
        .await
    {
        Ok(id) => id,
        Err(err) => {
            tracing::warn!(provider = provider.slug(), error = %err, "Failed persisting VideoCallConnection");
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            ));
        }
    };

    let location = page_url(
        &state.config,
        connect_provider,
        &record.project_id,
        record.start_page,
        &[("connected", &connection_id)],
    );
    Ok(redirect_response(&location))
}

/// Handles `POST /api/video-call-oauth/zoom/events`:
/// - refuses with `400 ZOOM_EVENTS_NOT_SET_UP` when unset;
/// - verifies `x-zm-signature` + replay window over the exact raw request bytes
///   (`422 "This event is not signed by Zoom."` on mismatch);
/// - answers `endpoint.url_validation` with `{ plainToken, encryptedToken }`;
/// - handles `app_deauthorized` by calling `removeSignIn` on PostgreSQL.
pub async fn handle_zoom_events(
    state: &PlatformDomainState,
    live: &LiveVideoCallOAuthProvider,
    req_headers: &HeaderMap,
    raw_body: Bytes,
) -> Result<Response, PlatformError> {
    let Some((client_id, secret_token)) = live.config.zoom_events_credentials() else {
        return Err(PlatformError::BadData(ZOOM_EVENTS_NOT_SET_UP.to_string()));
    };

    let timestamp = req_headers
        .get(ZOOM_TIMESTAMP_HEADER)
        .and_then(|v| v.to_str().ok());
    let signature = req_headers
        .get(ZOOM_SIGNATURE_HEADER)
        .and_then(|v| v.to_str().ok());
    let raw_str = std::str::from_utf8(&raw_body).unwrap_or("");

    if !is_signed_by_zoom(
        secret_token,
        timestamp,
        signature,
        raw_str,
        state.config.now(),
    ) {
        return Err(PlatformError::NotAuthorized(
            "This event is not signed by Zoom.".to_string(),
        ));
    }

    let body: Value = serde_json::from_slice(&raw_body).unwrap_or_else(|_| json!({}));
    let event = body.get("event").and_then(Value::as_str).unwrap_or("");

    if event == ZOOM_URL_VALIDATION_EVENT {
        let plain = body
            .get("payload")
            .and_then(|p| p.get("plainToken"))
            .and_then(Value::as_str);
        let answer = zoom_url_validation_answer(secret_token, plain).ok_or_else(|| {
            PlatformError::BadData("The validation request has no token.".to_string())
        })?;
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }

    if event == ZOOM_DEAUTHORIZED_EVENT {
        if let Some(user_id) = read_zoom_deauthorization(&body, client_id) {
            let removed = remove_sign_in(
                state,
                VideoCallOAuthProviderKind::Zoom,
                &user_id,
                ZOOM_SIGN_IN_REMOVED_MESSAGE,
            )
            .await?;
            tracing::info!(
                removed_connections = removed,
                "Zoom reported OneUptime removed from a Zoom account; signed out video call connection(s)."
            );
        }
    }

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

// ============================================================================
// Authorization (`VideoCallConnectAccess`)
// ============================================================================

struct ValidatedConnectStart {
    project_id: String,
    user_id: String,
    reconnect_connection_id: Option<String>,
}

async fn assert_may_start(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    provider: VideoCallOAuthProviderKind,
    query: &HashMap<String, String>,
) -> Result<ValidatedConnectStart, PlatformError> {
    // Missing session passes through as 401; all authorization refusals use the
    // unified `VIDEO_CALL_CONNECT_PERMISSION_MESSAGE` (422).
    let principal = assert_credentials_present(headers)?;
    let user_id = match principal.kind {
        CredentialKind::HumanSession => principal.user_id.clone().ok_or_else(|| {
            PlatformError::NotAuthorized(VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string())
        })?,
        _ => {
            return Err(PlatformError::NotAuthorized(
                VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
            ));
        }
    };
    let project_id = principal
        .project_id
        .clone()
        .ok_or_else(|| PlatformError::BadData("tenantid header is required.".to_string()))?;
    if !principal.is_project_member || principal.is_read_only {
        return Err(PlatformError::NotAuthorized(
            VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
        ));
    }

    let reconnect_uuid = parse_optional_connection_id(
        query
            .get(VIDEO_CALL_RECONNECT_QUERY_PARAM)
            .map(String::as_str),
    )?;

    let props = headers.props()?;
    let op = if reconnect_uuid.is_some() {
        DatabaseRequestType::Update
    } else {
        DatabaseRequestType::Create
    };
    if let Some(table) = find_table("VideoCallConnection") {
        let model = ModelPermissions::for_table(table);
        if assert_may_change_every_record(
            &model,
            props,
            op,
            VIDEO_CALL_CONNECT_PERMISSION_MESSAGE,
            None,
        )
        .is_err()
        {
            return Err(PlatformError::NotAuthorized(
                VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
            ));
        }
    }

    if let Some(conn_uuid) = reconnect_uuid {
        if let Some(pool) = state.store.pg_pool() {
            let project_uuid = Uuid::parse_str(&project_id)
                .map_err(|_| PlatformError::BadData("Invalid project ID.".to_string()))?;
            let row = sqlx::query(
                r#"SELECT "provider", "authMethod"
                   FROM "VideoCallConnection"
                   WHERE "_id" = $1
                     AND "projectId" = $2
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(conn_uuid)
            .bind(project_uuid)
            .fetch_optional(pool)
            .await
            .map_err(|err| PlatformError::Internal(err.to_string()))?;
            let matches_provider = row.as_ref().is_some_and(|r| {
                let db_prov: Option<String> = r.try_get("provider").ok();
                let auth_method: Option<String> = r.try_get("authMethod").ok();
                db_prov.as_deref() == Some(provider.db_value())
                    && auth_method.as_deref() == Some("OAuth")
            });
            if !matches_provider {
                return Err(PlatformError::BadData(format!(
                    "No {} connection made by signing in has this ID in the project.",
                    provider.display_name()
                )));
            }
        }
    }

    Ok(ValidatedConnectStart {
        project_id,
        user_id,
        reconnect_connection_id: reconnect_uuid.map(|u| u.to_string()),
    })
}

async fn assert_may_finish(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
    is_reconnect: bool,
) -> bool {
    let Some(pool) = state.store.pg_pool() else {
        return true;
    };
    let (Ok(project_uuid), Ok(user_uuid)) = (
        Uuid::parse_str(&record.project_id),
        Uuid::parse_str(&record.user_id),
    ) else {
        return false;
    };

    // Master admins bypass team permission checks.
    let is_master_admin: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isMasterAdmin", false)
           FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_uuid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false);
    if is_master_admin {
        return true;
    }

    // Load active team permissions for this accepted project member.
    let rows = match sqlx::query(
        r#"SELECT tp."permission", COALESCE(tp."isBlockPermission", false) AS "isBlock"
           FROM "TeamMember" tm
           JOIN "TeamPermission" tp
             ON tp."teamId" = tm."teamId"
            AND tp."projectId" = tm."projectId"
            AND tp."deletedAt" IS NULL
           WHERE tm."projectId" = $1
             AND tm."userId" = $2
             AND tm."hasAcceptedInvitation" = true
             AND tm."deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .bind(user_uuid)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return false,
    };

    let allowed_perms: &[&str] = if is_reconnect {
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "SettingsAdmin",
            "EditVideoCallConnection",
        ]
    } else {
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "SettingsAdmin",
            "CreateVideoCallConnection",
        ]
    };

    let mut allowed = HashSet::new();
    let mut blocked = HashSet::new();
    for row in rows {
        if let Ok(perm) = row.try_get::<String, _>("permission") {
            let is_block: bool = row.try_get("isBlock").unwrap_or(false);
            if is_block {
                blocked.insert(perm);
            } else {
                allowed.insert(perm);
            }
        }
    }

    allowed_perms
        .iter()
        .any(|p| allowed.contains(*p) && !blocked.contains(*p))
}

fn parse_optional_connection_id(raw: Option<&str>) -> Result<Option<Uuid>, PlatformError> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(trimmed)
        .map(Some)
        .map_err(|_| PlatformError::BadData("A valid connection ID is required.".to_string()))
}

async fn is_recording_incident_calls(state: &PlatformDomainState, project_id: &str) -> bool {
    let Some(pool) = state.store.pg_pool() else {
        return false;
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id) else {
        return false;
    };
    sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "recordAndTranscribeIncidentCalls"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(false)
}

// ============================================================================
// PostgreSQL Persistence (`connectWithSignIn` & `removeSignIn`)
// ============================================================================

async fn connect_with_sign_in(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
    provider: VideoCallOAuthProviderKind,
    grant: &VideoCallOAuthGrant,
    reconnect_id: Option<Uuid>,
) -> Result<String, String> {
    let now = state.config.now();
    let mut secrets_map = Map::new();
    secrets_map.insert(
        "refreshToken".to_string(),
        Value::String(grant.tokens.refresh_token.clone()),
    );
    secrets_map.insert(
        "accessToken".to_string(),
        Value::String(grant.tokens.access_token.clone()),
    );
    secrets_map.insert(
        "accessTokenExpiresAt".to_string(),
        Value::String(grant.tokens.access_token_expires_at.to_rfc3339()),
    );
    secrets_map.insert(
        "tokensRefreshedAt".to_string(),
        Value::String(now.to_rfc3339()),
    );
    secrets_map.insert("signedInAt".to_string(), Value::String(now.to_rfc3339()));
    if let Some(ref scope) = grant.tokens.scope {
        secrets_map.insert("scope".to_string(), Value::String(scope.clone()));
    }
    if let Some(ref api_base) = grant.tokens.api_base_url {
        secrets_map.insert("apiBaseUrl".to_string(), Value::String(api_base.clone()));
    }
    secrets_map.insert(
        "externalUserId".to_string(),
        Value::String(grant.account.external_user_id.clone()),
    );
    if let Some(ref ext_acct) = grant.account.external_account_id {
        secrets_map.insert(
            "externalAccountId".to_string(),
            Value::String(ext_acct.clone()),
        );
    }

    let secrets_json = serde_json::to_string(&Value::Object(secrets_map))
        .map_err(|err| format!("Failed serializing OAuth secrets: {err}"))?;
    let encrypted_secrets = ou_crypto::encrypt(&secrets_json, &state.config.encryption_secret);

    let account_label: String = grant.account.label.chars().take(100).collect();
    let account_id: String = grant.account.external_user_id.chars().take(100).collect();

    let Some(pool) = state.store.pg_pool() else {
        return Ok(reconnect_id.unwrap_or_else(Uuid::new_v4).to_string());
    };

    let project_uuid = Uuid::parse_str(&record.project_id)
        .map_err(|_| "Invalid project ID in OAuth state.".to_string())?;
    let user_uuid = Uuid::parse_str(&record.user_id)
        .map_err(|_| "Invalid user ID in OAuth state.".to_string())?;

    let existing_id: Option<Uuid> = if let Some(target_id) = reconnect_id {
        let row = sqlx::query(
            r#"SELECT "_id", "provider", "authMethod"
               FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(target_id)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?;
        let Some(r) = row else {
            return Err(format!(
                "The {} connection to reconnect no longer exists.",
                provider.display_name()
            ));
        };
        let db_prov: Option<String> = r.try_get("provider").ok();
        let auth_m: Option<String> = r.try_get("authMethod").ok();
        if db_prov.as_deref() != Some(provider.db_value()) || auth_m.as_deref() != Some("OAuth") {
            return Err(format!(
                "The {} connection to reconnect no longer exists.",
                provider.display_name()
            ));
        }
        Some(target_id)
    } else {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id"
               FROM "VideoCallConnection"
               WHERE "projectId" = $1
                 AND "provider" = $2
                 AND "authMethod" = 'OAuth'
                 AND "connectedAccountId" = $3
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .bind(provider.db_value())
        .bind(&account_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?
    };

    let saved_id = if let Some(conn_id) = existing_id {
        sqlx::query(
            r#"UPDATE "VideoCallConnection"
               SET "secrets" = $1,
                   "connectedAccount" = $2,
                   "connectedAccountId" = $3,
                   "lastError" = NULL,
                   "lastErrorAt" = NULL,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $4"#,
        )
        .bind(&encrypted_secrets)
        .bind(&account_label)
        .bind(&account_id)
        .bind(conn_id)
        .execute(pool)
        .await
        .map_err(|err| err.to_string())?;
        conn_id.to_string()
    } else {
        let conn_id = Uuid::new_v4();
        let name = find_unused_connection_name(pool, project_uuid, provider.display_name()).await?;
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection" (
                   "_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "authMethod",
                   "connectedAccount", "connectedAccountId",
                   "createdByUserId", "createdByActorType", "createdByActorId",
                   "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4,
                   '{}'::jsonb, $5, 'OAuth',
                   $6, $7,
                   $8, 'User', $8,
                   NOW(), NOW()
               )"#,
        )
        .bind(conn_id)
        .bind(project_uuid)
        .bind(&name)
        .bind(provider.db_value())
        .bind(&encrypted_secrets)
        .bind(&account_label)
        .bind(&account_id)
        .bind(user_uuid)
        .execute(pool)
        .await
        .map_err(|err| err.to_string())?;
        conn_id.to_string()
    };

    // Synchronize the refreshed tokens across every other OAuth connection belonging to
    // the same provider account (Zoom refresh tokens are single-use and account-shared).
    let _ = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "secrets" = $1,
               "connectedAccount" = $2,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "provider" = $3
             AND "authMethod" = 'OAuth'
             AND "connectedAccountId" = $4
             AND "deletedAt" IS NULL"#,
    )
    .bind(&encrypted_secrets)
    .bind(&account_label)
    .bind(provider.db_value())
    .bind(&account_id)
    .execute(pool)
    .await;

    Ok(saved_id)
}

async fn find_unused_connection_name(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    base: &str,
) -> Result<String, String> {
    let existing: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name"
           FROM "VideoCallConnection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;
    let taken: HashSet<String> = existing
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if !taken.contains(&base.to_ascii_lowercase()) {
        return Ok(base.to_string());
    }
    for n in 2..=1000 {
        let candidate = format!("{base} {n}");
        if !taken.contains(&candidate.to_ascii_lowercase()) {
            return Ok(candidate);
        }
    }
    Ok(format!("{base} {}", Uuid::new_v4().simple()))
}

/// Removes sign-in tokens from every `VideoCallConnection` matching
/// `(provider, authMethod='OAuth', connectedAccountId=account_id)` (`removeSignIn`)
/// AND marks every `IncidentVideoCall` whose transcript was read through that sign-in
/// (`transcriptSignInRemovedAt = COALESCE("transcriptSignInRemovedAt", NOW())`) in the
/// same database transaction (`#14449` Finding 4).
pub async fn remove_sign_in(
    state: &PlatformDomainState,
    provider: VideoCallOAuthProviderKind,
    account_id: &str,
    reason: &str,
) -> Result<u64, PlatformError> {
    if account_id.trim().is_empty() {
        return Ok(0);
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(0);
    };
    let empty_encrypted = ou_crypto::encrypt("{}", &state.config.encryption_secret);
    let mut tx = pool
        .begin()
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;

    let marked_calls = sqlx::query(
        r#"UPDATE "IncidentVideoCall"
           SET "transcriptSignInRemovedAt" = COALESCE("transcriptSignInRemovedAt", NOW()),
               "updatedAt" = NOW()
           WHERE "provider" = $1
             AND "transcriptSignInAccountId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(provider.db_value())
    .bind(account_id)
    .execute(&mut *tx)
    .await
    .map_err(|err| PlatformError::Internal(err.to_string()))?;

    if marked_calls.rows_affected() > 0 {
        tracing::info!(
            provider = provider.db_value(),
            marked_calls = marked_calls.rows_affected(),
            "Marked incident call transcripts read through removed video-call sign-in for deletion"
        );
    }

    let res = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "secrets" = $1,
               "connectedAccount" = NULL,
               "connectedAccountId" = NULL,
               "lastError" = $2,
               "lastErrorAt" = NOW(),
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "provider" = $3
             AND "authMethod" = 'OAuth'
             AND "connectedAccountId" = $4
             AND "deletedAt" IS NULL"#,
    )
    .bind(&empty_encrypted)
    .bind(reason)
    .bind(provider.db_value())
    .bind(account_id)
    .execute(&mut *tx)
    .await
    .map_err(|err| PlatformError::Internal(err.to_string()))?;

    tx.commit()
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;

    Ok(res.rows_affected())
}

/// Withdraws a deleted connection's OAuth sign-in at the provider if no other active
/// `VideoCallConnection` row still uses `(provider, connectedAccountId)` (`#14454` F6).
pub async fn revoke_sign_in_if_unused(
    pool: &sqlx::PgPool,
    oauth: &LiveVideoCallOAuthProvider,
    provider: VideoCallOAuthProviderKind,
    account_id: &str,
    decrypted_secrets: &Value,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    if account_id.trim().is_empty() {
        return Ok(false);
    }
    let still_used: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "VideoCallConnection"
           WHERE "provider" = $1
             AND "authMethod" = 'OAuth'
             AND "connectedAccountId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(provider.db_value())
    .bind(account_id)
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;
    if still_used > 0 {
        return Ok(false);
    }
    oauth
        .revoke_tokens(provider, decrypted_secrets, now)
        .await?;
    Ok(true)
}

/// Process-local lock pool + PostgreSQL token store for `VideoCallConnection` (`#14449` F5),
/// porting Node's `VideoCallOAuthTokenStore.ts`:
/// - Acquires a per-`(provider, connectedAccountId)` lock before refreshing (Zoom refresh tokens
///   are single-use and shared across every connection of the same account).
/// - Re-reads the connection under the lock so concurrent callers reuse a token just refreshed.
/// - Writes the refreshed tokens back to EVERY active OAuth connection sharing the account.
/// - Supports `authMethod = 'AppCredentials'` connections by fetching provider app tokens.
#[derive(Debug, Clone)]
pub struct VideoCallOAuthTokenStore {
    oauth: LiveVideoCallOAuthProvider,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    locks: Arc<parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

/// Ready-to-use access token resolved for a `VideoCallConnection`.
#[derive(Debug, Clone)]
pub struct ResolvedVideoCallToken {
    /// Bearer access token.
    pub access_token: String,
    /// Optional Zoom regional API base URL (`https://api.zoom.us/v2`).
    pub api_base_url: Option<String>,
    /// Provider kind.
    pub provider: VideoCallOAuthProviderKind,
    /// Connected OAuth account ID (for recording `transcriptSignInAccountId`).
    pub connected_account_id: Option<String>,
}

impl VideoCallOAuthTokenStore {
    /// Creates a new token store backed by `oauth` and the server's encryption secrets.
    pub fn new(
        oauth: LiveVideoCallOAuthProvider,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            oauth,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret,
            locks: Arc::new(parking_lot::Mutex::new(HashMap::new())),
        }
    }

    fn account_lock(
        &self,
        provider: VideoCallOAuthProviderKind,
        account_id: &str,
    ) -> Arc<Mutex<()>> {
        let key = format!("{}:{account_id}", provider.db_value());
        let mut guard = self.locks.lock();
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn decrypt_json(&self, raw: Option<&str>) -> Value {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return json!({});
        };
        let plain = ou_crypto::decrypt_with_rotation(
            raw,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .unwrap_or_else(|_| raw.to_string());
        serde_json::from_str::<Value>(&plain).unwrap_or_else(|_| json!({}))
    }

    /// Returns a fresh access token for `connection_id`, refreshing under lock when `< 2 min`
    /// remain and saving the rotated refresh token to every connection of the same account.
    pub async fn get_access_token(
        &self,
        pool: &sqlx::PgPool,
        connection_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<ResolvedVideoCallToken, String> {
        let row = sqlx::query(
            r#"SELECT "provider", "authMethod", "config", "secrets", "connectedAccountId"
               FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(connection_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Video call connection not found.".to_string())?;

        let provider_str: String = row.try_get("provider").unwrap_or_default();
        let provider = VideoCallOAuthProviderKind::from_db_value(&provider_str)
            .ok_or_else(|| format!("Unsupported video call provider: {provider_str}"))?;
        let auth_method: String = row
            .try_get::<Option<String>, _>("authMethod")
            .ok()
            .flatten()
            .unwrap_or_default();
        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
        let connected_account_id: Option<String> = row.try_get("connectedAccountId").ok().flatten();

        if !auth_method.eq_ignore_ascii_case("OAuth") {
            let secrets = self.decrypt_json(secrets_raw.as_deref());
            let tokens = self
                .oauth
                .fetch_app_credentials_token(provider, &config, &secrets, now)
                .await?;
            return Ok(ResolvedVideoCallToken {
                access_token: tokens.access_token,
                api_base_url: tokens.api_base_url,
                provider,
                connected_account_id,
            });
        }

        let secrets = self.decrypt_json(secrets_raw.as_deref());
        if has_fresh_access_token(&secrets, now, ACCESS_TOKEN_REFRESH_MARGIN_SECS) {
            if let Some(tok) = secrets
                .get("accessToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(ResolvedVideoCallToken {
                    access_token: tok.to_string(),
                    api_base_url: secrets
                        .get("apiBaseUrl")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    provider,
                    connected_account_id,
                });
            }
        }

        let lock_id = connected_account_id
            .clone()
            .unwrap_or_else(|| connection_id.to_string());
        let mutex = self.account_lock(provider, &lock_id);
        let _guard = mutex.lock().await;

        // Re-read under lock in case a concurrent caller already rotated the token.
        let latest_raw: Option<String> = sqlx::query_scalar(
            r#"SELECT "secrets" FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(connection_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .flatten();
        let mut latest_secrets = self.decrypt_json(latest_raw.as_deref());
        if has_fresh_access_token(&latest_secrets, now, ACCESS_TOKEN_REFRESH_MARGIN_SECS) {
            if let Some(tok) = latest_secrets
                .get("accessToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(ResolvedVideoCallToken {
                    access_token: tok.to_string(),
                    api_base_url: latest_secrets
                        .get("apiBaseUrl")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    provider,
                    connected_account_id,
                });
            }
        }

        let refresh_token = latest_secrets
            .get("refreshToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!(
                    "{} connection has no refresh token. Reconnect {} in Project Settings > Workspace > Video Calls.",
                    provider.display_name(),
                    provider.display_name()
                )
            })?
            .to_string();
        let scope = latest_secrets
            .get("scope")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let refreshed = self
            .oauth
            .refresh_tokens(provider, &refresh_token, scope.as_deref(), now)
            .await?;

        let map = latest_secrets.as_object_mut();
        let mut updated = map.cloned().unwrap_or_default();
        updated.insert(
            "accessToken".to_string(),
            Value::String(refreshed.access_token.clone()),
        );
        updated.insert(
            "refreshToken".to_string(),
            Value::String(refreshed.refresh_token.clone()),
        );
        updated.insert(
            "accessTokenExpiresAt".to_string(),
            Value::String(refreshed.access_token_expires_at.to_rfc3339()),
        );
        updated.insert(
            "tokensRefreshedAt".to_string(),
            Value::String(now.to_rfc3339()),
        );
        if let Some(ref sc) = refreshed.scope {
            updated.insert("scope".to_string(), Value::String(sc.clone()));
        }
        if let Some(ref api_base) = refreshed.api_base_url {
            updated.insert("apiBaseUrl".to_string(), Value::String(api_base.clone()));
        }
        let serialized = serde_json::to_string(&Value::Object(updated))
            .map_err(|e| format!("Failed serializing refreshed tokens: {e}"))?;
        let encrypted = ou_crypto::encrypt(&serialized, &self.encryption_secret);

        if let Some(ref acct_id) = connected_account_id {
            sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "secrets" = $1,
                       "lastError" = NULL,
                       "lastErrorAt" = NULL,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "provider" = $2
                     AND "authMethod" = 'OAuth'
                     AND "connectedAccountId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&encrypted)
            .bind(provider.db_value())
            .bind(acct_id)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        } else {
            sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "secrets" = $1,
                       "lastError" = NULL,
                       "lastErrorAt" = NULL,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(&encrypted)
            .bind(connection_id)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        }

        Ok(ResolvedVideoCallToken {
            access_token: refreshed.access_token,
            api_base_url: refreshed.api_base_url,
            provider,
            connected_account_id,
        })
    }

    /// Refreshes every idle OAuth `VideoCallConnection` whose tokens haven't been refreshed
    /// in `idle_days` (default 7 days, matching Node's `KeepVideoCallSignInsAlive` job, `#14449` F4).
    pub async fn keep_sign_ins_alive(
        &self,
        pool: &sqlx::PgPool,
        idle_days: i64,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "provider", "connectedAccountId", "secrets"
               FROM "VideoCallConnection"
               WHERE "authMethod" = 'OAuth'
                 AND "connectedAccountId" IS NOT NULL
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" ASC"#,
        )
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

        let cutoff = now - ChronoDuration::days(idle_days.max(1));
        let mut seen_accounts = HashSet::new();
        let mut refreshed_count = 0u64;
        for row in rows {
            let conn_id: Uuid = match row.try_get("_id") {
                Ok(id) => id,
                Err(_) => continue,
            };
            let provider_str: String = row.try_get("provider").unwrap_or_default();
            let Some(provider) = VideoCallOAuthProviderKind::from_db_value(&provider_str) else {
                continue;
            };
            let acct_id: String = row
                .try_get::<Option<String>, _>("connectedAccountId")
                .ok()
                .flatten()
                .unwrap_or_default();
            if acct_id.is_empty() || !seen_accounts.insert((provider.db_value(), acct_id.clone())) {
                continue;
            }
            let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
            let secrets = self.decrypt_json(secrets_raw.as_deref());
            let refreshed_at = secrets
                .get("tokensRefreshedAt")
                .or_else(|| secrets.get("signedInAt"))
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            if refreshed_at.is_some_and(|dt| dt > cutoff) {
                continue;
            }
            let Some(refresh_token) = secrets
                .get("refreshToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let scope = secrets.get("scope").and_then(Value::as_str);
            let mutex = self.account_lock(provider, &acct_id);
            let _guard = mutex.lock().await;
            match self
                .oauth
                .refresh_tokens(provider, refresh_token, scope, now)
                .await
            {
                Ok(tokens) => {
                    let mut updated = secrets.as_object().cloned().unwrap_or_default();
                    updated.insert(
                        "accessToken".to_string(),
                        Value::String(tokens.access_token),
                    );
                    updated.insert(
                        "refreshToken".to_string(),
                        Value::String(tokens.refresh_token),
                    );
                    updated.insert(
                        "accessTokenExpiresAt".to_string(),
                        Value::String(tokens.access_token_expires_at.to_rfc3339()),
                    );
                    updated.insert(
                        "tokensRefreshedAt".to_string(),
                        Value::String(now.to_rfc3339()),
                    );
                    if let Some(sc) = tokens.scope {
                        updated.insert("scope".to_string(), Value::String(sc));
                    }
                    if let Some(api_base) = tokens.api_base_url {
                        updated.insert("apiBaseUrl".to_string(), Value::String(api_base));
                    }
                    if let Ok(serialized) = serde_json::to_string(&Value::Object(updated)) {
                        let encrypted = ou_crypto::encrypt(&serialized, &self.encryption_secret);
                        let _ = sqlx::query(
                            r#"UPDATE "VideoCallConnection"
                               SET "secrets" = $1,
                                   "lastError" = NULL,
                                   "lastErrorAt" = NULL,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "provider" = $2
                                 AND "authMethod" = 'OAuth'
                                 AND "connectedAccountId" = $3
                                 AND "deletedAt" IS NULL"#,
                        )
                        .bind(&encrypted)
                        .bind(provider.db_value())
                        .bind(&acct_id)
                        .execute(pool)
                        .await;
                        refreshed_count += 1;
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        connection_id = %conn_id,
                        provider = provider.db_value(),
                        error = %err,
                        "Failed refreshing idle video call sign-in"
                    );
                    let _ = sqlx::query(
                        r#"UPDATE "VideoCallConnection"
                           SET "lastError" = $1,
                               "lastErrorAt" = NOW(),
                               "updatedAt" = NOW()
                           WHERE "provider" = $2
                             AND "authMethod" = 'OAuth'
                             AND "connectedAccountId" = $3
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(&err)
                    .bind(provider.db_value())
                    .bind(&acct_id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(refreshed_count)
    }
}

fn has_fresh_access_token(secrets: &Value, now: DateTime<Utc>, margin_secs: i64) -> bool {
    let has_token = secrets
        .get("accessToken")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_token {
        return false;
    }
    let Some(exp_str) = secrets.get("accessTokenExpiresAt").and_then(Value::as_str) else {
        return false;
    };
    let Ok(exp) = DateTime::parse_from_rfc3339(exp_str) else {
        return false;
    };
    exp.with_timezone(&Utc) > now + ChronoDuration::seconds(margin_secs)
}

// ============================================================================
// Zoom Webhook Crypto Helpers (`ZoomOAuthEvents.ts`)
// ============================================================================

/// Pure-Rust RFC 2104 HMAC-SHA256 returning lowercase hex.
pub fn hmac_sha256_hex(secret: &str, message: &str) -> String {
    const BLOCK_SIZE: usize = 64;
    let key_bytes = secret.as_bytes();
    let mut key_block = [0u8; BLOCK_SIZE];
    if key_bytes.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key_bytes);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..key_bytes.len()].copy_from_slice(key_bytes);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message.as_bytes());
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    hex::encode(outer.finalize())
}

/// Computes Zoom's `x-zm-signature` header value (`v0=<hex>`).
pub fn sign_zoom_event(secret_token: &str, timestamp: &str, raw_body: &str) -> String {
    let payload = format!("v0:{timestamp}:{raw_body}");
    format!("v0={}", hmac_sha256_hex(secret_token, &payload))
}

/// Verifies Zoom's `x-zm-signature` and `x-zm-request-timestamp` replay window
/// in constant time (`ZoomOAuthEvents.isSignedByZoom`).
pub fn is_signed_by_zoom(
    secret_token: &str,
    timestamp: Option<&str>,
    signature: Option<&str>,
    raw_body: &str,
    now: DateTime<Utc>,
) -> bool {
    let (Some(ts), Some(sig)) = (timestamp, signature) else {
        return false;
    };
    if secret_token.is_empty()
        || ts.is_empty()
        || ts.len() > 16
        || !ts.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(sent_at) = ts.parse::<i64>() else {
        return false;
    };
    let sent_at_secs = if sent_at > 1_000_000_000_000 {
        sent_at / 1000
    } else {
        sent_at
    };
    let now_secs = now.timestamp();
    if (now_secs - sent_at_secs).abs() > ZOOM_EVENT_MAX_AGE_IN_SECONDS {
        return false;
    }
    let expected = sign_zoom_event(secret_token, ts, raw_body);
    timing_safe_equal(&expected, sig)
}

/// Builds the `endpoint.url_validation` response `{ plainToken, encryptedToken }`
/// when `plain_token` matches `^[A-Za-z0-9_-]{1,256}$`.
pub fn zoom_url_validation_answer(secret_token: &str, plain_token: Option<&str>) -> Option<Value> {
    let token = plain_token?;
    if token.is_empty()
        || token.len() > 256
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(json!({
        "plainToken": token,
        "encryptedToken": hmac_sha256_hex(secret_token, token),
    }))
}

/// Reads `payload.user_id` from a Zoom `app_deauthorized` event when `client_id`
/// matches this server's Zoom app.
pub fn read_zoom_deauthorization(body: &Value, expected_client_id: &str) -> Option<String> {
    if body.get("event").and_then(Value::as_str) != Some(ZOOM_DEAUTHORIZED_EVENT) {
        return None;
    }
    let payload = body.get("payload")?.as_object()?;
    let cid = payload.get("client_id").and_then(Value::as_str)?;
    if cid != expected_client_id {
        return None;
    }
    let user_id = payload.get("user_id").and_then(Value::as_str)?;
    (!user_id.is_empty()).then(|| user_id.to_string())
}

// ============================================================================
// Internal Parsing Helpers
// ============================================================================

fn insert_header(headers: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(val) = HeaderValue::from_str(value) {
        headers.insert(name, val);
    }
}

fn form_urlencoded_body(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

fn parse_token_response(
    json: &Value,
    now: DateTime<Utc>,
) -> Result<VideoCallOAuthTokens, ExchangeFailure> {
    parse_token_response_with_fallback(json, None, now)
}

fn parse_token_response_with_fallback(
    json: &Value,
    previous_refresh_token: Option<&str>,
    now: DateTime<Utc>,
) -> Result<VideoCallOAuthTokens, ExchangeFailure> {
    let access_token = json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ExchangeFailure::CouldNotFinish("OAuth response missing access_token.".to_string())
        })?
        .to_string();
    let refresh_token = json
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(previous_refresh_token)
        .ok_or_else(|| {
            ExchangeFailure::CouldNotFinish("OAuth response missing refresh_token.".to_string())
        })?
        .to_string();
    let expires_in = json
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&n| n > 0)
        .unwrap_or(3600);
    let scope = json
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    Ok(VideoCallOAuthTokens {
        access_token,
        access_token_expires_at: now + ChronoDuration::seconds(expires_in),
        refresh_token,
        scope,
        api_base_url: None,
    })
}

fn decode_id_token_claims(
    id_token: Option<&str>,
    expected_client_id: &str,
    provider_title: &str,
) -> Result<Map<String, Value>, ExchangeFailure> {
    let token = id_token.ok_or_else(|| {
        ExchangeFailure::CouldNotFinish(format!("{provider_title} returned no id_token."))
    })?;
    let payload_b64 = token.split('.').nth(1).ok_or_else(|| {
        ExchangeFailure::CouldNotFinish(format!("{provider_title} returned malformed id_token."))
    })?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .map_err(|_| {
            ExchangeFailure::CouldNotFinish(format!(
                "{provider_title} id_token payload could not be decoded."
            ))
        })?;
    let claims = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .ok_or_else(|| {
            ExchangeFailure::CouldNotFinish(format!(
                "{provider_title} id_token payload is not a JSON object."
            ))
        })?;

    // Verify `aud` matches this app's client_id (string or array containing client_id).
    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == expected_client_id,
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(expected_client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err(ExchangeFailure::CouldNotFinish(format!(
            "{provider_title} id_token audience does not match this server's client_id."
        )));
    }
    Ok(claims)
}

fn resolve_zoom_api_base(api_url: Option<&str>, default_base: &str) -> String {
    let Some(raw) = api_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_base.to_string();
    };
    let Ok(parsed) = Url::parse(raw) else {
        return default_base.to_string();
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if parsed.scheme() == "https"
        && (host == "api.zoom.us"
            || host.ends_with(".zoom.us")
            || host == "api.zoomgov.com"
            || host.ends_with(".zoomgov.com"))
    {
        format!("https://{host}/v2")
    } else {
        default_base.to_string()
    }
}
