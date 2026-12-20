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

mod handlers;
mod provider;
mod token_store;

pub use handlers::*;
pub use provider::*;
pub use token_store::*;

use crate::oauth_state::{ConnectProvider, WorkspaceOAuthFlow};
use ou_config::{js, EnvSource};
use ou_http_kit::ssrf::SsrfPolicy;
use std::time::Duration;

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

pub(super) const DEFAULT_ZOOM_AUTHORIZE_URL: &str = "https://zoom.us/oauth/authorize";
pub(super) const DEFAULT_ZOOM_TOKEN_URL: &str = "https://zoom.us/oauth/token";
pub(super) const DEFAULT_ZOOM_REVOKE_URL: &str = "https://zoom.us/oauth/revoke";
pub(super) const DEFAULT_ZOOM_API_BASE_URL: &str = "https://api.zoom.us/v2";
pub(super) const DEFAULT_GOOGLE_AUTHORIZE_URL: &str =
    "https://accounts.google.com/o/oauth2/v2/auth";
pub(super) const DEFAULT_GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub(super) const DEFAULT_GOOGLE_REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
pub(super) const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const ACCESS_TOKEN_REFRESH_MARGIN_SECS: i64 = 120;
pub(super) const REVOKE_ACCESS_TOKEN_MARGIN_SECS: i64 = 60;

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

pub(super) fn resolve_microsoft_cloud_hosts(raw: Option<&str>) -> (String, String, Option<String>) {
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
