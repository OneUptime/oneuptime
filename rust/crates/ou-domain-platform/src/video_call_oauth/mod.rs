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
use ou_notifications::teams::{MicrosoftTeamsCloud, TeamsError};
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

/// Where people sign in and Microsoft Graph is, in the cloud that `setting`, the value of
/// `MICROSOFT_TEAMS_CLOUD`, names; and what is wrong with it, if it names none.
pub(super) fn resolve_microsoft_cloud_hosts(
    setting: Option<&str>,
) -> (String, String, Option<String>) {
    let (cloud, unknown_cloud) = MicrosoftTeamsCloud::of_setting(setting);
    let hosts = cloud.hosts();
    (
        hosts.sign_in_origin.to_string(),
        hosts.graph_origin.to_string(),
        unknown_cloud.map(|value| TeamsError::InvalidCloud(value).to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth_state::ConnectCallbackError;
    use crate::state::{OAuthProvider, PlatformConfig, PlatformDomainState};
    use crate::PlatformError;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::routing::{any, get, post};
    use axum::{Json, Router};
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    use chrono::Utc;
    use ou_http_kit::ssrf::AllowlistEntry;
    use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::future::IntoFuture as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn fake_jwt(payload: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let body = URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes());
        format!("{header}.{body}.sig")
    }

    fn loopback_ssrf() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        }
    }

    #[test]
    fn config_env_parsing_cloud_hosts_and_webhook_and_token_helpers() {
        // Provider kind parsing & messages.
        assert_eq!(VideoCallOAuthProviderKind::from_slug("unknown"), None);
        assert_eq!(
            VideoCallOAuthProviderKind::from_db_value("Google Meet"),
            Some(VideoCallOAuthProviderKind::GoogleMeet)
        );
        assert_eq!(
            VideoCallOAuthProviderKind::from_db_value("Microsoft Teams"),
            Some(VideoCallOAuthProviderKind::MicrosoftTeams)
        );
        assert_eq!(VideoCallOAuthProviderKind::from_db_value("Webex"), None);

        // Cloud host resolution for all supported clouds + invalid cloud error.
        assert_eq!(resolve_microsoft_cloud_hosts(None).2, None);
        assert_eq!(resolve_microsoft_cloud_hosts(Some("  ")).2, None);
        assert_eq!(resolve_microsoft_cloud_hosts(Some("gcc")).2, None);
        assert_eq!(
            resolve_microsoft_cloud_hosts(Some("gcc-high")).1,
            "https://graph.microsoft.us"
        );
        assert_eq!(
            resolve_microsoft_cloud_hosts(Some("dod")).1,
            "https://dod-graph.microsoft.us"
        );
        // The bot's names for them are taken here too.
        assert_eq!(
            resolve_microsoft_cloud_hosts(Some("GCC_HIGH")).1,
            "https://graph.microsoft.us"
        );
        assert_eq!(
            resolve_microsoft_cloud_hosts(Some(" mars ")).2.as_deref(),
            Some("MICROSOFT_TEAMS_CLOUD is \"mars\", which names no Microsoft cloud. Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.")
        );

        // Env parsing for all three providers + Zoom webhook creds.
        let env = EnvSource::from_pairs([
            ("ZOOM_APP_CLIENT_ID", " z-id "),
            ("ZOOM_APP_CLIENT_SECRET", "z-sec"),
            ("ZOOM_APP_WEBHOOK_SECRET_TOKEN", "z-wh"),
            ("GOOGLE_MEET_APP_CLIENT_ID", "g-id"),
            ("GOOGLE_MEET_APP_CLIENT_SECRET", "g-sec"),
            ("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID", "m-id"),
            ("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET", "m-sec"),
            ("MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID", "tenant-123"),
            ("MICROSOFT_TEAMS_CLOUD", "gcc-high"),
        ]);
        let cfg = VideoCallOAuthConfig::from_env(&env);
        assert_eq!(
            cfg.zoom.as_ref().map(|c| c.client_id.as_str()),
            Some("z-id")
        );
        assert_eq!(
            cfg.google_meet.as_ref().map(|c| c.client_id.as_str()),
            Some("g-id")
        );
        assert_eq!(
            cfg.microsoft_teams
                .as_ref()
                .and_then(|c| c.tenant_id.as_deref()),
            Some("tenant-123")
        );
        assert_eq!(cfg.zoom_events_credentials(), Some((" z-id ", "z-wh")));
        let live_from_env = LiveVideoCallOAuthProvider::from_env(&env);
        assert_eq!(
            live_from_env.microsoft_sign_in_authority(
                live_from_env
                    .config
                    .microsoft_teams
                    .as_ref()
                    .unwrap_or(&VideoCallAppCredentials {
                        client_id: String::new(),
                        client_secret: String::new(),
                        tenant_id: None,
                    })
            ),
            "https://login.microsoftonline.us/tenant-123"
        );

        // Zoom signature & URL validation & deauth helpers.
        let now = Utc::now();
        let ts_secs = now.timestamp().to_string();
        let ts_ms = (now.timestamp() * 1000).to_string();
        let sig_secs = sign_zoom_event("wh-sec", &ts_secs, "{}");
        let sig_ms = sign_zoom_event("wh-sec", &ts_ms, "{}");
        assert!(is_signed_by_zoom(
            "wh-sec",
            Some(&ts_secs),
            Some(&sig_secs),
            "{}",
            now
        ));
        assert!(is_signed_by_zoom(
            "wh-sec",
            Some(&ts_ms),
            Some(&sig_ms),
            "{}",
            now
        ));
        assert!(!is_signed_by_zoom(
            "wh-sec",
            None,
            Some(&sig_secs),
            "{}",
            now
        ));
        assert!(!is_signed_by_zoom(
            "",
            Some(&ts_secs),
            Some(&sig_secs),
            "{}",
            now
        ));
        assert!(!is_signed_by_zoom(
            "wh-sec",
            Some("not-digits"),
            Some(&sig_secs),
            "{}",
            now
        ));
        assert!(!is_signed_by_zoom(
            "wh-sec",
            Some("12345678901234567"),
            Some(&sig_secs),
            "{}",
            now
        ));
        let stale = (now.timestamp() - ZOOM_EVENT_MAX_AGE_IN_SECONDS - 60).to_string();
        let stale_sig = sign_zoom_event("wh-sec", &stale, "{}");
        assert!(!is_signed_by_zoom(
            "wh-sec",
            Some(&stale),
            Some(&stale_sig),
            "{}",
            now
        ));

        assert!(zoom_url_validation_answer("s", None).is_none());
        assert!(zoom_url_validation_answer("s", Some("")).is_none());
        assert!(zoom_url_validation_answer("s", Some("bad token!")).is_none());
        assert!(zoom_url_validation_answer("s", Some(&"a".repeat(257))).is_none());
        assert!(zoom_url_validation_answer("s", Some("valid_Token-1")).is_some());

        assert!(read_zoom_deauthorization(&json!({"event": "other"}), "cid").is_none());
        assert!(read_zoom_deauthorization(
            &json!({"event": ZOOM_DEAUTHORIZED_EVENT, "payload": {"client_id": "wrong", "user_id": "u1"}}),
            "cid"
        )
        .is_none());
        assert_eq!(
            read_zoom_deauthorization(
                &json!({"event": ZOOM_DEAUTHORIZED_EVENT, "payload": {"client_id": "cid", "user_id": "u1"}}),
                "cid"
            ),
            Some("u1".to_string())
        );

        // Token response parsing & ID token claims & Zoom API base validation.
        assert!(parse_token_response(&json!({}), now).is_err());
        assert!(parse_token_response(&json!({"access_token": "at"}), now).is_err());
        let with_fb = parse_token_response_with_fallback(
            &json!({"access_token": "at", "expires_in": -5}),
            Some("prev-rt"),
            now,
        );
        assert!(with_fb.is_ok());

        assert!(decode_id_token_claims(None, "cid", "G").is_err());
        assert!(decode_id_token_claims(Some("no-dots"), "cid", "G").is_err());
        assert!(decode_id_token_claims(Some("a.***notb64***.c"), "cid", "G").is_err());
        let arr_jwt = fake_jwt(&json!(["not-object"]));
        assert!(decode_id_token_claims(Some(&arr_jwt), "cid", "G").is_err());
        let aud_arr_jwt = fake_jwt(&json!({"aud": ["other", "cid"], "sub": "s1"}));
        assert!(decode_id_token_claims(Some(&aud_arr_jwt), "cid", "G").is_ok());
        let bad_aud_jwt = fake_jwt(&json!({"aud": 123, "sub": "s1"}));
        assert!(decode_id_token_claims(Some(&bad_aud_jwt), "cid", "G").is_err());

        assert_eq!(resolve_zoom_api_base(None, "https://def"), "https://def");
        assert_eq!(
            resolve_zoom_api_base(Some("not-a-url"), "https://def"),
            "https://def"
        );
        assert_eq!(
            resolve_zoom_api_base(Some("https://us02.zoom.us/foo"), "https://def"),
            "https://us02.zoom.us/v2"
        );
        assert_eq!(
            resolve_zoom_api_base(Some("https://api.zoomgov.com"), "https://def"),
            "https://api.zoomgov.com/v2"
        );
        assert_eq!(
            resolve_zoom_api_base(Some("http://api.zoom.us"), "https://def"),
            "https://def"
        );
        assert_eq!(
            resolve_zoom_api_base(Some("https://evil.example.com"), "https://def"),
            "https://def"
        );
    }

    /// What a provider's three requests come to when it is at `url`: the one for tokens, the one
    /// for who signed in, and the one that takes a sign-in back.
    async fn asked_at(url: &str, ssrf_policy: SsrfPolicy) -> [Result<Value, String>; 3] {
        let provider = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig {
            ssrf_policy,
            ..VideoCallOAuthConfig::default()
        });
        let tokens = provider.post_json(url, HeaderMap::new(), String::new());
        let tokens = tokens.await.map_err(|failure| format!("{failure:?}"));
        let person = provider.get_json(url, HeaderMap::new());
        let person = person.await.map_err(|failure| format!("{failure:?}"));
        let taken_back = provider.post_allow_empty(url, HeaderMap::new(), String::new());
        [tokens, person, taken_back.await.map(|()| Value::Null)]
    }

    /// #17553: a provider is asked through the outbound proxy the environment names, and directly
    /// when it is in `NO_PROXY`. The test runs itself again as a child process behind such a proxy.
    #[tokio::test]
    async fn a_provider_is_asked_through_the_proxy() -> Result<(), TestError> {
        if is_behind_a_proxy() {
            // An address on the internet. The test's proxy opens no connection to it.
            let refused = "HTTP request failed: The outbound proxy did not open a connection to 93.184.216.34:443: it answered 502 Bad Gateway. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host.";
            for said in asked_at("https://93.184.216.34", SsrfPolicy::default()).await {
                let said = said.err().ok_or("the proxy let it through")?;
                assert!(said.contains(refused), "{said}");
            }

            let person = json!({ "id": "user-1" });
            let answer = person.clone();
            let app = Router::new().fallback(any(|| async move { Json(answer) }));
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let near = format!("http://{}", listener.local_addr()?);
            tokio::spawn(axum::serve(listener, app).into_future());
            assert_eq!(
                asked_at(&near, loopback_ssrf()).await,
                [Ok(person.clone()), Ok(person), Ok(Value::Null)]
            );

            // Refused before anybody is asked, as without a proxy.
            let private = asked_at("https://10.0.0.5", SsrfPolicy::default()).await;
            assert!(private.iter().all(Result::is_err), "{private:?}");
            return Ok(());
        }
        let test = "video_call_oauth::tests::a_provider_is_asked_through_the_proxy";
        let asked = run_behind_a_proxy(test, "127.0.0.1").await?;
        assert_eq!(asked, ["CONNECT 93.184.216.34:443"; 3]);
        Ok(())
    }

    #[tokio::test]
    async fn a_new_sign_in_waits_for_others_of_its_account_and_is_what_stays() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let [project, user] = [Uuid::new_v4(), Uuid::new_v4()];
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', 'acme')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, 'host@example.com', 'Host', 'host')"#,
        )
        .bind(user)
        .execute(&pool)
        .await?;

        // Zoom takes a while to answer a refresh, and says when it was asked for one.
        let is_refreshing = Arc::new(Notify::new());
        let asked = Arc::clone(&is_refreshing);
        let zoom = Router::new().fallback(any(move || {
            let asked = Arc::clone(&asked);
            async move {
                asked.notify_one();
                tokio::time::sleep(Duration::from_millis(600)).await;
                Json(json!({
                    "access_token": "refreshed",
                    "refresh_token": "refreshed",
                    "expires_in": 3600,
                }))
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let zoom_token_url = format!("http://{}/token", listener.local_addr()?);
        tokio::spawn(axum::serve(listener, zoom).into_future());

        let base = PlatformDomainState::in_memory();
        let state = PlatformDomainState {
            store: Arc::new(crate::pg_store::PgPlatformStore::new(
                pool.clone(),
                &base.config,
            )),
            ..base
        };
        let record = crate::oauth_state::WorkspaceOAuthStateRecord {
            flow: WorkspaceOAuthFlow::VideoCallZoomConnect,
            project_id: project.to_string(),
            user_id: user.to_string(),
            start_page: crate::oauth_state::ConnectStartPage::ProjectSettings,
            browser_binding_hash: String::new(),
            expires_at: None,
            expires_at_ms: None,
            tenant_id: None,
            oidc_nonce: None,
            payload: None,
        };
        let sign_in = async |token: &str| {
            let grant = VideoCallOAuthGrant {
                tokens: VideoCallOAuthTokens {
                    access_token: token.to_owned(),
                    refresh_token: token.to_owned(),
                    access_token_expires_at: state.config.now() + chrono::Duration::hours(1),
                    scope: None,
                    api_base_url: None,
                },
                account: VideoCallOAuthAccount {
                    external_user_id: "host-1".to_owned(),
                    external_account_id: None,
                    label: "host@example.com".to_owned(),
                },
            };
            let zoom = VideoCallOAuthProviderKind::Zoom;
            connect_with_sign_in(&state, &record, zoom, &grant, None).await
        };

        // Two people sign in to the same account at once: it is one connection.
        let (connection, other) = tokio::join!(sign_in("one"), sign_in("other"));
        let connection = connection?;
        assert_eq!(other?, connection);

        // Somebody signs in while the sign-in before is refreshed.
        let sign_ins = VideoCallOAuthTokenStore::new(
            LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig {
                zoom: Some(VideoCallAppCredentials {
                    client_id: "zoom-client".to_owned(),
                    client_secret: "zoom-secret".to_owned(),
                    tenant_id: None,
                }),
                zoom_token_url,
                ssrf_policy: loopback_ssrf(),
                ..VideoCallOAuthConfig::default()
            }),
            state.config.encryption_secret.clone(),
            None,
        );
        let in_a_month = state.config.now() + chrono::Duration::days(30);
        let (refreshed, signed_in) =
            tokio::join!(sign_ins.keep_sign_ins_alive(&pool, 7, in_a_month), async {
                is_refreshing.notified().await;
                sign_in("new").await
            });
        assert_eq!((refreshed?, signed_in?), (1, connection));
        let secrets: String = sqlx::query_scalar(r#"SELECT "secrets" FROM "VideoCallConnection""#)
            .fetch_one(&pool)
            .await?;
        let secrets = ou_crypto::decrypt(&secrets, &state.config.encryption_secret)?;
        let secrets: Value = serde_json::from_str(&secrets)?;
        assert_eq!(secrets["refreshToken"], "new");
        Ok(())
    }

    #[tokio::test]
    async fn provider_exchange_refresh_revoke_and_oauth_trait_paths() -> TestResult {
        let revokes = Arc::new(AtomicUsize::new(0));
        let revokes_clone = revokes.clone();

        let app = Router::new()
            .route(
                "/zoom/token",
                post(|body: String| async move {
                    if body.contains("code=no-scope") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "z-at",
                                "refresh_token": "z-rt",
                                "expires_in": 3600,
                                "scope": "user:read"
                            })),
                        );
                    }
                    if body.contains("code=http-500") {
                        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({})));
                    }
                    if body.contains("code=bad-user") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "z-at-bad-user",
                                "refresh_token": "z-rt",
                                "expires_in": 3600,
                                "scope": "meeting:write:meeting"
                            })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "z-at-ok",
                            "refresh_token": "z-rt-new",
                            "expires_in": 3600,
                            "scope": "meeting:write:meeting"
                        })),
                    )
                }),
            )
            .route(
                "/zoom/v2/users/me",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("z-at-bad-user") {
                        return (StatusCode::OK, Json(json!({"email": "no-id@z.test"})));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({"id": "zu-1", "email": "ada@z.test", "account_id": "za-1"})),
                    )
                }),
            )
            .route(
                "/zoom/revoke",
                post(move |body: String| {
                    let c = revokes_clone.clone();
                    async move {
                        if body.contains("fail-revoke") {
                            return StatusCode::BAD_GATEWAY;
                        }
                        c.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/google/token",
                post(|body: String| async move {
                    if body.contains("code=no-scope") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "g-at",
                                "refresh_token": "g-rt",
                                "scope": "openid email"
                            })),
                        );
                    }
                    if body.contains("code=no-sub") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "g-at",
                                "refresh_token": "g-rt",
                                "scope": GOOGLE_MEET_SCOPE,
                                "id_token": fake_jwt(&json!({"aud": "g-cid"}))
                            })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "g-at-ok",
                            "refresh_token": "g-rt-ok",
                            "scope": GOOGLE_MEET_SCOPE,
                            "id_token": fake_jwt(&json!({"aud": "g-cid", "sub": "gsub-1", "email": "g@ex.test", "hd": "ex.test"}))
                        })),
                    )
                }),
            )
            .route(
                "/google/revoke",
                post(move |body: String| {
                    let c = revokes.clone();
                    async move {
                        if body.contains("bad-tok") {
                            return StatusCode::BAD_REQUEST;
                        }
                        c.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/organizations/oauth2/v2.0/token",
                post(|body: String| async move {
                    let tid = Uuid::new_v4().to_string();
                    if body.contains("code=consumer") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "m-at",
                                "refresh_token": "m-rt",
                                "scope": MICROSOFT_TEAMS_MEETING_PERMISSION,
                                "id_token": fake_jwt(&json!({"aud": "m-cid", "tid": MICROSOFT_CONSUMER_TENANT_ID, "oid": "oid-1"}))
                            })),
                        );
                    }
                    if body.contains("code=no-scope") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "m-at",
                                "refresh_token": "m-rt",
                                "scope": "openid profile",
                                "id_token": fake_jwt(&json!({"aud": "m-cid", "tid": tid, "oid": "oid-1"}))
                            })),
                        );
                    }
                    if body.contains("code=bad-tid") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "m-at",
                                "refresh_token": "m-rt",
                                "scope": MICROSOFT_TEAMS_MEETING_PERMISSION,
                                "id_token": fake_jwt(&json!({"aud": "m-cid", "tid": "not-uuid", "oid": "oid-1"}))
                            })),
                        );
                    }
                    if body.contains("code=no-oid") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "m-at",
                                "refresh_token": "m-rt",
                                "scope": MICROSOFT_TEAMS_MEETING_PERMISSION,
                                "id_token": fake_jwt(&json!({"aud": "m-cid", "tid": tid}))
                            })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "m-at-ok",
                            "refresh_token": "m-rt-ok",
                            "scope": format!("https://graph.microsoft.com/{MICROSOFT_TEAMS_MEETING_PERMISSION}"),
                            "id_token": fake_jwt(&json!({"aud": "m-cid", "tid": tid, "oid": "oid-ok", "upn": "u@corp.test"}))
                        })),
                    )
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cfg = VideoCallOAuthConfig {
            zoom: Some(VideoCallAppCredentials {
                client_id: "z-cid".to_string(),
                client_secret: "z-sec".to_string(),
                tenant_id: None,
            }),
            zoom_events_client_id: Some("z-cid".to_string()),
            zoom_webhook_secret_token: Some("z-wh".to_string()),
            google_meet: Some(VideoCallAppCredentials {
                client_id: "g-cid".to_string(),
                client_secret: "g-sec".to_string(),
                tenant_id: None,
            }),
            microsoft_teams: Some(VideoCallAppCredentials {
                client_id: "m-cid".to_string(),
                client_secret: "m-sec".to_string(),
                tenant_id: None,
            }),
            zoom_authorize_url: format!("{base}/zoom/authorize"),
            zoom_token_url: format!("{base}/zoom/token"),
            zoom_revoke_url: format!("{base}/zoom/revoke"),
            zoom_api_base_url: format!("{base}/zoom/v2"),
            google_authorize_url: format!("{base}/google/authorize"),
            google_token_url: format!("{base}/google/token"),
            google_revoke_url: format!("{base}/google/revoke"),
            microsoft_sign_in_origin: base.clone(),
            microsoft_graph_origin: base.clone(),
            microsoft_cloud_error: None,
            ssrf_policy: loopback_ssrf(),
        };
        let live = LiveVideoCallOAuthProvider::new(cfg.clone());
        let platform = PlatformConfig::default();
        let now = Utc::now();

        // Authorization URLs including Teams with record_and_transcribe = true and error paths.
        let teams_rec_url = live.build_authorization_url(
            &platform,
            VideoCallOAuthProviderKind::MicrosoftTeams,
            "st-1",
            true,
        )?;
        assert!(teams_rec_url.contains("OnlineMeetingTranscript.Read.All"));
        assert!(live
            .build_authorization_url(&platform, VideoCallOAuthProviderKind::Zoom, "st-1", false)
            .is_ok());
        assert!(live
            .build_authorization_url(
                &platform,
                VideoCallOAuthProviderKind::GoogleMeet,
                "st-1",
                false
            )
            .is_ok());

        let mut bad_cloud = cfg.clone();
        bad_cloud.microsoft_cloud_error = Some("bad cloud".to_string());
        let bad_live = LiveVideoCallOAuthProvider::new(bad_cloud);
        assert!(bad_live
            .build_authorization_url(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "st",
                false
            )
            .is_err());
        assert!(bad_live
            .exchange_code(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "c",
                false
            )
            .await
            .is_err());
        assert!(bad_live
            .refresh_tokens(VideoCallOAuthProviderKind::MicrosoftTeams, "rt", None, now)
            .await
            .is_err());

        // Exchange code success + failure modes across Zoom, Google Meet, and Microsoft Teams.
        assert!(live
            .exchange_code(&platform, VideoCallOAuthProviderKind::Zoom, "ok", false)
            .await
            .is_ok());
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::Zoom,
                "no-scope",
                false
            )
            .await,
            Err(ExchangeFailure::PermissionNotGranted)
        ));
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::Zoom,
                "bad-user",
                false
            )
            .await,
            Err(ExchangeFailure::CouldNotFinish(_))
        ));
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::Zoom,
                "http-500",
                false
            )
            .await,
            Err(ExchangeFailure::CouldNotFinish(_))
        ));

        assert!(live
            .exchange_code(
                &platform,
                VideoCallOAuthProviderKind::GoogleMeet,
                "ok",
                false
            )
            .await
            .is_ok());
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::GoogleMeet,
                "no-scope",
                false
            )
            .await,
            Err(ExchangeFailure::PermissionNotGranted)
        ));
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::GoogleMeet,
                "no-sub",
                false
            )
            .await,
            Err(ExchangeFailure::CouldNotFinish(_))
        ));

        let ms_ok = live
            .exchange_code(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "ok",
                false,
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(ms_ok.account.label, "u@corp.test");
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "consumer",
                false
            )
            .await,
            Err(ExchangeFailure::WorkAccountRequired)
        ));
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "no-scope",
                false
            )
            .await,
            Err(ExchangeFailure::PermissionNotGranted)
        ));
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "bad-tid",
                false
            )
            .await,
            Err(ExchangeFailure::CouldNotFinish(_))
        ));
        assert!(matches!(
            live.exchange_code(
                &platform,
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "no-oid",
                false
            )
            .await,
            Err(ExchangeFailure::CouldNotFinish(_))
        ));

        // Refresh tokens across all 3 providers.
        assert!(live
            .refresh_tokens(VideoCallOAuthProviderKind::Zoom, "rt", None, now)
            .await
            .is_ok());
        assert!(live
            .refresh_tokens(VideoCallOAuthProviderKind::GoogleMeet, "rt", None, now)
            .await
            .is_ok());
        assert!(live
            .refresh_tokens(
                VideoCallOAuthProviderKind::MicrosoftTeams,
                "rt",
                Some("custom-scope"),
                now
            )
            .await
            .is_ok());

        // Revoke tokens across all 3 providers (fresh access token, expired -> refresh-then-revoke, errors).
        assert!(live
            .revoke_tokens(VideoCallOAuthProviderKind::MicrosoftTeams, &json!({}), now)
            .await
            .is_ok());
        assert!(live
            .revoke_tokens(
                VideoCallOAuthProviderKind::GoogleMeet,
                &json!({"accessToken": "g-at"}),
                now
            )
            .await
            .is_ok());
        assert!(live
            .revoke_tokens(VideoCallOAuthProviderKind::GoogleMeet, &json!({}), now)
            .await
            .is_err());
        assert!(live
            .revoke_tokens(
                VideoCallOAuthProviderKind::GoogleMeet,
                &json!({"refreshToken": "bad-tok"}),
                now
            )
            .await
            .is_err());
        let future_exp = (now + chrono::Duration::minutes(30)).to_rfc3339();
        assert!(live
            .revoke_tokens(
                VideoCallOAuthProviderKind::Zoom,
                &json!({"accessToken": "fresh-at", "accessTokenExpiresAt": future_exp}),
                now
            )
            .await
            .is_ok());
        assert!(live
            .revoke_tokens(
                VideoCallOAuthProviderKind::Zoom,
                &json!({"refreshToken": "expired-triggers-refresh"}),
                now
            )
            .await
            .is_ok());
        assert!(live
            .revoke_tokens(VideoCallOAuthProviderKind::Zoom, &json!({}), now)
            .await
            .is_err());

        // OAuthProvider trait methods.
        assert!(live.as_video_call_oauth().is_some());
        assert!(live.authorize_url("zoom", "st").await.is_ok());
        assert!(live.authorize_url("unknown", "st").await.is_err());
        assert!(live.handle_callback("zoom", "c", None).await.is_ok());
        assert!(live.handle_callback("unknown", "c", None).await.is_err());
        assert!(live
            .handle_webhook_event(
                "zoom",
                &json!({"event": ZOOM_URL_VALIDATION_EVENT, "payload": {"plainToken": "tok-1"}})
            )
            .await
            .is_ok());
        assert!(live
            .handle_webhook_event(
                "zoom",
                &json!({"event": ZOOM_URL_VALIDATION_EVENT, "payload": {}})
            )
            .await
            .is_err());
        assert!(live
            .handle_webhook_event("zoom", &json!({"event": "meeting.ended"}))
            .await
            .is_ok());

        let unconfigured = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig::default());
        assert!(unconfigured
            .handle_callback("zoom", "c", None)
            .await
            .is_err());
        assert!(unconfigured
            .handle_webhook_event("zoom", &json!({}))
            .await
            .is_err());

        // Handler error paths without PG: unknown provider, missing code, provider error,
        // unconfigured provider, ExchangeFailure variants, zoom events unconfigured & bad sig.
        let state = Arc::new(PlatformDomainState::in_memory());
        let anon_hdrs =
            crate::connect_callback::tests::anonymous_request_headers(Arc::clone(&state)).await?;
        assert!(
            handle_authorize_url(&state, &live, &anon_hdrs, "bogus", &HashMap::new())
                .await
                .is_err()
        );
        assert!(
            handle_callback(&state, &live, &HeaderMap::new(), "bogus", &HashMap::new())
                .await
                .is_err()
        );
        assert!(!is_recording_incident_calls(&state, "not-a-uuid").await);

        let mint_cb = |provider_flow: WorkspaceOAuthFlow,
                       payload: Option<serde_json::Map<String, Value>>| {
            let state_c = Arc::clone(&state);
            async move {
                let created = crate::oauth_state::create_oauth_state(
                    state_c.oauth_state_cache.as_ref(),
                    &state_c.config,
                    &HeaderMap::new(),
                    provider_flow,
                    &Uuid::new_v4().to_string(),
                    &Uuid::new_v4().to_string(),
                    crate::oauth_state::ConnectStartPage::ProjectSettings,
                    false,
                    payload,
                )
                .await
                .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
                let cookie_val = created
                    .set_cookie
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let mut hdrs = HeaderMap::new();
                hdrs.insert(
                    axum::http::header::COOKIE,
                    HeaderValue::from_str(&cookie_val)?,
                );
                Ok::<(String, HeaderMap), Box<dyn std::error::Error>>((created.state, hdrs))
            }
        };

        // Provider-reported error in query -> error=cancelled.
        let (st_tok, hdrs) = mint_cb(WorkspaceOAuthFlow::VideoCallZoomConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        q.insert("error".to_string(), "access_denied".to_string());
        let resp = handle_callback(&state, &live, &hdrs, "zoom", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=cancelled"));

        // Unconfigured provider -> error=not-configured.
        let (st_tok, hdrs) = mint_cb(WorkspaceOAuthFlow::VideoCallZoomConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        q.insert("code".to_string(), "c".to_string());
        let resp = handle_callback(&state, &unconfigured, &hdrs, "zoom", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=not-configured"));

        // Missing code -> error=could-not-finish.
        let (st_tok, hdrs) = mint_cb(WorkspaceOAuthFlow::VideoCallZoomConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        let resp = handle_callback(&state, &live, &hdrs, "zoom", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=could-not-finish"));

        // ExchangeFailure variants through handle_callback:
        // Zoom missing required scope -> PermissionNotGranted.
        let (st_tok, hdrs) = mint_cb(WorkspaceOAuthFlow::VideoCallZoomConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        q.insert("code".to_string(), "no-scope".to_string());
        let resp = handle_callback(&state, &live, &hdrs, "zoom", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=video-call-permission-not-granted"));

        // Teams consumer tenant -> WorkAccountRequired.
        let (st_tok, hdrs) =
            mint_cb(WorkspaceOAuthFlow::VideoCallMicrosoftTeamsConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        q.insert("code".to_string(), "consumer".to_string());
        let resp = handle_callback(&state, &live, &hdrs, "microsoft-teams", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=video-call-work-account-required"));

        // Google missing sub -> CouldNotFinish.
        let (st_tok, hdrs) = mint_cb(WorkspaceOAuthFlow::VideoCallGoogleMeetConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        q.insert("code".to_string(), "no-sub".to_string());
        let resp = handle_callback(&state, &live, &hdrs, "google-meet", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=could-not-finish"));

        // Valid Google exchange without PG -> connect_with_sign_in returns synthetic id -> connected=.
        let (st_tok, hdrs) = mint_cb(WorkspaceOAuthFlow::VideoCallGoogleMeetConnect, None).await?;
        let mut q = HashMap::new();
        q.insert("state".to_string(), st_tok);
        q.insert("code".to_string(), "ok".to_string());
        let resp = handle_callback(&state, &live, &hdrs, "google-meet", &q).await?;
        assert!(resp
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("connected="));

        // Zoom webhook unconfigured & bad signature & missing validation token.
        assert!(
            handle_zoom_events(&state, &unconfigured, &HeaderMap::new(), "{}".into())
                .await
                .is_err()
        );
        assert!(
            handle_zoom_events(&state, &live, &HeaderMap::new(), "{}".into())
                .await
                .is_err()
        );
        let mut bad_val_hdrs = HeaderMap::new();
        let body_bytes = json!({"event": ZOOM_URL_VALIDATION_EVENT, "payload": {}}).to_string();
        let ts_now = state.config.now().timestamp().to_string();
        let sig_now = sign_zoom_event("z-wh", &ts_now, &body_bytes);
        bad_val_hdrs.insert(ZOOM_TIMESTAMP_HEADER, HeaderValue::from_str(&ts_now)?);
        bad_val_hdrs.insert(ZOOM_SIGNATURE_HEADER, HeaderValue::from_str(&sig_now)?);
        assert!(
            handle_zoom_events(&state, &live, &bad_val_hdrs, body_bytes.into())
                .await
                .is_err()
        );
        // remove_sign_in without PG returns Ok(0).
        assert_eq!(
            remove_sign_in(&state, VideoCallOAuthProviderKind::Zoom, "acct-1", "gone").await?,
            0
        );
        assert_eq!(
            remove_sign_in(&state, VideoCallOAuthProviderKind::Zoom, "  ", "gone").await?,
            0
        );

        // Live PG test for revoke_sign_in_if_unused + find_unused_connection_name + remove_sign_in marking IncidentVideoCall.
        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let proj = Uuid::new_v4();
            let user = Uuid::new_v4();
            let state_id = Uuid::new_v4();
            let sev_id = Uuid::new_v4();
            let inc_id = Uuid::new_v4();
            let call_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "recordAndTranscribeIncidentCalls") VALUES ($1, 1, 'VC', $2, true)"#,
            )
            .bind(proj)
            .bind(format!("vc-{}", proj.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, 'U', $3)"#,
            )
            .bind(user)
            .bind(format!("vc-{}@ex.test", user.simple()))
            .bind(format!("vc-{}", user.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Open', 'open', '#000', 1)"#,
            )
            .bind(state_id)
            .bind(proj)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'S1', 's1', '#f00', 1)"#,
            )
            .bind(sev_id)
            .bind(proj)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber") VALUES ($1, 1, $2, 'T', $3, $4, $5, 1)"#,
            )
            .bind(inc_id)
            .bind(proj)
            .bind(format!("inc-{}", inc_id.simple()))
            .bind(state_id)
            .bind(sev_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider", "joinUrl", "transcriptSignInAccountId") VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/j/1', 'acct-z1')"#,
            )
            .bind(call_id)
            .bind(proj)
            .bind(inc_id)
            .execute(&pool)
            .await?;
            let conn_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccountId", "secrets") VALUES ($1, 1, $2, 'Zoom', 'Zoom', 'OAuth', 'acct-z1', '{}')"#,
            )
            .bind(conn_id)
            .bind(proj)
            .execute(&pool)
            .await?;

            let base_state = PlatformDomainState::in_memory();
            let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base_state.config);
            let pg_state = PlatformDomainState {
                store: Arc::new(pg_store),
                ..base_state
            };
            assert!(is_recording_incident_calls(&pg_state, &proj.to_string()).await);
            assert!(!is_recording_incident_calls(&pg_state, "not-a-uuid").await);
            assert_eq!(
                find_unused_connection_name(&pool, proj, "Zoom").await?,
                "Zoom 2"
            );
            assert!(
                !revoke_sign_in_if_unused(
                    &pool,
                    &live,
                    VideoCallOAuthProviderKind::Zoom,
                    "",
                    &json!({}),
                    now
                )
                .await?
            );
            assert!(
                !revoke_sign_in_if_unused(
                    &pool,
                    &live,
                    VideoCallOAuthProviderKind::Zoom,
                    "acct-z1",
                    &json!({"accessToken": "fresh-at", "accessTokenExpiresAt": future_exp}),
                    now
                )
                .await?
            );

            // Zoom app_deauthorized webhook removes sign-in & marks IncidentVideoCall.
            let deauth_body = json!({
                "event": ZOOM_DEAUTHORIZED_EVENT,
                "payload": { "client_id": "z-cid", "user_id": "acct-z1" }
            })
            .to_string();
            let deauth_ts = pg_state.config.now().timestamp().to_string();
            let deauth_sig = sign_zoom_event("z-wh", &deauth_ts, &deauth_body);
            let mut deauth_hdrs = HeaderMap::new();
            deauth_hdrs.insert(ZOOM_TIMESTAMP_HEADER, HeaderValue::from_str(&deauth_ts)?);
            deauth_hdrs.insert(ZOOM_SIGNATURE_HEADER, HeaderValue::from_str(&deauth_sig)?);
            let deauth_resp =
                handle_zoom_events(&pg_state, &live, &deauth_hdrs, deauth_body.into()).await?;
            assert_eq!(deauth_resp.status(), StatusCode::OK);

            assert!(
                revoke_sign_in_if_unused(
                    &pool,
                    &live,
                    VideoCallOAuthProviderKind::Zoom,
                    "acct-z1",
                    &json!({"accessToken": "fresh-at", "accessTokenExpiresAt": future_exp}),
                    now
                )
                .await?
            );

            // assert_may_finish branches with live PG: invalid UUID, missing user, blocked user,
            // master admin existing & missing project, non-member.
            let make_rec = |p: String, u: String| crate::oauth_state::WorkspaceOAuthStateRecord {
                flow: WorkspaceOAuthFlow::VideoCallZoomConnect,
                project_id: p,
                user_id: u,
                start_page: crate::oauth_state::ConnectStartPage::ProjectSettings,
                browser_binding_hash: String::new(),
                expires_at: None,
                expires_at_ms: None,
                tenant_id: None,
                oidc_nonce: None,
                payload: None,
            };
            assert_eq!(
                assert_may_finish(&pg_state, &make_rec("bad".into(), user.to_string()), false)
                    .await,
                Err(ConnectCallbackError::NoPermission)
            );
            assert_eq!(
                assert_may_finish(
                    &pg_state,
                    &make_rec(proj.to_string(), Uuid::new_v4().to_string()),
                    false
                )
                .await,
                Err(ConnectCallbackError::NoPermission)
            );
            // Non-member user -> NoPermission.
            assert_eq!(
                assert_may_finish(
                    &pg_state,
                    &make_rec(proj.to_string(), user.to_string()),
                    false
                )
                .await,
                Err(ConnectCallbackError::NoPermission)
            );
            // Blocked user -> NoPermission.
            sqlx::query(r#"UPDATE "User" SET "isBlocked" = true WHERE "_id" = $1"#)
                .bind(user)
                .execute(&pool)
                .await?;
            assert_eq!(
                assert_may_finish(
                    &pg_state,
                    &make_rec(proj.to_string(), user.to_string()),
                    false
                )
                .await,
                Err(ConnectCallbackError::NoPermission)
            );
            // Master admin -> Ok for existing project, NoPermission for missing project.
            sqlx::query(
                r#"UPDATE "User" SET "isBlocked" = false, "isMasterAdmin" = true WHERE "_id" = $1"#,
            )
            .bind(user)
            .execute(&pool)
            .await?;
            assert!(assert_may_finish(
                &pg_state,
                &make_rec(proj.to_string(), user.to_string()),
                false
            )
            .await
            .is_ok());
            assert_eq!(
                assert_may_finish(
                    &pg_state,
                    &make_rec(Uuid::new_v4().to_string(), user.to_string()),
                    false
                )
                .await,
                Err(ConnectCallbackError::NoPermission)
            );

            // connect_with_sign_in error branches: invalid UUIDs, reconnect missing & wrong provider.
            let sample_grant = VideoCallOAuthGrant {
                tokens: VideoCallOAuthTokens {
                    access_token: "at".into(),
                    refresh_token: "rt".into(),
                    access_token_expires_at: now + chrono::Duration::hours(1),
                    scope: Some("s".into()),
                    api_base_url: Some("https://api.zoom.us/v2".into()),
                },
                account: VideoCallOAuthAccount {
                    external_user_id: "acct-z2".into(),
                    external_account_id: Some("org-z2".into()),
                    label: "Z2".into(),
                },
            };
            assert!(connect_with_sign_in(
                &pg_state,
                &make_rec("bad".into(), user.to_string()),
                VideoCallOAuthProviderKind::Zoom,
                &sample_grant,
                None,
            )
            .await
            .is_err());
            assert!(connect_with_sign_in(
                &pg_state,
                &make_rec(proj.to_string(), "bad".into()),
                VideoCallOAuthProviderKind::Zoom,
                &sample_grant,
                None,
            )
            .await
            .is_err());
            // Reconnect missing ID -> err.
            assert!(connect_with_sign_in(
                &pg_state,
                &make_rec(proj.to_string(), user.to_string()),
                VideoCallOAuthProviderKind::Zoom,
                &sample_grant,
                Some(Uuid::new_v4()),
            )
            .await
            .is_err());
            // Reconnect existing Zoom connection as GoogleMeet -> wrong provider error.
            assert!(connect_with_sign_in(
                &pg_state,
                &make_rec(proj.to_string(), user.to_string()),
                VideoCallOAuthProviderKind::GoogleMeet,
                &sample_grant,
                Some(conn_id),
            )
            .await
            .is_err());
            // Reconnect existing Zoom connection as Zoom -> succeeds and returns conn_id.
            let updated_id = connect_with_sign_in(
                &pg_state,
                &make_rec(proj.to_string(), user.to_string()),
                VideoCallOAuthProviderKind::Zoom,
                &sample_grant,
                Some(conn_id),
            )
            .await?;
            assert_eq!(updated_id, conn_id.to_string());
            // New connection insert -> creates "Zoom 2".
            let created_grant = VideoCallOAuthGrant {
                account: VideoCallOAuthAccount {
                    external_user_id: "acct-z3".into(),
                    external_account_id: None,
                    label: "Z3".into(),
                },
                ..sample_grant
            };
            let new_id = connect_with_sign_in(
                &pg_state,
                &make_rec(proj.to_string(), user.to_string()),
                VideoCallOAuthProviderKind::Zoom,
                &created_grant,
                None,
            )
            .await?;
            assert_ne!(new_id, conn_id.to_string());

            // Exercise assert_may_start & handle_authorize_url across principal, RBAC,
            // blocked user/project, and reconnect branches.
            let pg_arc = Arc::new(pg_state);
            let api_hdrs = crate::connect_callback::tests::api_key_request_headers(
                Arc::clone(&pg_arc),
                &proj.to_string(),
                false,
            )
            .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &api_hdrs, "zoom", &HashMap::new()).await,
                Err(PlatformError::NotAuthorized(_))
            ));

            let no_tenant_hdrs = crate::connect_callback::tests::session_request_headers(
                Arc::clone(&pg_arc),
                &user.to_string(),
                None,
                &[],
                false,
            )
            .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &no_tenant_hdrs, "zoom", &HashMap::new())
                    .await,
                Err(PlatformError::BadData(_))
            ));

            let non_member_hdrs = crate::connect_callback::tests::session_request_headers(
                Arc::clone(&pg_arc),
                &user.to_string(),
                Some(&proj.to_string()),
                &[],
                false,
            )
            .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &non_member_hdrs, "zoom", &HashMap::new())
                    .await,
                Err(PlatformError::NotAuthorized(_))
            ));

            let read_perm_hdrs = crate::connect_callback::tests::session_request_headers(
                Arc::clone(&pg_arc),
                &user.to_string(),
                Some(&proj.to_string()),
                &["ReadProject"],
                false,
            )
            .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &read_perm_hdrs, "zoom", &HashMap::new())
                    .await,
                Err(PlatformError::NotAuthorized(_))
            ));

            let missing_user_hdrs = crate::connect_callback::tests::session_request_headers(
                Arc::clone(&pg_arc),
                &Uuid::new_v4().to_string(),
                Some(&proj.to_string()),
                &["ProjectOwner"],
                false,
            )
            .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &missing_user_hdrs, "zoom", &HashMap::new())
                    .await,
                Err(PlatformError::NotAuthorized(_))
            ));

            let owner_hdrs = crate::connect_callback::tests::session_request_headers(
                Arc::clone(&pg_arc),
                &user.to_string(),
                Some(&proj.to_string()),
                &["ProjectOwner"],
                false,
            )
            .await?;
            // Blocked user -> NotAuthorized.
            sqlx::query(
                r#"UPDATE "User" SET "isBlocked" = true, "isMasterAdmin" = false WHERE "_id" = $1"#,
            )
            .bind(user)
            .execute(&pool)
            .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &owner_hdrs, "zoom", &HashMap::new()).await,
                Err(PlatformError::NotAuthorized(_))
            ));
            // Blocked project (non-master-admin) -> NotAuthorized.
            sqlx::query(r#"UPDATE "User" SET "isBlocked" = false WHERE "_id" = $1"#)
                .bind(user)
                .execute(&pool)
                .await?;
            sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
                .bind(proj)
                .execute(&pool)
                .await?;
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &owner_hdrs, "zoom", &HashMap::new()).await,
                Err(PlatformError::NotAuthorized(_))
            ));
            // Unblock project: reconnect wrong provider -> BadData; valid reconnect -> 200 OK;
            // unconfigured provider -> BadData; Teams with record_and_transcribe -> 200 OK.
            sqlx::query(r#"UPDATE "Project" SET "isBlocked" = false WHERE "_id" = $1"#)
                .bind(proj)
                .execute(&pool)
                .await?;
            let mut bad_reconn = HashMap::new();
            bad_reconn.insert(
                VIDEO_CALL_RECONNECT_QUERY_PARAM.to_string(),
                conn_id.to_string(),
            );
            assert!(matches!(
                handle_authorize_url(&pg_arc, &live, &owner_hdrs, "google-meet", &bad_reconn).await,
                Err(PlatformError::BadData(_))
            ));
            let ok_reconn =
                handle_authorize_url(&pg_arc, &live, &owner_hdrs, "zoom", &bad_reconn).await?;
            assert_eq!(ok_reconn.status(), StatusCode::OK);
            assert!(ok_reconn
                .headers()
                .contains_key(axum::http::header::SET_COOKIE));
            let teams_ok = handle_authorize_url(
                &pg_arc,
                &live,
                &owner_hdrs,
                "microsoft-teams",
                &HashMap::new(),
            )
            .await?;
            assert_eq!(teams_ok.status(), StatusCode::OK);
            assert!(matches!(
                handle_authorize_url(&pg_arc, &unconfigured, &owner_hdrs, "zoom", &HashMap::new())
                    .await,
                Err(PlatformError::BadData(_))
            ));

            // Additional handle_zoom_events branches: unconfigured -> 400, bad signature -> 422,
            // endpoint.url_validation without plainToken -> 400, valid endpoint.url_validation -> 200,
            // unknown event -> 200 `{}`.
            assert!(matches!(
                handle_zoom_events(
                    &pg_arc,
                    &unconfigured,
                    &HeaderMap::new(),
                    axum::body::Bytes::from_static(b"{}")
                )
                .await,
                Err(PlatformError::BadData(_))
            ));
            assert!(matches!(
                handle_zoom_events(
                    &pg_arc,
                    &live,
                    &HeaderMap::new(),
                    axum::body::Bytes::from_static(b"{}")
                )
                .await,
                Err(PlatformError::NotAuthorized(_))
            ));

            let now_ts = pg_arc.config.now().timestamp().to_string();
            let missing_plain =
                json!({ "event": ZOOM_URL_VALIDATION_EVENT, "payload": {} }).to_string();
            let mut mp_hdrs = HeaderMap::new();
            mp_hdrs.insert(ZOOM_TIMESTAMP_HEADER, HeaderValue::from_str(&now_ts)?);
            mp_hdrs.insert(
                ZOOM_SIGNATURE_HEADER,
                HeaderValue::from_str(&sign_zoom_event("z-wh", &now_ts, &missing_plain))?,
            );
            assert!(matches!(
                handle_zoom_events(&pg_arc, &live, &mp_hdrs, missing_plain.into()).await,
                Err(PlatformError::BadData(_))
            ));

            let valid_val = json!({
                "event": ZOOM_URL_VALIDATION_EVENT,
                "payload": { "plainToken": "plain-tok-123" }
            })
            .to_string();
            let mut vv_hdrs = HeaderMap::new();
            vv_hdrs.insert(ZOOM_TIMESTAMP_HEADER, HeaderValue::from_str(&now_ts)?);
            vv_hdrs.insert(
                ZOOM_SIGNATURE_HEADER,
                HeaderValue::from_str(&sign_zoom_event("z-wh", &now_ts, &valid_val))?,
            );
            let vv_resp = handle_zoom_events(&pg_arc, &live, &vv_hdrs, valid_val.into()).await?;
            assert_eq!(vv_resp.status(), StatusCode::OK);

            let other_evt = json!({ "event": "meeting.started", "payload": {} }).to_string();
            let mut oe_hdrs = HeaderMap::new();
            oe_hdrs.insert(ZOOM_TIMESTAMP_HEADER, HeaderValue::from_str(&now_ts)?);
            oe_hdrs.insert(
                ZOOM_SIGNATURE_HEADER,
                HeaderValue::from_str(&sign_zoom_event("z-wh", &now_ts, &other_evt))?,
            );
            let oe_resp = handle_zoom_events(&pg_arc, &live, &oe_hdrs, other_evt.into()).await?;
            assert_eq!(oe_resp.status(), StatusCode::OK);

            // Empty account IDs early return in remove_sign_in & revoke_sign_in_if_unused
            assert_eq!(
                remove_sign_in(&pg_arc, VideoCallOAuthProviderKind::Zoom, "   ", "reason").await?,
                0
            );
            assert!(
                !revoke_sign_in_if_unused(
                    &pool,
                    &live,
                    VideoCallOAuthProviderKind::Zoom,
                    "  ",
                    &json!({}),
                    now
                )
                .await?
            );
        }

        server.abort();
        Ok(())
    }
}
