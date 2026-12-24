//! `WorkspaceOAuthState` and `ConnectCallback` browser redirect helpers
//! shared by Mattermost (`/api/mattermost/auth/user`, #14172) and Video Call
//! OAuth (`Zoom`, `Google Meet`, `Microsoft Teams`, #14134), matching Node's
//! `WorkspaceOAuthState.ts` and `ConnectCallback.ts`.

use crate::connect_callback::{save_person_link, started_by_is_member};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::request_transport::is_https_request;
use crate::state::{PlatformConfig, PlatformDomainState};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_base_api::extract_cookie_value;
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_crypto::timing_safe_equal;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::chat_members::{
    create_as_member, member_props, read_as_member, ChatMember, ChatRecordKind, ChatRefusal,
};
use ou_notifications::{log_button_press, PressedAt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Browser-binding HttpOnly cookie name (`WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME`).
pub const BROWSER_BINDING_COOKIE_NAME: &str = "oneuptime-workspace-oauth-binding";

/// Cache key prefix matching Node's `GlobalCache("workspace-oauth-state", hash)`.
pub const WORKSPACE_OAUTH_STATE_PREFIX: &str = "workspace-oauth-state-";

/// State and cookie lifetime in seconds (15 minutes).
pub const WORKSPACE_OAUTH_STATE_TTL_SECS: u64 = 15 * 60;

/// Dashboard fallback connect-return path (`CONNECT_RETURN_PATH`).
pub const CONNECT_RETURN_PATH: &str = "/connect-return";

/// Query parameter carrying the error code (`CONNECT_ERROR_QUERY_PARAM`).
pub const CONNECT_ERROR_QUERY_PARAM: &str = "error";

/// Query parameter carrying the provider (`CONNECT_PROVIDER_QUERY_PARAM`).
pub const CONNECT_PROVIDER_QUERY_PARAM: &str = "provider";

/// Query parameter carrying a provider notice (`CONNECT_NOTICE_QUERY_PARAM`).
pub const CONNECT_NOTICE_QUERY_PARAM: &str = "notice";

/// Query parameter carrying a connected video-call connection ID (`CONNECT_CONNECTED_QUERY_PARAM`).
pub const CONNECT_CONNECTED_QUERY_PARAM: &str = "connected";

/// Query parameter carrying the originating page (`CONNECT_START_PAGE_QUERY_PARAM`).
pub const CONNECT_START_PAGE_QUERY_PARAM: &str = "from";

/// Cache key prefix matching Node's `GlobalCache("workspace-connect-request", sha256(token))`.
pub const WORKSPACE_CONNECT_REQUEST_PREFIX: &str = "workspace-connect-request-";

/// Connect-button request lifetime in seconds (30 minutes, matching `WorkspaceConnectRequest.EXPIRES_IN_SECONDS`).
pub const WORKSPACE_CONNECT_REQUEST_TTL_SECS: u64 = 30 * 60;

/// Query parameter carrying the one-use Connect-button request token (`CONNECT_REQUEST_QUERY_PARAM`).
pub const CONNECT_REQUEST_QUERY_PARAM: &str = "connect";

/// Query parameter carrying what became of the Connect-button press (`CONNECT_REQUEST_OUTCOME_QUERY_PARAM`).
pub const CONNECT_REQUEST_OUTCOME_QUERY_PARAM: &str = "pressed";

/// Query parameters carrying the Slack channel/workspace to jump back to (`Back to Slack`).
pub const CONNECT_REQUEST_SLACK_CHANNEL_QUERY_PARAM: &str = "slackChannel";
pub const CONNECT_REQUEST_SLACK_TEAM_QUERY_PARAM: &str = "slackTeam";

/// Redirect-based connect flows matching Node's `WorkspaceOAuthFlow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceOAuthFlow {
    /// Connecting a project's Slack workspace (`GET /slack/install-url`).
    SlackInstall,
    /// Connecting a user's Slack account (`GET /slack/sign-in-url`).
    SlackUserSignIn,
    /// Connecting a project's Microsoft Teams tenant (`GET /microsoft-teams/admin-consent`).
    MicrosoftTeamsAdminConsent,
    /// The admin's sign-in after the consent screen, pinned to the tenant it named, whose ID
    /// token proves the tenant (`MicrosoftTeamsAdminConsentSignIn`).
    MicrosoftTeamsAdminConsentSignIn,
    /// Connecting a user's Microsoft Teams account (`GET /microsoft-teams/sign-in-url`).
    MicrosoftTeamsUserSignIn,
    /// Connecting a user's Matrix account (`GET /matrix/auth/user`).
    MatrixUserSignIn,
    /// Connecting a user's Mattermost account (`GET /mattermost/auth/user`).
    MattermostUserSignIn,
    /// One-click Connect of Zoom (`VideoCallOAuthAPI`).
    VideoCallZoomConnect,
    /// One-click Connect of Google Meet (`VideoCallOAuthAPI`).
    VideoCallGoogleMeetConnect,
    /// One-click Connect of Microsoft Teams Meetings (`VideoCallOAuthAPI`).
    VideoCallMicrosoftTeamsConnect,
}

/// Provider names matching Node's `ConnectProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectProvider {
    /// `"slack"`
    Slack,
    /// `"microsoft-teams"`
    MicrosoftTeams,
    /// `"matrix"`
    Matrix,
    /// `"mattermost"`
    Mattermost,
    /// `"zoom"`
    Zoom,
    /// `"google-meet"`
    GoogleMeet,
    /// `"microsoft-teams-meetings"`
    MicrosoftTeamsMeetings,
}

impl ConnectProvider {
    /// Exact query-string value matching Node's `ConnectProvider`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
            Self::Matrix => "matrix",
            Self::Mattermost => "mattermost",
            Self::Zoom => "zoom",
            Self::GoogleMeet => "google-meet",
            Self::MicrosoftTeamsMeetings => "microsoft-teams-meetings",
        }
    }

    /// Whether this provider shares `/settings/video-calls` and carries `?provider=`.
    pub const fn is_video_call(self) -> bool {
        matches!(
            self,
            Self::Zoom | Self::GoogleMeet | Self::MicrosoftTeamsMeetings
        )
    }
}

/// Page a connect flow started from (`ConnectStartPage`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectStartPage {
    /// Project Settings (`"project-settings"`).
    #[default]
    #[serde(rename = "project-settings")]
    ProjectSettings,
    /// User Settings (`"user-settings"`).
    #[serde(rename = "user-settings")]
    UserSettings,
    /// Member Onboarding (`"member-onboarding"`).
    #[serde(rename = "member-onboarding")]
    MemberOnboarding,
}

impl ConnectStartPage {
    /// Parses `?from=` matching `ConnectCallbackUtil.readStartPage`.
    pub fn from_query(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("user-settings") => Self::UserSettings,
            Some("member-onboarding") => Self::MemberOnboarding,
            _ => Self::ProjectSettings,
        }
    }
}

/// Error codes returned on callback redirects (`ConnectCallbackError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectCallbackError {
    /// Unknown, expired, already used, wrong flow, or wrong browser.
    LinkInvalid,
    /// Starter lost permission to connect.
    NoPermission,
    /// Starter is no longer a member of the project.
    NotAMember,
    /// Project plan does not include the feature.
    PlanRequired,
    /// User cancelled at provider (`?error=access_denied`).
    Cancelled,
    /// Server is missing provider app credentials.
    NotConfigured,
    /// Any other failure.
    CouldNotFinish,
    /// Project is no longer connected to the Matrix homeserver.
    MatrixNotConnected,
    /// Project is no longer connected to the Mattermost team.
    MattermostNotConnected,
    /// Video call sign-in came back without meeting creation permission.
    VideoCallPermissionNotGranted,
    /// Microsoft Teams Meetings requires a work/school account.
    VideoCallWorkAccountRequired,
    /// Slack sign-in: the Slack account belongs to another workspace than the project's.
    SlackOtherWorkspace,
    /// Slack sign-in: the project is not connected to a Slack workspace yet.
    SlackNotInstalled,
    /// Slack sign-in from a Connect button: the Slack account signed in is not the one that pressed it.
    SlackOtherAccount,
    /// The Microsoft Teams sign-in was made in another organization than the project's, or
    /// than the one that consented.
    TeamsOtherTenant,
    /// The Microsoft 365 organization that consented has no teams.
    TeamsNoTeams,
    /// Microsoft Teams sign-in from a Connect button: the Microsoft account signed in is not the one that pressed it.
    TeamsOtherAccount,
}

impl ConnectCallbackError {
    /// Exact `?error=` code string matching Node's `ConnectCallbackError`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinkInvalid => "link-invalid",
            Self::NoPermission => "no-permission",
            Self::NotAMember => "not-a-member",
            Self::PlanRequired => "plan-required",
            Self::Cancelled => "cancelled",
            Self::NotConfigured => "not-configured",
            Self::CouldNotFinish => "could-not-finish",
            Self::MatrixNotConnected => "matrix-not-connected",
            Self::MattermostNotConnected => "mattermost-not-connected",
            Self::VideoCallPermissionNotGranted => "video-call-permission-not-granted",
            Self::VideoCallWorkAccountRequired => "video-call-work-account-required",
            Self::SlackOtherWorkspace => "slack-other-workspace",
            Self::SlackNotInstalled => "slack-not-installed",
            Self::SlackOtherAccount => "slack-other-account",
            Self::TeamsOtherTenant => "teams-other-tenant",
            Self::TeamsNoTeams => "teams-no-teams",
            Self::TeamsOtherAccount => "teams-other-account",
        }
    }
}

/// Outcome of finishing a Connect-button press (`ConnectRequestOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectRequestOutcome {
    Done,
    Answered,
    PressAgain,
    RunAgain,
    AskAgain,
    Expired,
    NotAnswered,
}

impl ConnectRequestOutcome {
    /// Exact `?pressed=` query value matching Node's `ConnectRequestOutcome`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Answered => "answered",
            Self::PressAgain => "again",
            Self::RunAgain => "run",
            Self::AskAgain => "ask",
            Self::Expired => "expired",
            Self::NotAnswered => "unanswered",
        }
    }

    /// Whether the settings page tells the user that the answer was posted in chat.
    pub const fn points_to_chat_answer(self) -> bool {
        matches!(self, Self::Done | Self::Answered)
    }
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

/// Returns `true` iff `value` matches Node's `SLACK_ID_PATTERN` (`/^[A-Z0-9]{2,32}$/`).
pub fn is_valid_slack_id(value: &str) -> bool {
    (2..=32).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Cache key matching Node's `GlobalCache("workspace-connect-request", sha256(token))`.
pub fn cache_key_for_connect_request(token: &str) -> String {
    format!("{WORKSPACE_CONNECT_REQUEST_PREFIX}{}", sha256_hex(token))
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

fn again_outcome(again: Option<&WorkspaceConnectRequestAgain>) -> ConnectRequestOutcome {
    match again.map(|a| a.kind) {
        None => ConnectRequestOutcome::Answered,
        Some(WorkspaceConnectRequestAgainKind::Question) => ConnectRequestOutcome::AskAgain,
        Some(WorkspaceConnectRequestAgainKind::Command) => ConnectRequestOutcome::RunAgain,
        Some(
            WorkspaceConnectRequestAgainKind::Button | WorkspaceConnectRequestAgainKind::MenuItem,
        ) => ConnectRequestOutcome::PressAgain,
    }
}

struct PendingStateMove {
    kind: ChatRecordKind,
    record_table: &'static str,
    current_state_col: &'static str,
    state_table: &'static str,
    target_flag_col: &'static str,
    timeline_table: &'static str,
    timeline_state_col: &'static str,
    noun: &'static str,
    missing_state: &'static str,
}

fn pending_state_move(
    event_type: &str,
    kind: WorkspacePendingActionKind,
) -> Option<PendingStateMove> {
    match (event_type, kind) {
        ("Incident", WorkspacePendingActionKind::Acknowledge) => Some(PendingStateMove {
            kind: ChatRecordKind::Incident,
            record_table: "Incident",
            current_state_col: "currentIncidentStateId",
            state_table: "IncidentState",
            target_flag_col: "isAcknowledgedState",
            timeline_table: "IncidentStateTimeline",
            timeline_state_col: "incidentStateId",
            noun: "Incident",
            missing_state: "No acknowledged incident state is configured in this project.",
        }),
        ("Incident", WorkspacePendingActionKind::Resolve) => Some(PendingStateMove {
            kind: ChatRecordKind::Incident,
            record_table: "Incident",
            current_state_col: "currentIncidentStateId",
            state_table: "IncidentState",
            target_flag_col: "isResolvedState",
            timeline_table: "IncidentStateTimeline",
            timeline_state_col: "incidentStateId",
            noun: "Incident",
            missing_state: "No resolved incident state is configured in this project.",
        }),
        ("Alert", WorkspacePendingActionKind::Acknowledge) => Some(PendingStateMove {
            kind: ChatRecordKind::Alert,
            record_table: "Alert",
            current_state_col: "currentAlertStateId",
            state_table: "AlertState",
            target_flag_col: "isAcknowledgedState",
            timeline_table: "AlertStateTimeline",
            timeline_state_col: "alertStateId",
            noun: "Alert",
            missing_state: "No acknowledged alert state is configured in this project.",
        }),
        ("Alert", WorkspacePendingActionKind::Resolve) => Some(PendingStateMove {
            kind: ChatRecordKind::Alert,
            record_table: "Alert",
            current_state_col: "currentAlertStateId",
            state_table: "AlertState",
            target_flag_col: "isResolvedState",
            timeline_table: "AlertStateTimeline",
            timeline_state_col: "alertStateId",
            noun: "Alert",
            missing_state: "No resolved alert state is configured in this project.",
        }),
        ("IncidentEpisode", WorkspacePendingActionKind::Acknowledge) => Some(PendingStateMove {
            kind: ChatRecordKind::IncidentEpisode,
            record_table: "IncidentEpisode",
            current_state_col: "currentIncidentStateId",
            state_table: "IncidentState",
            target_flag_col: "isAcknowledgedState",
            timeline_table: "IncidentEpisodeStateTimeline",
            timeline_state_col: "incidentStateId",
            noun: "Incident episode",
            missing_state: "No acknowledged incident state is configured in this project.",
        }),
        ("IncidentEpisode", WorkspacePendingActionKind::Resolve) => Some(PendingStateMove {
            kind: ChatRecordKind::IncidentEpisode,
            record_table: "IncidentEpisode",
            current_state_col: "currentIncidentStateId",
            state_table: "IncidentState",
            target_flag_col: "isResolvedState",
            timeline_table: "IncidentEpisodeStateTimeline",
            timeline_state_col: "incidentStateId",
            noun: "Incident episode",
            missing_state: "No resolved incident state is configured in this project.",
        }),
        ("AlertEpisode", WorkspacePendingActionKind::Acknowledge) => Some(PendingStateMove {
            kind: ChatRecordKind::AlertEpisode,
            record_table: "AlertEpisode",
            current_state_col: "currentAlertStateId",
            state_table: "AlertState",
            target_flag_col: "isAcknowledgedState",
            timeline_table: "AlertEpisodeStateTimeline",
            timeline_state_col: "alertStateId",
            noun: "Alert episode",
            missing_state: "No acknowledged alert state is configured in this project.",
        }),
        ("AlertEpisode", WorkspacePendingActionKind::Resolve) => Some(PendingStateMove {
            kind: ChatRecordKind::AlertEpisode,
            record_table: "AlertEpisode",
            current_state_col: "currentAlertStateId",
            state_table: "AlertState",
            target_flag_col: "isResolvedState",
            timeline_table: "AlertEpisodeStateTimeline",
            timeline_state_col: "alertStateId",
            noun: "Alert episode",
            missing_state: "No resolved alert state is configured in this project.",
        }),
        ("ScheduledMaintenance", WorkspacePendingActionKind::MarkAsOngoing) => {
            Some(PendingStateMove {
                kind: ChatRecordKind::ScheduledMaintenance,
                record_table: "ScheduledMaintenance",
                current_state_col: "currentScheduledMaintenanceStateId",
                state_table: "ScheduledMaintenanceState",
                target_flag_col: "isOngoingState",
                timeline_table: "ScheduledMaintenanceStateTimeline",
                timeline_state_col: "scheduledMaintenanceStateId",
                noun: "Scheduled maintenance",
                missing_state:
                    "No ongoing scheduled maintenance state is configured in this project.",
            })
        }
        ("ScheduledMaintenance", WorkspacePendingActionKind::MarkAsComplete) => {
            Some(PendingStateMove {
                kind: ChatRecordKind::ScheduledMaintenance,
                record_table: "ScheduledMaintenance",
                current_state_col: "currentScheduledMaintenanceStateId",
                state_table: "ScheduledMaintenanceState",
                target_flag_col: "isEndedState",
                timeline_table: "ScheduledMaintenanceStateTimeline",
                timeline_state_col: "scheduledMaintenanceStateId",
                noun: "Scheduled maintenance",
                missing_state:
                    "No ended scheduled maintenance state is configured in this project.",
            })
        }
        _ => None,
    }
}

/// Writes in Notification Logs that `member` did `mv` with a button, as the button writes it for
/// somebody whose account was connected already.
async fn log_finished_press(
    pool: &PgPool,
    member: &ChatMember,
    mv: &PendingStateMove,
    kind: WorkspacePendingActionKind,
    record_id: Uuid,
    request: &WorkspaceConnectRequestRecord,
) {
    let Some(workspace) = WorkspaceType::from_value(&request.workspace_type) else {
        return;
    };
    let record = mv.noun.to_lowercase().replace(' ', "_");
    let button = match kind {
        WorkspacePendingActionKind::Acknowledge => format!("acknowledge_{record}"),
        WorkspacePendingActionKind::Resolve => format!("resolve_{record}"),
        WorkspacePendingActionKind::MarkAsOngoing => format!("mark_{record}_as_ongoing"),
        WorkspacePendingActionKind::MarkAsComplete => format!("mark_{record}_as_complete"),
        // None of them is a move.
        WorkspacePendingActionKind::SavePrivateNote
        | WorkspacePendingActionKind::SavePublicNote
        | WorkspacePendingActionKind::ApprovePublicNote => return,
    };
    let in_slack = request
        .slack
        .as_ref()
        .and_then(|at| at.channel_id.as_deref());
    let in_teams = request.teams.as_ref().map(|at| at.conversation_id.as_str());
    let pressed_at = PressedAt {
        workspace,
        channel_id: in_slack.or(in_teams),
    };
    log_button_press(
        pool,
        member,
        pressed_at,
        &button,
        Some((mv.kind, record_id)),
    )
    .await;
}

/// Executes a spent `WorkspaceConnectRequest` as the newly linked project member (`user_id`),
/// matching `WorkspaceConnectCompletion.complete`. Never fails the account link itself.
pub(crate) async fn complete_connect_request(
    state: &PlatformDomainState,
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    request: &WorkspaceConnectRequestRecord,
) -> (ConnectRequestOutcome, String) {
    let workspace_label = if request.workspace_type == "MicrosoftTeams" {
        "Microsoft Teams"
    } else {
        "Slack"
    };
    let Some(action) = request.pending_action.as_ref() else {
        let outcome = again_outcome(request.again.as_ref());
        let text = format!(
            "Your {workspace_label} account is now connected to OneUptime. You can now {} in {workspace_label}.",
            request.purpose
        );
        return (outcome, text);
    };

    let Some(mv) = pending_state_move(&action.event_type, action.kind) else {
        return (
            ConnectRequestOutcome::Answered,
            format!(
                "Your {workspace_label} account is now connected to OneUptime. Please retry your action in {workspace_label}."
            ),
        );
    };
    let Ok(record_id) = Uuid::parse_str(action.event_id.trim()) else {
        return (
            ConnectRequestOutcome::Answered,
            format!(
                "Your {workspace_label} account is now connected to OneUptime, but the original record ID was invalid."
            ),
        );
    };

    let props = match member_props(pool, state.auth_resolver.as_deref(), project_id, user_id).await
    {
        Ok(props) => props,
        Err(ChatRefusal::Said(msg) | ChatRefusal::Unavailable(msg)) => {
            return (
                ConnectRequestOutcome::Answered,
                format!("Your {workspace_label} account is now connected to OneUptime. {msg}"),
            );
        }
        Err(ChatRefusal::NotConnected) => {
            return (
                ConnectRequestOutcome::Answered,
                format!("Your {workspace_label} account is now connected to OneUptime."),
            );
        }
    };
    let member = ChatMember {
        project_id,
        user_id,
        props,
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));

    if let Err(refusal) = read_as_member(
        &service,
        pool,
        &member,
        mv.kind,
        record_id,
        &[mv.current_state_col],
        &request.purpose,
    )
    .await
    {
        let msg = match refusal {
            ChatRefusal::Said(m) | ChatRefusal::Unavailable(m) => m,
            ChatRefusal::NotConnected => "Your account is not connected.".to_owned(),
        };
        return (
            ConnectRequestOutcome::Answered,
            format!("Your {workspace_label} account is now connected to OneUptime. {msg}"),
        );
    }

    let target_sql = format!(
        r#"SELECT "_id", "name", COALESCE("order", 0) FROM "{}"
           WHERE "projectId" = $1 AND "{}" = true AND "deletedAt" IS NULL
           ORDER BY "order" ASC LIMIT 1"#,
        mv.state_table, mv.target_flag_col
    );
    let target_state: Option<(Uuid, Option<String>, i32)> = match sqlx::query_as(
        sqlx::AssertSqlSafe(target_sql.as_str()),
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            tracing::warn!(error = %err, "Failed loading target state for connect request completion");
            return (
                    ConnectRequestOutcome::Answered,
                    format!(
                        "Your {workspace_label} account is now connected to OneUptime. Could not {} right now. Please press the button again.",
                        request.purpose
                    ),
                );
        }
    };
    let Some((target_state_id, target_state_name, target_order)) = target_state else {
        return (
            ConnectRequestOutcome::Answered,
            format!(
                "Your {workspace_label} account is now connected to OneUptime. {}",
                mv.missing_state
            ),
        );
    };

    // Check current standing: if record is already at or past target state order, answer without duplicating.
    let current_order_sql = format!(
        r#"SELECT COALESCE(s."order", 0)
           FROM "{}" r
           JOIN "{}" s ON s."_id" = r."{}" AND s."deletedAt" IS NULL
           WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        mv.record_table, mv.state_table, mv.current_state_col
    );
    if let Ok(Some(cur_order)) =
        sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(current_order_sql.as_str()))
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
    {
        if cur_order >= target_order {
            let label = target_state_name.as_deref().unwrap_or("updated");
            return (
                ConnectRequestOutcome::Answered,
                format!(
                    "Your {workspace_label} account is now connected to OneUptime. {} is already {}.",
                    mv.noun, label
                ),
            );
        }
    }

    let mut data = Map::new();
    data.insert(mv.kind.key().to_owned(), json!(record_id.to_string()));
    data.insert(
        mv.timeline_state_col.to_owned(),
        json!(target_state_id.to_string()),
    );
    match create_as_member(
        &service,
        &member,
        mv.timeline_table,
        data,
        Map::new(),
        &request.purpose,
    )
    .await
    {
        Ok(_) => {
            log_finished_press(pool, &member, &mv, action.kind, record_id, request).await;
            let label = target_state_name.as_deref().unwrap_or("updated");
            (
                ConnectRequestOutcome::Done,
                format!(
                    "Your {workspace_label} account is now connected to OneUptime. {} marked as {}.",
                    mv.noun, label
                ),
            )
        }
        Err(refusal) => {
            let msg = match refusal {
                ChatRefusal::Said(m) | ChatRefusal::Unavailable(m) => m,
                ChatRefusal::NotConnected => "Your account is not connected.".to_owned(),
            };
            (
                ConnectRequestOutcome::Answered,
                format!("Your {workspace_label} account is now connected to OneUptime. {msg}"),
            )
        }
    }
}

/// Provider-originated notice (`ConnectProviderNotice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectProviderNotice {
    /// Zoom added from Zoom App Marketplace without a OneUptime state.
    ZoomAdded,
}

impl ConnectProviderNotice {
    /// Exact `?notice=` code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZoomAdded => "zoom-added",
        }
    }
}

/// Server-side stored OAuth state record (`WorkspaceOAuthStateRecord`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceOAuthStateRecord {
    /// Flow that minted this state.
    pub flow: WorkspaceOAuthFlow,
    /// Project UUID.
    pub project_id: String,
    /// User UUID who started the flow.
    pub user_id: String,
    /// Page the flow started from.
    #[serde(default)]
    pub start_page: ConnectStartPage,
    /// SHA-256 hex digest of the browser-binding cookie value.
    pub browser_binding_hash: String,
    /// Expiry timestamp (Node writes ISO-8601 `expiresAt`).
    #[serde(default)]
    pub expires_at: Option<String>,
    /// Optional expiry timestamp in milliseconds (compatibility with `ou-domain-core`).
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    /// Optional Microsoft Entra tenant ID.
    #[serde(default)]
    pub tenant_id: Option<String>,
    /// Optional OIDC nonce.
    #[serde(default)]
    pub oidc_nonce: Option<String>,
    /// Flow-specific server-side payload (e.g. `mattermostUserId`, `connectionId`).
    #[serde(default)]
    pub payload: Option<Map<String, Value>>,
}

/// Newly minted state + Set-Cookie header value for browser binding.
#[derive(Debug, Clone)]
pub struct CreatedOAuthState {
    /// 43-char opaque base64url state token.
    pub state: String,
    /// Optional 43-char OIDC nonce.
    pub oidc_nonce: Option<String>,
    /// `Set-Cookie` header value binding the starting browser.
    pub set_cookie: String,
}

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

/// SHA-256 lowercase hex digest of a token.
pub fn sha256_hex(value: &str) -> String {
    ou_crypto::sha256_hex(value.as_bytes())
}

/// Cache key matching Node's `GlobalCache("workspace-oauth-state", sha256(state))`.
pub fn cache_key_for_state(state_token: &str) -> String {
    format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(state_token))
}

/// Mints a new single-use, browser-bound `WorkspaceOAuthState` record in `cache`.
#[allow(clippy::too_many_arguments)]
pub async fn create_oauth_state(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    payload: Option<Map<String, Value>>,
) -> Result<CreatedOAuthState, String> {
    mint_oauth_state(
        cache,
        config,
        req_headers,
        OAuthStateMintRequest {
            flow,
            project_id,
            user_id,
            start_page,
            include_oidc_nonce,
            payload,
            tenant_id: None,
        },
    )
    .await
}

/// [`create_oauth_state`] of a flow pinned to the Microsoft Entra tenant `tenant_id`
/// (`WorkspaceOAuthState.create`'s `tenantId`): its callback exchanges the code there.
#[allow(clippy::too_many_arguments)]
pub async fn create_oauth_state_for_tenant(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    tenant_id: Option<String>,
) -> Result<CreatedOAuthState, String> {
    mint_oauth_state(
        cache,
        config,
        req_headers,
        OAuthStateMintRequest {
            flow,
            project_id,
            user_id,
            start_page,
            include_oidc_nonce,
            payload: None,
            tenant_id,
        },
    )
    .await
}

/// [`create_oauth_state_for_tenant`] carrying an optional JSON payload (such as `{ connectToken }`).
#[allow(clippy::too_many_arguments)]
pub async fn create_oauth_state_for_tenant_with_payload(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    payload: Option<Map<String, Value>>,
    tenant_id: Option<String>,
) -> Result<CreatedOAuthState, String> {
    mint_oauth_state(
        cache,
        config,
        req_headers,
        OAuthStateMintRequest {
            flow,
            project_id,
            user_id,
            start_page,
            include_oidc_nonce,
            payload,
            tenant_id,
        },
    )
    .await
}

struct OAuthStateMintRequest<'a> {
    flow: WorkspaceOAuthFlow,
    project_id: &'a str,
    user_id: &'a str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    payload: Option<Map<String, Value>>,
    tenant_id: Option<String>,
}

async fn mint_oauth_state(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    req: OAuthStateMintRequest<'_>,
) -> Result<CreatedOAuthState, String> {
    let OAuthStateMintRequest {
        flow,
        project_id,
        user_id,
        start_page,
        include_oidc_nonce,
        payload,
        tenant_id,
    } = req;
    let existing_binding = extract_cookie_value(req_headers, BROWSER_BINDING_COOKIE_NAME);
    let browser_binding = existing_binding
        .filter(|tok| is_well_formed_token(tok))
        .unwrap_or_else(generate_oauth_token);

    let secure = if is_https_request(req_headers, config) {
        "; Secure"
    } else {
        ""
    };
    let set_cookie = format!(
        "{BROWSER_BINDING_COOKIE_NAME}={browser_binding}; Max-Age={WORKSPACE_OAUTH_STATE_TTL_SECS}; Path=/; HttpOnly; SameSite=Lax{secure}"
    );

    let state = generate_oauth_token();
    let oidc_nonce = include_oidc_nonce.then(generate_oauth_token);
    let expires_at =
        config.now() + chrono::Duration::seconds(WORKSPACE_OAUTH_STATE_TTL_SECS as i64);

    let record = WorkspaceOAuthStateRecord {
        flow,
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        start_page,
        browser_binding_hash: sha256_hex(&browser_binding),
        expires_at: Some(expires_at.to_rfc3339()),
        expires_at_ms: Some(expires_at.timestamp_millis()),
        tenant_id,
        oidc_nonce: oidc_nonce.clone(),
        payload,
    };

    let json = serde_json::to_string(&record)
        .map_err(|err| format!("Failed to serialize OAuth state: {err}"))?;
    let stored = cache
        .set_if_absent(
            &cache_key_for_state(&state),
            json,
            Duration::from_secs(WORKSPACE_OAUTH_STATE_TTL_SECS),
        )
        .await
        .map_err(|err| format!("Failed to persist OAuth state: {err}"))?;
    if !stored {
        return Err("Failed to persist unique OAuth state".to_string());
    }

    Ok(CreatedOAuthState {
        state,
        oidc_nonce,
        set_cookie,
    })
}

/// Atomically consumes a `WorkspaceOAuthState` record (single-use `take`), verifying:
/// - well-formed 43-char state token & browser-binding cookie,
/// - flow matches `allowed_flows`,
/// - record is not expired,
/// - browser-binding cookie hash matches in constant time.
pub async fn consume_oauth_state(
    cache: &dyn AtomicCacheBackend,
    req_headers: &HeaderMap,
    state_token: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
    now: DateTime<Utc>,
) -> Option<WorkspaceOAuthStateRecord> {
    let state_token = state_token
        .map(str::trim)
        .filter(|t| is_well_formed_token(t))?;
    let key = cache_key_for_state(state_token);

    // Atomic single-use read + delete (`GETDEL`), even if validation below fails
    // so a stolen or mis-targeted token cannot be probed repeatedly.
    let raw = cache.take(&key).await.ok()??;
    let record: WorkspaceOAuthStateRecord = serde_json::from_str(&raw).ok()?;

    if !allowed_flows.contains(&record.flow) {
        return None;
    }

    let cookie_binding = extract_cookie_value(req_headers, BROWSER_BINDING_COOKIE_NAME)?;
    if !is_well_formed_token(&cookie_binding) {
        return None;
    }
    if !timing_safe_equal(&sha256_hex(&cookie_binding), &record.browser_binding_hash) {
        return None;
    }

    // Fail closed unless an explicit, parseable, non-expired timestamp is present.
    let is_not_expired = if let Some(ref iso) = record.expires_at {
        DateTime::parse_from_rfc3339(iso)
            .ok()
            .is_some_and(|exp| now < exp.with_timezone(&Utc))
    } else if let Some(exp_ms) = record.expires_at_ms {
        now.timestamp_millis() < exp_ms
    } else {
        false
    };
    if !is_not_expired {
        return None;
    }

    Some(record)
}

/// Evaluates provider `?error=` query parameter (`ConnectCallback.refusalOfProviderError`).
pub fn provider_error_from_query(query: &HashMap<String, String>) -> Option<ConnectCallbackError> {
    let error = query.get("error").map(String::as_str).map(str::trim)?;
    if error.is_empty() {
        return None;
    }
    if error == "access_denied" {
        Some(ConnectCallbackError::Cancelled)
    } else {
        Some(ConnectCallbackError::CouldNotFinish)
    }
}

/// Base Dashboard URL (`{http_protocol}://{host}/dashboard`).
pub fn dashboard_client_url(config: &PlatformConfig) -> String {
    let scheme = config.http_protocol.trim().trim_end_matches("://");
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}/dashboard")
}

/// Path under `/dashboard/{projectId}` for `provider` and `start_page`
/// (`ConnectCallbackUtil.getPagePath`): a Slack or Microsoft Teams sign-in
/// started from the guided member onboarding goes back to it.
pub fn page_path(provider: ConnectProvider, start_page: ConnectStartPage) -> &'static str {
    match provider {
        ConnectProvider::Slack | ConnectProvider::MicrosoftTeams
            if start_page == ConnectStartPage::MemberOnboarding =>
        {
            "/user-settings/onboarding"
        }
        ConnectProvider::Slack => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/slack-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/slack-integration"
            }
        },
        ConnectProvider::MicrosoftTeams => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/microsoft-teams-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/microsoft-teams-integration"
            }
        },
        ConnectProvider::Matrix => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/matrix-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/matrix-integration"
            }
        },
        ConnectProvider::Mattermost => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/mattermost-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/mattermost-integration"
            }
        },
        ConnectProvider::Zoom
        | ConnectProvider::GoogleMeet
        | ConnectProvider::MicrosoftTeamsMeetings => "/settings/video-calls",
    }
}

/// Full Dashboard page URL for a trusted state record (`ConnectCallback.getPageUrl`).
pub fn page_url(
    config: &PlatformConfig,
    provider: ConnectProvider,
    project_id: &str,
    start_page: ConnectStartPage,
    extra_params: &[(&str, &str)],
) -> String {
    let base = format!(
        "{}/{}{}",
        dashboard_client_url(config),
        project_id,
        page_path(provider, start_page)
    );
    let mut url = match Url::parse(&base) {
        Ok(u) => u,
        Err(_) => return base,
    };
    if provider.is_video_call() || !extra_params.is_empty() {
        let mut pairs = url.query_pairs_mut();
        if provider.is_video_call() {
            pairs.append_pair(CONNECT_PROVIDER_QUERY_PARAM, provider.as_str());
        }
        for (k, v) in extra_params {
            pairs.append_pair(k, v);
        }
    }
    url.to_string()
}

/// Fallback Dashboard `/dashboard/connect-return?provider=...` URL when no state
/// can be trusted (`ConnectCallback.getConnectReturnUrl`).
pub fn connect_return_url(
    config: &PlatformConfig,
    provider: ConnectProvider,
    extra_params: &[(&str, &str)],
) -> String {
    let base = format!("{}{}", dashboard_client_url(config), CONNECT_RETURN_PATH);
    let mut url = match Url::parse(&base) {
        Ok(u) => u,
        Err(_) => return base,
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair(CONNECT_PROVIDER_QUERY_PARAM, provider.as_str());
        for (k, v) in extra_params {
            pairs.append_pair(k, v);
        }
    }
    url.to_string()
}

/// Builds a `302 Found` browser redirect with `no-store` cache headers.
pub fn redirect_response(location: &str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    if let Ok(val) = HeaderValue::from_str(location) {
        headers.insert(header::LOCATION, val);
    }
    (StatusCode::FOUND, headers, ()).into_response()
}

/// Redirects to either the originating Dashboard page (when `record` is trusted)
/// or `/dashboard/connect-return` with `?error=<code>`.
pub fn redirect_with_error(
    config: &PlatformConfig,
    provider: ConnectProvider,
    record: Option<&WorkspaceOAuthStateRecord>,
    error: ConnectCallbackError,
) -> Response {
    let location = match record {
        Some(rec) => page_url(
            config,
            provider,
            &rec.project_id,
            rec.start_page,
            &[(CONNECT_ERROR_QUERY_PARAM, error.as_str())],
        ),
        None => connect_return_url(
            config,
            provider,
            &[(CONNECT_ERROR_QUERY_PARAM, error.as_str())],
        ),
    };
    redirect_response(&location)
}

/// Redirects to `/dashboard/connect-return?provider=...&notice=<code>`.
pub fn redirect_with_notice(
    config: &PlatformConfig,
    provider: ConnectProvider,
    notice: ConnectProviderNotice,
) -> Response {
    let location = connect_return_url(
        config,
        provider,
        &[(CONNECT_NOTICE_QUERY_PARAM, notice.as_str())],
    );
    redirect_response(&location)
}

/// Checks whether a Mattermost ID is a valid 26-character lowercase alphanumeric ID
/// (`MattermostConnection.isMattermostId`).
pub fn is_valid_mattermost_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `GET /api/mattermost/auth/user` (#14172): consumes `WorkspaceOAuthState`
/// (`MattermostUserSignIn`), re-checks project membership, validates the
/// project's Mattermost team connection, persists `WorkspaceUserAuthToken` when
/// backed by PostgreSQL, and redirects the browser back to the Dashboard with
/// status or `?error=` rather than returning JSON.
pub async fn handle_mattermost_auth_user(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Response {
    let provider = ConnectProvider::Mattermost;
    let state_param = query.get("state").map(String::as_str);

    let Some(record) = consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        headers,
        state_param,
        &[WorkspaceOAuthFlow::MattermostUserSignIn],
        state.config.now(),
    )
    .await
    else {
        return redirect_with_error(
            &state.config,
            provider,
            None,
            ConnectCallbackError::LinkInvalid,
        );
    };

    if let Some(provider_err) = provider_error_from_query(query) {
        return redirect_with_error(&state.config, provider, Some(&record), provider_err);
    }

    let payload = record.payload.as_ref();
    let mattermost_user_id = payload
        .and_then(|p| p.get("mattermostUserId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mattermost_username = payload
        .and_then(|p| p.get("mattermostUsername"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let team_id = payload
        .and_then(|p| p.get("teamId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if let Some(pool) = state.store.pg_pool() {
        let Ok(project_uuid) = Uuid::parse_str(&record.project_id) else {
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        };
        let Ok(user_uuid) = Uuid::parse_str(&record.user_id) else {
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        };

        // Re-check that the person who started signing in is still an accepted, non-blocked
        // member of a non-blocked project (`WorkspaceOAuthCallbackAccess.assertStartedByIsMember`).
        if let Err(refusal) = started_by_is_member(state, &record).await {
            tracing::info!(
                code = refusal.code.as_str(),
                reason = %refusal.reason,
                "Refused Mattermost callback membership check"
            );
            return redirect_with_error(&state.config, provider, Some(&record), refusal.code);
        }

        if !is_valid_mattermost_id(mattermost_user_id) {
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        }

        // Verify the project is still connected to the same Mattermost team.
        let connected_team: Result<Option<String>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "workspaceProjectId"
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1
                 AND "workspaceType" = 'Mattermost'
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await;

        match connected_team {
            Ok(Some(ws_team)) if ws_team == team_id => {}
            Ok(_) => {
                return redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    ConnectCallbackError::MattermostNotConnected,
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed checking Mattermost project token");
                return redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    ConnectCallbackError::CouldNotFinish,
                );
            }
        }

        // Persist or refresh the user's sign-in-created Mattermost link (`createdByUserId IS NULL`),
        // never overwriting API-created rows (`onlyLinksMadeBySignIn`).
        let misc_data = serde_json::json!({
            "userId": mattermost_user_id,
            "username": mattermost_username,
        });
        if let Err(err) = save_person_link(
            pool,
            project_uuid,
            user_uuid,
            "Mattermost",
            mattermost_user_id,
            "",
            &misc_data,
        )
        .await
        {
            tracing::warn!(error = %err, "Failed saving Mattermost WorkspaceUserAuthToken");
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        }

        let dest = page_url(
            &state.config,
            provider,
            &record.project_id,
            record.start_page,
            &[],
        );
        return redirect_response(&dest);
    }

    // Without a PostgreSQL store, validate the payload shape and redirect cleanly.
    if !is_valid_mattermost_id(mattermost_user_id) {
        return redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            ConnectCallbackError::CouldNotFinish,
        );
    }
    if team_id.is_empty() {
        return redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            ConnectCallbackError::MattermostNotConnected,
        );
    }
    let dest = page_url(
        &state.config,
        provider,
        &record.project_id,
        record.start_page,
        &[],
    );
    redirect_response(&dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn provider_error_outcome_and_pending_state_move_mappings() {
        for (provider, slug, is_video) in [
            (ConnectProvider::Slack, "slack", false),
            (ConnectProvider::MicrosoftTeams, "microsoft-teams", false),
            (ConnectProvider::Matrix, "matrix", false),
            (ConnectProvider::Mattermost, "mattermost", false),
            (ConnectProvider::Zoom, "zoom", true),
            (ConnectProvider::GoogleMeet, "google-meet", true),
            (
                ConnectProvider::MicrosoftTeamsMeetings,
                "microsoft-teams-meetings",
                true,
            ),
        ] {
            assert_eq!(provider.as_str(), slug);
            assert_eq!(provider.is_video_call(), is_video);
            for start in [
                ConnectStartPage::ProjectSettings,
                ConnectStartPage::UserSettings,
                ConnectStartPage::MemberOnboarding,
            ] {
                assert!(!page_path(provider, start).is_empty());
            }
        }

        for (err, code) in [
            (ConnectCallbackError::LinkInvalid, "link-invalid"),
            (ConnectCallbackError::NoPermission, "no-permission"),
            (ConnectCallbackError::NotAMember, "not-a-member"),
            (ConnectCallbackError::PlanRequired, "plan-required"),
            (ConnectCallbackError::Cancelled, "cancelled"),
            (ConnectCallbackError::NotConfigured, "not-configured"),
            (ConnectCallbackError::CouldNotFinish, "could-not-finish"),
            (
                ConnectCallbackError::MattermostNotConnected,
                "mattermost-not-connected",
            ),
            (
                ConnectCallbackError::VideoCallPermissionNotGranted,
                "video-call-permission-not-granted",
            ),
            (
                ConnectCallbackError::VideoCallWorkAccountRequired,
                "video-call-work-account-required",
            ),
            (
                ConnectCallbackError::SlackOtherWorkspace,
                "slack-other-workspace",
            ),
            (
                ConnectCallbackError::SlackNotInstalled,
                "slack-not-installed",
            ),
            (
                ConnectCallbackError::SlackOtherAccount,
                "slack-other-account",
            ),
            (ConnectCallbackError::TeamsOtherTenant, "teams-other-tenant"),
            (ConnectCallbackError::TeamsNoTeams, "teams-no-teams"),
            (
                ConnectCallbackError::TeamsOtherAccount,
                "teams-other-account",
            ),
        ] {
            assert_eq!(err.as_str(), code);
        }

        for (outcome, text, points) in [
            (ConnectRequestOutcome::Done, "done", true),
            (ConnectRequestOutcome::Answered, "answered", true),
            (ConnectRequestOutcome::PressAgain, "again", false),
            (ConnectRequestOutcome::RunAgain, "run", false),
            (ConnectRequestOutcome::AskAgain, "ask", false),
            (ConnectRequestOutcome::Expired, "expired", false),
            (ConnectRequestOutcome::NotAnswered, "unanswered", false),
        ] {
            assert_eq!(outcome.as_str(), text);
            assert_eq!(outcome.points_to_chat_answer(), points);
        }

        assert_eq!(again_outcome(None), ConnectRequestOutcome::Answered);
        assert_eq!(
            again_outcome(Some(&WorkspaceConnectRequestAgain {
                kind: WorkspaceConnectRequestAgainKind::Question,
                label: None,
            })),
            ConnectRequestOutcome::AskAgain
        );
        assert_eq!(
            again_outcome(Some(&WorkspaceConnectRequestAgain {
                kind: WorkspaceConnectRequestAgainKind::Command,
                label: None,
            })),
            ConnectRequestOutcome::RunAgain
        );
        assert_eq!(
            again_outcome(Some(&WorkspaceConnectRequestAgain {
                kind: WorkspaceConnectRequestAgainKind::Button,
                label: None,
            })),
            ConnectRequestOutcome::PressAgain
        );
        assert_eq!(
            again_outcome(Some(&WorkspaceConnectRequestAgain {
                kind: WorkspaceConnectRequestAgainKind::MenuItem,
                label: None,
            })),
            ConnectRequestOutcome::PressAgain
        );

        for (event_type, kind, expected_table) in [
            (
                "Incident",
                WorkspacePendingActionKind::Acknowledge,
                "Incident",
            ),
            ("Incident", WorkspacePendingActionKind::Resolve, "Incident"),
            ("Alert", WorkspacePendingActionKind::Acknowledge, "Alert"),
            ("Alert", WorkspacePendingActionKind::Resolve, "Alert"),
            (
                "IncidentEpisode",
                WorkspacePendingActionKind::Acknowledge,
                "IncidentEpisode",
            ),
            (
                "IncidentEpisode",
                WorkspacePendingActionKind::Resolve,
                "IncidentEpisode",
            ),
            (
                "AlertEpisode",
                WorkspacePendingActionKind::Acknowledge,
                "AlertEpisode",
            ),
            (
                "AlertEpisode",
                WorkspacePendingActionKind::Resolve,
                "AlertEpisode",
            ),
            (
                "ScheduledMaintenance",
                WorkspacePendingActionKind::MarkAsOngoing,
                "ScheduledMaintenance",
            ),
            (
                "ScheduledMaintenance",
                WorkspacePendingActionKind::MarkAsComplete,
                "ScheduledMaintenance",
            ),
        ] {
            let mv = pending_state_move(event_type, kind);
            assert_eq!(mv.map(|m| m.record_table), Some(expected_table));
        }
        assert!(
            pending_state_move("Incident", WorkspacePendingActionKind::SavePrivateNote).is_none()
        );
        assert!(pending_state_move("Unknown", WorkspacePendingActionKind::Acknowledge).is_none());
    }

    #[tokio::test]
    async fn connect_request_and_mattermost_callback_edge_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cache = LocalCacheBackend::new(64);
        let now = Utc::now();

        // Malformed token fails fast on peek and take.
        assert!(peek_connect_request(&cache, now, "short", "Slack", "p1")
            .await
            .is_none());
        assert!(take_connect_request(&cache, now, "short", "Slack", "p1")
            .await
            .is_none());

        // Stored record with unparseable expires_at returns None.
        let bad_tok = generate_oauth_token();
        cache
            .set(
                &cache_key_for_connect_request(&bad_tok),
                json!({
                    "workspaceType": "Slack",
                    "projectId": "p1",
                    "workspaceUserId": "U1",
                    "purpose": "act",
                    "expiresAt": "not-rfc3339",
                })
                .to_string(),
                Duration::from_secs(60),
            )
            .await?;
        assert!(peek_connect_request(&cache, now, &bad_tok, "Slack", "p1")
            .await
            .is_none());

        // Mattermost callback without PG store: provider error, invalid mm id, empty team, valid redirect.
        let state = PlatformDomainState::in_memory();
        let valid_mm = "abcdefghijklmnopqrstuvwxyz";
        for (payload_val, extra_q, expected_sub) in [
            (
                json!({ "mattermostUserId": valid_mm, "teamId": "team-1" }),
                Some(("error", "access_denied")),
                "error=cancelled",
            ),
            (
                json!({ "mattermostUserId": "bad!", "teamId": "team-1" }),
                None,
                "error=could-not-finish",
            ),
            (
                json!({ "mattermostUserId": valid_mm, "teamId": "" }),
                None,
                "error=mattermost-not-connected",
            ),
            (
                json!({ "mattermostUserId": valid_mm, "teamId": "team-1" }),
                None,
                "/user-settings/mattermost-integration",
            ),
        ] {
            let created = create_oauth_state(
                state.oauth_state_cache.as_ref(),
                &state.config,
                &HeaderMap::new(),
                WorkspaceOAuthFlow::MattermostUserSignIn,
                &Uuid::new_v4().to_string(),
                &Uuid::new_v4().to_string(),
                ConnectStartPage::UserSettings,
                false,
                payload_val.as_object().cloned(),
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
            hdrs.insert(header::COOKIE, HeaderValue::from_str(&cookie_val)?);
            let mut query = HashMap::new();
            query.insert("state".to_string(), created.state);
            if let Some((k, v)) = extra_q {
                query.insert(k.to_string(), v.to_string());
            }
            let resp = handle_mattermost_auth_user(&state, &hdrs, &query).await;
            let loc = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                loc.contains(expected_sub),
                "expected {expected_sub} in {loc}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn complete_connect_request_handles_no_action_invalid_id_already_resolved_and_missing_state(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let state = PlatformDomainState::in_memory();
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let non_member = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let state_created = Uuid::new_v4();
        let state_resolved = Uuid::new_v4();
        let sev_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'ConnReq', $2)"#,
        )
        .bind(project_id)
        .bind(format!("cr-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, 'Member', $3)"#,
        )
        .bind(user_id)
        .bind(format!("m-{}@example.com", user_id.simple()))
        .bind(format!("m-{}", user_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Owners', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("owners-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, true, false),
                      ($3, 1, $2, 'Resolved', 'resolved', '#00ff00', 3, false, true)"#,
        )
        .bind(state_created)
        .bind(project_id)
        .bind(state_resolved)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
        )
        .bind(sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
               VALUES ($1, 1, $2, 'Outage', $3, $4, $5, 1)"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .bind(format!("inc-{}", incident_id.simple()))
        .bind(state_resolved)
        .bind(sev_id)
        .execute(&pool)
        .await?;

        let mk_req = |pending_action, again| WorkspaceConnectRequestRecord {
            workspace_type: "Slack".to_string(),
            project_id: project_id.to_string(),
            workspace_user_id: "U1".to_string(),
            purpose: "resolve this incident".to_string(),
            expires_at: (Utc::now() + chrono::Duration::minutes(10)).to_rfc3339(),
            pending_action,
            again,
            slack: Some(WorkspaceConnectRequestSlackPlace {
                team_id: None,
                channel_id: Some("C1".to_string()),
                thread_ts: None,
                response_url: None,
                direct_message_channel_id: None,
            }),
            teams: None,
        };

        // 1. No pending action with again=Question -> AskAgain.
        let (o1, _) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                None,
                Some(WorkspaceConnectRequestAgain {
                    kind: WorkspaceConnectRequestAgainKind::Question,
                    label: None,
                }),
            ),
        )
        .await;
        assert_eq!(o1, ConnectRequestOutcome::AskAgain);

        // 2. Unsupported action kind -> Answered.
        let (o2, _) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::SavePrivateNote,
                    event_type: "Incident".to_string(),
                    event_id: incident_id.to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o2, ConnectRequestOutcome::Answered);

        // 3. Invalid record UUID -> Answered.
        let (o3, msg3) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::Resolve,
                    event_type: "Incident".to_string(),
                    event_id: "not-a-uuid".to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o3, ConnectRequestOutcome::Answered);
        assert!(msg3.contains("invalid"));

        // 4. Non-member user -> Answered with refusal.
        let (o4, _) = complete_connect_request(
            &state,
            &pool,
            project_id,
            non_member,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::Resolve,
                    event_type: "Incident".to_string(),
                    event_id: incident_id.to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o4, ConnectRequestOutcome::Answered);

        // 5. Missing target state (no isAcknowledgedState configured) -> Answered with missing_state message.
        let (o5, msg5) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::Acknowledge,
                    event_type: "Incident".to_string(),
                    event_id: incident_id.to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o5, ConnectRequestOutcome::Answered);
        assert!(msg5.contains("No acknowledged incident state"));

        // 6. Incident already resolved -> Answered ("is already Resolved").
        let (o6, msg6) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::Resolve,
                    event_type: "Incident".to_string(),
                    event_id: incident_id.to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o6, ConnectRequestOutcome::Answered);
        assert!(msg6.contains("already Resolved"), "{msg6}");

        // 7. Nonexistent incident -> read_as_member refusal -> Answered.
        let (o7, _) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::Resolve,
                    event_type: "Incident".to_string(),
                    event_id: Uuid::new_v4().to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o7, ConnectRequestOutcome::Answered);

        // 8. Open incident -> Resolve transitions it -> ConnectRequestOutcome::Done.
        let open_inc = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
               VALUES ($1, 1, $2, 'Open', $3, $4, $5, 2)"#,
        )
        .bind(open_inc)
        .bind(project_id)
        .bind(format!("open-{}", open_inc.simple()))
        .bind(state_created)
        .bind(sev_id)
        .execute(&pool)
        .await?;
        let (o8, msg8) = complete_connect_request(
            &state,
            &pool,
            project_id,
            user_id,
            &mk_req(
                Some(WorkspacePendingAction {
                    kind: WorkspacePendingActionKind::Resolve,
                    event_type: "Incident".to_string(),
                    event_id: open_inc.to_string(),
                    message: None,
                    public_note_approval: None,
                }),
                None,
            ),
        )
        .await;
        assert_eq!(o8, ConnectRequestOutcome::Done, "{msg8}");
        assert!(msg8.contains("marked as Resolved"), "{msg8}");
        // Notification Logs say who pressed it, and nothing of what was not done (#17478).
        let pressed: Vec<(String, String, Option<String>, Option<Uuid>, Option<Uuid>)> =
            sqlx::query_as(
                r#"SELECT "message", "workspaceType", "channelId", "userId", "incidentId"
                   FROM "WorkspaceNotificationLog" WHERE "actionType" = 'ButtonPressed'"#,
            )
            .fetch_all(&pool)
            .await?;
        let expected = (
            "User pressed button: resolve_incident".to_string(),
            "Slack".to_string(),
            Some("C1".to_string()),
            Some(user_id),
            Some(open_inc),
        );
        assert_eq!(pressed, [expected]);

        // 9. Mattermost callback WITH live PG: missing state, invalid project/user UUIDs,
        // non-member refusal, invalid mm user id, project not connected, and valid connected save.
        let base_pg = PlatformDomainState::in_memory();
        let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base_pg.config);
        let pg_state = PlatformDomainState {
            store: Arc::new(pg_store),
            ..base_pg
        };
        let mm_missing =
            handle_mattermost_auth_user(&pg_state, &HeaderMap::new(), &HashMap::new()).await;
        assert!(mm_missing
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("error=link-invalid"));

        let valid_mm = "abcdefghijklmnopqrstuvwxyz";
        for (pid, uid, payload_val, expected) in [
            (
                "not-uuid".to_string(),
                user_id.to_string(),
                json!({ "mattermostUserId": valid_mm, "teamId": "team-mm-1" }),
                "error=could-not-finish",
            ),
            (
                project_id.to_string(),
                "not-uuid".to_string(),
                json!({ "mattermostUserId": valid_mm, "teamId": "team-mm-1" }),
                "error=could-not-finish",
            ),
            (
                project_id.to_string(),
                non_member.to_string(),
                json!({ "mattermostUserId": valid_mm, "teamId": "team-mm-1" }),
                "error=not-a-member",
            ),
            (
                project_id.to_string(),
                user_id.to_string(),
                json!({ "mattermostUserId": "bad!", "teamId": "team-mm-1" }),
                "error=could-not-finish",
            ),
            (
                project_id.to_string(),
                user_id.to_string(),
                json!({ "mattermostUserId": valid_mm, "teamId": "team-mm-1" }),
                "error=mattermost-not-connected",
            ),
        ] {
            let created = create_oauth_state(
                pg_state.oauth_state_cache.as_ref(),
                &pg_state.config,
                &HeaderMap::new(),
                WorkspaceOAuthFlow::MattermostUserSignIn,
                &pid,
                &uid,
                ConnectStartPage::UserSettings,
                false,
                payload_val.as_object().cloned(),
            )
            .await
            .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
            let cookie = created
                .set_cookie
                .split(';')
                .next()
                .unwrap_or_default()
                .to_string();
            let mut hdrs = HeaderMap::new();
            hdrs.insert(header::COOKIE, HeaderValue::from_str(&cookie)?);
            let mut q = HashMap::new();
            q.insert("state".to_string(), created.state);
            let resp = handle_mattermost_auth_user(&pg_state, &hdrs, &q).await;
            let loc = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(loc.contains(expected), "expected {expected} in {loc}");
        }

        // Now connect Mattermost team and confirm valid callback persists WorkspaceUserAuthToken.
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken"
               ("_id", "version", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdByActorType")
               VALUES ($1, 1, $2, 'Mattermost', 'team-mm-1', 'tok', '{}'::jsonb, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;
        let created_ok = create_oauth_state(
            pg_state.oauth_state_cache.as_ref(),
            &pg_state.config,
            &HeaderMap::new(),
            WorkspaceOAuthFlow::MattermostUserSignIn,
            &project_id.to_string(),
            &user_id.to_string(),
            ConnectStartPage::UserSettings,
            false,
            json!({ "mattermostUserId": valid_mm, "mattermostUsername": "mm-user", "teamId": "team-mm-1" })
                .as_object()
                .cloned(),
        )
        .await
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
        let cookie = created_ok
            .set_cookie
            .split(';')
            .next()
            .unwrap_or_default()
            .to_string();
        let mut hdrs = HeaderMap::new();
        hdrs.insert(header::COOKIE, HeaderValue::from_str(&cookie)?);
        let mut q = HashMap::new();
        q.insert("state".to_string(), created_ok.state);
        let resp_ok = handle_mattermost_auth_user(&pg_state, &hdrs, &q).await;
        let loc_ok = resp_ok
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            loc_ok.contains("/user-settings/mattermost-integration") && !loc_ok.contains("error="),
            "{loc_ok}"
        );
        Ok(())
    }
}
