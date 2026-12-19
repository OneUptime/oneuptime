//! Video call meeting creation, Google Meet conference-by-space lookup,
//! locked OAuth/AppCredentials token resolution, `IncidentVideoCall`/`AlertVideoCall`
//! model hooks, and `VideoCallRuleExecutor` (`#14449` Findings 3, 4, 5).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgService,
    UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

use crate::teams::MicrosoftTeamsCloud;

/// Table name for incident video calls.
pub const INCIDENT_VIDEO_CALL_TABLE: &str = "IncidentVideoCall";

/// Table name for alert video calls.
pub const ALERT_VIDEO_CALL_TABLE: &str = "AlertVideoCall";

const DEFAULT_ZOOM_TOKEN_URL: &str = "https://zoom.us/oauth/token";
const DEFAULT_ZOOM_API_BASE: &str = "https://api.zoom.us/v2";
const DEFAULT_GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_GOOGLE_MEET_API_BASE: &str = "https://meet.googleapis.com/v2";
const VIDEO_CALL_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const TOKEN_REFRESH_MARGIN_SECS: i64 = 120;
/// How long after a call starts its provider is first asked for its transcript
/// (`CALL_TRANSCRIPT_FIRST_FETCH_AFTER_MS`).
const FIRST_TRANSCRIPT_FETCH_AFTER: ChronoDuration = ChronoDuration::minutes(10);

/// Endpoints and OAuth client credentials used by video-call creation and transcripts.
#[derive(Debug, Clone)]
pub struct VideoCallProviderEndpoints {
    /// Zoom OAuth client ID (`ZOOM_APP_CLIENT_ID`).
    pub zoom_client_id: Option<String>,
    /// Zoom OAuth client secret (`ZOOM_APP_CLIENT_SECRET`).
    pub zoom_client_secret: Option<String>,
    /// Zoom token endpoint.
    pub zoom_token_url: String,
    /// Default Zoom REST API base URL.
    pub zoom_api_base_url: String,
    /// Google OAuth client ID (`GOOGLE_MEET_APP_CLIENT_ID`).
    pub google_client_id: Option<String>,
    /// Google OAuth client secret (`GOOGLE_MEET_APP_CLIENT_SECRET`).
    pub google_client_secret: Option<String>,
    /// Google token endpoint.
    pub google_token_url: String,
    /// Google Meet REST API v2 base URL.
    pub google_meet_api_base_url: String,
    /// Microsoft Entra OAuth client ID (`MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID`).
    pub microsoft_client_id: Option<String>,
    /// Microsoft Entra OAuth client secret (`MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET`).
    pub microsoft_client_secret: Option<String>,
    /// Optional single-tenant Entra ID (`MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID`).
    pub microsoft_tenant_id: Option<String>,
    /// Microsoft Entra sign-in origin (Commercial / GCC High / DoD).
    pub microsoft_sign_in_origin: String,
    /// Microsoft Graph API origin (Commercial / GCC High / DoD).
    pub microsoft_graph_origin: String,
}

impl Default for VideoCallProviderEndpoints {
    fn default() -> Self {
        Self::from_env()
    }
}

impl VideoCallProviderEndpoints {
    /// Reads video call provider app credentials and Microsoft cloud from process env.
    pub fn from_env() -> Self {
        let trimmed = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let raw = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let cloud = MicrosoftTeamsCloud::parse(trimmed("MICROSOFT_TEAMS_CLOUD").as_deref())
            .unwrap_or(MicrosoftTeamsCloud::Commercial);
        let hosts = cloud.hosts();
        Self {
            zoom_client_id: trimmed("ZOOM_APP_CLIENT_ID"),
            zoom_client_secret: raw("ZOOM_APP_CLIENT_SECRET"),
            zoom_token_url: DEFAULT_ZOOM_TOKEN_URL.to_owned(),
            zoom_api_base_url: DEFAULT_ZOOM_API_BASE.to_owned(),
            google_client_id: trimmed("GOOGLE_MEET_APP_CLIENT_ID"),
            google_client_secret: raw("GOOGLE_MEET_APP_CLIENT_SECRET"),
            google_token_url: DEFAULT_GOOGLE_TOKEN_URL.to_owned(),
            google_meet_api_base_url: DEFAULT_GOOGLE_MEET_API_BASE.to_owned(),
            microsoft_client_id: trimmed("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID"),
            microsoft_client_secret: raw("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET"),
            microsoft_tenant_id: trimmed("MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID"),
            microsoft_sign_in_origin: hosts.sign_in_origin.to_owned(),
            microsoft_graph_origin: hosts.graph_origin.to_owned(),
        }
    }
}

/// Meeting created by a provider (Zoom, Google Meet, Microsoft Teams, Slack Huddle, or pasted link).
#[derive(Debug, Clone)]
pub struct CreatedVideoCall {
    /// Canonical `VideoCallProvider` value (`Zoom`, `GoogleMeet`, `MicrosoftTeams`, `SlackHuddle`, `Custom`).
    pub provider: String,
    /// Join URL presented to responders.
    pub join_url: String,
    /// External provider meeting / space ID (used later for transcripts).
    pub external_meeting_id: Option<String>,
}

/// `VideoCallProvider.SlackHuddle`: the huddle of the record's Slack channel.
pub const SLACK_HUDDLE_PROVIDER: &str = "SlackHuddle";

/// `VideoCallProvider.CustomLink`: a meeting link a person gave - a standing bridge a project
/// connects once, or a link pasted on one incident or alert.
pub const CUSTOM_LINK_PROVIDER: &str = "CustomLink";

/// `SLACK_HUDDLE_BASE_URL`: where every Slack conversation's huddle link starts.
const SLACK_HUDDLE_BASE_URL: &str = "https://app.slack.com/huddle";

/// The most a meeting link may hold (`MAX_MEETING_LINK_LENGTH`).
const MAX_MEETING_LINK_LENGTH: usize = 2048;

/// The most of a call's title kept (the column's width); a longer one is cut, not refused.
const MAX_TITLE_LENGTH: usize = 500;

/// What a call of a Slack huddle is called when it was given no title.
const SLACK_HUDDLE_TITLE: &str = "Slack huddle";

/// Whether a write is OneUptime's own (`ProjectReferenceCheck.isServerWrite`): the rule
/// executor's, trusted with the meeting and the rule it names, never a request's.
pub fn is_server_write(props: &InteractionProps) -> bool {
    props.is_root && props.tenant_id.is_none()
}

/// `EventVideoCall.truncateTitle`: a title on one line, without the white space around it,
/// cut to the column's width; none when nothing is left.
pub fn truncate_title(title: Option<&str>) -> Option<String> {
    let words: Vec<&str> = title
        .unwrap_or_default()
        .split(ou_model_hooks::js::is_space)
        .filter(|word| !word.is_empty())
        .collect();
    let title = words.join(" ");
    if title.is_empty() {
        return None;
    }
    if ou_model_hooks::js::length(&title) > MAX_TITLE_LENGTH {
        let kept = ou_model_hooks::js::slice(&title, MAX_TITLE_LENGTH - 1);
        return Some(format!("{kept}…"));
    }
    Some(title)
}

/// `VideoCallConnectionSettingsUtil.validateMeetingLink`: a link a person gives is posted to
/// Slack and Microsoft Teams as a button and opened by every responder, so only an https link
/// without credentials in it is taken.
pub fn validate_meeting_link(value: &str, field_title: &str) -> Result<(), String> {
    let text = ou_model_hooks::js::trim(value);
    if text.is_empty() {
        return Err(format!("{field_title} is required."));
    }
    if ou_model_hooks::js::length(text) > MAX_MEETING_LINK_LENGTH {
        return Err(format!(
            "{field_title} must be at most {MAX_MEETING_LINK_LENGTH} characters."
        ));
    }
    let Ok(parsed) = Url::parse(text) else {
        return Err(format!(
            "{field_title} must be a full https link, such as https://example.zoom.us/j/1234567890."
        ));
    };
    if parsed.scheme() != "https" {
        return Err(format!("{field_title} must be an https link."));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!(
            "{field_title} must not contain a user name or password."
        ));
    }
    Ok(())
}

/// Whether a link opens a Slack channel's huddle (`detectVideoCallProviderFromUrl`'s
/// `SlackHuddle`).
pub fn is_slack_huddle_link(link: &str) -> bool {
    Url::parse(link.trim()).is_ok_and(|parsed| {
        parsed.host_str() == Some("app.slack.com")
            && parsed.path().to_lowercase().starts_with("/huddle/")
    })
}

/// `SlackHuddleLink.isSlackId`: a Slack id - `T0123ABCD` for a workspace, `C…` or `G…` for a
/// channel - and nothing that would change the link's path.
fn is_slack_id(value: &str) -> bool {
    let value = value.trim();
    (2..=64).contains(&value.len())
        && value
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// `SlackHuddleLink.getHuddleUrl`: the link that starts a Slack channel's huddle, or joins it
/// when it is running.
pub fn slack_huddle_url(team_id: &str, channel_id: &str) -> Result<String, String> {
    if !is_slack_id(team_id) {
        return Err("The Slack workspace id is missing or malformed, so the huddle link cannot be built. Reconnect Slack in Project Settings.".to_owned());
    }
    if !is_slack_id(channel_id) {
        return Err(
            "The Slack channel id is missing or malformed, so the huddle link cannot be built."
                .to_owned(),
        );
    }
    Ok(format!(
        "{SLACK_HUDDLE_BASE_URL}/{}/{}",
        team_id.trim(),
        channel_id.trim()
    ))
}

fn non_empty_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let val = map.get(key)?;
    if let Some(s) = val.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then_some(t);
    }
    val.as_object()
        .and_then(|o| o.get("value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_json_obj(val: Option<&Value>) -> Map<String, Value> {
    match val {
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s.trim())
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    }
}

fn has_fresh_token(secrets: &Map<String, Value>, now: DateTime<Utc>) -> Option<String> {
    let token = secrets
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let exp_str = secrets
        .get("accessTokenExpiresAt")
        .and_then(Value::as_str)?;
    let exp = DateTime::parse_from_rfc3339(exp_str)
        .ok()?
        .with_timezone(&Utc);
    (exp > now + ChronoDuration::seconds(TOKEN_REFRESH_MARGIN_SECS)).then(|| token.to_owned())
}

fn http_client() -> Result<reqwest::Client, String> {
    ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(VIDEO_CALL_HTTP_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())
}

/// Resolves a fresh access token for `connection_id` (supporting BOTH `OAuth` with
/// locked rotation across all connections of the same account AND `AppCredentials`, `#14449` F5).
pub async fn resolve_connection_access_token(
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    account_locks: &parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    connection_id: Uuid,
) -> Result<
    (
        String,
        String,
        Option<String>,
        Option<String>,
        Map<String, Value>,
    ),
    String,
> {
    let table = find_table("VideoCallConnection")
        .ok_or_else(|| "VideoCallConnection table metadata unavailable.".to_owned())?;
    let row = service
        .find_one_by_id(table, connection_id, None, &InteractionProps::root())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Video call connection not found.".to_owned())?;

    let provider = non_empty_str(&row, "provider")
        .ok_or_else(|| "Video call connection has no provider.".to_owned())?
        .to_owned();
    let auth_method = non_empty_str(&row, "authMethod")
        .unwrap_or("AppCredentials")
        .to_owned();
    let config = parse_json_obj(row.get("config"));
    let secrets = parse_json_obj(row.get("secrets"));
    let account_id = non_empty_str(&row, "connectedAccountId").map(str::to_owned);
    let now = Utc::now();
    let client = http_client()?;

    if !auth_method.eq_ignore_ascii_case("OAuth") {
        let (tok, api_base) =
            fetch_app_credentials_token(&client, endpoints, &provider, &config, &secrets).await?;
        return Ok((provider, tok, api_base, account_id, config));
    }

    if let Some(fresh) = has_fresh_token(&secrets, now) {
        let api_base = secrets
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Ok((provider, fresh, api_base, account_id, config));
    }

    let lock_key = format!(
        "{provider}:{}",
        account_id
            .clone()
            .unwrap_or_else(|| connection_id.to_string())
    );
    let mutex = {
        let mut guard = account_locks.lock();
        guard
            .entry(lock_key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _lock = mutex.lock().await;

    // Re-read under lock in case a concurrent caller already rotated the token.
    let latest_row = service
        .find_one_by_id(table, connection_id, None, &InteractionProps::root())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Video call connection not found.".to_owned())?;
    let mut latest_secrets = parse_json_obj(latest_row.get("secrets"));
    if let Some(fresh) = has_fresh_token(&latest_secrets, now) {
        let api_base = latest_secrets
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Ok((provider, fresh, api_base, account_id, config));
    }

    let refresh_token = latest_secrets
        .get("refreshToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!("This {provider} connection has no refresh token. Reconnect it in Project Settings > Workspace > Video Calls.")
        })?
        .to_owned();
    let scope = latest_secrets
        .get("scope")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let (access_token, new_refresh, expires_in, new_scope, api_base) = refresh_oauth_token(
        &client,
        endpoints,
        &provider,
        &refresh_token,
        scope.as_deref(),
    )
    .await?;

    let exp_at = now + ChronoDuration::seconds(expires_in);
    latest_secrets.insert(
        "accessToken".to_owned(),
        Value::String(access_token.clone()),
    );
    latest_secrets.insert("refreshToken".to_owned(), Value::String(new_refresh));
    latest_secrets.insert(
        "accessTokenExpiresAt".to_owned(),
        Value::String(exp_at.to_rfc3339()),
    );
    latest_secrets.insert(
        "tokensRefreshedAt".to_owned(),
        Value::String(now.to_rfc3339()),
    );
    if let Some(sc) = new_scope {
        latest_secrets.insert("scope".to_owned(), Value::String(sc));
    }
    if let Some(ref ab) = api_base {
        latest_secrets.insert("apiBaseUrl".to_owned(), Value::String(ab.clone()));
    }
    let secrets_json = serde_json::to_string(&Value::Object(latest_secrets))
        .map_err(|e| format!("Failed serializing rotated video call tokens: {e}"))?;

    let mut query = Map::new();
    if let Some(ref acct) = account_id {
        query.insert("provider".to_owned(), Value::String(provider.clone()));
        query.insert("authMethod".to_owned(), Value::String("OAuth".to_owned()));
        query.insert("connectedAccountId".to_owned(), Value::String(acct.clone()));
    } else {
        query.insert("_id".to_owned(), Value::String(connection_id.to_string()));
    }
    let mut data = Map::new();
    data.insert("secrets".to_owned(), Value::String(secrets_json));
    data.insert("lastError".to_owned(), Value::Null);
    data.insert("lastErrorAt".to_owned(), Value::Null);
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    let _ = service
        .update_by(table, UpdateBy::new(query, data, props))
        .await;

    Ok((provider, access_token, api_base, account_id, config))
}

async fn refresh_oauth_token(
    client: &reqwest::Client,
    endpoints: &VideoCallProviderEndpoints,
    provider: &str,
    refresh_token: &str,
    scope: Option<&str>,
) -> Result<(String, String, i64, Option<String>, Option<String>), String> {
    let resp = match provider {
        "Zoom" => {
            let (Some(cid), Some(csec)) = (
                endpoints.zoom_client_id.as_deref(),
                endpoints.zoom_client_secret.as_deref(),
            ) else {
                return Err("Zoom OAuth app credentials are not configured.".to_owned());
            };
            let basic = BASE64_STANDARD.encode(format!("{cid}:{csec}"));
            client
                .post(&endpoints.zoom_token_url)
                .header("Authorization", format!("Basic {basic}"))
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?
        }
        "GoogleMeet" => {
            let (Some(cid), Some(csec)) = (
                endpoints.google_client_id.as_deref(),
                endpoints.google_client_secret.as_deref(),
            ) else {
                return Err("Google Meet OAuth app credentials are not configured.".to_owned());
            };
            client
                .post(&endpoints.google_token_url)
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                    ("client_id", cid),
                    ("client_secret", csec),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?
        }
        "MicrosoftTeams" => {
            let (Some(cid), Some(csec)) = (
                endpoints.microsoft_client_id.as_deref(),
                endpoints.microsoft_client_secret.as_deref(),
            ) else {
                return Err("Microsoft Teams OAuth app credentials are not configured.".to_owned());
            };
            let tenant = endpoints
                .microsoft_tenant_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("organizations");
            let token_url = format!(
                "{}/{tenant}/oauth2/v2.0/token",
                endpoints.microsoft_sign_in_origin.trim_end_matches('/')
            );
            let default_scope = format!(
                "openid profile email offline_access {}/OnlineMeetings.ReadWrite",
                endpoints.microsoft_graph_origin.trim_end_matches('/')
            );
            let sc = scope
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&default_scope);
            client
                .post(&token_url)
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                    ("client_id", cid),
                    ("client_secret", csec),
                    ("scope", sc),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?
        }
        other => return Err(format!("Unsupported video call provider: {other}")),
    };

    if !resp.status().is_success() {
        return Err(format!(
            "{provider} token refresh returned HTTP {}",
            resp.status()
        ));
    }
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    let access_token = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{provider} token refresh response missing access_token."))?
        .to_owned();
    let new_refresh = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_token)
        .to_owned();
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&n| n > 0)
        .unwrap_or(3600);
    let new_scope = body
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let api_base = if provider == "Zoom" {
        Some(
            body.get("api_url")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("https://"))
                .map(|s| format!("{}/v2", s.trim_end_matches('/')))
                .unwrap_or_else(|| endpoints.zoom_api_base_url.clone()),
        )
    } else {
        None
    };
    Ok((access_token, new_refresh, expires_in, new_scope, api_base))
}

async fn fetch_app_credentials_token(
    client: &reqwest::Client,
    endpoints: &VideoCallProviderEndpoints,
    provider: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<(String, Option<String>), String> {
    let field = |k: &str| {
        non_empty_str(secrets, k)
            .or_else(|| non_empty_str(config, k))
            .map(str::to_owned)
    };
    match provider {
        "Zoom" => {
            let account_id =
                field("accountId").ok_or_else(|| "Zoom app is missing accountId.".to_owned())?;
            let client_id =
                field("clientId").ok_or_else(|| "Zoom app is missing clientId.".to_owned())?;
            let client_secret = field("clientSecret")
                .ok_or_else(|| "Zoom app is missing clientSecret.".to_owned())?;
            let basic = BASE64_STANDARD.encode(format!("{client_id}:{client_secret}"));
            let resp = client
                .post(&endpoints.zoom_token_url)
                .header("Authorization", format!("Basic {basic}"))
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "account_credentials"),
                    ("account_id", account_id.as_str()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!(
                    "Zoom Server-to-Server OAuth returned HTTP {}",
                    resp.status()
                ));
            }
            let body: Value = resp.json().await.map_err(|e| e.to_string())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Zoom token response missing access_token.".to_owned())?
                .to_owned();
            let api_base = body
                .get("api_url")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("https://"))
                .map(|s| format!("{}/v2", s.trim_end_matches('/')))
                .unwrap_or_else(|| endpoints.zoom_api_base_url.clone());
            Ok((token, Some(api_base)))
        }
        "MicrosoftTeams" => {
            let tenant_id = field("tenantId")
                .ok_or_else(|| "Microsoft Teams app is missing tenantId.".to_owned())?;
            let client_id = field("clientId")
                .ok_or_else(|| "Microsoft Teams app is missing clientId.".to_owned())?;
            let client_secret = field("clientSecret")
                .ok_or_else(|| "Microsoft Teams app is missing clientSecret.".to_owned())?;
            let token_url = format!(
                "{}/{tenant_id}/oauth2/v2.0/token",
                endpoints.microsoft_sign_in_origin.trim_end_matches('/')
            );
            let scope = format!(
                "{}/.default",
                endpoints.microsoft_graph_origin.trim_end_matches('/')
            );
            let resp = client
                .post(&token_url)
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "client_credentials"),
                    ("client_id", client_id.as_str()),
                    ("client_secret", client_secret.as_str()),
                    ("scope", scope.as_str()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!(
                    "Microsoft Teams client_credentials token returned HTTP {}",
                    resp.status()
                ));
            }
            let body: Value = resp.json().await.map_err(|e| e.to_string())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Microsoft Teams token response missing access_token.".to_owned())?
                .to_owned();
            Ok((token, None))
        }
        "GoogleMeet" => {
            if let Some(rt) = field("refreshToken") {
                let cid = field("clientId")
                    .ok_or_else(|| "Google Meet app is missing clientId.".to_owned())?;
                let csec = field("clientSecret")
                    .ok_or_else(|| "Google Meet app is missing clientSecret.".to_owned())?;
                let resp = client
                    .post(&endpoints.google_token_url)
                    .header("Accept", "application/json")
                    .form(&[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", rt.as_str()),
                        ("client_id", cid.as_str()),
                        ("client_secret", csec.as_str()),
                    ])
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!(
                        "Google Meet token refresh returned HTTP {}",
                        resp.status()
                    ));
                }
                let body: Value = resp.json().await.map_err(|e| e.to_string())?;
                let token = body
                    .get("access_token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Google Meet token response missing access_token.".to_owned())?
                    .to_owned();
                return Ok((token, None));
            }
            if let Some(tok) = field("accessToken") {
                return Ok((tok, None));
            }
            Err("Google Meet app credentials are incomplete.".to_owned())
        }
        other => Err(format!("Unsupported video call provider: {other}")),
    }
}

/// The standing link of a Meeting link connection (`VideoCallMeetingFactory`'s `CustomLink`):
/// `None` for a connection of a provider that starts a meeting of its own.
async fn standing_link(
    service: &PgService,
    connection_id: Uuid,
) -> Result<Option<CreatedVideoCall>, String> {
    let table = find_table("VideoCallConnection")
        .ok_or_else(|| "VideoCallConnection table metadata unavailable.".to_owned())?;
    let row = service
        .find_one_by_id(table, connection_id, None, &InteractionProps::root())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Video call connection not found.".to_owned())?;
    if non_empty_str(&row, "provider") != Some(CUSTOM_LINK_PROVIDER) {
        return Ok(None);
    }
    let config = parse_json_obj(row.get("config"));
    let join_url = config
        .get("joinUrl")
        .and_then(Value::as_str)
        .unwrap_or_default();
    validate_meeting_link(join_url, "Meeting link")?;
    Ok(Some(CreatedVideoCall {
        provider: CUSTOM_LINK_PROVIDER.to_owned(),
        join_url: ou_model_hooks::js::trim(join_url).to_owned(),
        external_meeting_id: None,
    }))
}

/// Starts a call through the saved `VideoCallConnection` (`#14449` Finding 3): a new meeting of
/// its provider, or the standing link of a Meeting link connection.
pub async fn create_meeting_for_connection(
    pool: &PgPool,
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    account_locks: &parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    connection_id: Uuid,
    title: &str,
    record_and_transcribe: bool,
) -> Result<CreatedVideoCall, String> {
    if let Some(link) = standing_link(service, connection_id).await? {
        mark_call_started(pool, connection_id).await;
        return Ok(link);
    }
    let (provider, access_token, api_base, _, config) =
        resolve_connection_access_token(service, endpoints, account_locks, connection_id).await?;
    let client = http_client()?;
    let topic = if title.trim().is_empty() {
        "OneUptime Incident Call"
    } else {
        title.trim()
    };

    let created = match provider.as_str() {
        "Zoom" => {
            let base = api_base
                .as_deref()
                .unwrap_or(&endpoints.zoom_api_base_url)
                .trim_end_matches('/');
            let host_user = non_empty_str(&config, "hostUserId").unwrap_or("me");
            let url = format!("{base}/users/{host_user}/meetings");
            let body = json!({
                "topic": topic,
                "type": 1,
                "settings": {
                    "join_before_host": true,
                    "auto_recording": if record_and_transcribe { "cloud" } else { "none" },
                }
            });
            let resp = client
                .post(&url)
                .bearer_auth(&access_token)
                .json(&body)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!(
                    "Zoom meeting creation returned HTTP {}",
                    resp.status()
                ));
            }
            let payload: Value = resp.json().await.map_err(|e| e.to_string())?;
            let join_url = payload
                .get("join_url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Zoom meeting response missing join_url.".to_owned())?
                .to_owned();
            let ext_id = payload.get("id").and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(str::to_owned))
            });
            CreatedVideoCall {
                provider,
                join_url,
                external_meeting_id: ext_id,
            }
        }
        "GoogleMeet" => {
            let base = endpoints.google_meet_api_base_url.trim_end_matches('/');
            let url = format!("{base}/spaces");
            let access_type = non_empty_str(&config, "accessType")
                .filter(|access| ["TRUSTED", "OPEN"].contains(access))
                .unwrap_or("TRUSTED");
            let mut space = json!({ "accessType": access_type, "entryPointAccess": "ALL" });
            if record_and_transcribe {
                // Every time people meet in it is transcribed, on Workspace editions that can.
                space["artifactConfig"] =
                    json!({ "transcriptionConfig": { "autoTranscriptionGeneration": "ON" } });
            }
            let resp = client
                .post(&url)
                .bearer_auth(&access_token)
                .json(&json!({ "config": space }))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!(
                    "Google Meet space creation returned HTTP {}",
                    resp.status()
                ));
            }
            let payload: Value = resp.json().await.map_err(|e| e.to_string())?;
            let join_url = payload
                .get("meetingUri")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Google Meet space response missing meetingUri.".to_owned())?
                .to_owned();
            let space_name = payload
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned);
            CreatedVideoCall {
                provider,
                join_url,
                external_meeting_id: space_name,
            }
        }
        "MicrosoftTeams" => {
            let graph = endpoints.microsoft_graph_origin.trim_end_matches('/');
            let url = match non_empty_str(&config, "organizerUserId") {
                Some(uid) => format!("{graph}/v1.0/users/{uid}/onlineMeetings"),
                None => format!("{graph}/v1.0/me/onlineMeetings"),
            };
            let body = json!({
                "subject": topic,
                "recordAutomatically": record_and_transcribe,
            });
            let resp = client
                .post(&url)
                .bearer_auth(&access_token)
                .json(&body)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!(
                    "Microsoft Teams onlineMeetings creation returned HTTP {}",
                    resp.status()
                ));
            }
            let payload: Value = resp.json().await.map_err(|e| e.to_string())?;
            let join_url = payload
                .get("joinWebUrl")
                .or_else(|| payload.get("joinUrl"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Microsoft Teams response missing joinWebUrl.".to_owned())?
                .to_owned();
            let ext_id = payload.get("id").and_then(Value::as_str).map(str::to_owned);
            CreatedVideoCall {
                provider,
                join_url,
                external_meeting_id: ext_id,
            }
        }
        other => return Err(format!("Cannot create meeting for provider '{other}'.")),
    };

    mark_call_started(pool, connection_id).await;
    Ok(created)
}

/// Says on the connection that it started a call, and that it works.
async fn mark_call_started(pool: &PgPool, connection_id: Uuid) {
    let _ = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "lastCallStartedAt" = NOW(),
               "lastError" = NULL,
               "lastErrorAt" = NULL,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .execute(pool)
    .await;
}

/// `EventVideoCall.getSlackTeamId`: the Slack workspace a project's bot was installed into.
async fn slack_team_id(pool: &PgPool, project_id: Uuid) -> Result<Option<String>, String> {
    let team_id: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("miscData" ->> 'teamId', ''), "workspaceProjectId")
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1
             AND "workspaceType" = 'Slack'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(team_id.flatten().filter(|id| !id.trim().is_empty()))
}

/// `EventVideoCall.getSlackHuddle`: the huddle of the record's Slack channel - the first one a
/// workspace rule created for it (`postUpdatesToWorkspaceChannels`), so the call is held where the
/// record is worked and where the rule invited its responders. Its link, and the channel.
async fn record_slack_huddle(
    pool: &PgPool,
    project_id: Uuid,
    record_table: &str,
    record_id: Uuid,
) -> Result<(String, String), DbError> {
    let noun = if record_table == "Incident" {
        "incident"
    } else {
        "alert"
    };
    let query = format!(
        r#"SELECT "postUpdatesToWorkspaceChannels" FROM "{record_table}"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let channels: Option<Option<Value>> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let channels = channels.flatten().unwrap_or(Value::Null);
    let channel_id = channels
        .as_array()
        .into_iter()
        .flatten()
        .filter(|channel| channel.get("workspaceType").and_then(Value::as_str) == Some("Slack"))
        .find_map(|channel| {
            channel
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        })
        .ok_or_else(|| {
            DbError::BadData(format!(
                "This {noun} has no Slack channel. A Slack huddle is held in the {noun}'s own channel, which a Slack notification rule with Create Slack Channel creates."
            ))
        })?;
    let team_id = slack_team_id(pool, project_id)
        .await
        .map_err(DbError::Database)?
        .ok_or_else(|| {
            DbError::BadData(
                "Slack is not connected to this project. Connect it in Project Settings > Workspace > Slack."
                    .to_owned(),
            )
        })?;
    let link = slack_huddle_url(&team_id, channel_id).map_err(DbError::BadData)?;
    Ok((link, channel_id.trim().to_owned()))
}

/// The providers a call is held with (`AllVideoCallProviders`).
const VIDEO_CALL_PROVIDERS: [&str; 5] = [
    "Zoom",
    "GoogleMeet",
    "MicrosoftTeams",
    SLACK_HUDDLE_PROVIDER,
    CUSTOM_LINK_PROVIDER,
];

/// The hooks of `IncidentVideoCall` and `AlertVideoCall` that fill a call in before it is saved
/// (`EventVideoCall.prepare`, `#14449` Finding 3): a call from one of the project's video call
/// connections starts a meeting there, or takes the connection's standing link; a Slack huddle is
/// the huddle of the record's own Slack channel; anything else is a link a person gave. Whatever a
/// request says, the meeting and the rule are OneUptime's to name, so a request cannot dress a link
/// up as the incident's Zoom meeting or its Slack huddle.
#[derive(Debug, Clone)]
pub struct VideoCallCreateHooks {
    endpoints: VideoCallProviderEndpoints,
    account_locks: Arc<parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    is_incident: bool,
}

impl VideoCallCreateHooks {
    /// Constructs hooks for `IncidentVideoCall` using env endpoints.
    pub fn for_incidents() -> Self {
        Self {
            endpoints: VideoCallProviderEndpoints::from_env(),
            account_locks: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            is_incident: true,
        }
    }

    /// Constructs hooks for `AlertVideoCall` using env endpoints.
    pub fn for_alerts() -> Self {
        Self {
            endpoints: VideoCallProviderEndpoints::from_env(),
            account_locks: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            is_incident: false,
        }
    }

    /// Constructs hooks with explicit provider endpoints (for live tests against mock servers).
    pub fn with_endpoints(endpoints: VideoCallProviderEndpoints, is_incident: bool) -> Self {
        Self {
            endpoints,
            account_locks: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            is_incident,
        }
    }

    /// The table of the record a call is of.
    fn record_table(&self) -> (&'static str, &'static str) {
        if self.is_incident {
            ("Incident", "incidentId")
        } else {
            ("Alert", "alertId")
        }
    }

    /// A call of the record's Slack channel: its huddle. OneUptime's own write - the rule
    /// executor's, which built the link from the channel it posted to - is trusted with it, once
    /// it is a huddle's link.
    async fn hold_in_slack_huddle(
        &self,
        pool: &PgPool,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let given_link = non_empty_str(&create_by.data, "joinUrl").map(str::to_owned);
        let title = truncate_title(non_empty_str(&create_by.data, "title"))
            .unwrap_or_else(|| SLACK_HUDDLE_TITLE.to_owned());
        create_by
            .data
            .insert("title".to_owned(), Value::String(title));
        if let Some(link) = given_link.filter(|_| is_server_write(&create_by.props)) {
            if !is_slack_huddle_link(&link) {
                return Err(DbError::BadData(
                    "A Slack huddle's join link must be a Slack huddle link.".to_owned(),
                ));
            }
            return Ok(OnCreate::new(create_by));
        }
        let (record_table, record_column) = self.record_table();
        let ids = (
            non_empty_str(&create_by.data, "projectId").and_then(|id| Uuid::parse_str(id).ok()),
            non_empty_str(&create_by.data, record_column).and_then(|id| Uuid::parse_str(id).ok()),
        );
        let (Some(project_id), Some(record_id)) = ids else {
            return Err(DbError::BadData(format!("{record_table} ID is required.")));
        };
        let (link, channel_id) =
            record_slack_huddle(pool, project_id, record_table, record_id).await?;
        create_by.data.insert(
            "provider".to_owned(),
            Value::String(SLACK_HUDDLE_PROVIDER.to_owned()),
        );
        create_by
            .data
            .insert("joinUrl".to_owned(), Value::String(link));
        create_by
            .data
            .insert("externalMeetingId".to_owned(), Value::String(channel_id));
        Ok(OnCreate::new(create_by))
    }

    /// A call from one of the project's connections: a new meeting of its provider, or its
    /// standing link.
    async fn start_from_connection(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        mut create_by: CreateBy,
        conn_id: Uuid,
    ) -> Result<OnCreate, DbError> {
        let project_id_opt =
            non_empty_str(&create_by.data, "projectId").and_then(|s| Uuid::parse_str(s).ok());
        let title = non_empty_str(&create_by.data, "title")
            .unwrap_or(if self.is_incident {
                "OneUptime Incident Call"
            } else {
                "OneUptime Alert Call"
            })
            .to_owned();

        let record_and_transcribe = if self.is_incident {
            if let Some(pid) = project_id_opt {
                sqlx::query_scalar::<_, Option<bool>>(
                    r#"SELECT "recordAndTranscribeIncidentCalls"
                       FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .unwrap_or(false)
            } else {
                false
            }
        } else {
            false
        };

        let created = create_meeting_for_connection(
            pool,
            ctx.service,
            &self.endpoints,
            &self.account_locks,
            conn_id,
            &title,
            record_and_transcribe,
        )
        .await
        .map_err(DbError::BadData)?;

        let can_ask_for_transcript = matches!(created.provider.as_str(), "Zoom" | "GoogleMeet")
            && created.external_meeting_id.is_some();
        create_by
            .data
            .insert("provider".to_owned(), Value::String(created.provider));
        create_by
            .data
            .insert("joinUrl".to_owned(), Value::String(created.join_url));
        create_by.data.insert(
            "videoCallConnectionId".to_owned(),
            Value::String(conn_id.to_string()),
        );
        if let Some(ext_id) = created.external_meeting_id {
            create_by
                .data
                .insert("externalMeetingId".to_owned(), Value::String(ext_id));
        }
        // Its transcript is asked for once the call is over
        // (`VideoCall:GetIncidentCallTranscripts`). Microsoft Teams lets apps read only those of
        // meetings on a calendar, which this one is not on.
        if record_and_transcribe && can_ask_for_transcript {
            create_by.data.insert(
                "transcriptFetchStatus".to_owned(),
                Value::String("Waiting".to_owned()),
            );
            create_by.data.insert(
                "transcriptFetchNextAttemptAt".to_owned(),
                Value::String((Utc::now() + FIRST_TRANSCRIPT_FETCH_AFTER).to_rfc3339()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

/// A link of one's own: whatever its host, a `CustomLink` - unless OneUptime's own write says
/// which provider it is.
fn take_own_link(mut create_by: CreateBy, provider: Option<&str>) -> Result<OnCreate, DbError> {
    let server_write = is_server_write(&create_by.props);
    if !server_write && provider.is_some_and(|provider| provider != CUSTOM_LINK_PROVIDER) {
        return Err(DbError::BadData(
            "To start a Zoom, Google Meet or Microsoft Teams call, pick one of the project's video call connections. To add a link of your own, leave the provider out.".to_owned(),
        ));
    }
    let link = create_by
        .data
        .get("joinUrl")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    validate_meeting_link(&link, "Join link").map_err(DbError::BadData)?;
    let provider = provider
        .filter(|_| server_write)
        .unwrap_or(CUSTOM_LINK_PROVIDER);
    create_by
        .data
        .insert("provider".to_owned(), Value::String(provider.to_owned()));
    create_by.data.insert(
        "joinUrl".to_owned(),
        Value::String(ou_model_hooks::js::trim(&link).to_owned()),
    );
    match truncate_title(non_empty_str(&create_by.data, "title")) {
        Some(title) => create_by
            .data
            .insert("title".to_owned(), Value::String(title)),
        None => create_by.data.remove("title"),
    };
    Ok(OnCreate::new(create_by))
}

#[async_trait]
impl ModelHooks for VideoCallCreateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !is_server_write(&create_by.props) {
            // OneUptime says which meeting and which rule; a request does not.
            for column in [
                "externalMeetingId",
                "workspaceNotificationRuleId",
                "workspaceNotificationRule",
            ] {
                create_by.data.remove(column);
            }
        }
        // Only a meeting OneUptime starts is ever on a calendar.
        create_by.data.remove("externalCalendarEventId");
        let provider = non_empty_str(&create_by.data, "provider").map(str::to_owned);
        if provider
            .as_deref()
            .is_some_and(|provider| !VIDEO_CALL_PROVIDERS.contains(&provider))
        {
            return Err(DbError::BadData(
                "Provider must be one of Zoom, GoogleMeet, MicrosoftTeams, SlackHuddle or CustomLink.".to_owned(),
            ));
        }
        let conn_id = non_empty_str(&create_by.data, "videoCallConnectionId")
            .and_then(|s| Uuid::parse_str(s).ok());
        let needs_database =
            conn_id.is_some() || provider.as_deref() == Some(SLACK_HUDDLE_PROVIDER);
        let pool = match ctx.service.primary_pool() {
            Some(pool) => pool,
            None if needs_database => {
                return Err(DbError::Database(
                    "A video call cannot be started without the database.".to_owned(),
                ))
            }
            None => return take_own_link(create_by, provider.as_deref()),
        };
        if let Some(conn_id) = conn_id {
            return self
                .start_from_connection(ctx, pool, create_by, conn_id)
                .await;
        }
        if provider.as_deref() == Some(SLACK_HUDDLE_PROVIDER) {
            return self.hold_in_slack_huddle(pool, create_by).await;
        }
        take_own_link(create_by, provider.as_deref())
    }
}

/// Evaluates a project's `WorkspaceNotificationRule` rows that request starting a video
/// call for an incident or alert and creates the calls via `PgService` (triggering
/// [`VideoCallCreateHooks`], deduplicating by `videoCallConnectionId`, `#14449` Finding 3).
pub async fn start_video_calls_for_record_rules(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    is_incident: bool,
    record_id: Uuid,
    record_title: &str,
) -> Result<u32, String> {
    let event_type = if is_incident { "Incident" } else { "Alert" };
    let rules = sqlx::query(
        r#"SELECT "_id", "notificationRule"
           FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1
             AND "eventType" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(event_type)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let table_name = if is_incident {
        INCIDENT_VIDEO_CALL_TABLE
    } else {
        ALERT_VIDEO_CALL_TABLE
    };
    let Some(call_table) = find_table(table_name) else {
        return Ok(0);
    };
    let fk_col = if is_incident { "incidentId" } else { "alertId" };
    let mut started = 0u32;

    for row in rules {
        let Ok(rule_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let rule_json: Value = row
            .try_get::<Option<Value>, _>("notificationRule")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let should_start = rule_json
            .get("shouldStartVideoCall")
            .or_else(|| rule_json.get("shouldStartVideoCallOnCreate"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let source = rule_json
            .get("videoCallConnectionId")
            .or_else(|| rule_json.get("videoCallSource"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if !should_start && source.is_none() {
            continue;
        }
        let Some(src) = source else {
            continue;
        };

        let mut data = Map::new();
        data.insert(
            "projectId".to_owned(),
            Value::String(project_id.to_string()),
        );
        data.insert(fk_col.to_owned(), Value::String(record_id.to_string()));
        data.insert(
            "workspaceNotificationRuleId".to_owned(),
            Value::String(rule_id.to_string()),
        );
        data.insert("title".to_owned(), Value::String(record_title.to_owned()));

        if src.eq_ignore_ascii_case("slack-huddle") || src.eq_ignore_ascii_case("SlackHuddle") {
            data.insert(
                "provider".to_owned(),
                Value::String("SlackHuddle".to_owned()),
            );
        } else if let Ok(conn_uuid) = Uuid::parse_str(src) {
            let exists_sql = format!(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "{table_name}"
                       WHERE "{fk_col}" = $1
                         AND "videoCallConnectionId" = $2
                         AND "deletedAt" IS NULL
                   )"#
            );
            let already_started: bool =
                sqlx::query_scalar(sqlx::AssertSqlSafe(exists_sql.as_str()))
                    .bind(record_id)
                    .bind(conn_uuid)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(false);
            if already_started {
                continue;
            }
            data.insert(
                "videoCallConnectionId".to_owned(),
                Value::String(conn_uuid.to_string()),
            );
        } else {
            continue;
        }

        match service
            .create(call_table, data, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(_) => started += 1,
            Err(err) => {
                tracing::warn!(
                    project_id = %project_id,
                    rule_id = %rule_id,
                    error = %err,
                    "Video call rule failed to start call"
                );
            }
        }
    }
    Ok(started)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_line_cut_to_the_column() {
        assert_eq!(
            truncate_title(Some("  War\n room\u{a0} 2 ")).as_deref(),
            Some("War room 2")
        );
        assert_eq!(truncate_title(Some(" \t ")), None);
        assert_eq!(truncate_title(None), None);
        let long = "é".repeat(600);
        let cut = truncate_title(Some(&long)).unwrap_or_default();
        assert_eq!(ou_model_hooks::js::length(&cut), MAX_TITLE_LENGTH);
        assert!(cut.ends_with("é…"));
    }

    #[test]
    fn a_link_of_one_s_own_is_a_full_https_link_without_credentials() {
        assert_eq!(
            validate_meeting_link(" https://meet.jit.si/war-room ", "Join link"),
            Ok(())
        );
        for (link, refusal) in [
            ("", "Join link is required."),
            (
                "meet.jit.si/war-room",
                "Join link must be a full https link, such as https://example.zoom.us/j/1234567890.",
            ),
            ("http://meet.jit.si/war-room", "Join link must be an https link."),
            (
                "https://ana:secret@meet.jit.si/war-room",
                "Join link must not contain a user name or password.",
            ),
        ] {
            assert_eq!(
                validate_meeting_link(link, "Join link"),
                Err(refusal.to_string()),
                "{link}"
            );
        }
        let long = format!("https://meet.jit.si/{}", "a".repeat(2048));
        assert_eq!(
            validate_meeting_link(&long, "Meeting link"),
            Err("Meeting link must be at most 2048 characters.".to_string())
        );
    }

    #[test]
    fn a_huddle_is_its_channel_s() {
        assert_eq!(
            slack_huddle_url("T0123ABCD", " C042 ").as_deref(),
            Ok("https://app.slack.com/huddle/T0123ABCD/C042")
        );
        assert!(slack_huddle_url("t0123", "C042").is_err());
        assert!(slack_huddle_url("T0123", "C042/../x").is_err());
        assert!(is_slack_huddle_link("https://app.slack.com/huddle/T1/C1"));
        assert!(is_slack_huddle_link("https://app.slack.com/HUDDLE/T1/C1"));
        assert!(!is_slack_huddle_link("https://app.slack.com/client/T1"));
        assert!(!is_slack_huddle_link("https://acme.slack.com/huddle/T1/C1"));
        assert!(is_server_write(&InteractionProps::root()));
        let in_a_project = InteractionProps {
            tenant_id: Some("p".to_string()),
            ..InteractionProps::root()
        };
        assert!(!is_server_write(&in_a_project));
    }
}
