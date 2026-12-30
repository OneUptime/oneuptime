//! Video call meeting creation (Zoom, Google Meet, Microsoft Teams, standing Meeting links,
//! Slack Huddles), locked OAuth/AppCredentials token resolution, `IncidentVideoCall` /
//! `AlertVideoCall` model hooks (`EventVideoCall.prepare`), and error formatting/recording
//! (`VideoCallConnectionService.startMeeting`, `#14449`, `#14888`, `#15695`).

use std::fmt;
pub(super) use std::time::Duration;

pub(super) use async_trait::async_trait;
pub(super) use aws_lc_rs::rand::SystemRandom;
pub(super) use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
pub(super) use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
pub(super) use ou_cache::redis_semaphore::Semaphore;
pub(super) use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, PgService,
};
pub(super) use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
pub(super) use ou_model_hooks::DashboardUrl;
pub(super) use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use url::Url;
pub(super) use uuid::Uuid;

use crate::no_answer::WhyNoAnswer;
pub(super) use crate::teams::MicrosoftTeamsCloud;
use crate::teams::TeamsError;

mod connection_settings;
mod hooks;
mod providers;
#[cfg(test)]
mod tests;
mod token_store;

pub use connection_settings::*;
pub use hooks::*;
use ou_config::EnvSource;
use ou_runtime::job_places::WaitsOutside;
use providers::*;
pub use token_store::*;

/// Table name for incident video calls.
pub const INCIDENT_VIDEO_CALL_TABLE: &str = "IncidentVideoCall";

/// Table name for alert video calls.
pub const ALERT_VIDEO_CALL_TABLE: &str = "AlertVideoCall";

const DEFAULT_ZOOM_TOKEN_URL: &str = "https://zoom.us/oauth/token";
const DEFAULT_ZOOM_API_BASE: &str = "https://api.zoom.us/v2";
const DEFAULT_GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_GOOGLE_MEET_API_BASE: &str = "https://meet.googleapis.com/v2";
const GOOGLE_MEET_SCOPE: &str = "https://www.googleapis.com/auth/meetings.space.created";
const ZOOM_MEETING_SCOPE: &str = "meeting:write:meeting:admin";
const ZOOM_CLASSIC_MEETING_SCOPE: &str = "meeting:write:admin";
const ZOOM_OAUTH_MEETING_SCOPE: &str = "meeting:write:meeting";
const MICROSOFT_TEAMS_MEETING_PERMISSION: &str = "OnlineMeetings.ReadWrite.All";
const MICROSOFT_TEAMS_CALENDAR_PERMISSION: &str = "Calendars.ReadWrite";
const MICROSOFT_TEAMS_TRANSCRIPT_PERMISSION: &str = "OnlineMeetingTranscript.Read.All";

const VIDEO_CALL_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const GOOGLE_JWT_LIFETIME_SECS: i64 = 3600;
const GOOGLE_JWT_CLOCK_SKEW_SECS: i64 = 60;
const ZOOM_TOPIC_MAX_LENGTH: usize = 200;
const ZOOM_AGENDA_MAX_LENGTH: usize = 2000;
const TEAMS_SUBJECT_MAX_LENGTH: usize = 255;
const MAX_ERROR_SUMMARY_LENGTH: usize = 300;
const MAX_LAST_ERROR_LENGTH: usize = 1000;
const MICROSOFT_TEAMS_MEETING_LOOKUP_ATTEMPTS: usize = 3;
const DEFAULT_MICROSOFT_TEAMS_LOOKUP_DELAY: Duration = Duration::from_millis(1000);
const MEETING_LENGTH: ChronoDuration = ChronoDuration::hours(1);

/// How long after a call starts its provider is first asked for its transcript
/// (`CALL_TRANSCRIPT_FIRST_FETCH_AFTER_MS`).
const FIRST_TRANSCRIPT_FETCH_AFTER: ChronoDuration = ChronoDuration::minutes(10);

/// Characters JavaScript's `encodeURIComponent` leaves unescaped.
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

fn encode_uri_component(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// Endpoints and OAuth client credentials used by video-call creation and transcripts.
#[derive(Clone)]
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
    /// Why no call can be started in Microsoft Teams, nor read: `MICROSOFT_TEAMS_CLOUD` names no
    /// cloud.
    pub microsoft_cloud_error: Option<String>,
    /// Base delay between Graph onlineMeeting lookup attempts after calendar event creation.
    pub microsoft_teams_lookup_delay: Duration,
    /// Dashboard base URL used for meeting descriptions (`EventVideoCall.getEvent`).
    pub dashboard_url: DashboardUrl,
}

impl fmt::Debug for VideoCallProviderEndpoints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoCallProviderEndpoints")
            .field("zoom_client_id", &self.zoom_client_id)
            .field(
                "zoom_client_secret",
                &self.zoom_client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("zoom_token_url", &self.zoom_token_url)
            .field("zoom_api_base_url", &self.zoom_api_base_url)
            .field("google_client_id", &self.google_client_id)
            .field(
                "google_client_secret",
                &self.google_client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("google_token_url", &self.google_token_url)
            .field("google_meet_api_base_url", &self.google_meet_api_base_url)
            .field("microsoft_client_id", &self.microsoft_client_id)
            .field(
                "microsoft_client_secret",
                &self.microsoft_client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("microsoft_tenant_id", &self.microsoft_tenant_id)
            .field("microsoft_sign_in_origin", &self.microsoft_sign_in_origin)
            .field("microsoft_graph_origin", &self.microsoft_graph_origin)
            .field("microsoft_cloud_error", &self.microsoft_cloud_error)
            .field(
                "microsoft_teams_lookup_delay",
                &self.microsoft_teams_lookup_delay,
            )
            .field("dashboard_url", &self.dashboard_url)
            .finish()
    }
}

impl Default for VideoCallProviderEndpoints {
    fn default() -> Self {
        Self::from_env()
    }
}

impl VideoCallProviderEndpoints {
    /// Reads video call provider app credentials, Microsoft cloud, and dashboard URL from process env.
    pub fn from_env() -> Self {
        let trimmed = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let raw = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let (cloud, unknown_cloud) =
            MicrosoftTeamsCloud::of_setting(trimmed("MICROSOFT_TEAMS_CLOUD").as_deref());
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
            microsoft_cloud_error: unknown_cloud
                .map(|value| TeamsError::InvalidCloud(value).to_string()),
            microsoft_teams_lookup_delay: DEFAULT_MICROSOFT_TEAMS_LOOKUP_DELAY,
            dashboard_url: DashboardUrl::from_env(
                &EnvSource::from_process_env().unwrap_or_default(),
            ),
        }
    }
}

/// Request sent to a video call provider (`VideoCallMeetingRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoCallMeetingRequest {
    /// Meeting title / topic / subject (plain text).
    pub title: String,
    /// Optional meeting description / agenda / calendar body (plain text).
    pub description: Option<String>,
    /// Whether the provider should record and transcribe this call.
    pub record_and_transcribe: bool,
}

/// Why a recorded call could not be set up to record itself (`VideoCallTranscriptUnavailableReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCallNotRecordedReason {
    /// The app or sign-in lacks calendar/transcript permissions (`PermissionMissing`).
    PermissionMissing,
    /// The provider or organizer mailbox could not support a recorded calendar meeting (`NotSupported`).
    NotSupported,
}

impl VideoCallNotRecordedReason {
    /// Canonical database string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PermissionMissing => "PermissionMissing",
            Self::NotSupported => "NotSupported",
        }
    }
}

/// Reason a Microsoft Teams call fell back to an unrecorded online meeting (`VideoCallMeetingNotRecorded`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoCallNotRecorded {
    /// Canonical reason stored in `IncidentVideoCall.transcriptFetchReason`.
    pub reason: VideoCallNotRecordedReason,
    /// Diagnostic explanation logged by OneUptime.
    pub message: String,
}

/// Meeting created by a provider (Zoom, Google Meet, Microsoft Teams, Slack Huddle, or standing link).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedVideoCall {
    /// Canonical `VideoCallProvider` value (`Zoom`, `GoogleMeet`, `MicrosoftTeams`, `SlackHuddle`, `CustomLink`).
    pub provider: String,
    /// Join URL presented to responders.
    pub join_url: String,
    /// External provider meeting / space ID (used later for transcripts).
    pub external_meeting_id: Option<String>,
    /// Calendar event ID for recorded Microsoft Teams meetings (`externalCalendarEventId`).
    pub external_calendar_event_id: Option<String>,
    /// Present when a recorded Microsoft Teams call fell back to an unrecorded online meeting.
    pub not_recorded: Option<VideoCallNotRecorded>,
    /// Display name of the `VideoCallConnection` that started this call, when available.
    pub connection_name: Option<String>,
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

/// Truncates `value` to `max_length` UTF-16 code units, appending `…` when cut.
fn truncate_utf16(value: &str, max_length: usize) -> String {
    let trimmed = ou_model_hooks::js::trim(value);
    if ou_model_hooks::js::length(trimmed) > max_length {
        let kept = ou_model_hooks::js::slice(trimmed, max_length.saturating_sub(1));
        format!("{kept}…")
    } else {
        trimmed.to_owned()
    }
}

/// Collapses runs of JS whitespace into a single space and trims.
fn collapse_whitespace(value: &str) -> String {
    value
        .split(ou_model_hooks::js::is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `EventVideoCall.truncateTitle`: a title on one line, without the white space around it,
/// cut to the column's width; none when nothing is left.
pub fn truncate_title(title: Option<&str>) -> Option<String> {
    let title = collapse_whitespace(title.unwrap_or_default());
    if title.is_empty() {
        return None;
    }
    Some(truncate_utf16(&title, MAX_TITLE_LENGTH))
}

/// `VideoCallMessages.getMeetingRequestText`: plain-text title and description asked of a
/// meeting provider for an incident or alert.
pub fn meeting_request_text(
    event_noun: &str,
    event_number_display: &str,
    event_title: Option<&str>,
    event_link: &str,
) -> (String, String) {
    let cleaned_title = collapse_whitespace(event_title.unwrap_or_default());
    let title = if cleaned_title.is_empty() {
        format!("{event_noun} {event_number_display}")
    } else {
        format!("{event_number_display}: {cleaned_title}")
    };
    let description = format!(
        "Video call for {} {}, started by OneUptime. {} details: {}",
        event_noun.to_lowercase(),
        event_number_display,
        event_noun,
        event_link
    );
    (title, description)
}

/// `VideoCallMessages.getFailedFeedMarkdown`: dashboard-only feed item when a notification
/// rule's video call could not be started.
pub fn failed_feed_markdown(event_noun: &str, rule_name: &str, error: &str) -> MarkdownText {
    let rule = if rule_name.is_empty() {
        FeedMarkdown::as_markdown("a workspace notification rule")
    } else {
        FeedMarkdown::template(
            &["the **", "** workspace notification rule"],
            &[MarkdownArg::Text(rule_name)],
        )
    };
    let lower_noun = event_noun.to_lowercase();
    FeedMarkdown::template(
        &[
            "⚠️ The video call ",
            " asks for could not be started. Start one from this ",
            "'s page instead.\n\n",
            "",
        ],
        &[
            MarkdownArg::Markdown(&rule),
            MarkdownArg::Text(&lower_noun),
            MarkdownArg::Text(error),
        ],
    )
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
pub(crate) fn is_slack_id(value: &str) -> bool {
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

/// `ZoomMeetingClient.isZoomJoinUrl`: `https://` on `zoom.us`, `*.zoom.us`, `zoomgov.com`, or `*.zoomgov.com`.
pub fn is_zoom_join_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed.host_str().is_some_and(|host| {
                let lower = host.to_ascii_lowercase();
                lower == "zoom.us"
                    || lower.ends_with(".zoom.us")
                    || lower == "zoomgov.com"
                    || lower.ends_with(".zoomgov.com")
            })
    })
}

/// `ZoomMeetingClient.getApiBaseUrl`: accepts a Zoom cluster `api_url` only when it stays on
/// `https://` Zoom hosts without credentials, else falls back to `default_base`.
pub fn zoom_api_base_url(api_url: Option<&str>, default_base: &str) -> String {
    let Some(raw) = api_url.filter(|s| !s.is_empty()) else {
        return default_base.to_owned();
    };
    let Ok(parsed) = Url::parse(raw) else {
        return default_base.to_owned();
    };
    let Some(host) = parsed.host_str() else {
        return default_base.to_owned();
    };
    let lower = host.to_ascii_lowercase();
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !(lower == "zoom.us"
            || lower.ends_with(".zoom.us")
            || lower == "zoomgov.com"
            || lower.ends_with(".zoomgov.com"))
    {
        return default_base.to_owned();
    }
    match parsed.port() {
        Some(port) => format!("https://{host}:{port}/v2"),
        None => format!("https://{host}/v2"),
    }
}

/// `GoogleMeetClient.isMeetUrl`: `https://meet.google.com/...`.
pub fn is_google_meet_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case("meet.google.com"))
    })
}

/// `MicrosoftTeamsMeetingClient.isTeamsJoinUrl`: `https://` on any Microsoft Teams meeting host.
pub fn is_teams_join_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed
                .host_str()
                .is_some_and(MicrosoftTeamsCloud::is_teams_meeting_host)
    })
}

/// Redacts obvious credential shapes (Bearer/Basic headers, JWTs, PEM blocks, secret query params)
/// from provider error strings before storing them in `lastError` or Notification Logs.
pub(crate) fn redact_video_call_error(text: &str) -> String {
    let mut out = text.to_owned();
    // Redact PEM private key blocks if echoed back.
    while let Some(begin) = out.find("-----BEGIN ") {
        if let Some(rel_end) = out[begin..].find("-----END ") {
            let end_start = begin + rel_end;
            let end_finish = out[end_start..]
                .find("-----")
                .and_then(|after_first| {
                    out[end_start + after_first + 5..]
                        .find("-----")
                        .map(|tail| end_start + after_first + 5 + tail + 5)
                })
                .unwrap_or(out.len());
            out.replace_range(begin..end_finish, "[REDACTED]");
        } else {
            break;
        }
    }
    // Redact `Bearer <tok>` / `Basic <tok>` tokens.
    let mut result = String::with_capacity(out.len());
    let mut tokens = out.split_whitespace().peekable();
    let mut first = true;
    while let Some(tok) = tokens.next() {
        if !first {
            result.push(' ');
        }
        first = false;
        if (tok.eq_ignore_ascii_case("bearer") || tok.eq_ignore_ascii_case("basic"))
            && tokens.peek().is_some()
        {
            result.push_str(tok);
            result.push_str(" [REDACTED]");
            let _ = tokens.next();
        } else if looks_like_jwt(tok) {
            result.push_str("[REDACTED]");
        } else {
            result.push_str(tok);
        }
    }
    result
}

fn looks_like_jwt(token: &str) -> bool {
    let trimmed = token
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '.');
    let mut parts = trimmed.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    h.starts_with("eyJ")
        && p.starts_with("eyJ")
        && h.len() >= 10
        && p.len() >= 10
        && s.len() >= 10
        && [h, p, s].iter().all(|part| {
            part.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// `VideoCallConnectionService.getErrorMessage`: redacted, truncated to `MAX_LAST_ERROR_LENGTH`.
pub(crate) fn format_last_error(message: &str) -> String {
    let msg = if message.trim().is_empty() {
        "The call could not be started."
    } else {
        message
    };
    let redacted = redact_video_call_error(msg);
    truncate_utf16(&redacted, MAX_LAST_ERROR_LENGTH)
}

#[derive(Debug)]
struct ProviderHttpResponse {
    status: u16,
    ok: bool,
    body_text: String,
    json: Option<Map<String, Value>>,
}

async fn send_provider_request(
    request: reqwest::RequestBuilder,
    step_label: &str,
) -> Result<ProviderHttpResponse, String> {
    let resp = request.send().outside().await.map_err(|err| {
        if err.is_timeout() {
            format!(
                "{step_label} timed out after {} seconds with no response.",
                VIDEO_CALL_HTTP_TIMEOUT.as_secs()
            )
        } else {
            format!("{step_label} failed: {}.", WhyNoAnswer::of(&err))
        }
    })?;
    let status = resp.status().as_u16();
    let ok = resp.status().is_success();
    let body_text = resp.text().await.map_err(|err| {
        if err.is_timeout() {
            format!(
                "{step_label} timed out after {} seconds with no response.",
                VIDEO_CALL_HTTP_TIMEOUT.as_secs()
            )
        } else {
            format!(
                "{step_label} failed: {}",
                redact_video_call_error(&err.to_string())
            )
        }
    })?;
    let json = serde_json::from_str::<Value>(&body_text)
        .ok()
        .and_then(|v| v.as_object().cloned());
    Ok(ProviderHttpResponse {
        status,
        ok,
        body_text,
        json,
    })
}

/// `VideoCallHttpClient.summarizeErrorBody`.
fn summarize_error_body(resp: &ProviderHttpResponse) -> String {
    let mut summary = String::new();
    if let Some(json) = &resp.json {
        let nested_error = json.get("error");
        let candidates = [
            json.get("error_description").and_then(Value::as_str),
            json.get("reason").and_then(Value::as_str),
            json.get("message").and_then(Value::as_str),
            nested_error
                .and_then(Value::as_object)
                .and_then(|o| o.get("message"))
                .and_then(Value::as_str),
            nested_error.and_then(Value::as_str),
        ];
        for candidate in candidates.into_iter().flatten() {
            let trimmed = candidate.trim();
            if !trimmed.is_empty() {
                summary = trimmed.to_owned();
                break;
            }
        }
    }
    if summary.is_empty() {
        summary = resp.body_text.trim().to_owned();
    }
    if summary.is_empty() {
        return format!("HTTP {}", resp.status);
    }
    let collapsed = collapse_whitespace(&summary);
    let truncated = truncate_utf16(&collapsed, MAX_ERROR_SUMMARY_LENGTH);
    redact_video_call_error(&truncated)
}

/// `VideoCallHttpClient.readErrorCode`.
fn read_error_code(json: Option<&Map<String, Value>>) -> String {
    let Some(json) = json else {
        return String::new();
    };
    if let Some(nested) = json.get("error") {
        if let Some(obj) = nested.as_object() {
            if let Some(code) = obj.get("code") {
                if let Some(s) = code.as_str() {
                    return s.to_owned();
                }
                if let Some(n) = code.as_i64() {
                    return n.to_string();
                }
            }
            if let Some(status) = obj.get("status").and_then(Value::as_str) {
                return status.to_owned();
            }
        } else if let Some(s) = nested.as_str() {
            return s.to_owned();
        }
    }
    if let Some(code) = json.get("code") {
        if let Some(s) = code.as_str() {
            return s.to_owned();
        }
        if let Some(n) = code.as_i64() {
            return n.to_string();
        }
    }
    String::new()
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

fn raw_non_empty_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let val = map.get(key)?;
    val.as_str().filter(|s| !s.is_empty())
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

fn http_client() -> Result<reqwest::Client, String> {
    ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(VIDEO_CALL_HTTP_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())
}

/// Parsed Google Cloud service account key (`GoogleServiceAccountKey`).
#[derive(Debug, Clone)]
pub struct GoogleServiceAccountKey {
    pub client_email: String,
    pub client_id: String,
    pub private_key: String,
    pub token_uri: String,
}

fn decode_pem_block(pem: &str, label: &str) -> Result<Vec<u8>, String> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem
        .find(&begin)
        .ok_or_else(|| "missing PEM header".to_owned())?
        + begin.len();
    let tail = &pem[start..];
    let finish = tail
        .find(&end)
        .ok_or_else(|| "missing PEM footer".to_owned())?;
    let b64: String = tail[..finish]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    BASE64_STANDARD
        .decode(b64.as_bytes())
        .map_err(|e| e.to_string())
}

fn parse_rsa_private_key(private_key_pem: &str) -> Result<RsaKeyPair, String> {
    let invalid = || {
        "Service account JSON key has a private_key that is not a readable PEM private key. Paste the key file exactly as downloaded.".to_owned()
    };
    if private_key_pem.contains("BEGIN RSA PRIVATE KEY") {
        let der = decode_pem_block(private_key_pem, "RSA PRIVATE KEY").map_err(|_| invalid())?;
        RsaKeyPair::from_der(&der).map_err(|_| invalid())
    } else {
        let der = decode_pem_block(private_key_pem, "PRIVATE KEY").map_err(|_| invalid())?;
        RsaKeyPair::from_pkcs8(&der).map_err(|_| invalid())
    }
}

/// Validates a Google service account key's `token_uri` (`GoogleMeetClient.validateTokenUri`).
fn validate_google_token_uri(token_uri: &str) -> Result<(), String> {
    let parsed = Url::parse(token_uri).map_err(|_| {
        "Service account JSON key has a token_uri that is not an absolute https URL.".to_owned()
    })?;
    let host = parsed
        .host_str()
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();
    let is_google_host = host == "accounts.google.com" || host.ends_with(".googleapis.com");
    if parsed.scheme() != "https"
        || !is_google_host
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Service account JSON key has a token_uri that is not on a Google host, such as https://oauth2.googleapis.com/token.".to_owned());
    }
    Ok(())
}

/// Parses and validates a Google Cloud service account JSON key (`GoogleMeetClient.parseServiceAccountJson`).
pub fn parse_google_service_account_json(
    service_account_json: &str,
) -> Result<(GoogleServiceAccountKey, RsaKeyPair), String> {
    let parsed: Value = serde_json::from_str(service_account_json).map_err(|_| {
        "Service account JSON key is not valid JSON. Paste the whole key file you downloaded from Google Cloud.".to_owned()
    })?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| "Service account JSON key must be a JSON object.".to_owned())?;
    let client_email = obj
        .get("client_email")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let private_key = obj
        .get("private_key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let (Some(client_email), Some(private_key)) = (client_email, private_key) else {
        return Err("Service account JSON key must contain client_email and private_key. Paste the whole key file you downloaded from Google Cloud.".to_owned());
    };
    let token_uri = obj
        .get("token_uri")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GOOGLE_TOKEN_URL);
    validate_google_token_uri(token_uri)?;
    let key_pair = parse_rsa_private_key(private_key)?;
    let client_id = obj
        .get("client_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok((
        GoogleServiceAccountKey {
            client_email: client_email.to_owned(),
            client_id,
            private_key: private_key.to_owned(),
            token_uri: token_uri.to_owned(),
        },
        key_pair,
    ))
}

fn google_delegation_hint(client_id: &str) -> String {
    let client_id_text = if client_id.is_empty() {
        "the service account's client ID".to_owned()
    } else {
        format!("client ID {client_id}")
    };
    format!(
        "In the Google Admin console, open Security > Access and data control > API controls > Manage Domain Wide Delegation and authorize {client_id_text} for the scope {GOOGLE_MEET_SCOPE}."
    )
}

fn sign_google_service_account_jwt(
    key: &GoogleServiceAccountKey,
    key_pair: &RsaKeyPair,
    impersonated_user_email: &str,
    now_secs: i64,
) -> Result<String, String> {
    let iat = now_secs - GOOGLE_JWT_CLOCK_SKEW_SECS;
    let exp = iat + GOOGLE_JWT_LIFETIME_SECS;
    let header = r#"{"alg":"RS256","typ":"JWT"}"#;
    let claims = json!({
        "iss": key.client_email,
        "sub": impersonated_user_email.trim(),
        "scope": GOOGLE_MEET_SCOPE,
        "aud": key.token_uri,
        "iat": iat,
        "exp": exp,
    })
    .to_string();
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.as_bytes()),
        URL_SAFE_NO_PAD.encode(claims.as_bytes()),
    );
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        )
        .map_err(|_| "Failed signing Google service account assertion.".to_owned())?;
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
}

struct LoadedConnection {
    provider: String,
    name: Option<String>,
    is_oauth: bool,
    connected_account: Option<String>,
    config: Map<String, Value>,
}

#[cfg(test)]
mod video_calls_mod_unit_tests {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn redaction_error_parsing_pem_google_sa_and_http_error_helpers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // PEM block redaction (closed and unclosed) + Bearer/Basic + JWT redaction
        let pem_msg =
            "oops -----BEGIN PRIVATE KEY-----\nMIIEvAIBADAN\n-----END PRIVATE KEY----- done";
        assert_eq!(redact_video_call_error(pem_msg), "oops [REDACTED] done");
        let unclosed_pem = "oops -----BEGIN PRIVATE KEY----- truncated";
        assert_eq!(redact_video_call_error(unclosed_pem), unclosed_pem);
        let auth_msg = "Header Bearer secret123 and Basic dXNlcjpwYXNz plus eyJhbGciOiJSUzI1NiJ9.eyJpc3MiOiJ0ZXN0In0.abcdefghij1234";
        let redacted = redact_video_call_error(auth_msg);
        assert!(redacted.contains("Bearer [REDACTED]"));
        assert!(redacted.contains("Basic [REDACTED]"));
        assert!(!redacted.contains("secret123"));
        assert!(!redacted.contains("eyJhbGciOiJSUzI1NiJ9"));
        assert!(!looks_like_jwt("not.a.jwt"));

        // format_last_error blank fallback
        assert_eq!(format_last_error("   "), "The call could not be started.");
        assert_eq!(format_last_error("Bearer xyz"), "Bearer [REDACTED]");

        // zoom_api_base_url fallback for empty/non-zoom URLs
        assert_eq!(
            zoom_api_base_url(Some("not-a-url"), "https://api.zoom.us/v2"),
            "https://api.zoom.us/v2"
        );
        assert_eq!(
            zoom_api_base_url(
                Some("https://evil.example.com/v2"),
                "https://api.zoom.us/v2"
            ),
            "https://api.zoom.us/v2"
        );

        // summarize_error_body & read_error_code across all shapes
        let empty_resp = ProviderHttpResponse {
            status: 503,
            ok: false,
            body_text: "   ".to_owned(),
            json: None,
        };
        assert_eq!(summarize_error_body(&empty_resp), "HTTP 503");
        assert_eq!(read_error_code(None), "");

        let plain_resp = ProviderHttpResponse {
            status: 500,
            ok: false,
            body_text: "  gateway failure  ".to_owned(),
            json: None,
        };
        assert_eq!(summarize_error_body(&plain_resp), "gateway failure");

        let obj_str_code = json!({ "error": { "code": "ERR_STR", "message": "bad" } })
            .as_object()
            .cloned();
        assert_eq!(read_error_code(obj_str_code.as_ref()), "ERR_STR");
        let obj_num_code = json!({ "error": { "code": 403 } }).as_object().cloned();
        assert_eq!(read_error_code(obj_num_code.as_ref()), "403");
        let obj_status = json!({ "error": { "status": "PERMISSION_DENIED" } })
            .as_object()
            .cloned();
        assert_eq!(read_error_code(obj_status.as_ref()), "PERMISSION_DENIED");
        let top_str_code = json!({ "code": "TOP_CODE" }).as_object().cloned();
        assert_eq!(read_error_code(top_str_code.as_ref()), "TOP_CODE");
        let top_num_code = json!({ "code": 4711 }).as_object().cloned();
        assert_eq!(read_error_code(top_num_code.as_ref()), "4711");
        let empty_obj = json!({ "other": 1 }).as_object().cloned();
        assert_eq!(read_error_code(empty_obj.as_ref()), "");

        // non_empty_str wrapped {"value": ...} and parse_json_obj from string
        let mut m = Map::new();
        m.insert("wrapped".to_owned(), json!({ "value": "  ok  " }));
        m.insert("blank".to_owned(), json!({ "value": "   " }));
        assert_eq!(non_empty_str(&m, "wrapped"), Some("ok"));
        assert_eq!(non_empty_str(&m, "blank"), None);
        assert_eq!(
            parse_json_obj(Some(&json!(r#"{"a":1}"#)))
                .get("a")
                .and_then(Value::as_i64),
            Some(1)
        );
        assert!(parse_json_obj(Some(&json!("not-json"))).is_empty());

        // decode_pem_block & parse_rsa_private_key error paths
        assert!(decode_pem_block("no header", "PRIVATE KEY").is_err());
        assert!(decode_pem_block("-----BEGIN PRIVATE KEY-----\nabc", "PRIVATE KEY").is_err());
        assert!(decode_pem_block(
            "-----BEGIN PRIVATE KEY-----\n!!!bad!!!\n-----END PRIVATE KEY-----",
            "PRIVATE KEY"
        )
        .is_err());
        assert!(parse_rsa_private_key(
            "-----BEGIN RSA PRIVATE KEY-----\nAQID\n-----END RSA PRIVATE KEY-----"
        )
        .is_err());

        // parse_google_service_account_json validation errors & google_delegation_hint
        assert!(parse_google_service_account_json("[]")
            .is_err_and(|e| e.contains("must be a JSON object")));
        assert!(parse_google_service_account_json(
            r#"{"client_email":"a@b.iam.gserviceaccount.com"}"#
        )
        .is_err_and(|e| e.contains("client_email and private_key")));
        assert!(parse_google_service_account_json(
            r#"{"client_email":"a@b.iam.gserviceaccount.com","private_key":"k","token_uri":"not a url"}"#
        )
        .is_err_and(|e| e.contains("absolute https URL")));
        assert!(parse_google_service_account_json(
            r#"{"client_email":"a@b.iam.gserviceaccount.com","private_key":"k","token_uri":"https://evil.example/token"}"#
        )
        .is_err_and(|e| e.contains("not on a Google host")));
        assert!(google_delegation_hint("").contains("the service account's client ID"));
        assert!(google_delegation_hint("12345").contains("client ID 12345"));

        // send_provider_request network error & timeout
        let client = http_client()?;
        let net_err =
            send_provider_request(client.get("http://127.0.0.1:1/fail"), "Video test request")
                .await;
        assert!(net_err.is_err_and(|e| e.contains("Video test request failed:")));

        let slow_app = Router::new().route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                "late"
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, slow_app).await;
        });
        let short_client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_millis(30))
            .build()?;
        let timeout_err =
            send_provider_request(short_client.get(format!("{base}/slow")), "Slow provider").await;
        assert!(timeout_err.is_err_and(|e| e.contains("timed out")));
        srv.abort();
        Ok(())
    }
}
