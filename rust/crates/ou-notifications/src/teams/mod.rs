//! Microsoft Teams (`ou-teams` module): exact 4-cloud table, strict
//! `MicrosoftTeamsServiceUrl` SSRF boundary, Azure Bot Service OpenID/JWKS RS256
//! verifier (24h cache + 1h single-flight refresh), single-tenant Bot & Graph
//! token exchange (`<= 300s` refresh buffer, `@odata.nextLink` host check),
//! Adaptive Card v1.5 with `[40 KiB, 20 KiB, 0]` UTF-16 retry ladder, and
//! allowlisted Incoming Webhook `MessageCard` sender (`24 KiB` budget).

use ou_config::{record_invalid_setting, ConfigWarning, EnvSource};
use ou_runtime::job_places::WaitsOutside;

pub(super) use aws_lc_rs::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
pub(super) use base64::engine::general_purpose::URL_SAFE_NO_PAD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_db_pg::workspace_messaging::WorkspaceMention;
pub(super) use ou_http_kit::trusting_process_roots;
pub(super) use ou_markdown::{
    is_teams_inline_image_supported, ChatInlineImages, ChatMarkdownPiece,
    MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES,
    MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES, TEAMS_MAX_IMAGES_PER_CARD,
    TEAMS_MAX_IMAGE_BYTES_PER_CARD,
};
pub(super) use parking_lot::Mutex;
pub(super) use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
pub(super) use reqwest::{redirect, Client};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::HashMap;
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use std::time::{Duration, Instant};
pub(super) use thiserror::Error;
pub(super) use url::Url;

use crate::no_answer::not_reached;
pub(super) use crate::workspace_app_health::{
    entra_not_answered, read_entra_token_answer, MicrosoftTeamsIncomingOutcome,
    MicrosoftTeamsSignInOutcome, WorkspaceAppProblem,
};
pub(super) use crate::workspace_app_outcomes;
pub(super) use crate::workspace_messaging::{ChannelMessage, MAX_CHANNEL_HISTORY_PAGES};

pub(crate) mod answer_card;
pub(crate) mod card_choices;
mod cards;
#[cfg(test)]
mod channel_message_tests;
pub mod chats;
mod client;
#[cfg(any(test, feature = "testkit"))]
pub mod signed_bot;
pub(crate) mod time_zone;
pub(crate) mod typed_text;

pub use cards::*;
pub use client::*;

/// Clock skew tolerance for Azure Bot Service JWT validation (`±300s`).
pub const BOT_JWT_CLOCK_TOLERANCE_SECS: i64 = 300;
/// Proactive token refresh buffer (`300s` before expiry).
pub const TOKEN_REFRESH_BUFFER_SECS: u64 = 300;
/// JWKS normal cache lifetime (`24h`).
pub const JWKS_CACHE_TTL: Duration = Duration::from_secs(24 * 3_600);
/// Minimum interval between forced unknown-`kid` JWKS refreshes (`1h`).
pub const JWKS_UNKNOWN_KID_REFRESH_COOLDOWN: Duration = Duration::from_secs(3_600);

/// What JavaScript's `encodeURIComponent` escapes: all but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

const TEAMS_INCOMING_WEBHOOK_DOMAINS: &[&str] = &[
    "office.com",
    "office365.com",
    "logic.azure.com",
    "environment.api.powerplatform.com",
];

/// Errors returned by the Microsoft Teams subsystem.
#[derive(Debug, Error)]
pub enum TeamsError {
    /// `MICROSOFT_TEAMS_CLOUD` names no Microsoft cloud. Nothing is asked of Microsoft then, and
    /// never of the commercial cloud instead.
    #[error(
        "MICROSOFT_TEAMS_CLOUD is \"{0}\", which names no Microsoft cloud. Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud."
    )]
    InvalidCloud(String),
    /// Stored or presented Bot Framework `serviceUrl` is not a trusted Microsoft Teams host.
    #[error("untrusted Microsoft Teams serviceUrl '{0}'")]
    UntrustedServiceUrl(String),
    /// Incoming webhook URL failed allowlist validation.
    #[error("untrusted Microsoft Teams incoming webhook URL '{0}'")]
    UntrustedWebhookUrl(String),
    /// `@odata.nextLink` pointed outside Microsoft Graph hosts.
    #[error("untrusted Microsoft Graph nextLink '{0}'")]
    UntrustedGraphNextLink(String),
    /// Inbound Azure Bot Service JWT authentication failed.
    #[error("Bot Framework JWT verification failed: {0}")]
    InvalidBotToken(String),
    /// Microsoft Entra ID refused to sign the app in.
    #[error("Microsoft Entra ID token exchange failed: {0}")]
    TokenExchange(String),
    /// Microsoft Entra ID was busy or answered without a token.
    #[error("Microsoft Entra ID token exchange failed: {0}")]
    SignInNotAnswered(String),
    /// Microsoft Entra ID was not reached: why.
    #[error("{0}")]
    SignInNotReached(String),
    /// Teams HTTP API returned an error status.
    #[error("Microsoft Teams API returned HTTP {status_code}: {message}")]
    Api {
        /// HTTP status code.
        status_code: u16,
        /// Optional Bot Framework error code (e.g. `MessageSizeTooBig`).
        code: Option<String>,
        /// Response body / message.
        message: String,
    },
    /// Microsoft was not reached, or gave no answer: why.
    #[error("{0}")]
    Transport(String),
}

impl TeamsError {
    /// Returns `true` when Teams rejected a message as too large (HTTP 413 or `MessageSizeTooBig`).
    pub fn is_message_too_large(&self) -> bool {
        match self {
            Self::Api {
                status_code: 413, ..
            } => true,
            Self::Api { code: Some(c), .. } if c == "MessageSizeTooBig" => true,
            _ => false,
        }
    }

    /// Returns `true` when Teams may have refused a card due to inline images (HTTP 400 or 413).
    pub fn may_be_refused_for_images(&self) -> bool {
        self.is_message_too_large()
            || matches!(
                self,
                Self::Api {
                    status_code: 400,
                    ..
                }
            )
    }
}

// ============================================================================
// 1. Exact 4-Cloud Table (`commercial`, `gcc`, `gcc-high`, `dod`)
// ============================================================================

/// The four Microsoft 365 / Teams sovereign clouds supported by OneUptime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MicrosoftTeamsCloud {
    /// Commercial / Worldwide public cloud.
    Commercial,
    /// US Government Community Cloud (Moderate).
    Gcc,
    /// US Government Community Cloud High (Azure Government).
    GccHigh,
    /// US Department of Defense (Azure Government).
    DoD,
}

/// Host origins and Bot Framework endpoints for one [`MicrosoftTeamsCloud`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicrosoftTeamsCloudHosts {
    /// Cloud identifier.
    pub cloud: MicrosoftTeamsCloud,
    /// Display name.
    pub title: &'static str,
    /// Microsoft Entra ID sign-in origin.
    pub sign_in_origin: &'static str,
    /// Microsoft Graph API origin.
    pub graph_origin: &'static str,
    /// Bot Framework Azure Government channel service (`None` for Commercial/GCC).
    pub bot_channel_service: Option<&'static str>,
    /// Default Bot Framework Teams service URL.
    pub default_service_url: &'static str,
    /// Microsoft Teams web origin.
    pub teams_web_origin: &'static str,
    /// Azure portal origin.
    pub azure_portal_origin: &'static str,
    /// Expected `iss` claim on inbound Bot Framework channel tokens.
    pub bot_token_issuer: &'static str,
    /// OpenID configuration URL publishing Bot Framework signing JWKS.
    pub bot_openid_metadata_url: &'static str,
    /// OAuth2 scope for outbound Bot Framework token exchange.
    pub bot_oauth_scope: &'static str,
}

const COMMERCIAL_HOSTS: MicrosoftTeamsCloudHosts = MicrosoftTeamsCloudHosts {
    cloud: MicrosoftTeamsCloud::Commercial,
    title: "Commercial",
    sign_in_origin: "https://login.microsoftonline.com",
    graph_origin: "https://graph.microsoft.com",
    bot_channel_service: None,
    default_service_url: "https://smba.trafficmanager.net/teams/",
    teams_web_origin: "https://teams.microsoft.com",
    azure_portal_origin: "https://portal.azure.com",
    bot_token_issuer: "https://api.botframework.com",
    bot_openid_metadata_url: "https://login.botframework.com/v1/.well-known/openidconfiguration",
    bot_oauth_scope: "https://api.botframework.com/.default",
};

const GCC_HOSTS: MicrosoftTeamsCloudHosts = MicrosoftTeamsCloudHosts {
    cloud: MicrosoftTeamsCloud::Gcc,
    title: "GCC",
    sign_in_origin: "https://login.microsoftonline.com",
    graph_origin: "https://graph.microsoft.com",
    bot_channel_service: None,
    default_service_url: "https://smba.infra.gcc.teams.microsoft.com/teams",
    teams_web_origin: "https://teams.microsoft.com",
    azure_portal_origin: "https://portal.azure.com",
    bot_token_issuer: "https://api.botframework.com",
    bot_openid_metadata_url: "https://login.botframework.com/v1/.well-known/openidconfiguration",
    bot_oauth_scope: "https://api.botframework.com/.default",
};

const GCC_HIGH_HOSTS: MicrosoftTeamsCloudHosts = MicrosoftTeamsCloudHosts {
    cloud: MicrosoftTeamsCloud::GccHigh,
    title: "GCC High",
    sign_in_origin: "https://login.microsoftonline.us",
    graph_origin: "https://graph.microsoft.us",
    bot_channel_service: Some("https://botframework.azure.us"),
    default_service_url: "https://smba.infra.gov.teams.microsoft.us/teams",
    teams_web_origin: "https://gov.teams.microsoft.us",
    azure_portal_origin: "https://portal.azure.us",
    bot_token_issuer: "https://api.botframework.us",
    bot_openid_metadata_url:
        "https://login.botframework.azure.us/v1/.well-known/openidconfiguration",
    bot_oauth_scope: "https://api.botframework.us/.default",
};

const DOD_HOSTS: MicrosoftTeamsCloudHosts = MicrosoftTeamsCloudHosts {
    cloud: MicrosoftTeamsCloud::DoD,
    title: "DoD",
    sign_in_origin: "https://login.microsoftonline.us",
    graph_origin: "https://dod-graph.microsoft.us",
    bot_channel_service: Some("https://botframework.azure.us"),
    default_service_url: "https://smba.infra.dod.teams.microsoft.us/teams",
    teams_web_origin: "https://dod.teams.microsoft.us",
    azure_portal_origin: "https://portal.azure.us",
    bot_token_issuer: "https://api.botframework.us",
    bot_openid_metadata_url:
        "https://login.botframework.azure.us/v1/.well-known/openidconfiguration",
    bot_oauth_scope: "https://api.botframework.us/.default",
};

/// All 4 cloud host records in canonical order.
pub const MICROSOFT_TEAMS_CLOUD_TABLE: [MicrosoftTeamsCloudHosts; 4] =
    [COMMERCIAL_HOSTS, GCC_HOSTS, GCC_HIGH_HOSTS, DOD_HOSTS];

/// What is wrong with `MICROSOFT_TEAMS_CLOUD` when it names no cloud, which turns Microsoft Teams
/// off: said once in the log as the server starts, and OneUptime Health names the setting.
pub fn cloud_setting_warning(env: &EnvSource) -> Option<ConfigWarning> {
    let key = "MICROSOFT_TEAMS_CLOUD";
    let refused = MicrosoftTeamsCloud::parse(env.get(key)).err()?;
    record_invalid_setting(key);
    Some(ConfigWarning {
        key: key.to_owned(),
        message: refused.to_string(),
    })
}

impl MicrosoftTeamsCloud {
    /// Parses `MICROSOFT_TEAMS_CLOUD`. Empty / `None` defaults to `Commercial`.
    /// Any unknown string returns `Err(TeamsError::InvalidCloud)` — NEVER falls back silently!
    pub fn parse(value: Option<&str>) -> Result<Self, TeamsError> {
        let Some(raw) = value else {
            return Ok(Self::Commercial);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self::Commercial);
        }
        let normalized: String = trimmed
            .chars()
            .filter(|c| !matches!(c, ' ' | '-' | '_'))
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match normalized.as_str() {
            "commercial" | "global" | "worldwide" | "public" => Ok(Self::Commercial),
            "gcc" | "gccmoderate" => Ok(Self::Gcc),
            "gcchigh" | "gcch" => Ok(Self::GccHigh),
            "dod" | "gccdod" => Ok(Self::DoD),
            _ => Err(TeamsError::InvalidCloud(trimmed.to_owned())),
        }
    }

    /// The cloud that `setting`, the value of `MICROSOFT_TEAMS_CLOUD`, names. A value that names
    /// none comes back too: links to Teams open the commercial cloud then, and nothing is asked
    /// of Microsoft.
    pub fn of_setting(setting: Option<&str>) -> (Self, Option<String>) {
        match Self::parse(setting) {
            Ok(cloud) => (cloud, None),
            Err(_) => (
                Self::Commercial,
                setting.map(|value| value.trim().to_owned()),
            ),
        }
    }

    /// Returns the exact host table entry for this cloud.
    pub const fn hosts(self) -> MicrosoftTeamsCloudHosts {
        match self {
            Self::Commercial => COMMERCIAL_HOSTS,
            Self::Gcc => GCC_HOSTS,
            Self::GccHigh => GCC_HIGH_HOSTS,
            Self::DoD => DOD_HOSTS,
        }
    }

    /// The Bot Framework of the other Azure cloud than this one's: Azure
    /// Government's for the public cloud (and GCC, which is in it), the
    /// public cloud's for Azure Government (`BotFrameworkIncomingTokens.getCloud`).
    pub const fn other_bot_framework_cloud(self) -> Self {
        match self {
            Self::Commercial | Self::Gcc => Self::GccHigh,
            Self::GccHigh | Self::DoD => Self::Commercial,
        }
    }

    /// Returns `true` when `host` is a Microsoft Graph host in any supported cloud.
    pub fn is_graph_host(host: &str) -> bool {
        let bare = host.trim().trim_end_matches('.').to_ascii_lowercase();
        matches!(
            bare.as_str(),
            "graph.microsoft.com" | "graph.microsoft.us" | "dod-graph.microsoft.us"
        )
    }

    /// Returns `true` when `host` is Microsoft Teams on the web in any supported cloud
    /// (`MicrosoftTeamsCloudUtil.isTeamsWebHost`).
    pub fn is_teams_web_host(host: &str) -> bool {
        let bare = host.trim().trim_end_matches('.').to_ascii_lowercase();
        MICROSOFT_TEAMS_CLOUD_TABLE.iter().any(|hosts| {
            hosts
                .teams_web_origin
                .trim_start_matches("https://")
                .eq_ignore_ascii_case(&bare)
        })
    }

    /// Returns `true` when `host` serves Microsoft Teams meeting join links in any cloud
    /// (`MicrosoftTeamsCloudUtil.isTeamsMeetingHost`): Teams on the web in any cloud,
    /// `teams.microsoft.com`, `teams.microsoft.us` (and any host under them), `teams.live.com`,
    /// and `teams.cloud.microsoft`.
    pub fn is_teams_meeting_host(host: &str) -> bool {
        let bare = host.trim().trim_end_matches('.').to_ascii_lowercase();
        Self::is_teams_web_host(&bare)
            || matches!(
                bare.as_str(),
                "teams.microsoft.com"
                    | "teams.microsoft.us"
                    | "teams.live.com"
                    | "teams.cloud.microsoft"
            )
            || bare.ends_with(".teams.microsoft.com")
            || bare.ends_with(".teams.microsoft.us")
    }
}

// ============================================================================
// 2. MicrosoftTeamsServiceUrl SSRF Boundary & Graph `@odata.nextLink` Guard
// ============================================================================

/// Strict SSRF guard for Bot Framework proactive `serviceUrl` endpoints.
#[derive(Debug)]
pub struct MicrosoftTeamsServiceUrl;

impl MicrosoftTeamsServiceUrl {
    /// Returns `true` ONLY when `service_url` uses `https://`, has NO custom port
    /// and NO embedded credentials, and targets exact `smba.trafficmanager.net` OR
    /// a subdomain of `.teams.microsoft.com`, `.teams.microsoft.us`, or `.botapi.skype.com`.
    pub fn is_trusted(service_url: &str) -> bool {
        let trimmed = service_url.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Ok(parsed) = Url::parse(trimmed) else {
            return false;
        };
        // An `https` URL always has a host, so the host check needs no other branch.
        parsed.scheme() == "https"
            && parsed.port().is_none()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.host_str().is_some_and(|host| {
                let lower = host.to_ascii_lowercase();
                lower == "smba.trafficmanager.net"
                    || lower.ends_with(".teams.microsoft.com")
                    || lower.ends_with(".teams.microsoft.us")
                    || lower.ends_with(".botapi.skype.com")
            })
    }

    /// Resolves a stored `serviceUrl`: returns the cloud's default when absent, or
    /// refuses with [`TeamsError::UntrustedServiceUrl`] if stored value is untrusted.
    pub fn resolve(
        stored_url: Option<&str>,
        cloud: MicrosoftTeamsCloud,
    ) -> Result<String, TeamsError> {
        match stored_url.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(cloud.hosts().default_service_url.to_owned()),
            Some(url) if Self::is_trusted(url) => Ok(url.to_owned()),
            Some(bad) => Err(TeamsError::UntrustedServiceUrl(bad.to_owned())),
        }
    }
}

/// Validates that a Microsoft Graph `@odata.nextLink` URL stays on `cloud`'s own
/// Microsoft Graph host over HTTPS with no custom port or credentials, so a
/// Graph token is never sent to another cloud's hosts (Node
/// `MicrosoftTeamsHosts.isGraphUrl`: a GCC High token never goes to
/// `graph.microsoft.com`).
pub fn validate_graph_next_link(
    next_link: &str,
    cloud: MicrosoftTeamsCloud,
) -> Result<Url, TeamsError> {
    let untrusted = || TeamsError::UntrustedGraphNextLink(next_link.to_owned());
    let parsed = Url::parse(next_link.trim()).map_err(|_| untrusted())?;
    let graph_host = cloud.hosts().graph_origin.trim_start_matches("https://");
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.host_str() != Some(graph_host)
    {
        return Err(untrusted());
    }
    Ok(parsed)
}

/// Validates a Microsoft Teams Incoming Webhook URL against Microsoft's allowlisted domains:
/// `office.com`, `office365.com`, `logic.azure.com`, `environment.api.powerplatform.com`.
pub fn is_valid_teams_incoming_webhook_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    // An `https` URL always has a host, so the host check needs no other branch.
    parsed.scheme() == "https"
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str().is_some_and(|host| {
            let lower = host.trim_end_matches('.').to_ascii_lowercase();
            TEAMS_INCOMING_WEBHOOK_DOMAINS
                .iter()
                .any(|d| lower == *d || lower.ends_with(&format!(".{d}")))
        })
}

// ============================================================================
// 3. Azure Bot Service OpenID / JWKS RS256 Verifier (24h Cache + 1h Single-Flight Refresh)
// ============================================================================

/// Single RSA signing key parsed from Azure Bot Framework JWKS.
#[derive(Debug, Clone)]
pub struct BotJwkKey {
    /// Key identifier (`kid`).
    pub kid: String,
    /// Raw big-endian RSA modulus (`n`).
    pub n: Vec<u8>,
    /// Raw big-endian RSA public exponent (`e`).
    pub e: Vec<u8>,
    /// Channel endorsements published in JWKS (e.g. `["msteams"]`).
    pub endorsements: Vec<String>,
}

#[derive(Debug, Clone)]
struct CachedJwks {
    keys: HashMap<String, BotJwkKey>,
    fetched_at: Instant,
}

/// Verified claims extracted from an inbound Bot Framework Bearer JWT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBotClaims {
    /// Audience (`aud`, matches configured app client ID).
    pub audience: String,
    /// Issuer (`iss`, Bot Framework cloud issuer).
    pub issuer: String,
    /// Optional `serviceurl` claim validated against [`MicrosoftTeamsServiceUrl::is_trusted`].
    pub service_url: Option<String>,
}

/// Azure Bot Service OpenID / JWKS JWT verifier with 24h cache and 1h rate-limited
/// single-flight refresh on unknown `kid`.
#[derive(Debug, Clone)]
pub struct BotFrameworkTokenVerifier {
    /// Configured Teams cloud.
    pub cloud: MicrosoftTeamsCloud,
    /// Expected Microsoft App ID (`aud`).
    pub expected_app_id: String,
    /// OpenID metadata endpoint URL (defaults to cloud's official OpenID URL; overridable for mock tests).
    pub openid_metadata_url: String,
    /// Whether `serviceurl` claim (when present) must satisfy [`MicrosoftTeamsServiceUrl::is_trusted`].
    pub enforce_trusted_service_url: bool,
    /// How long fetched signing keys are used before the JWKS is fetched again
    /// (default [`JWKS_CACHE_TTL`]).
    pub jwks_cache_ttl: Duration,
    /// Minimum interval between JWKS fetches for a `kid` the cached keys lack
    /// (default [`JWKS_UNKNOWN_KID_REFRESH_COOLDOWN`]).
    pub unknown_kid_refresh_cooldown: Duration,
    /// The OpenID metadata of the other Azure cloud's Bot Framework, whose
    /// keys say a token it signed for this app ID was refused because
    /// `MICROSOFT_TEAMS_CLOUD` names the wrong cloud (#13057; overridable for
    /// mock tests).
    pub other_cloud_openid_metadata_url: String,
    client: Client,
    cache: Arc<Mutex<Option<CachedJwks>>>,
    last_unknown_refresh: Arc<Mutex<Option<Instant>>>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    other_cloud: Arc<OnceLock<BotFrameworkTokenVerifier>>,
}

impl BotFrameworkTokenVerifier {
    /// Creates a verifier for `cloud` and `expected_app_id`.
    pub fn new(
        cloud: MicrosoftTeamsCloud,
        expected_app_id: impl Into<String>,
        openid_metadata_url: Option<String>,
    ) -> Self {
        let client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            cloud,
            expected_app_id: expected_app_id.into(),
            openid_metadata_url: openid_metadata_url
                .unwrap_or_else(|| cloud.hosts().bot_openid_metadata_url.to_owned()),
            enforce_trusted_service_url: true,
            jwks_cache_ttl: JWKS_CACHE_TTL,
            unknown_kid_refresh_cooldown: JWKS_UNKNOWN_KID_REFRESH_COOLDOWN,
            other_cloud_openid_metadata_url: cloud
                .other_bot_framework_cloud()
                .hosts()
                .bot_openid_metadata_url
                .to_owned(),
            client,
            cache: Arc::new(Mutex::new(None)),
            last_unknown_refresh: Arc::new(Mutex::new(None)),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            other_cloud: Arc::new(OnceLock::new()),
        }
    }

    /// The other Azure cloud's Bot Framework, with its own keys, made once.
    fn other_cloud(&self) -> &BotFrameworkTokenVerifier {
        self.other_cloud.get_or_init(|| {
            let mut other = BotFrameworkTokenVerifier::new(
                self.cloud.other_bot_framework_cloud(),
                self.expected_app_id.clone(),
                Some(self.other_cloud_openid_metadata_url.clone()),
            );
            other.jwks_cache_ttl = self.jwks_cache_ttl;
            other.unknown_kid_refresh_cooldown = self.unknown_kid_refresh_cooldown;
            other
        })
    }

    async fn fetch_jwks_keys(&self) -> Result<HashMap<String, BotJwkKey>, TeamsError> {
        let meta: Value = self
            .client
            .get(&self.openid_metadata_url)
            .send()
            .outside()
            .await
            .map_err(|e| {
                let why = not_reached("The Bot Framework", e);
                TeamsError::Transport(format!("OpenID metadata fetch failed: {why}"))
            })?
            .json()
            .await
            .map_err(|e| TeamsError::InvalidBotToken(format!("invalid OpenID metadata: {e}")))?;

        let jwks_uri = meta
            .get("jwks_uri")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                TeamsError::InvalidBotToken("OpenID metadata missing jwks_uri".to_owned())
            })?;

        let jwks: Value = self
            .client
            .get(jwks_uri)
            .send()
            .outside()
            .await
            .map_err(|e| {
                let why = not_reached("The Bot Framework", e);
                TeamsError::Transport(format!("JWKS fetch failed: {why}"))
            })?
            .json()
            .await
            .map_err(|e| TeamsError::InvalidBotToken(format!("invalid JWKS JSON: {e}")))?;

        let mut keys = HashMap::new();
        if let Some(arr) = jwks.get("keys").and_then(Value::as_array) {
            for item in arr {
                let (Some(kid), Some(n_b64), Some(e_b64)) = (
                    item.get("kid").and_then(Value::as_str),
                    item.get("n").and_then(Value::as_str),
                    item.get("e").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let (Ok(n), Ok(e)) = (
                    URL_SAFE_NO_PAD.decode(n_b64.trim_end_matches('=')),
                    URL_SAFE_NO_PAD.decode(e_b64.trim_end_matches('=')),
                ) else {
                    continue;
                };
                let endorsements = item
                    .get("endorsements")
                    .and_then(Value::as_array)
                    .map(|ea| {
                        ea.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                keys.insert(
                    kid.to_owned(),
                    BotJwkKey {
                        kid: kid.to_owned(),
                        n,
                        e,
                        endorsements,
                    },
                );
            }
        }
        Ok(keys)
    }

    async fn get_key(&self, kid: &str) -> Result<BotJwkKey, TeamsError> {
        let now = Instant::now();
        {
            let guard = self.cache.lock();
            if let Some(cached) = guard.as_ref() {
                if now.duration_since(cached.fetched_at) < self.jwks_cache_ttl {
                    if let Some(key) = cached.keys.get(kid) {
                        return Ok(key.clone());
                    }
                }
            }
        }

        // Single-flight refresh guarded by async mutex.
        let _refresh_guard = self.refresh_lock.lock().await;
        let now2 = Instant::now();
        let needs_initial_or_expired = {
            let guard = self.cache.lock();
            match guard.as_ref() {
                Some(cached) if now2.duration_since(cached.fetched_at) < self.jwks_cache_ttl => {
                    if let Some(key) = cached.keys.get(kid) {
                        return Ok(key.clone());
                    }
                    false
                }
                _ => true,
            }
        };

        if !needs_initial_or_expired {
            let cooldown_active = {
                let last = self.last_unknown_refresh.lock();
                last.is_some_and(|t| now2.duration_since(t) < self.unknown_kid_refresh_cooldown)
            };
            if cooldown_active {
                return Err(TeamsError::InvalidBotToken(format!(
                    "unknown signing kid '{kid}' (refresh cooldown active)"
                )));
            }
            *self.last_unknown_refresh.lock() = Some(now2);
        }

        let fetched = self.fetch_jwks_keys().await?;
        let found = fetched.get(kid).cloned();
        *self.cache.lock() = Some(CachedJwks {
            keys: fetched,
            fetched_at: Instant::now(),
        });

        found.ok_or_else(|| {
            TeamsError::InvalidBotToken(format!("signing kid '{kid}' not found in JWKS"))
        })
    }

    /// Verifies an inbound Teams Bot Framework `Authorization: Bearer <jwt>` request:
    /// - Enforces `activity_channel_id == "msteams"`
    /// - Enforces `alg == "RS256"` (rejecting algorithm substitution)
    /// - Enforces JWKS key `endorsements` includes `"msteams"` when non-empty
    /// - Verifies RSA-SHA256 signature via `aws-lc-rs`
    /// - Checks `iss`, `aud`, `exp`/`nbf` (`±300s`), and `serviceurl` trust
    pub async fn verify_request(
        &self,
        auth_header: &str,
        activity_channel_id: &str,
        now_secs: i64,
    ) -> Result<VerifiedBotClaims, TeamsError> {
        if activity_channel_id != "msteams" {
            return Err(TeamsError::InvalidBotToken(format!(
                "unsupported channelId '{activity_channel_id}', expected 'msteams'"
            )));
        }
        let token = auth_header
            .trim()
            .strip_prefix("Bearer ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| TeamsError::InvalidBotToken("missing Bearer token".to_owned()))?;

        let claims = self.signed_claims(token).await?;
        self.check_claims(&claims, now_secs)
    }

    /// The claims of a token signed RS256 by one of the keys this cloud's Bot
    /// Framework publishes, endorsed for Teams when its endorsements are said:
    /// its signature only, none of its claims checked.
    async fn signed_claims(&self, token: &str) -> Result<Value, TeamsError> {
        let mut parts = token.split('.');
        let (Some(hdr_b64), Some(pay_b64), Some(sig_b64), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(TeamsError::InvalidBotToken(
                "malformed JWT structure".to_owned(),
            ));
        };

        let hdr_bytes = URL_SAFE_NO_PAD
            .decode(hdr_b64)
            .map_err(|_| TeamsError::InvalidBotToken("invalid JWT header base64".to_owned()))?;
        let hdr: Value = serde_json::from_slice(&hdr_bytes)
            .map_err(|_| TeamsError::InvalidBotToken("invalid JWT header JSON".to_owned()))?;

        if hdr.get("alg").and_then(Value::as_str) != Some("RS256") {
            return Err(TeamsError::InvalidBotToken(
                "JWT alg must be RS256".to_owned(),
            ));
        }
        let kid = hdr
            .get("kid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| TeamsError::InvalidBotToken("JWT header missing kid".to_owned()))?;

        let jwk = self.get_key(kid).await?;
        if !jwk.endorsements.is_empty() && !jwk.endorsements.iter().any(|e| e == "msteams") {
            return Err(TeamsError::InvalidBotToken(
                "signing key is not endorsed for msteams".to_owned(),
            ));
        }

        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| TeamsError::InvalidBotToken("invalid JWT signature base64".to_owned()))?;
        let signing_input = format!("{hdr_b64}.{pay_b64}");
        let rsa_pub = RsaPublicKeyComponents {
            n: jwk.n.as_slice(),
            e: jwk.e.as_slice(),
        };
        rsa_pub
            .verify(
                &RSA_PKCS1_2048_8192_SHA256,
                signing_input.as_bytes(),
                &sig_bytes,
            )
            .map_err(|_| TeamsError::InvalidBotToken("JWT RS256 signature invalid".to_owned()))?;

        let pay_bytes = URL_SAFE_NO_PAD
            .decode(pay_b64)
            .map_err(|_| TeamsError::InvalidBotToken("invalid JWT payload base64".to_owned()))?;
        serde_json::from_slice(&pay_bytes)
            .map_err(|_| TeamsError::InvalidBotToken("invalid JWT payload JSON".to_owned()))
    }

    /// A signed token's claims, checked as the Bot Framework SDK checks them:
    /// this cloud's issuer, the app ID as its audience, not expired nor not
    /// yet valid with five minutes of clock skew, and a Teams service URL.
    fn check_claims(&self, claims: &Value, now_secs: i64) -> Result<VerifiedBotClaims, TeamsError> {
        let expected_iss = self.cloud.hosts().bot_token_issuer;
        let iss = claims.get("iss").and_then(Value::as_str).unwrap_or("");
        if iss != expected_iss {
            return Err(TeamsError::InvalidBotToken(format!(
                "BotCloudMismatch: issuer '{iss}' does not match expected '{expected_iss}'"
            )));
        }

        let aud = claims.get("aud").and_then(Value::as_str).unwrap_or("");
        if aud != self.expected_app_id {
            return Err(TeamsError::InvalidBotToken(format!(
                "BotAppIdMismatch: audience '{aud}' does not match configured app ID"
            )));
        }

        let exp = claims
            .get("exp")
            .and_then(Value::as_i64)
            .ok_or_else(|| TeamsError::InvalidBotToken("JWT missing exp".to_owned()))?;
        // Expired from `exp + 300s` on, as `jsonwebtoken` (the Bot Framework SDK's
        // check) has it: `now >= exp + clockTolerance`.
        if now_secs >= exp + BOT_JWT_CLOCK_TOLERANCE_SECS {
            return Err(TeamsError::InvalidBotToken("JWT has expired".to_owned()));
        }
        if let Some(nbf) = claims.get("nbf").and_then(Value::as_i64) {
            if now_secs + BOT_JWT_CLOCK_TOLERANCE_SECS < nbf {
                return Err(TeamsError::InvalidBotToken(
                    "JWT is not yet valid (nbf)".to_owned(),
                ));
            }
        }

        let service_url = claims
            .get("serviceurl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if self.enforce_trusted_service_url {
            if let Some(ref su) = service_url {
                if !MicrosoftTeamsServiceUrl::is_trusted(su) {
                    return Err(TeamsError::UntrustedServiceUrl(su.clone()));
                }
            }
        }

        Ok(VerifiedBotClaims {
            audience: aud.to_owned(),
            issuer: iss.to_owned(),
            service_url,
        })
    }

    /// Why the bot refused a token, when the Bot Framework signed it and it
    /// says something of the bot's settings (#13057,
    /// `BotFrameworkIncomingTokens.readRefusal`): signed RS256 with a key the
    /// issuing cloud's Bot Framework publishes, endorsed for Teams, by its
    /// issuer, not expired nor not yet valid with five minutes of clock skew,
    /// for an app ID and a Teams service URL, and
    ///
    /// - issued by this cloud's Bot Framework for another app ID than
    ///   `MICROSOFT_TEAMS_APP_CLIENT_ID`: the Azure Bot's Microsoft App ID is
    ///   another ([`WorkspaceAppProblem::BotAppIdMismatch`], with the app ID
    ///   the token is for - no secret);
    /// - or issued by the other cloud's for this app ID: `MICROSOFT_TEAMS_CLOUD`
    ///   names the wrong cloud ([`WorkspaceAppProblem::BotCloudMismatch`],
    ///   with the token's issuer).
    ///
    /// Anything else - no token, a token nobody signed, an expired one, one
    /// for another app from the other cloud - is none: anyone can post to the
    /// route. Nothing of the token is kept but the app ID it is for, or its
    /// issuer.
    pub async fn read_refusal(
        &self,
        auth_header: &str,
        activity_channel_id: &str,
        now_secs: i64,
    ) -> Option<MicrosoftTeamsIncomingOutcome> {
        let client_id = self.expected_app_id.trim();
        if client_id.is_empty() || activity_channel_id != "msteams" {
            return None;
        }
        // "Bearer <token>", as the SDK reads it.
        let mut parts = auth_header.split(' ');
        let (Some("Bearer"), Some(token), None) = (parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        if token.is_empty() {
            return None;
        }
        let issuer = unverified_claims(token)?
            .get("iss")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let own_issuer = self.cloud.hosts().bot_token_issuer;
        let other = self.other_cloud();
        let other_issuer = other.cloud.hosts().bot_token_issuer;
        let issuing = if issuer == own_issuer {
            self
        } else if issuer == other_issuer {
            other
        } else {
            return None;
        };
        let claims = issuing.signed_claims(token).await.ok()?;
        if claims.get("iss").and_then(Value::as_str) != Some(issuing.cloud.hosts().bot_token_issuer)
        {
            return None;
        }
        let exp = claims.get("exp").and_then(Value::as_i64)?;
        if now_secs >= exp + BOT_JWT_CLOCK_TOLERANCE_SECS {
            return None;
        }
        if let Some(nbf) = claims.get("nbf").and_then(Value::as_i64) {
            if now_secs + BOT_JWT_CLOCK_TOLERANCE_SECS < nbf {
                return None;
            }
        }
        let audience = claims
            .get("aud")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let service_url = claims
            .get("serviceurl")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !is_entra_app_id(audience) || !MicrosoftTeamsServiceUrl::is_trusted(service_url) {
            return None;
        }
        if std::ptr::eq(issuing, self) {
            // The SDK compares the app ID exactly.
            return (audience != client_id).then(|| MicrosoftTeamsIncomingOutcome::Refused {
                problem: WorkspaceAppProblem::BotAppIdMismatch,
                refusal: audience.to_owned(),
            });
        }
        // Another app in the other cloud is no bot of this server's.
        audience
            .eq_ignore_ascii_case(client_id)
            .then(|| MicrosoftTeamsIncomingOutcome::Refused {
                problem: WorkspaceAppProblem::BotCloudMismatch,
                refusal: other_issuer.to_owned(),
            })
    }
}

/// A token's claims, read without its signature: only to tell which cloud's
/// Bot Framework says it issued it.
fn unverified_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
}

/// An app ID, as Microsoft Entra ID writes one: a GUID (`APP_ID`).
fn is_entra_app_id(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length && group.chars().all(|ch| ch.is_ascii_hexdigit())
            })
}
