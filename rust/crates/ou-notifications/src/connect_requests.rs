//! What somebody pressed or asked in a chat before their account there was connected to OneUptime
//! (Node's `WorkspaceConnectRequest`). It is kept for half an hour behind a token, which the
//! answer's Connect button carries to their settings page: once they are connected, what they
//! pressed is done, or they are told what to press again, where they pressed it.

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_crypto::sha256_hex;
use ou_db_pg::workspace_messaging::WorkspaceType;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::workspace_ask_to_connect::CONNECT_ACCOUNT_QUERY;
use crate::workspace_broken_state::integration_page;

/// Cache key prefix matching Node's `GlobalCache("workspace-connect-request", sha256(token))`.
const WORKSPACE_CONNECT_REQUEST_PREFIX: &str = "workspace-connect-request-";

/// Connect-button request lifetime in seconds (30 minutes, matching `WorkspaceConnectRequest.EXPIRES_IN_SECONDS`).
pub(crate) const WORKSPACE_CONNECT_REQUEST_TTL_SECS: u64 = 30 * 60;

/// Query parameter carrying the one-use Connect-button request token (`CONNECT_REQUEST_QUERY_PARAM`).
pub const CONNECT_REQUEST_QUERY_PARAM: &str = "connect";

/// Generates a 32-byte cryptographically random base64url (43-char) token.
pub fn generate_oauth_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Checks `/^[A-Za-z0-9_-]{43}$/` matching `WorkspaceOAuthState.isWellFormedToken`.
pub fn is_well_formed_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What a pending Connect-button press does once the account is connected (`WorkspacePendingActionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspacePendingActionKind {
    Acknowledge,
    Resolve,
    MarkAsOngoing,
    MarkAsComplete,
    SavePrivateNote,
    SavePublicNote,
    ApprovePublicNote,
}

/// What to press/run/ask again when OneUptime cannot automatically complete the press (`WorkspaceConnectRequestAgainKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceConnectRequestAgainKind {
    Button,
    MenuItem,
    Command,
    Question,
}

/// Follow-up prompt for a Connect-button press OneUptime cannot execute automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceConnectRequestAgain {
    pub kind: WorkspaceConnectRequestAgainKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Message reference for pending note-save presses (`WorkspacePendingMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePendingMessage {
    pub channel_id: String,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
}

/// Action queued behind an in-chat Connect button (`WorkspacePendingAction`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePendingAction {
    pub kind: WorkspacePendingActionKind,
    pub event_type: String,
    pub event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<WorkspacePendingMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_note_approval: Option<String>,
}

/// Slack conversation location where the Connect button was pressed (`WorkspaceConnectRequestSlackPlace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceConnectRequestSlackPlace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_ts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_message_channel_id: Option<String>,
}

/// Microsoft Teams conversation location where the Connect button was pressed (`WorkspaceConnectRequestTeamsPlace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceConnectRequestTeamsPlace {
    pub service_url: String,
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_teams_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
}

/// Input for recording a new Connect-button press (`WorkspaceConnectRequest.create`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceConnectRequestData {
    pub workspace_type: String,
    pub project_id: String,
    pub workspace_user_id: String,
    pub purpose: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_action: Option<WorkspacePendingAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<WorkspaceConnectRequestAgain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack: Option<WorkspaceConnectRequestSlackPlace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams: Option<WorkspaceConnectRequestTeamsPlace>,
}

/// Stored Connect-button press record (`WorkspaceConnectRequestRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceConnectRequestRecord {
    pub workspace_type: String,
    pub project_id: String,
    pub workspace_user_id: String,
    pub purpose: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_action: Option<WorkspacePendingAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<WorkspaceConnectRequestAgain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack: Option<WorkspaceConnectRequestSlackPlace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams: Option<WorkspaceConnectRequestTeamsPlace>,
}

/// Cache key matching Node's `GlobalCache("workspace-connect-request", sha256(token))`.
fn cache_key_for_connect_request(token: &str) -> String {
    format!(
        "{WORKSPACE_CONNECT_REQUEST_PREFIX}{}",
        sha256_hex(token.as_bytes())
    )
}

/// Records an in-chat Connect button press (`WorkspaceConnectRequest.create`) and returns its
/// 43-character opaque base64url token.
pub async fn create_connect_request(
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
    data: WorkspaceConnectRequestData,
) -> Result<String, String> {
    let token = generate_oauth_token();
    let expires_at = now + chrono::Duration::seconds(WORKSPACE_CONNECT_REQUEST_TTL_SECS as i64);
    let record = WorkspaceConnectRequestRecord {
        workspace_type: data.workspace_type,
        project_id: data.project_id,
        workspace_user_id: data.workspace_user_id,
        purpose: data.purpose,
        expires_at: expires_at.to_rfc3339(),
        pending_action: data.pending_action,
        again: data.again,
        slack: data.slack,
        teams: data.teams,
    };
    let raw = serde_json::to_string(&record)
        .map_err(|err| format!("Failed to serialize connect request: {err}"))?;
    cache
        .set(
            &cache_key_for_connect_request(&token),
            raw,
            Duration::from_secs(WORKSPACE_CONNECT_REQUEST_TTL_SECS),
        )
        .await
        .map_err(|err| format!("Failed to persist connect request: {err}"))?;
    Ok(token)
}

fn parse_connect_request(
    raw: &str,
    now: DateTime<Utc>,
    expected_workspace_type: &str,
    expected_project_id: &str,
) -> Option<WorkspaceConnectRequestRecord> {
    let record: WorkspaceConnectRequestRecord = serde_json::from_str(raw).ok()?;
    if record.workspace_type != expected_workspace_type
        || !record.project_id.eq_ignore_ascii_case(expected_project_id)
        || record.workspace_user_id.trim().is_empty()
        || record.purpose.trim().is_empty()
    {
        return None;
    }
    let exp = DateTime::parse_from_rfc3339(&record.expires_at)
        .ok()?
        .with_timezone(&Utc);
    if now >= exp {
        return None;
    }
    Some(record)
}

/// Reads a `WorkspaceConnectRequest` without spending it (`WorkspaceConnectRequest.peek`),
/// returning `None` if malformed, unknown, expired, or belonging to another workspace/project.
pub async fn peek_connect_request(
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
    raw_token: &str,
    expected_workspace_type: &str,
    expected_project_id: &str,
) -> Option<WorkspaceConnectRequestRecord> {
    let token = raw_token.trim();
    if !is_well_formed_token(token) {
        return None;
    }
    let raw = cache
        .get(&cache_key_for_connect_request(token))
        .await
        .ok()??;
    parse_connect_request(&raw, now, expected_workspace_type, expected_project_id)
}

/// Atomically consumes a `WorkspaceConnectRequest` (`WorkspaceConnectRequest.take`, single-use
/// `GETDEL`), returning `None` if malformed, unknown, expired, already spent, or wrong project.
pub async fn take_connect_request(
    cache: &dyn AtomicCacheBackend,
    now: DateTime<Utc>,
    raw_token: &str,
    expected_workspace_type: &str,
    expected_project_id: &str,
) -> Option<WorkspaceConnectRequestRecord> {
    let token = raw_token.trim();
    if !is_well_formed_token(token) {
        return None;
    }
    let raw = cache
        .take(&cache_key_for_connect_request(token))
        .await
        .ok()??;
    parse_connect_request(&raw, now, expected_workspace_type, expected_project_id)
}

/// What somebody pressed or asked, as they are asked to connect their account for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectPress {
    /// Completes "Connect your Slack account to …".
    pub(crate) purpose: String,
    /// What is done for them once they are connected.
    pub(crate) pending_action: Option<WorkspacePendingAction>,
    /// What they press or type again instead.
    pub(crate) again: Option<WorkspaceConnectRequestAgain>,
}

impl ConnectPress {
    /// Something that is only named: neither done for them nor to be pressed again.
    pub(crate) fn to(purpose: &str) -> Self {
        Self {
            purpose: purpose.to_owned(),
            pending_action: None,
            again: None,
        }
    }

    /// The same, to be pressed or typed again once they are connected: `label` is the button's
    /// title or the command.
    pub(crate) fn again(self, kind: WorkspaceConnectRequestAgainKind, label: &str) -> Self {
        Self {
            again: Some(WorkspaceConnectRequestAgain {
                kind,
                label: (!label.is_empty()).then(|| label.to_owned()),
            }),
            ..self
        }
    }
}

/// Where an answer's Connect button leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConnectLink {
    /// The settings page, which knows what was pressed.
    OneClick(String),
    /// The settings page alone: what was pressed could not be kept.
    SettingsPage(String),
    /// Nowhere: the server does not know its own address.
    None,
}

impl ConnectLink {
    pub(crate) fn url(&self) -> Option<&str> {
        match self {
            Self::OneClick(url) | Self::SettingsPage(url) => Some(url),
            Self::None => None,
        }
    }
}

/// The page of the Dashboard where a member connects their account.
pub(crate) fn settings_page(
    dashboard_url: &str,
    project_id: &str,
    workspace: WorkspaceType,
) -> String {
    format!(
        "{}/{project_id}/user-settings/{}",
        dashboard_url.trim_end_matches('/'),
        integration_page(workspace)
    )
}

/// Where somebody who pressed nothing connects their account: the page does it at once.
pub(crate) fn connect_account_url(
    dashboard_url: &str,
    project_id: Uuid,
    workspace: WorkspaceType,
) -> String {
    let page = settings_page(dashboard_url, &project_id.to_string(), workspace);
    format!("{page}?{CONNECT_ACCOUNT_QUERY}")
}

/// Keeps what somebody pressed and says where their Connect button leads
/// (`WorkspaceConnectRequest.getConnectLink`). `dashboard_url` is the Dashboard's address.
pub(crate) async fn connect_link(
    cache: Option<&dyn CacheBackend>,
    dashboard_url: Option<&str>,
    workspace: WorkspaceType,
    request: WorkspaceConnectRequestData,
) -> ConnectLink {
    let Some(dashboard_url) = dashboard_url else {
        return ConnectLink::None;
    };
    let page = settings_page(dashboard_url, &request.project_id, workspace);
    // Whoever connects an account later could not be told to be the one who pressed.
    let is_from_nobody = request.workspace_user_id.trim().is_empty();
    let Some(cache) = cache.filter(|_| !is_from_nobody) else {
        return ConnectLink::SettingsPage(page);
    };
    match create_connect_request(cache, Utc::now(), request).await {
        Ok(token) => ConnectLink::OneClick(format!("{page}?{CONNECT_REQUEST_QUERY_PARAM}={token}")),
        Err(error) => {
            tracing::error!(%error, "Could not keep what somebody pressed until their chat account is connected.");
            ConnectLink::SettingsPage(page)
        }
    }
}

#[cfg(test)]
mod tests {
    use ou_cache::LocalCacheBackend;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "0b2f4f0a-9d7e-4c57-8a5b-0a6a5f1a2c01";

    fn pressed(user: &str) -> WorkspaceConnectRequestData {
        WorkspaceConnectRequestData {
            workspace_type: "MicrosoftTeams".to_owned(),
            project_id: PROJECT.to_owned(),
            workspace_user_id: user.to_owned(),
            purpose: "page someone".to_owned(),
            pending_action: None,
            again: None,
            slack: None,
            teams: None,
        }
    }

    #[tokio::test]
    async fn what_was_pressed_is_found_once_by_its_token() -> TestResult {
        const TEAMS: &str = "MicrosoftTeams";
        let cache = LocalCacheBackend::new(64);
        let now = Utc::now();
        let token = create_connect_request(&cache, now, pressed("ada")).await?;

        let late = now + chrono::Duration::minutes(31);
        for (at, token, workspace, project) in [
            (now, "short", TEAMS, PROJECT),
            (now, &generate_oauth_token(), TEAMS, PROJECT),
            (now, &token, "Slack", PROJECT),
            (now, &token, TEAMS, "0b2f4f0a-9d7e-4c57-8a5b-0a6a5f1a2c02"),
            (late, &token, TEAMS, PROJECT),
        ] {
            let found = peek_connect_request(&cache, at, token, workspace, project).await;
            assert_eq!(found, None, "{workspace} {project} at {at}");
        }

        let peeked = peek_connect_request(&cache, now, &token, TEAMS, PROJECT).await;
        assert_eq!(
            peeked.map(|found| found.workspace_user_id),
            Some("ada".into())
        );
        let taken = take_connect_request(&cache, now, &token, TEAMS, PROJECT).await;
        assert_eq!(
            taken.map(|found| found.purpose),
            Some("page someone".into())
        );
        let again = take_connect_request(&cache, now, &token, TEAMS, PROJECT).await;
        assert_eq!(again, None);
        assert_eq!(
            take_connect_request(&cache, now, "short", TEAMS, PROJECT).await,
            None
        );

        // Nothing OneUptime wrote.
        let token = generate_oauth_token();
        let kept = r#"{"workspaceType":"MicrosoftTeams","projectId":"0b2f4f0a-9d7e-4c57-8a5b-0a6a5f1a2c01","workspaceUserId":"ada","purpose":"act","expiresAt":"soon"}"#;
        cache
            .set(
                &cache_key_for_connect_request(&token),
                kept.to_owned(),
                Duration::from_secs(60),
            )
            .await?;
        assert_eq!(
            peek_connect_request(&cache, now, &token, TEAMS, PROJECT).await,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_connect_button_leads_to_the_settings_page_of_who_pressed() {
        const DASHBOARD: Option<&str> = Some("https://oneuptime.example.com/dashboard/");
        let page = format!(
            "https://oneuptime.example.com/dashboard/{PROJECT}/user-settings/microsoft-teams-integration"
        );
        let cache = LocalCacheBackend::new(64);
        let teams = WorkspaceType::MicrosoftTeams;

        let link = connect_link(Some(&cache), DASHBOARD, teams, pressed("ada")).await;
        let token = link
            .url()
            .and_then(|url| url.strip_prefix(&format!("{page}?connect=")));
        assert!(token.is_some_and(is_well_formed_token), "{link:?}");
        assert!(matches!(link, ConnectLink::OneClick(_)));

        // Without a cache, or without knowing who pressed, there is only the page.
        for (cache, user) in [(None, "ada"), (Some(&cache as &dyn CacheBackend), "")] {
            assert_eq!(
                connect_link(cache, DASHBOARD, teams, pressed(user)).await,
                ConnectLink::SettingsPage(page.clone())
            );
        }
        assert_eq!(
            connect_link(Some(&cache), None, teams, pressed("ada")).await,
            ConnectLink::None
        );
    }
}
