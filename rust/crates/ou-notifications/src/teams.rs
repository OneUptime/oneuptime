//! Microsoft Teams (`ou-teams` module): exact 4-cloud table, strict
//! `MicrosoftTeamsServiceUrl` SSRF boundary, Azure Bot Service OpenID/JWKS RS256
//! verifier (24h cache + 1h single-flight refresh), single-tenant Bot & Graph
//! token exchange (`<= 300s` refresh buffer, `@odata.nextLink` host check),
//! Adaptive Card v1.5 with `[40 KiB, 20 KiB, 0]` UTF-16 retry ladder, and
//! allowlisted Incoming Webhook `MessageCard` sender (`24 KiB` budget).

use aws_lc_rs::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceMention;
use ou_http_kit::trusting_process_roots;
use ou_markdown::{
    is_teams_inline_image_supported, ChatInlineImages, ChatMarkdownPiece,
    MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES,
    MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES, TEAMS_MAX_IMAGES_PER_CARD,
    TEAMS_MAX_IMAGE_BYTES_PER_CARD,
};
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use url::Url;

use crate::workspace_app_health::{
    entra_not_answered, read_entra_token_answer, MicrosoftTeamsIncomingOutcome,
    MicrosoftTeamsSignInOutcome, WorkspaceAppProblem,
};
use crate::workspace_app_outcomes;
use crate::workspace_messaging::{ChannelMessage, MAX_CHANNEL_HISTORY_PAGES};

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
    /// Invalid `MICROSOFT_TEAMS_CLOUD` name — never silently falls back to commercial.
    #[error(
        "invalid MICROSOFT_TEAMS_CLOUD value '{0}': expected commercial, gcc, gcc-high, or dod"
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
    /// Bot / Graph OAuth2 token acquisition failed.
    #[error("Microsoft Entra ID token exchange failed: {0}")]
    TokenExchange(String),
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
    /// Transport error.
    #[error("Microsoft Teams HTTP transport error: {0}")]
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
            .await
            .map_err(|e| TeamsError::Transport(format!("OpenID metadata fetch failed: {e}")))?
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
            .await
            .map_err(|e| TeamsError::Transport(format!("JWKS fetch failed: {e}")))?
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

// ============================================================================
// 4. Adaptive Card v1.5 Builder + Token Exchange + Proactive & Incoming Webhook Client
// ============================================================================

/// Action button inside a Teams Adaptive Card v1.5.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsCardButton {
    /// Button display label.
    pub title: String,
    /// Optional open-URL destination (renders `Action.OpenUrl`).
    pub url: Option<String>,
    /// Optional action payload data (renders `Action.Submit`).
    pub data: Option<Value>,
}

/// Builds a Microsoft Teams Adaptive Card v1.5 JSON object with inline images
/// (`<= 1 MiB` each, `<= 10` images, `<= 2 MiB` total, PNG/JPEG/GIF only) and
/// UTF-16 budget fitting (`budget_bytes = 0` strips optional lists/actions).
pub fn build_adaptive_card_v15(
    title: &str,
    markdown: &str,
    buttons: &[TeamsCardButton],
    budget_bytes: usize,
    include_images: bool,
) -> Value {
    let mut body: Vec<Value> = Vec::new();
    if !title.trim().is_empty() {
        body.push(json!({
            "type": "TextBlock",
            "text": title,
            "weight": "Bolder",
            "size": "Medium",
            "wrap": true
        }));
    }

    if include_images {
        let split = ChatInlineImages::split(markdown);
        let mut img_count = 0usize;
        let mut img_bytes = 0usize;
        for piece in split.pieces {
            match piece {
                ChatMarkdownPiece::Markdown(text) => {
                    body.push(json!({
                        "type": "TextBlock",
                        "text": text,
                        "wrap": true
                    }));
                }
                ChatMarkdownPiece::Image(img) => {
                    if is_teams_inline_image_supported(&img.image)
                        && img_count < TEAMS_MAX_IMAGES_PER_CARD
                        && img_bytes.saturating_add(img.image.byte_length)
                            <= TEAMS_MAX_IMAGE_BYTES_PER_CARD
                    {
                        img_count += 1;
                        img_bytes += img.image.byte_length;
                        body.push(json!({
                            "type": "Image",
                            "url": img.image.data_uri,
                            "altText": if img.alt_text.is_empty() { "Image" } else { img.alt_text.as_str() },
                            "msTeams": { "allowExpand": true }
                        }));
                    } else if !img.fallback_markdown.is_empty() {
                        body.push(json!({
                            "type": "TextBlock",
                            "text": img.fallback_markdown,
                            "wrap": true
                        }));
                    }
                }
            }
        }
    } else {
        let plain_md = ChatInlineImages::to_text(markdown);
        if !plain_md.trim().is_empty() {
            body.push(json!({
                "type": "TextBlock",
                "text": plain_md,
                "wrap": true
            }));
        }
    }

    let mut actions: Vec<Value> = Vec::new();
    if budget_bytes > 0 {
        for btn in buttons {
            if let Some(url) = &btn.url {
                actions.push(json!({
                    "type": "Action.OpenUrl",
                    "title": btn.title,
                    "url": url
                }));
            } else {
                actions.push(json!({
                    "type": "Action.Submit",
                    "title": btn.title,
                    "data": btn.data.clone().unwrap_or(Value::Null)
                }));
            }
        }
    }

    let mut card = Map::new();
    card.insert(
        "$schema".to_owned(),
        json!("http://adaptivecards.io/schemas/adaptive-card.json"),
    );
    card.insert("type".to_owned(), json!("AdaptiveCard"));
    card.insert("version".to_owned(), json!("1.5"));
    card.insert("body".to_owned(), Value::Array(body));
    if !actions.is_empty() {
        card.insert("actions".to_owned(), Value::Array(actions));
    }
    let card = Value::Object(card);

    if budget_bytes > 0 {
        MicrosoftTeamsMessageSize::fit_adaptive_card(&card, budget_bytes)
    } else {
        // Minimal 0-budget fallback: cap text blocks conservatively to 4 KiB.
        MicrosoftTeamsMessageSize::fit_adaptive_card(&card, 4 * 1024)
    }
}

/// Default number of retries for transient Teams / Entra ID 429 / 5xx / transport failures.
const DEFAULT_TEAMS_RETRY_MAX_ATTEMPTS: usize = 2;

/// Default base backoff delay for Teams retries.
const DEFAULT_TEAMS_RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

/// Upper bound on any single Teams retry delay (including `Retry-After`).
const DEFAULT_TEAMS_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

fn is_retryable_teams_status(status: reqwest::StatusCode) -> bool {
    let code = status.as_u16();
    code == 408 || code == 425 || code == 429 || (500..=599).contains(&code)
}

fn teams_retry_delay(
    headers: Option<&reqwest::header::HeaderMap>,
    attempt: usize,
    base: Duration,
    max_delay: Duration,
) -> Duration {
    if let Some(secs) = headers
        .and_then(|h| h.get(reqwest::header::RETRY_AFTER))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs).min(max_delay);
    }
    let factor = 1u32.checked_shl(attempt.min(10) as u32).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max_delay)
}

const FULL_WIDTH_COLON: char = '\u{FF1A}';

fn is_markdown_escapable_punct(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '`'
            | '*'
            | '_'
            | '{'
            | '}'
            | '['
            | ']'
            | '('
            | ')'
            | '#'
            | '+'
            | '-'
            | '.'
            | '!'
            | '|'
            | '~'
            | '>'
            | '<'
            | ':'
            | '/'
            | '&'
            | '"'
            | '\''
    )
}

fn unescape_markdown_backslashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                if is_markdown_escapable_punct(next) {
                    out.push(next);
                    chars.next();
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

fn escape_message_card_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn escape_message_card_cell(cell: &str) -> String {
    escape_message_card_code(&unescape_markdown_backslashes(cell))
}

fn split_unescaped_pipes(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut prev_backslash = false;
    for ch in line.chars() {
        if ch == '|' && !prev_backslash {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                cells.push(trimmed.to_owned());
            }
            current.clear();
            prev_backslash = false;
        } else {
            prev_backslash = ch == '\\' && !prev_backslash;
            current.push(ch);
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        cells.push(trimmed.to_owned());
    }
    cells
}

fn is_pipe_row(line: &str) -> bool {
    line.len() >= 3 && line.starts_with('|') && line.ends_with('|')
}

fn is_delimiter_row(line: &str) -> bool {
    if !is_pipe_row(line) {
        return false;
    }
    let inner = &line[1..line.len() - 1];
    inner
        .chars()
        .all(|c| c == '-' || c == ':' || c == '|' || c.is_whitespace())
}

fn format_pipe_table_as_html(lines: &[&str]) -> String {
    let header_line = lines.first().copied().unwrap_or_default();
    let headers = split_unescaped_pipes(header_line);
    let data_rows = lines.get(2..).unwrap_or_default();

    let mut html = String::from(r#"<table style="border-collapse: collapse; width: 100%;"><tr>"#);
    for header in &headers {
        html.push_str(r#"<th style="border: 1px solid #ddd; padding: 8px; background-color: #f2f2f2; text-align: left;"><strong>"#);
        html.push_str(&escape_message_card_cell(header));
        html.push_str("</strong></th>");
    }
    html.push_str("</tr>");

    for row in data_rows {
        let cells = split_unescaped_pipes(row);
        if cells.is_empty() {
            continue;
        }
        html.push_str("<tr>");
        for cell in &cells {
            html.push_str(r#"<td style="border: 1px solid #ddd; padding: 8px;">"#);
            html.push_str(&escape_message_card_cell(cell));
            html.push_str("</td>");
        }
        html.push_str("</tr>");
    }
    html.push_str("</table>");
    html
}

/// Converts Markdown pipe tables to HTML tables for Teams `MessageCard`
/// (`MicrosoftTeams.convertMarkdownTablesToHtml` / `PipeTables.replacePipeTables`).
fn convert_markdown_tables_to_html(markdown: &str) -> String {
    if !markdown.contains('|') {
        return markdown.to_owned();
    }
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut output: Vec<String> = Vec::with_capacity(lines.len());
    let mut index = 0usize;
    while index < lines.len() {
        if !is_pipe_row(lines[index]) {
            output.push(lines[index].to_owned());
            index += 1;
            continue;
        }
        let mut run_end = index + 1;
        while run_end < lines.len() && is_pipe_row(lines[run_end]) {
            run_end += 1;
        }
        let has_delimiter =
            (index + 1..run_end.saturating_sub(1)).any(|r| is_delimiter_row(lines[r]));
        if !has_delimiter {
            for row in &lines[index..run_end] {
                output.push((*row).to_owned());
            }
            index = run_end;
            continue;
        }
        let mut formatted = format_pipe_table_as_html(&lines[index..run_end]);
        if index == 0 {
            formatted.insert(0, '\n');
        }
        if run_end == lines.len() {
            formatted.push('\n');
        }
        output.push(formatted);
        index = run_end;
    }
    output.join("\n")
}

#[derive(Debug, Clone)]
struct MessageCardLink {
    start: usize,
    end: usize,
    text: String,
    url: String,
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn find_message_card_links(line: &str) -> Vec<MessageCardLink> {
    if !line.contains('[') {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let len = chars.len();
    let mut text_end = vec![None::<usize>; len + 2];
    let mut next_rparen = vec![None::<usize>; len + 2];

    for i in (0..len).rev() {
        let ch = chars[i].1;
        next_rparen[i] = if ch == ')' {
            Some(i)
        } else {
            next_rparen[i + 1]
        };
        if ch == ']' {
            text_end[i] = Some(i);
        } else if ch == '\\' {
            text_end[i] = if i + 1 < len && !is_line_terminator(chars[i + 1].1) {
                text_end[i + 2]
            } else {
                None
            };
        } else {
            text_end[i] = text_end[i + 1];
        }
    }

    let mut links = Vec::new();
    let mut backslashes = 0usize;
    let mut i = 0usize;
    while i < len {
        let (byte_idx, ch) = chars[i];
        if ch != '[' {
            backslashes = if ch == '\\' { backslashes + 1 } else { 0 };
            i += 1;
            continue;
        }
        let is_escaped = backslashes % 2 == 1;
        backslashes = 0;

        let Some(close) = text_end[i + 1] else {
            i += 1;
            continue;
        };
        if is_escaped || close <= i + 1 || close + 1 >= len || chars[close + 1].1 != '(' {
            i += 1;
            continue;
        }
        let Some(url_end) = next_rparen[close + 2] else {
            break;
        };
        if url_end == close + 2 {
            i += 1;
            continue;
        }
        let text_start_byte = chars[i + 1].0;
        let text_end_byte = chars[close].0;
        let url_start_byte = chars[close + 2].0;
        let url_end_byte = chars[url_end].0;
        let end_byte = url_end_byte + ')'.len_utf8();
        links.push(MessageCardLink {
            start: byte_idx,
            end: end_byte,
            text: line[text_start_byte..text_end_byte].to_owned(),
            url: line[url_start_byte..url_end_byte].to_owned(),
        });
        i = url_end + 1;
        backslashes = 0;
    }
    links
}

fn with_links_as_text(line: &str, links: &[MessageCardLink]) -> String {
    if links.is_empty() {
        return line.to_owned();
    }
    let mut out = String::with_capacity(line.len());
    let mut copied_up_to = 0usize;
    for link in links {
        out.push_str(&line[copied_up_to..link.start]);
        out.push_str(&link.text);
        copied_up_to = link.end;
    }
    out.push_str(&line[copied_up_to..]);
    out
}

fn is_only_links(line: &str, links: &[MessageCardLink]) -> bool {
    if links.is_empty() {
        return false;
    }
    let is_sep = |s: &str| {
        s.chars().all(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '|' | '\u{00B7}' | '\u{2022}' | '-' | '\u{2013}' | '\u{2014}' | '/' | ','
                )
        })
    };
    let mut copied_up_to = 0usize;
    for link in links {
        if !is_sep(&line[copied_up_to..link.start]) {
            return false;
        }
        copied_up_to = link.end;
    }
    is_sep(&line[copied_up_to..])
}

fn fence_run(line: &str) -> Option<&str> {
    let first = line.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = line.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    Some(&line[..count * first.len_utf8()])
}

fn get_message_card_fence_opening(line: &str) -> Option<&str> {
    let run = fence_run(line)?;
    if run.starts_with('`') && line[run.len()..].contains('`') {
        return None;
    }
    Some(run)
}

fn to_label_key(label: &str) -> String {
    let trimmed =
        label.trim_end_matches(|c: char| c == ':' || c == FULL_WIDTH_COLON || c.is_whitespace());
    trimmed.trim().to_lowercase()
}

fn is_text_label_key(key: &str) -> bool {
    matches!(
        key,
        "description"
            | "note"
            | "beschreibung"
            | "notiz"
            | "descripción"
            | "nota"
            | "descrição"
            | "описание"
            | "заметка"
            | "説明"
            | "メモ"
            | "描述"
            | "备注"
            | "설명"
            | "메모"
    )
}

struct MessageCardFact {
    name: String,
    value: String,
    is_full_width_colon: bool,
}

fn find_fact(line: &str) -> Option<MessageCardFact> {
    let open = line.find("**")?;
    let after_open = open + 2;
    let ascii_close = line[after_open..]
        .find(":**")
        .map(|i| (after_open + i, false, 3));
    let fw_pattern = "\u{FF1A}**";
    let fw_close = line[after_open..]
        .find(fw_pattern)
        .map(|i| (after_open + i, true, fw_pattern.len()));
    let (close, is_fw, marker_len) = match (ascii_close, fw_close) {
        (Some(a), Some(b)) => {
            if a.0 <= b.0 {
                a
            } else {
                b
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let name = &line[after_open..close];
    if name.chars().any(is_line_terminator) {
        return None;
    }
    let rest = line[close + marker_len..].trim_start();
    let value_end = rest
        .char_indices()
        .find(|(_, c)| is_line_terminator(*c))
        .map_or(rest.len(), |(idx, _)| idx);
    Some(MessageCardFact {
        name: name.to_owned(),
        value: rest[..value_end].to_owned(),
        is_full_width_colon: is_fw,
    })
}

enum MessageCardPart {
    Text(String),
    Fact { name: String, value: String },
}

fn sanitize_markdown_text(text: &str) -> String {
    let bold_count = text.matches("**").count();
    let cleaned = if !bold_count.is_multiple_of(2) {
        text.replace("**", "")
    } else {
        text.to_owned()
    };
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_ws = false;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn sanitize_card_title(raw: &str) -> String {
    let stripped = raw.trim_start_matches('#').trim();
    let stripped = stripped
        .strip_prefix("**")
        .unwrap_or(stripped)
        .strip_suffix("**")
        .unwrap_or(stripped)
        .trim();
    let links = find_message_card_links(stripped);
    let mut title = with_links_as_text(stripped, &links);
    if !title.matches("**").count().is_multiple_of(2) {
        title = title.replace("**", "");
    }
    title
}

fn to_message_card_sections(parts: &[MessageCardPart]) -> Vec<Value> {
    let mut sections: Vec<Value> = Vec::new();
    let mut texts: Vec<&str> = Vec::new();
    let mut facts: Vec<Value> = Vec::new();

    let flush = |sections: &mut Vec<Value>, texts: &mut Vec<&str>, facts: &mut Vec<Value>| {
        if texts.is_empty() && facts.is_empty() {
            return;
        }
        let mut section = Map::new();
        section.insert("markdown".to_owned(), Value::Bool(true));
        if !texts.is_empty() {
            section.insert("text".to_owned(), Value::String(texts.join("\n\n")));
        }
        if !facts.is_empty() {
            section.insert("facts".to_owned(), Value::Array(std::mem::take(facts)));
        }
        texts.clear();
        sections.push(Value::Object(section));
    };

    for part in parts {
        match part {
            MessageCardPart::Fact { name, value } => {
                facts.push(json!({ "name": name, "value": value }));
            }
            MessageCardPart::Text(text) => {
                if !facts.is_empty() {
                    flush(&mut sections, &mut texts, &mut facts);
                }
                texts.push(text.as_str());
            }
        }
    }
    flush(&mut sections, &mut texts, &mut facts);
    sections
}

fn build_message_card_from_fitted_parts(
    explicit_title: Option<&str>,
    fitted_markdown: &str,
) -> Value {
    let with_tables = convert_markdown_tables_to_html(fitted_markdown);
    let mut lines: Vec<&str> = with_tables
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let title = match explicit_title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => sanitize_card_title(t),
        None => {
            if let Some(&first) = lines.first() {
                if get_message_card_fence_opening(first).is_none() {
                    lines.remove(0);
                    sanitize_card_title(first)
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        }
    };

    let mut actions: Vec<Value> = Vec::new();
    let mut card_parts: Vec<MessageCardPart> = Vec::new();
    let mut open_fence: Option<String> = None;

    for line in lines {
        let fence = fence_run(line);
        let after_fence = fence.map_or("", |run| &line[run.len()..]);

        if let Some(open_run) = &open_fence {
            if let Some(run) = fence {
                if run.chars().next() == open_run.chars().next()
                    && run.len() >= open_run.len()
                    && after_fence.trim().is_empty()
                {
                    open_fence = None;
                }
            }
            card_parts.push(MessageCardPart::Text(escape_message_card_code(line)));
            continue;
        }

        if let Some(opening) = get_message_card_fence_opening(line) {
            open_fence = Some(opening.to_owned());
            card_parts.push(MessageCardPart::Text(escape_message_card_code(line)));
            continue;
        }

        let links = find_message_card_links(line);
        for link in &links {
            let name = unescape_markdown_backslashes(&link.text);
            actions.push(json!({
                "@type": "OpenUri",
                "name": name,
                "targets": [{ "os": "default", "uri": link.url }]
            }));
        }

        if is_only_links(line, &links) {
            continue;
        }

        let line_without_links = with_links_as_text(line, &links).trim().to_owned();
        if let Some(fact) = find_fact(&line_without_links) {
            let name = fact.name.trim();
            let value = fact.value.trim();
            if is_text_label_key(&to_label_key(name)) || value.is_empty() {
                let colon = if fact.is_full_width_colon {
                    FULL_WIDTH_COLON.to_string()
                } else {
                    ":".to_owned()
                };
                card_parts.push(MessageCardPart::Text(format!("**{name}{colon}** {value}")));
            } else {
                card_parts.push(MessageCardPart::Fact {
                    name: name.to_owned(),
                    value: value.to_owned(),
                });
            }
        } else if !line_without_links.is_empty() {
            card_parts.push(MessageCardPart::Text(sanitize_markdown_text(
                &line_without_links,
            )));
        }
    }

    let summary = unescape_markdown_backslashes(&title);
    let mut payload = Map::new();
    payload.insert("@type".to_owned(), json!("MessageCard"));
    payload.insert(
        "@context".to_owned(),
        json!("https://schema.org/extensions"),
    );
    payload.insert("title".to_owned(), json!(title));
    payload.insert("summary".to_owned(), json!(summary));

    let sections = to_message_card_sections(&card_parts);
    if !sections.is_empty() {
        payload.insert("sections".to_owned(), Value::Array(sections));
    }
    if !actions.is_empty() {
        payload.insert("potentialAction".to_owned(), Value::Array(actions));
    }
    Value::Object(payload)
}

/// Builds a legacy Teams Incoming Webhook `MessageCard` directly from a single
/// Markdown document (first non-fence line becomes `title`, pipe tables become HTML
/// tables, `**Label:** value` lines become section `facts`, and `[text](url)` links
/// become `potentialAction` `OpenUri` buttons), fitted strictly within
/// `MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES` (`24 KiB`, `max(utf16, utf8)`),
/// matching Node's `MicrosoftTeamsUtil.buildMessageCardFromMarkdown`.
pub fn build_incoming_webhook_message_card_from_markdown(markdown: &str) -> Value {
    let text_no_data = ChatInlineImages::to_text(markdown);
    let fitted_text = MicrosoftTeamsMessageSize::fit_markdown_text(
        &text_no_data,
        |candidate| {
            let card = build_message_card_from_fitted_parts(None, candidate);
            MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&card)
        },
        MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    );
    build_message_card_from_fitted_parts(None, &fitted_text)
}

/// Builds a legacy Teams Incoming Webhook `MessageCard` with `sections`, `facts`,
/// `potentialAction` buttons, and Markdown-table HTML conversion, fitted strictly within
/// `MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES` (`24 KiB`, `max(utf16, utf8)`).
///
/// When `title` is non-empty, it is used as the card title/summary and `markdown`
/// populates `sections` and `potentialAction`. When `title` is empty, the first
/// non-fence line of `markdown` becomes the title, matching Node's
/// `buildMessageCardFromMarkdown`.
pub fn build_incoming_webhook_message_card(title: &str, markdown: &str) -> Value {
    let explicit_title = (!title.trim().is_empty()).then_some(title);
    let text_no_data = ChatInlineImages::to_text(markdown);
    let fitted_text = MicrosoftTeamsMessageSize::fit_markdown_text(
        &text_no_data,
        |candidate| {
            let card = build_message_card_from_fitted_parts(explicit_title, candidate);
            MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&card)
        },
        MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    );
    build_message_card_from_fitted_parts(explicit_title, &fitted_text)
}

#[derive(Debug, Clone)]
struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

/// Outcome of posting a proactive Adaptive Card activity to Microsoft Teams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsActivityResult {
    /// Teams activity ID returned by Bot Framework.
    pub activity_id: String,
    /// UTF-16 budget rung that succeeded (`40960`, `20480`, or `0`).
    pub budget_used: usize,
    /// True when inline images had to be stripped after HTTP 400/413.
    pub stripped_images: bool,
}

/// One proactive card send: where it goes, and what the card is built from.
struct ProactiveCard<'a> {
    service_url: String,
    conversation_id: &'a str,
    bot_token: &'a str,
    title: &'a str,
    markdown: &'a str,
    buttons: &'a [TeamsCardButton],
    /// Who the Markdown mentions, as it writes them (`<at>Ana</at>`).
    mentions: &'a [WorkspaceMention],
}

impl ProactiveCard<'_> {
    fn card(&self, budget: usize, include_images: bool) -> Value {
        let mut card = build_adaptive_card_v15(
            self.title,
            self.markdown,
            self.buttons,
            budget,
            include_images,
        );
        let entities = mention_entities(self.markdown, self.mentions);
        if !entities.is_empty() {
            card["msteams"] = json!({ "entities": entities });
        }
        card
    }
}

/// The entities Teams reads a card's mentions by
/// (`WorkspaceMentions.getMicrosoftTeamsEntities`): one for each of `mentions` `markdown`
/// writes, once.
fn mention_entities(markdown: &str, mentions: &[WorkspaceMention]) -> Vec<Value> {
    let mut seen: Vec<&str> = Vec::new();
    let mut entities = Vec::new();
    for mention in mentions {
        if seen.contains(&mention.text.as_str()) || !markdown.contains(&mention.text) {
            continue;
        }
        seen.push(&mention.text);
        entities.push(json!({
            "type": "mention",
            "text": mention.text,
            "mentioned": { "id": mention.workspace_user_id, "name": mention.name },
        }));
    }
    entities
}

/// Whether an Adaptive Card's body shows an `Image` element.
fn card_has_image(card: &Value) -> bool {
    card["body"]
        .as_array()
        .is_some_and(|body| body.iter().any(|element| element["type"] == "Image"))
}

/// A Microsoft Teams team's Bot Connector details (`GET /v3/teams/{teamId}`, Node's
/// `BotFrameworkRouting.getTeamDetails`): its Microsoft Graph group id and display name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamsTeamDetails {
    /// The team's Microsoft Graph group id (`aadGroupId`).
    pub aad_group_id: Option<String>,
    /// The team's display name (`name`).
    pub name: Option<String>,
}

/// The text of a Teams message body, which is HTML: every tag and comment taken out, and an
/// unclosed one to the end (`removeHtmlMarkup`). A typed `<` stays the `&lt;` it was sent as.
fn text_of_html(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let markup = &rest[open..];
        let end = if markup.starts_with("<!--") {
            markup.find("-->").map(|end| end + 3)
        } else {
            let mut quote = None;
            let mut is_value_next = false;
            markup.char_indices().find_map(|(index, c)| {
                match quote {
                    Some(open) if c == open => quote = None,
                    Some(_) => {}
                    None if c == '>' => return Some(index + 1),
                    None if is_value_next && matches!(c, '"' | '\'') => {
                        quote = Some(c);
                        is_value_next = false;
                    }
                    None if c == '=' => is_value_next = true,
                    None if !c.is_whitespace() => is_value_next = false,
                    None => {}
                }
                None
            })
        };
        rest = end.map_or("", |end| &markup[end..]);
    }
    text.push_str(rest);
    text.trim().to_owned()
}

/// What people and apps wrote on one page of a channel's messages, since `oldest`.
fn teams_channel_messages(page: &Value, oldest: Option<DateTime<Utc>>) -> Vec<ChannelMessage> {
    let mut messages = Vec::new();
    for message in page
        .get("value")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let at = |pointer: &str| -> Option<String> {
            message
                .pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let text = text_of_html(&at("/body/content").unwrap_or_default());
        // "systemEventMessage": someone joined, a tab was added.
        if at("/messageType").as_deref() != Some("message") || text.is_empty() {
            continue;
        }
        let timestamp = at("/createdDateTime")
            .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
            .map_or_else(Utc::now, |at| at.with_timezone(&Utc));
        if oldest.is_some_and(|oldest| timestamp < oldest) {
            continue;
        }
        messages.push(ChannelMessage {
            text,
            user_id: at("/from/user/id"),
            username: at("/from/user/displayName"),
            timestamp,
        });
    }
    messages
}

/// Microsoft Teams Bot Framework, Graph token exchange, and Incoming Webhook client.
#[derive(Debug, Clone)]
pub struct MicrosoftTeamsClient {
    /// Configured sovereign cloud.
    pub cloud: MicrosoftTeamsCloud,
    /// Optional Entra ID sign-in origin override for local mock tests.
    pub sign_in_origin_override: Option<String>,
    /// Optional Microsoft Graph origin override for local mock tests: where the
    /// Graph calls that read it ([`Self::graph_origin`]) go. A token is still
    /// asked for the cloud's own Graph.
    pub graph_origin_override: Option<String>,
    /// When `true` (default in production), enforces strict `serviceUrl` & webhook host allowlists.
    pub enforce_microsoft_hosts: bool,
    /// Maximum retries on HTTP 429 (`Retry-After`), 408/425/5xx, or transient transport errors.
    pub retry_max_attempts: usize,
    /// Base delay for exponential backoff when no `Retry-After` header is present.
    pub retry_base_delay: Duration,
    /// Upper bound on any single retry delay.
    pub retry_max_delay: Duration,
    client: Client,
    token_cache: Arc<Mutex<HashMap<String, CachedToken>>>,
    token_refresh_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl MicrosoftTeamsClient {
    /// Creates a client for `cloud`. Pass `enforce_microsoft_hosts = true` in production.
    pub fn new(cloud: MicrosoftTeamsCloud, enforce_microsoft_hosts: bool) -> Self {
        let client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self {
            cloud,
            sign_in_origin_override: None,
            graph_origin_override: None,
            enforce_microsoft_hosts,
            retry_max_attempts: DEFAULT_TEAMS_RETRY_MAX_ATTEMPTS,
            retry_base_delay: DEFAULT_TEAMS_RETRY_BASE_DELAY,
            retry_max_delay: DEFAULT_TEAMS_RETRY_MAX_DELAY,
            client,
            token_cache: Arc::new(Mutex::new(HashMap::new())),
            token_refresh_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The Microsoft Graph origin calls go to: the cloud's, unless a test
    /// overrides it.
    pub fn graph_origin(&self) -> &str {
        self.graph_origin_override
            .as_deref()
            .unwrap_or(self.cloud.hosts().graph_origin)
            .trim_end_matches('/')
    }

    /// The Entra ID sign-in origin token requests go to: the cloud's, unless
    /// a test overrides it.
    pub fn sign_in_origin(&self) -> &str {
        self.sign_in_origin_override
            .as_deref()
            .unwrap_or(self.cloud.hosts().sign_in_origin)
            .trim_end_matches('/')
    }

    /// Where a proactive send or a roster read goes for a team: the stored
    /// `serviceUrl` (any URL when host enforcement is off, for local mocks),
    /// else the cloud's default. With enforcement on, a stored URL that is not
    /// a Teams host is refused.
    pub fn service_url_of(&self, stored_url: Option<&str>) -> Result<String, TeamsError> {
        self.resolve_service_url(stored_url)
    }

    fn cached_valid_token(&self, cache_key: &str) -> Option<String> {
        let guard = self.token_cache.lock();
        guard.get(cache_key).and_then(|entry| {
            (entry.expires_at > Instant::now() + Duration::from_secs(TOKEN_REFRESH_BUFFER_SECS))
                .then(|| entry.access_token.clone())
        })
    }

    fn single_flight_lock(&self, cache_key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.token_refresh_locks.lock();
        Arc::clone(
            locks
                .entry(cache_key.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// A token for `scope` with these credentials: one kept from an earlier
    /// request while it is valid, else asked of Entra ID. With `tells_sign_in`,
    /// how a request that was made went is told to OneUptime Health
    /// (`WorkspaceAppOutcomes.microsoftTeamsSignedIn` and `SignInFailed`,
    /// #12944): a token Entra gave, or what it refused it with. A token kept
    /// from an earlier request says nothing, and is not told.
    async fn exchange_oauth_token(
        &self,
        tenant_id: &str,
        client_id: &str,
        client_secret: &str,
        scope: &str,
        tells_sign_in: bool,
    ) -> Result<String, TeamsError> {
        let tell = |outcome: MicrosoftTeamsSignInOutcome| {
            if tells_sign_in {
                let _ = workspace_app_outcomes::microsoft_teams_sign_in(outcome);
            }
        };
        let cache_key = format!("{tenant_id}:{client_id}:{scope}");
        if let Some(token) = self.cached_valid_token(&cache_key) {
            return Ok(token);
        }

        // Single-flight refresh lock per (tenant, client, scope): concurrent
        // callers wait for the in-flight refresh instead of issuing duplicate
        // token requests to Entra ID.
        let lock = self.single_flight_lock(&cache_key);
        let _refresh_guard = lock.lock().await;
        if let Some(token) = self.cached_valid_token(&cache_key) {
            return Ok(token);
        }

        let origin = self
            .sign_in_origin_override
            .as_deref()
            .unwrap_or(self.cloud.hosts().sign_in_origin);
        // The tenant is one path segment, escaped as Node's `encodeURIComponent`
        // escapes it, so no tenant value can point the request elsewhere.
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            origin.trim_end_matches('/'),
            utf8_percent_encode(tenant_id.trim(), URI_COMPONENT)
        );
        let mut attempt = 0usize;
        let resp = loop {
            match self
                .client
                .post(&url)
                .form(&[
                    ("grant_type", "client_credentials"),
                    ("client_id", client_id),
                    ("client_secret", client_secret),
                    ("scope", scope),
                ])
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success()
                        && attempt < self.retry_max_attempts
                        && is_retryable_teams_status(status)
                    {
                        let delay = teams_retry_delay(
                            Some(resp.headers()),
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    break resp;
                }
                Err(err) => {
                    if attempt < self.retry_max_attempts {
                        let delay = teams_retry_delay(
                            None,
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    let message = err.to_string();
                    let detail = err.without_url().to_string();
                    tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                        entra_not_answered(&detail),
                    ));
                    return Err(TeamsError::TokenExchange(message));
                }
            }
        };
        let status = resp.status();
        if !status.is_success() {
            // A refusal is its status and Entra ID's reason, when the body
            // carries one (a proxy's HTML error page does not).
            let text = resp.text().await.unwrap_or_default();
            tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                read_entra_token_answer(status.as_u16(), status.canonical_reason(), &text),
            ));
            let body: Value = serde_json::from_str(&text).unwrap_or_default();
            return Err(TeamsError::TokenExchange(format!(
                "HTTP {}: {}",
                status.as_u16(),
                body.get("error_description")
                    .or_else(|| body.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("token request rejected")
            )));
        }
        let body: Value = match resp.json().await {
            Ok(body) => body,
            Err(e) => {
                tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                    entra_not_answered("Microsoft Entra ID answered without a token."),
                ));
                return Err(TeamsError::TokenExchange(format!(
                    "invalid token JSON: {e}"
                )));
            }
        };
        let Some(token) = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                entra_not_answered("Microsoft Entra ID answered without a token."),
            ));
            return Err(TeamsError::TokenExchange("missing access_token".to_owned()));
        };
        tell(MicrosoftTeamsSignInOutcome::SignedIn);
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3_600);
        self.token_cache.lock().insert(
            cache_key,
            CachedToken {
                access_token: token.clone(),
                expires_at: Instant::now() + Duration::from_secs(expires_in),
            },
        );
        Ok(token)
    }

    /// Exchanges a single-tenant Bot Framework access token (`<= 300s` expiry refresh buffer).
    pub async fn get_bot_access_token(
        &self,
        tenant_id: &str,
        client_id: &str,
        client_secret: &str,
    ) -> Result<String, TeamsError> {
        self.exchange_oauth_token(
            tenant_id,
            client_id,
            client_secret,
            self.cloud.hosts().bot_oauth_scope,
            true,
        )
        .await
    }

    /// Exchanges a per-project Microsoft Graph access token (`<= 300s` expiry refresh buffer).
    pub async fn get_graph_access_token(
        &self,
        tenant_id: &str,
        client_id: &str,
        client_secret: &str,
    ) -> Result<String, TeamsError> {
        let scope = format!("{}/.default", self.cloud.hosts().graph_origin);
        self.exchange_oauth_token(tenant_id, client_id, client_secret, &scope, false)
            .await
    }

    /// Posts an Adaptive Card built elsewhere as the bot's message in a channel or a chat, with
    /// `summary` as what its notification says (`sendAdaptiveCardToChannel`): its activity.
    /// `service_url` is one [`Self::service_url_of`] resolved.
    pub async fn send_card(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        card: &Value,
        summary: Option<&str>,
    ) -> Result<String, TeamsError> {
        self.post_activity_once(service_url, conversation_id, bot_token, card, summary)
            .await
    }

    /// Fetches team details (`aadGroupId` and `name`) from the Bot Connector
    /// (`GET {serviceUrl}/v3/teams/{encodeURIComponent(teamId)}`, Node's
    /// `BotFrameworkRouting.getTeamDetails`).
    pub async fn fetch_team_details(
        &self,
        service_url: Option<&str>,
        team_id: &str,
        bot_token: &str,
    ) -> Result<TeamsTeamDetails, TeamsError> {
        let team_id = team_id.trim();
        if team_id.is_empty() {
            return Ok(TeamsTeamDetails::default());
        }
        let base_url = self.resolve_service_url(service_url)?;
        let url = format!(
            "{}/v3/teams/{}",
            base_url.trim_end_matches('/'),
            utf8_percent_encode(team_id, URI_COMPONENT)
        );
        let response = self
            .client
            .get(&url)
            .bearer_auth(bot_token)
            .send()
            .await
            .map_err(|error| TeamsError::Transport(error.without_url().to_string()))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !status.is_success() {
            let code = parsed
                .pointer("/error/code")
                .or_else(|| parsed.get("code"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            return Err(TeamsError::Api {
                status_code: status.as_u16(),
                code,
                message: text,
            });
        }
        let field = |name: &str| {
            parsed
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Ok(TeamsTeamDetails {
            aad_group_id: field("aadGroupId"),
            name: field("name"),
        })
    }

    /// Deletes an activity the bot posted. One that is not there any more - somebody deleted
    /// it - is deleted.
    pub async fn delete_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
    ) -> Result<(), TeamsError> {
        let url = format!(
            "{}/v3/conversations/{}/activities/{}",
            service_url.trim_end_matches('/'),
            conversation_id.trim(),
            activity_id.trim()
        );
        let response = self
            .client
            .delete(&url)
            .bearer_auth(bot_token)
            .send()
            .await
            .map_err(|error| TeamsError::Transport(error.without_url().to_string()))?;
        let status = response.status();
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        let message = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
        let code = answer
            .pointer("/error/code")
            .or_else(|| answer.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if matches!(
            code.as_deref(),
            Some("NotFound" | "ActivityNotFoundInConversation")
        ) {
            return Ok(());
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code,
            message,
        })
    }

    /// Sends an arbitrary Bot Framework activity (`MicrosoftTeamsAiAnswer.toActivity`, typing
    /// indicator, or text reply) to `conversation_id`, returning its activity ID.
    pub async fn send_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        activity: &Value,
    ) -> Result<String, TeamsError> {
        self.post_activity(service_url, conversation_id, bot_token, activity)
            .await
    }

    /// Sends a Bot Framework `{ "type": "typing" }` activity in a personal or group chat while
    /// OneUptime AI writes an answer (`MicrosoftTeams.sendAnswerPlaceholder`).
    pub async fn send_typing(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
    ) -> Result<(), TeamsError> {
        let activity = json!({ "type": "typing" });
        let _ = self
            .post_activity(service_url, conversation_id, bot_token, &activity)
            .await?;
        Ok(())
    }

    /// Replaces an existing Bot Framework activity in place (`PUT .../activities/{activity_id}`)
    /// with an arbitrary activity payload (such as an AI-labeled answer replacing `"Looking into it…"`).
    pub async fn update_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
        activity: &Value,
    ) -> Result<(), TeamsError> {
        let mut payload = activity.clone();
        if let Some(map) = payload.as_object_mut() {
            map.insert("id".to_owned(), json!(activity_id));
        }
        let response = self
            .client
            .put(format!(
                "{}/v3/conversations/{}/activities/{}",
                service_url.trim_end_matches('/'),
                conversation_id.trim(),
                activity_id.trim()
            ))
            .bearer_auth(bot_token)
            .json(&payload)
            .send()
            .await
            .map_err(|err| TeamsError::Transport(err.to_string()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let message = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: answer
                .pointer("/error/code")
                .or_else(|| answer.get("code"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            message,
        })
    }

    /// Says something in a channel's thread or a chat as the bot, in Markdown
    /// (`sendTextReplyToChannelThread`): its activity. A thread's `conversation_id` is
    /// `<channel>;messageid=<its first message>`.
    pub async fn send_text(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        markdown: &str,
    ) -> Result<String, TeamsError> {
        let activity = json!({
            "type": "message",
            "text": markdown,
            "textFormat": "markdown"
        });
        self.post_activity(service_url, conversation_id, bot_token, &activity)
            .await
    }

    async fn post_activity_once(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        card: &Value,
        summary: Option<&str>,
    ) -> Result<String, TeamsError> {
        let mut activity = json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": card
            }]
        });
        if let Some(summary) = summary.filter(|summary| !summary.trim().is_empty()) {
            activity["summary"] = json!(summary);
        }
        self.post_activity(service_url, conversation_id, bot_token, &activity)
            .await
    }

    /// Posts an activity as the bot, asked again while Microsoft Teams is busy.
    async fn post_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        activity: &Value,
    ) -> Result<String, TeamsError> {
        let url = format!(
            "{}/v3/conversations/{}/activities",
            service_url.trim_end_matches('/'),
            conversation_id.trim()
        );
        let mut attempt = 0usize;
        let resp = loop {
            match self
                .client
                .post(&url)
                .bearer_auth(bot_token)
                .json(activity)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success()
                        && attempt < self.retry_max_attempts
                        && is_retryable_teams_status(status)
                    {
                        let delay = teams_retry_delay(
                            Some(resp.headers()),
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    break resp;
                }
                Err(err) => {
                    if attempt < self.retry_max_attempts {
                        let delay = teams_retry_delay(
                            None,
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    return Err(TeamsError::Transport(err.to_string()));
                }
            }
        };
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(parsed
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned());
        }
        let err_code = parsed
            .pointer("/error/code")
            .or_else(|| parsed.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: err_code,
            message: text,
        })
    }

    /// Where a proactive send goes: the stored `serviceUrl` (any URL when host
    /// enforcement is off, for local mocks), else the cloud's default. With
    /// enforcement on, a stored URL that is not a Teams host is refused.
    fn resolve_service_url(&self, stored_url: Option<&str>) -> Result<String, TeamsError> {
        match stored_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(url) if !self.enforce_microsoft_hosts => Ok(url.to_owned()),
            stored => MicrosoftTeamsServiceUrl::resolve(stored, self.cloud),
        }
    }

    /// Posts `card` (built at `budget`). When Teams refuses a card that shows
    /// images in a way the images can have caused (HTTP 400 / 413), the same
    /// card with each image as its alt text is posted at the same budget, and
    /// every later rung leaves the images out. `card` ends as the last card posted.
    async fn post_card_at_budget(
        &self,
        send: &ProactiveCard<'_>,
        budget: usize,
        include_images: &mut bool,
        card: &mut Value,
    ) -> Result<TeamsActivityResult, TeamsError> {
        match self.post_card(send, card).await {
            Ok(activity_id) => Ok(TeamsActivityResult {
                activity_id,
                budget_used: budget,
                stripped_images: !*include_images,
            }),
            Err(err) if card_has_image(card) && err.may_be_refused_for_images() => {
                *include_images = false;
                *card = send.card(budget, false);
                let activity_id = self.post_card(send, card).await?;
                Ok(TeamsActivityResult {
                    activity_id,
                    budget_used: budget,
                    stripped_images: true,
                })
            }
            Err(err) => Err(err),
        }
    }

    async fn post_card(
        &self,
        send: &ProactiveCard<'_>,
        card: &Value,
    ) -> Result<String, TeamsError> {
        self.post_activity_once(
            &send.service_url,
            send.conversation_id,
            send.bot_token,
            card,
            None,
        )
        .await
    }

    /// Sends a proactive Adaptive Card v1.5 activity stepping down the exact
    /// `[40 KiB, 20 KiB, 0]` UTF-16 budget retry ladder on HTTP `413` /
    /// `MessageSizeTooBig`, and stripping inline images if Teams rejects them.
    /// Only a "too large" refusal moves on to the next rung; a rung whose card
    /// is the one just refused is skipped, and the last refusal is the error
    /// (Node `MicrosoftTeamsReplies.sendCardWithinSizeLimit`).
    pub async fn send_proactive_card(
        &self,
        service_url: Option<&str>,
        conversation_id: &str,
        bot_token: &str,
        title: &str,
        markdown: &str,
        buttons: &[TeamsCardButton],
    ) -> Result<TeamsActivityResult, TeamsError> {
        self.send_proactive_card_mentioning(
            service_url,
            conversation_id,
            bot_token,
            (title, markdown),
            buttons,
            &[],
        )
        .await
    }

    /// [`Self::send_proactive_card`] of a `(title, Markdown)` that mentions people: Teams
    /// notifies each of `mentions` the Markdown writes.
    pub async fn send_proactive_card_mentioning(
        &self,
        service_url: Option<&str>,
        conversation_id: &str,
        bot_token: &str,
        (title, markdown): (&str, &str),
        buttons: &[TeamsCardButton],
        mentions: &[WorkspaceMention],
    ) -> Result<TeamsActivityResult, TeamsError> {
        let send = ProactiveCard {
            service_url: self.resolve_service_url(service_url)?,
            conversation_id,
            bot_token,
            title,
            markdown,
            buttons,
            mentions,
        };
        let [first_budget, smaller_budgets @ ..] = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
        let mut include_images = true;
        let mut card = send.card(first_budget, include_images);
        let mut result = self
            .post_card_at_budget(&send, first_budget, &mut include_images, &mut card)
            .await;
        for budget in smaller_budgets {
            if !result.as_ref().is_err_and(TeamsError::is_message_too_large) {
                break;
            }
            let smaller = send.card(budget, include_images);
            if smaller == card {
                continue;
            }
            card = smaller;
            result = self
                .post_card_at_budget(&send, budget, &mut include_images, &mut card)
                .await;
        }
        result
    }

    /// Opens (or retrieves) a 1:1 personal Bot Framework conversation with `user_id`
    /// (`POST {serviceUrl}/v3/conversations`, `#14450` Finding 3).
    pub async fn create_personal_conversation(
        &self,
        service_url: Option<&str>,
        bot_token: &str,
        bot_id: &str,
        user_id: &str,
        tenant_id: &str,
    ) -> Result<String, TeamsError> {
        let resolved = self.resolve_service_url(service_url)?;
        let url = format!("{}/v3/conversations", resolved.trim_end_matches('/'));
        let body = json!({
            "bot": { "id": bot_id },
            "members": [{ "id": user_id }],
            "channelData": {
                "tenant": { "id": tenant_id }
            },
            "isGroup": false,
        });
        let resp = self
            .client
            .post(&url)
            .bearer_auth(bot_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| TeamsError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            let conv_id = parsed
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    TeamsError::Transport(
                        "Teams createConversation response missing conversation id".to_owned(),
                    )
                })?;
            return Ok(conv_id.to_owned());
        }
        let err_code = parsed
            .pointer("/error/code")
            .or_else(|| parsed.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: err_code,
            message: text,
        })
    }

    /// Draws a card again as `card`, built elsewhere, with `summary` as what its notification says
    /// (`MicrosoftTeamsUtil.updateMessage`). `service_url` is one [`Self::service_url_of`]
    /// resolved.
    pub async fn update_card(
        &self,
        service_url: &str,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
        card: &Value,
        summary: Option<&str>,
    ) -> Result<(), TeamsError> {
        let mut activity = json!({
            "type": "message",
            "id": activity_id,
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": card
            }]
        });
        if let Some(summary) = summary.filter(|summary| !summary.trim().is_empty()) {
            activity["summary"] = json!(summary);
        }
        let response = self
            .client
            .put(format!(
                "{}/v3/conversations/{}/activities/{}",
                service_url.trim_end_matches('/'),
                conversation_id.trim(),
                activity_id.trim()
            ))
            .bearer_auth(bot_token)
            .json(&activity)
            .send()
            .await
            .map_err(|err| TeamsError::Transport(err.to_string()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let message = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: answer
                .pointer("/error/code")
                .or_else(|| answer.get("code"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            message,
        })
    }

    /// Updates an existing Bot Framework Adaptive Card activity in place
    /// (`PUT {serviceUrl}/v3/conversations/{conversationId}/activities/{activityId}`).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_proactive_card(
        &self,
        service_url: Option<&str>,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
        title: &str,
        markdown: &str,
        buttons: &[TeamsCardButton],
    ) -> Result<String, TeamsError> {
        let resolved = self.resolve_service_url(service_url)?;
        let card = build_adaptive_card_v15(
            title,
            markdown,
            buttons,
            MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[0],
            true,
        );
        self.update_card(
            &resolved,
            conversation_id,
            activity_id,
            bot_token,
            &card,
            None,
        )
        .await?;
        Ok(activity_id.to_owned())
    }

    /// Creates a standard channel in a Microsoft Teams team via Microsoft Graph.
    pub async fn create_team_channel(
        &self,
        graph_token: &str,
        team_id: &str,
        display_name: &str,
        description: Option<&str>,
    ) -> Result<(String, String), TeamsError> {
        let graph = self.cloud.hosts().graph_origin.trim_end_matches('/');
        let url = format!("{graph}/v1.0/teams/{}/channels", team_id.trim());
        let body = json!({
            "displayName": display_name,
            "description": description.unwrap_or(""),
            "membershipType": "standard",
        });
        let resp = self
            .client
            .post(&url)
            .bearer_auth(graph_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| TeamsError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            let id = parsed
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = parsed
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(display_name)
                .to_owned();
            return Ok((id, name));
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: parsed
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: text,
        })
    }

    /// Lists channels in a Microsoft Teams team via Microsoft Graph.
    pub async fn list_team_channels(
        &self,
        graph_token: &str,
        team_id: &str,
    ) -> Result<Vec<(String, String)>, TeamsError> {
        let graph = self.cloud.hosts().graph_origin.trim_end_matches('/');
        let url = format!("{graph}/v1.0/teams/{}/channels", team_id.trim());
        let resp = self
            .client
            .get(&url)
            .bearer_auth(graph_token)
            .send()
            .await
            .map_err(|e| TeamsError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            let items = parsed
                .get("value")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let id = item.get("id")?.as_str()?.to_owned();
                            let name = item.get("displayName")?.as_str()?.to_owned();
                            Some((id, name))
                        })
                        .collect()
                })
                .unwrap_or_default();
            return Ok(items);
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: parsed
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: text,
        })
    }

    /// What was said in a channel since `oldest`, oldest first: its latest `limit` messages at
    /// most (`MicrosoftTeamsUtil.getChannelMessages`). A page that fails keeps what was read
    /// before it.
    pub async fn channel_messages(
        &self,
        graph_token: &str,
        team_id: &str,
        channel_id: &str,
        limit: usize,
        oldest: Option<DateTime<Utc>>,
    ) -> Result<Vec<ChannelMessage>, TeamsError> {
        let mut url = format!(
            "{}/v1.0/teams/{}/channels/{}/messages?$top={}",
            self.cloud.hosts().graph_origin.trim_end_matches('/'),
            team_id.trim(),
            channel_id.trim(),
            limit.clamp(1, 50)
        );
        let mut messages: Vec<ChannelMessage> = Vec::new();
        for _ in 0..MAX_CHANNEL_HISTORY_PAGES {
            let page = match self.graph_get(graph_token, &url).await {
                Ok(page) => page,
                Err(_) if !messages.is_empty() => break,
                Err(error) => return Err(error),
            };
            messages.extend(teams_channel_messages(&page, oldest));
            let next = page.get("@odata.nextLink").and_then(Value::as_str);
            match next.map(|next| validate_graph_next_link(next, self.cloud)) {
                Some(Ok(next)) if messages.len() < limit => url = next.to_string(),
                _ => break,
            }
        }
        messages.sort_by_key(|message| message.timestamp);
        let surplus = messages.len().saturating_sub(limit);
        Ok(messages.split_off(surplus))
    }

    async fn graph_get(&self, graph_token: &str, url: &str) -> Result<Value, TeamsError> {
        let response = self
            .client
            .get(url)
            .bearer_auth(graph_token)
            .send()
            .await
            .map_err(|error| TeamsError::Transport(error.to_string()))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(parsed);
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: parsed
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: text,
        })
    }

    /// Fetches recent raw chat messages for a 1:1 / personal Teams chat via Microsoft Graph
    /// (`GET /v1.0/chats/{chatId}/messages?$top={limit}`).
    pub async fn chat_messages_raw(
        &self,
        graph_token: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<Value>, TeamsError> {
        let encoded_chat = utf8_percent_encode(chat_id.trim(), URI_COMPONENT).to_string();
        let url = format!(
            "{}/v1.0/chats/{encoded_chat}/messages?$top={}",
            self.graph_origin(),
            limit.clamp(1, 50)
        );
        let page = self.graph_get(graph_token, &url).await?;
        Ok(page
            .get("value")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Fetches a Teams channel thread's replies plus its root message via Microsoft Graph
    /// (`MicrosoftTeams.getConversationHistoryTurns`).
    pub async fn channel_thread_messages_raw(
        &self,
        graph_token: &str,
        team_id: &str,
        channel_id: &str,
        root_message_id: &str,
        limit: usize,
    ) -> Result<Vec<Value>, TeamsError> {
        let origin = self.graph_origin();
        let team = team_id.trim();
        let channel = channel_id.trim();
        let root = root_message_id.trim();
        let replies_url = format!(
            "{origin}/v1.0/teams/{team}/channels/{channel}/messages/{root}/replies?$top={}",
            limit.clamp(1, 50)
        );
        let mut raw_messages = match self.graph_get(graph_token, &replies_url).await {
            Ok(page) => page
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let root_url = format!("{origin}/v1.0/teams/{team}/channels/{channel}/messages/{root}");
        if let Ok(root_msg) = self.graph_get(graph_token, &root_url).await {
            raw_messages.push(root_msg);
        }
        Ok(raw_messages)
    }

    /// Archives a Microsoft Teams channel via Microsoft Graph.
    pub async fn archive_team_channel(
        &self,
        graph_token: &str,
        team_id: &str,
        channel_id: &str,
    ) -> Result<(), TeamsError> {
        let graph = self.cloud.hosts().graph_origin.trim_end_matches('/');
        let url = format!(
            "{graph}/v1.0/teams/{}/channels/{}/archive",
            team_id.trim(),
            channel_id.trim()
        );
        let resp = self
            .client
            .post(&url)
            .bearer_auth(graph_token)
            .json(&json!({}))
            .send()
            .await
            .map_err(|e| TeamsError::Transport(e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let text = resp.text().await.unwrap_or_default();
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: None,
            message: text,
        })
    }

    /// Sends a `MessageCard` (`<= 24 KiB`) to an allowlisted Teams Incoming Webhook URL.
    pub async fn send_incoming_webhook(
        &self,
        webhook_url: &str,
        title: &str,
        markdown: &str,
    ) -> Result<(), TeamsError> {
        if self.enforce_microsoft_hosts && !is_valid_teams_incoming_webhook_url(webhook_url) {
            return Err(TeamsError::UntrustedWebhookUrl(webhook_url.to_owned()));
        }
        let card = build_incoming_webhook_message_card(title, markdown);
        let mut attempt = 0usize;
        let resp = loop {
            match self.client.post(webhook_url).json(&card).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success()
                        && attempt < self.retry_max_attempts
                        && is_retryable_teams_status(status)
                    {
                        let delay = teams_retry_delay(
                            Some(resp.headers()),
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    break resp;
                }
                Err(err) => {
                    if attempt < self.retry_max_attempts {
                        let delay = teams_retry_delay(
                            None,
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    return Err(TeamsError::Transport(err.to_string()));
                }
            }
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(TeamsError::Api {
                status_code: status,
                code: None,
                message: text,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod channel_message_tests {
    use super::*;

    #[test]
    fn a_channels_messages_are_read_as_text() -> Result<(), Box<dyn std::error::Error>> {
        let page = json!({ "value": [
            { "messageType": "message", "createdDateTime": "2026-03-05T05:20:00Z",
              "from": { "user": { "id": "u1", "displayName": "Priya" } },
              "body": { "content": "<div title=\"a > b\">Pool at <b>100%</b><!-- <x> --></div> &lt;3" } },
            { "messageType": "systemEventMessage", "createdDateTime": "2026-03-05T05:21:00Z",
              "body": { "content": "<systemEventMessage/>" } },
            { "messageType": "message", "createdDateTime": "2026-03-05T05:22:00Z", "body": { "content": "<p></p>" } },
            { "messageType": "message", "createdDateTime": "2026-03-04T05:20:00Z", "body": { "content": "Before it" } },
            { "messageType": "message", "createdDateTime": "2026-03-05T05:23:00Z",
              "from": { "application": { "displayName": "OneUptime" } }, "body": { "content": "cut <script" } },
        ] });
        let oldest = DateTime::parse_from_rfc3339("2026-03-05T00:00:00Z")?.with_timezone(&Utc);
        let read: Vec<(String, Option<String>)> = teams_channel_messages(&page, Some(oldest))
            .into_iter()
            .map(|message| (message.text, message.username))
            .collect();
        assert_eq!(
            read,
            vec![
                ("Pool at 100% &lt;3".to_owned(), Some("Priya".to_owned())),
                ("cut".to_owned(), None),
            ]
        );
        Ok(())
    }
}
