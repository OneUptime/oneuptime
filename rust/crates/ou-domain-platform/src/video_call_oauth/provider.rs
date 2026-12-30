//! Live OAuth provider client for Google Meet, Microsoft Teams, and Zoom.

use super::token_store::*;
use super::*;
use crate::live_data_source::resolve_and_validate_url;
use crate::state::{OAuthProvider, PlatformConfig};
use crate::PlatformError;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{header, HeaderMap, Method};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::proxy::{routes_domain_through_outbound_proxy, send_through_outbound_proxy};
use serde_json::{json, Value};
use url::Url;
use uuid::Uuid;

/// `VideoCallOAuthAPI`'s refusal of Zoom's events where the installation has not set them up.
pub const ZOOM_EVENTS_NOT_SET_UP: &str = "Zoom events are not set up on this server: ZOOM_APP_CLIENT_ID or ZOOM_APP_WEBHOOK_SECRET_TOKEN is not set.";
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

    pub(super) fn microsoft_sign_in_authority(&self, creds: &VideoCallAppCredentials) -> String {
        let origin = self.config.microsoft_sign_in_origin.trim_end_matches('/');
        match creds.tenant_id.as_deref().map(str::trim) {
            Some(tid) if !tid.is_empty() => format!("{origin}/{tid}"),
            _ => format!("{origin}/organizations"),
        }
    }

    pub(super) fn microsoft_sign_in_scopes(&self, record_and_transcribe: bool) -> Vec<String> {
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

    pub(super) async fn exchange_code(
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

    pub(super) async fn exchange_zoom_code(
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

    pub(super) async fn exchange_google_code(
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

    pub(super) async fn exchange_microsoft_code(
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

    pub(crate) async fn post_json(
        &self,
        url: &str,
        headers: HeaderMap,
        body: String,
    ) -> Result<Value, ExchangeFailure> {
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let send = async {
            if routes_domain_through_outbound_proxy(url) {
                send_through_outbound_proxy(
                    &self.config.ssrf_policy,
                    &retry,
                    Method::POST,
                    url,
                    headers,
                    Some(Bytes::from(body)),
                )
                .await
                .map_err(|err| ExchangeFailure::CouldNotFinish(err.to_string()))
            } else {
                let (_parsed, ips) = resolve_and_validate_url(url, &self.config.ssrf_policy)
                    .await
                    .map_err(ExchangeFailure::CouldNotFinish)?;
                send_pinned_request(
                    &self.config.ssrf_policy,
                    &retry,
                    Method::POST,
                    url,
                    ips,
                    headers,
                    Some(Bytes::from(body)),
                )
                .await
                .map_err(|err| ExchangeFailure::CouldNotFinish(err.to_string()))
            }
        };
        let resp = tokio::time::timeout(HTTP_TIMEOUT, send)
            .await
            .map_err(|_| {
                ExchangeFailure::CouldNotFinish("OAuth provider request timed out.".into())
            })??;
        if !resp.status.is_success() {
            return Err(ExchangeFailure::CouldNotFinish(format!(
                "OAuth provider returned HTTP {}",
                resp.status.as_u16()
            )));
        }
        serde_json::from_slice::<Value>(&resp.body)
            .map_err(|err| ExchangeFailure::CouldNotFinish(format!("Invalid JSON response: {err}")))
    }

    pub(crate) async fn get_json(
        &self,
        url: &str,
        headers: HeaderMap,
    ) -> Result<Value, ExchangeFailure> {
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let send = async {
            if routes_domain_through_outbound_proxy(url) {
                send_through_outbound_proxy(
                    &self.config.ssrf_policy,
                    &retry,
                    Method::GET,
                    url,
                    headers,
                    None,
                )
                .await
                .map_err(|err| ExchangeFailure::CouldNotFinish(err.to_string()))
            } else {
                let (_parsed, ips) = resolve_and_validate_url(url, &self.config.ssrf_policy)
                    .await
                    .map_err(ExchangeFailure::CouldNotFinish)?;
                send_pinned_request(
                    &self.config.ssrf_policy,
                    &retry,
                    Method::GET,
                    url,
                    ips,
                    headers,
                    None,
                )
                .await
                .map_err(|err| ExchangeFailure::CouldNotFinish(err.to_string()))
            }
        };
        let resp = tokio::time::timeout(HTTP_TIMEOUT, send)
            .await
            .map_err(|_| {
                ExchangeFailure::CouldNotFinish("OAuth userinfo request timed out.".into())
            })??;
        if !resp.status.is_success() {
            return Err(ExchangeFailure::CouldNotFinish(format!(
                "OAuth userinfo returned HTTP {}",
                resp.status.as_u16()
            )));
        }
        serde_json::from_slice::<Value>(&resp.body)
            .map_err(|err| ExchangeFailure::CouldNotFinish(format!("Invalid JSON response: {err}")))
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
pub(super) struct VideoCallOAuthAccount {
    pub(super) label: String,
    pub(super) external_user_id: String,
    pub(super) external_account_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct VideoCallOAuthGrant {
    pub(super) tokens: VideoCallOAuthTokens,
    pub(super) account: VideoCallOAuthAccount,
}

#[derive(Debug)]
pub(crate) enum ExchangeFailure {
    NotConfigured,
    PermissionNotGranted,
    WorkAccountRequired,
    CouldNotFinish(String),
}
