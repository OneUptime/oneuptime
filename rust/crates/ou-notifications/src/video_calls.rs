//! Video call meeting creation (Zoom, Google Meet, Microsoft Teams, standing Meeting links,
//! Slack Huddles), locked OAuth/AppCredentials token resolution, `IncidentVideoCall` /
//! `AlertVideoCall` model hooks (`EventVideoCall.prepare`), and error formatting/recording
//! (`VideoCallConnectionService.startMeeting`, `#14449`, `#14888`, `#15695`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, PgService, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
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
const GOOGLE_MEET_SCOPE: &str = "https://www.googleapis.com/auth/meetings.space.created";
const ZOOM_MEETING_SCOPE: &str = "meeting:write:meeting:admin";
const ZOOM_CLASSIC_MEETING_SCOPE: &str = "meeting:write:admin";
const ZOOM_OAUTH_MEETING_SCOPE: &str = "meeting:write:meeting";
const MICROSOFT_TEAMS_MEETING_PERMISSION: &str = "OnlineMeetings.ReadWrite.All";
const MICROSOFT_TEAMS_CALENDAR_PERMISSION: &str = "Calendars.ReadWrite";
const MICROSOFT_TEAMS_TRANSCRIPT_PERMISSION: &str = "OnlineMeetingTranscript.Read.All";

const VIDEO_CALL_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const TOKEN_REFRESH_MARGIN_SECS: i64 = 120;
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
    /// Base delay between Graph onlineMeeting lookup attempts after calendar event creation.
    pub microsoft_teams_lookup_delay: Duration,
    /// Dashboard base URL used for meeting descriptions (`EventVideoCall.getEvent`).
    pub dashboard_url: DashboardUrl,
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
        let cloud = MicrosoftTeamsCloud::parse(trimmed("MICROSOFT_TEAMS_CLOUD").as_deref())
            .unwrap_or(MicrosoftTeamsCloud::Commercial);
        let hosts = cloud.hosts();
        let https = trimmed("HTTP_PROTOCOL").as_deref() == Some("https");
        let host = std::env::var("HOST").unwrap_or_default();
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
            microsoft_teams_lookup_delay: DEFAULT_MICROSOFT_TEAMS_LOOKUP_DELAY,
            dashboard_url: DashboardUrl::new(https, &host),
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
        || !(lower == "zoom.us" || lower.ends_with(".zoom.us"))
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
    let resp = request.send().await.map_err(|err| {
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
    connected_account_id: Option<String>,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
}

async fn load_connection(
    service: &PgService,
    connection_id: Uuid,
    project_id: Option<Uuid>,
) -> Result<LoadedConnection, String> {
    let table = find_table("VideoCallConnection")
        .ok_or_else(|| "VideoCallConnection table metadata unavailable.".to_owned())?;
    let row = service
        .find_one_by_id(table, connection_id, None, &InteractionProps::root())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned()
        })?;
    if let Some(expected_project) = project_id {
        let row_project = row
            .get("projectId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(&s).ok());
        if row_project != Some(expected_project) {
            return Err(
                "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned(),
            );
        }
    }
    let provider = non_empty_str(&row, "provider")
        .ok_or_else(|| "Video call connection has no provider.".to_owned())?
        .to_owned();
    let auth_method = non_empty_str(&row, "authMethod").unwrap_or("AppCredentials");
    Ok(LoadedConnection {
        provider,
        name: non_empty_str(&row, "name").map(str::to_owned),
        is_oauth: auth_method.eq_ignore_ascii_case("OAuth"),
        connected_account: non_empty_str(&row, "connectedAccount").map(str::to_owned),
        connected_account_id: non_empty_str(&row, "connectedAccountId").map(str::to_owned),
        config: parse_json_obj(row.get("config")),
        secrets: parse_json_obj(row.get("secrets")),
    })
}

struct ResolvedToken {
    access_token: String,
    api_base: Option<String>,
    google_delegation_hint: Option<String>,
}

async fn resolve_oauth_token(
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    account_locks: &parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    connection_id: Uuid,
    conn: &LoadedConnection,
    client: &reqwest::Client,
) -> Result<ResolvedToken, String> {
    let now = Utc::now();
    if let Some(fresh) = has_fresh_token(&conn.secrets, now) {
        let api_base = conn
            .secrets
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Ok(ResolvedToken {
            access_token: fresh,
            api_base,
            google_delegation_hint: None,
        });
    }

    let lock_key = format!(
        "{}:{}",
        conn.provider,
        conn.connected_account_id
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

    let table = find_table("VideoCallConnection")
        .ok_or_else(|| "VideoCallConnection table metadata unavailable.".to_owned())?;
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
        return Ok(ResolvedToken {
            access_token: fresh,
            api_base,
            google_delegation_hint: None,
        });
    }

    let refresh_token = latest_secrets
        .get("refreshToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "This {} connection has no refresh token. Reconnect it in Project Settings > Workspace > Video Calls.",
                conn.provider
            )
        })?
        .to_owned();
    let scope = latest_secrets
        .get("scope")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let (access_token, new_refresh, expires_in, new_scope, api_base) = refresh_oauth_token(
        client,
        endpoints,
        &conn.provider,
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
    if let Some(ref acct) = conn.connected_account_id {
        query.insert("provider".to_owned(), Value::String(conn.provider.clone()));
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

    Ok(ResolvedToken {
        access_token,
        api_base,
        google_delegation_hint: None,
    })
}

async fn refresh_oauth_token(
    client: &reqwest::Client,
    endpoints: &VideoCallProviderEndpoints,
    provider: &str,
    refresh_token: &str,
    scope: Option<&str>,
) -> Result<(String, String, i64, Option<String>, Option<String>), String> {
    let req = match provider {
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
                "{}/{}/oauth2/v2.0/token",
                endpoints.microsoft_sign_in_origin.trim_end_matches('/'),
                encode_uri_component(tenant)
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
        }
        other => return Err(format!("Unsupported video call provider: {other}")),
    };

    let resp = send_provider_request(req, &format!("{provider} token refresh")).await?;
    if !resp.ok {
        return Err(format!(
            "{provider} token refresh returned HTTP {}: {}",
            resp.status,
            summarize_error_body(&resp)
        ));
    }
    let body = resp
        .json
        .ok_or_else(|| format!("{provider} token refresh response missing access_token."))?;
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
        Some(zoom_api_base_url(
            body.get("api_url").and_then(Value::as_str),
            &endpoints.zoom_api_base_url,
        ))
    } else {
        None
    };
    Ok((access_token, new_refresh, expires_in, new_scope, api_base))
}

fn zoom_token_error(resp: &ProviderHttpResponse) -> String {
    let error_code = read_error_code(resp.json.as_ref()).to_ascii_lowercase();
    let summary = summarize_error_body(resp);
    if error_code == "invalid_client" || resp.status == 401 {
        return format!(
            "Zoom rejected the Client ID or Client secret. Copy both again from the App Credentials page of your Server-to-Server OAuth app. ({summary})"
        );
    }
    if resp.status == 400 {
        return format!(
            "Zoom could not issue a token for this app. Check the Account ID, and that the Server-to-Server OAuth app is activated. ({summary})"
        );
    }
    format!(
        "Zoom could not issue a token (HTTP {}): {summary}",
        resp.status
    )
}

fn google_token_error(
    resp: &ProviderHttpResponse,
    impersonated_email: &str,
    delegation_hint: &str,
) -> String {
    let error_code = read_error_code(resp.json.as_ref()).to_ascii_lowercase();
    let summary = summarize_error_body(resp);
    if error_code == "unauthorized_client" || error_code == "access_denied" {
        return format!(
            "Google did not let the service account act as {impersonated_email}. {delegation_hint} ({summary})"
        );
    }
    if error_code == "invalid_grant" {
        let lower = summary.to_ascii_lowercase();
        if lower.contains("signature")
            || lower.contains("not found")
            || lower.contains("disabled")
            || lower.contains("deleted")
        {
            return format!(
                "Google rejected the service account key - it may have been deleted or disabled. Create a new JSON key for the service account and paste it here. ({summary})"
            );
        }
        return format!(
            "Google rejected the user to create meetings as. Check that {impersonated_email} is an active user of your Google Workspace. ({summary})"
        );
    }
    format!(
        "Google could not issue a token for the service account (HTTP {}): {summary}",
        resp.status
    )
}

fn teams_token_error(resp: &ProviderHttpResponse) -> String {
    let summary = summarize_error_body(resp);
    let lower = summary.to_ascii_lowercase();
    if lower.contains("aadsts7000215")
        || lower.contains("aadsts7000222")
        || lower.contains("invalid_client")
    {
        return format!(
            "Microsoft Entra rejected the client secret. Use the secret's Value, not its Secret ID, and check that it has not expired. ({summary})"
        );
    }
    if lower.contains("aadsts700016") {
        return format!(
            "Microsoft Entra has no application with this Application (client) ID in the tenant. Check the client ID and the Directory (tenant) ID. ({summary})"
        );
    }
    if lower.contains("aadsts90002") || lower.contains("aadsts900023") {
        return format!(
            "Microsoft Entra has no tenant with this Directory (tenant) ID. Copy it again from the app registration's Overview page. ({summary})"
        );
    }
    format!(
        "Microsoft Entra could not issue a token for the app registration (HTTP {}): {summary}",
        resp.status
    )
}

async fn fetch_app_credentials_token(
    client: &reqwest::Client,
    endpoints: &VideoCallProviderEndpoints,
    provider: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<ResolvedToken, String> {
    let trimmed_field = |k: &str| {
        non_empty_str(secrets, k)
            .or_else(|| non_empty_str(config, k))
            .map(str::to_owned)
    };
    let secret_field = |k: &str| {
        raw_non_empty_str(secrets, k)
            .or_else(|| raw_non_empty_str(config, k))
            .map(str::to_owned)
    };
    match provider {
        "Zoom" => {
            let account_id = trimmed_field("accountId")
                .ok_or_else(|| "Zoom app is missing accountId.".to_owned())?;
            let client_id = trimmed_field("clientId")
                .ok_or_else(|| "Zoom app is missing clientId.".to_owned())?;
            let client_secret = secret_field("clientSecret")
                .ok_or_else(|| "Zoom app is missing clientSecret.".to_owned())?;
            let basic = BASE64_STANDARD.encode(format!("{client_id}:{client_secret}"));
            let resp = send_provider_request(
                client
                    .post(&endpoints.zoom_token_url)
                    .header("Authorization", format!("Basic {basic}"))
                    .header("Accept", "application/json")
                    .form(&[
                        ("grant_type", "account_credentials"),
                        ("account_id", account_id.as_str()),
                    ]),
                "Zoom token request",
            )
            .await?;
            if !resp.ok {
                return Err(zoom_token_error(&resp));
            }
            let body = resp
                .json
                .ok_or_else(|| "Zoom returned no access token.".to_owned())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Zoom returned no access token.".to_owned())?
                .to_owned();
            let api_base = zoom_api_base_url(
                body.get("api_url").and_then(Value::as_str),
                &endpoints.zoom_api_base_url,
            );
            Ok(ResolvedToken {
                access_token: token,
                api_base: Some(api_base),
                google_delegation_hint: None,
            })
        }
        "GoogleMeet" => {
            let service_account_json = secret_field("serviceAccountJson")
                .ok_or_else(|| "Service account JSON key is not valid JSON. Paste the whole key file you downloaded from Google Cloud.".to_owned())?;
            let impersonated_email = trimmed_field("impersonatedUserEmail").ok_or_else(|| {
                "Google Meet connection is missing impersonatedUserEmail.".to_owned()
            })?;
            let (key, key_pair) = parse_google_service_account_json(&service_account_json)?;
            let delegation_hint = google_delegation_hint(&key.client_id);
            let assertion = sign_google_service_account_jwt(
                &key,
                &key_pair,
                &impersonated_email,
                Utc::now().timestamp(),
            )?;
            // In production `endpoints.google_token_url` is Google's default, so `key.token_uri`
            // (already validated on a Google host) is used; tests override `google_token_url`.
            let post_url = if endpoints.google_token_url != DEFAULT_GOOGLE_TOKEN_URL {
                endpoints.google_token_url.as_str()
            } else {
                key.token_uri.as_str()
            };
            let resp = send_provider_request(
                client
                    .post(post_url)
                    .header("Accept", "application/json")
                    .form(&[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                        ("assertion", assertion.as_str()),
                    ]),
                "Google token request",
            )
            .await?;
            if !resp.ok {
                return Err(google_token_error(
                    &resp,
                    &impersonated_email,
                    &delegation_hint,
                ));
            }
            let body = resp
                .json
                .ok_or_else(|| "Google returned no access token.".to_owned())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Google returned no access token.".to_owned())?
                .to_owned();
            Ok(ResolvedToken {
                access_token: token,
                api_base: None,
                google_delegation_hint: Some(delegation_hint),
            })
        }
        "MicrosoftTeams" => {
            let tenant_id = trimmed_field("tenantId")
                .ok_or_else(|| "Microsoft Teams app is missing tenantId.".to_owned())?;
            let client_id = trimmed_field("clientId")
                .ok_or_else(|| "Microsoft Teams app is missing clientId.".to_owned())?;
            let client_secret = secret_field("clientSecret")
                .ok_or_else(|| "Microsoft Teams app is missing clientSecret.".to_owned())?;
            let token_url = format!(
                "{}/{}/oauth2/v2.0/token",
                endpoints.microsoft_sign_in_origin.trim_end_matches('/'),
                encode_uri_component(&tenant_id)
            );
            let scope = format!(
                "{}/.default",
                endpoints.microsoft_graph_origin.trim_end_matches('/')
            );
            let resp = send_provider_request(
                client
                    .post(&token_url)
                    .header("Accept", "application/json")
                    .form(&[
                        ("client_id", client_id.as_str()),
                        ("client_secret", client_secret.as_str()),
                        ("scope", scope.as_str()),
                        ("grant_type", "client_credentials"),
                    ]),
                "Microsoft Entra token request",
            )
            .await?;
            if !resp.ok {
                return Err(teams_token_error(&resp));
            }
            let body = resp
                .json
                .ok_or_else(|| "Microsoft Entra returned no access token.".to_owned())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Microsoft Entra returned no access token.".to_owned())?
                .to_owned();
            Ok(ResolvedToken {
                access_token: token,
                api_base: None,
                google_delegation_hint: None,
            })
        }
        other => Err(format!("Unsupported video call provider: {other}")),
    }
}

fn zoom_meeting_error(resp: &ProviderHttpResponse, host_label: &str, is_sign_in: bool) -> String {
    let error_code = read_error_code(resp.json.as_ref());
    let summary = summarize_error_body(resp);
    if error_code == "4711"
        || summary
            .to_ascii_lowercase()
            .contains("does not contain scopes")
    {
        if is_sign_in {
            return format!(
                "This OneUptime server's Zoom app is missing the {ZOOM_OAUTH_MEETING_SCOPE} scope. Ask your server administrator to add it on the app's Scopes page, then reconnect Zoom. ({summary})"
            );
        }
        return format!(
            "The Zoom app is missing the {ZOOM_MEETING_SCOPE} scope (or {ZOOM_CLASSIC_MEETING_SCOPE} on an older app). Add it on the app's Scopes page and activate the app again. ({summary})"
        );
    }
    if error_code == "1001" || resp.status == 404 {
        if is_sign_in {
            return format!(
                "Zoom no longer has the user {host_label} that OneUptime signed in as. Reconnect Zoom in Project Settings > Workspace > Video Calls. ({summary})"
            );
        }
        return format!(
            "Zoom has no user {host_label} in the account this app belongs to. Set the meeting host to a licensed user of that account. ({summary})"
        );
    }
    if error_code == "124" || resp.status == 401 {
        if is_sign_in {
            return format!(
                "Zoom no longer accepts OneUptime's sign-in for {host_label}. Reconnect Zoom in Project Settings > Workspace > Video Calls. ({summary})"
            );
        }
        return format!(
            "Zoom rejected the access token for this app. Check that the Server-to-Server OAuth app is still activated. ({summary})"
        );
    }
    if resp.status == 429 {
        return format!(
            "Zoom is limiting how many meetings this account can create right now. Try again in a minute. ({summary})"
        );
    }
    format!(
        "Zoom could not create the meeting (HTTP {}): {summary}",
        resp.status
    )
}

fn google_meeting_error(
    resp: &ProviderHttpResponse,
    owner_label: &str,
    is_sign_in: bool,
    delegation_hint: Option<&str>,
) -> String {
    let error_code = read_error_code(resp.json.as_ref());
    let summary = summarize_error_body(resp);
    let lower_summary = summary.to_ascii_lowercase();
    if resp.body_text.contains("SERVICE_DISABLED")
        || lower_summary.contains("has not been used in project")
        || lower_summary.contains("is disabled")
    {
        if is_sign_in {
            return format!(
                "The Google Meet REST API is not enabled for the Google Cloud project of this OneUptime server's Google app. Ask your server administrator to enable it under APIs & Services. ({summary})"
            );
        }
        return format!(
            "The Google Meet REST API is not enabled for the service account's Google Cloud project. Enable it in the Google Cloud console under APIs & Services, then try again. ({summary})"
        );
    }
    if is_sign_in && resp.status == 401 {
        return format!(
            "Google no longer accepts OneUptime's sign-in for {owner_label}. Reconnect Google Meet in Project Settings > Workspace > Video Calls. ({summary})"
        );
    }
    let code_or_status = if error_code.is_empty() {
        resp.status.to_string()
    } else {
        error_code
    };
    if is_sign_in && resp.status == 403 {
        return format!(
            "Google did not allow {owner_label} to create a meeting space. Check that the account can use Google Meet, then reconnect Google Meet in Project Settings > Workspace > Video Calls. ({code_or_status}: {summary})"
        );
    }
    if resp.status == 401 || resp.status == 403 {
        let hint = delegation_hint.unwrap_or_default();
        return format!(
            "Google did not allow {owner_label} to create a meeting space. Check that the user has Google Meet and that {hint} ({code_or_status}: {summary})"
        );
    }
    format!(
        "Google could not create the meeting space (HTTP {}): {summary}",
        resp.status
    )
}

struct TeamsOrganizer {
    path: String,
    label: String,
    is_sign_in: bool,
    client_id: Option<String>,
}

fn teams_lobby_bypass_settings(lobby_bypass: Option<&str>) -> Value {
    let scope = lobby_bypass
        .filter(|s| matches!(*s, "organization" | "everyone"))
        .unwrap_or("organization");
    json!({
        "scope": scope,
        "isDialInBypassEnabled": true,
    })
}

fn teams_subject(title: &str) -> String {
    let trimmed = title.trim();
    let subject = if trimmed.is_empty() {
        "Incident call"
    } else {
        trimmed
    };
    truncate_utf16(subject, TEAMS_SUBJECT_MAX_LENGTH)
}

fn teams_meeting_error(resp: &ProviderHttpResponse, organizer: &TeamsOrganizer) -> String {
    let summary = summarize_error_body(resp);
    if organizer.is_sign_in {
        if resp.status == 401 {
            return format!(
                "Microsoft no longer accepts OneUptime's sign-in for {}. Reconnect Microsoft Teams in Project Settings > Workspace > Video Calls. ({summary})",
                organizer.label
            );
        }
        if resp.status == 403 || resp.status == 404 {
            return format!(
                "Microsoft Graph did not let {} create a Teams meeting. Check that the account has a Microsoft Teams license and may schedule meetings, then reconnect Microsoft Teams in Project Settings > Workspace > Video Calls. ({summary})",
                organizer.label
            );
        }
    }
    if summary
        .to_ascii_lowercase()
        .contains("application access policy")
    {
        return format!(
            "Microsoft Teams has no application access policy that lets this app create meetings for the organizer. In Teams PowerShell run: New-CsApplicationAccessPolicy -Identity OneUptime-Meetings -AppIds \"{}\" and then Grant-CsApplicationAccessPolicy -PolicyName OneUptime-Meetings -Identity \"{}\". It can take up to 30 minutes to apply. ({summary})",
            organizer.client_id.as_deref().unwrap_or_default(),
            organizer.label
        );
    }
    if resp.status == 401 || resp.status == 403 {
        return format!(
            "Microsoft Graph did not allow the app to create the meeting. Check that the app registration has the {MICROSOFT_TEAMS_MEETING_PERMISSION} application permission with admin consent granted. ({summary})"
        );
    }
    if resp.status == 404 {
        return format!(
            "Microsoft Graph found no user with the organizer object ID {}. Copy the Object ID of a licensed Teams user from the Entra admin center. ({summary})",
            organizer.label
        );
    }
    if resp.status == 429 {
        return format!(
            "Microsoft Graph is limiting requests from this app right now. Try again in a minute. ({summary})"
        );
    }
    format!(
        "Microsoft Teams could not create the meeting (HTTP {}): {summary}",
        resp.status
    )
}

fn teams_recording_refusal(
    resp: &ProviderHttpResponse,
    organizer: &TeamsOrganizer,
    step: &str,
) -> VideoCallNotRecorded {
    let summary = summarize_error_body(resp);
    if resp.status == 401 || resp.status == 403 {
        let message = if organizer.is_sign_in {
            format!(
                "Microsoft did not let OneUptime's sign-in for {} {step}. Reconnect Microsoft Teams in Project Settings > Workspace > Video Calls while Record and transcribe incident calls is on, and allow OneUptime to use the account's calendar and read meeting transcripts. ({summary})",
                organizer.label
            )
        } else {
            format!(
                "Microsoft Graph did not let the app {step}. Check that the app registration has the {MICROSOFT_TEAMS_CALENDAR_PERMISSION} and {MICROSOFT_TEAMS_TRANSCRIPT_PERMISSION} application permissions with admin consent granted. ({summary})"
            )
        };
        return VideoCallNotRecorded {
            reason: VideoCallNotRecordedReason::PermissionMissing,
            message,
        };
    }
    VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message: format!(
            "Microsoft Graph could not {step} (HTTP {}): {summary}",
            resp.status
        ),
    }
}

async fn create_teams_online_meeting(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    lobby_bypass: Option<&str>,
    request: &VideoCallMeetingRequest,
    connection_name: Option<String>,
) -> Result<CreatedVideoCall, String> {
    let start_time = Utc::now();
    let end_time = start_time + MEETING_LENGTH;
    let body = json!({
        "subject": teams_subject(&request.title),
        "startDateTime": start_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "endDateTime": end_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "allowedPresenters": "everyone",
        "lobbyBypassSettings": teams_lobby_bypass_settings(lobby_bypass),
        "joinMeetingIdSettings": {
            "isPasscodeRequired": false,
        },
    });
    let url = format!("{graph_origin}/v1.0{}/onlineMeetings", organizer.path);
    let resp = send_provider_request(
        client
            .post(&url)
            .bearer_auth(access_token)
            .header("Accept", "application/json")
            .json(&body),
        "Microsoft Teams meeting request",
    )
    .await?;
    if !resp.ok {
        return Err(teams_meeting_error(&resp, organizer));
    }
    let payload = resp.json.as_ref();
    let join_url = payload
        .and_then(|o| o.get("joinWebUrl"))
        .and_then(Value::as_str)
        .filter(|u| is_teams_join_url(u))
        .ok_or_else(|| {
            "Microsoft Graph created the meeting but returned no join link for it.".to_owned()
        })?
        .to_owned();
    let ext_id = payload
        .and_then(|o| o.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(CreatedVideoCall {
        provider: "MicrosoftTeams".to_owned(),
        join_url,
        external_meeting_id: ext_id,
        external_calendar_event_id: None,
        not_recorded: None,
        connection_name,
    })
}

async fn delete_teams_calendar_event(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    event_id: &str,
) {
    let url = format!(
        "{graph_origin}/v1.0{}/events/{}",
        organizer.path,
        encode_uri_component(event_id)
    );
    let _ = client.delete(&url).bearer_auth(access_token).send().await;
}

async fn find_teams_calendar_meeting_id(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    join_url: &str,
    lookup_delay: Duration,
) -> Result<String, VideoCallNotRecorded> {
    let escaped = join_url.replace('\'', "''");
    let filter = format!("JoinWebUrl eq '{escaped}'");
    let url = format!(
        "{graph_origin}/v1.0{}/onlineMeetings?$filter={}",
        organizer.path,
        encode_uri_component(&filter)
    );
    for attempt in 1..=MICROSOFT_TEAMS_MEETING_LOOKUP_ATTEMPTS {
        if attempt > 1 && !lookup_delay.is_zero() {
            tokio::time::sleep(lookup_delay.saturating_mul((attempt - 1) as u32)).await;
        }
        let resp = send_provider_request(
            client
                .get(&url)
                .bearer_auth(access_token)
                .header("Accept", "application/json"),
            "Microsoft Teams meeting lookup",
        )
        .await
        .map_err(|err| VideoCallNotRecorded {
            reason: VideoCallNotRecordedReason::NotSupported,
            message: format!(
                "Microsoft Graph did not answer while OneUptime put the meeting on the organizer's calendar: {err}"
            ),
        })?;
        if !resp.ok {
            return Err(teams_recording_refusal(
                &resp,
                organizer,
                "find the Teams meeting of the calendar event",
            ));
        }
        if let Some(meetings) = resp
            .json
            .as_ref()
            .and_then(|o| o.get("value"))
            .and_then(Value::as_array)
        {
            for meeting in meetings {
                if let Some(id) = meeting
                    .as_object()
                    .and_then(|o| o.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(id.to_owned());
                }
            }
        }
    }
    Err(VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message:
            "Microsoft Graph did not find the Teams meeting of the calendar event it had just created."
                .to_owned(),
    })
}

async fn set_teams_recorded_meeting_options(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    lobby_bypass: Option<&str>,
    meeting_id: &str,
) -> Result<(), VideoCallNotRecorded> {
    let url = format!(
        "{graph_origin}/v1.0{}/onlineMeetings/{}",
        organizer.path,
        encode_uri_component(meeting_id)
    );
    let options = json!({
        "allowedPresenters": "everyone",
        "lobbyBypassSettings": teams_lobby_bypass_settings(lobby_bypass),
        "allowRecording": true,
        "allowTranscription": true,
        "recordAutomatically": true,
    });
    let resp = send_provider_request(
        client
            .patch(&url)
            .bearer_auth(access_token)
            .header("Accept", "application/json")
            .json(&options),
        "Microsoft Teams meeting options request",
    )
    .await
    .map_err(|err| VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message: format!(
            "Microsoft Graph did not answer while OneUptime put the meeting on the organizer's calendar: {err}"
        ),
    })?;
    if !resp.ok {
        return Err(teams_recording_refusal(
            &resp,
            organizer,
            "turn on recording and transcription for the meeting",
        ));
    }
    Ok(())
}

/// Creates a Microsoft Teams meeting on its organizer's calendar with recording and
/// transcription enabled (`MicrosoftTeamsMeetingClient.createCalendarMeeting`, `#14888`).
#[allow(clippy::too_many_arguments)]
async fn create_teams_calendar_meeting(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    lobby_bypass: Option<&str>,
    request: &VideoCallMeetingRequest,
    lookup_delay: Duration,
    connection_name: Option<String>,
) -> Result<CreatedVideoCall, VideoCallNotRecorded> {
    let start_time = Utc::now();
    let end_time = start_time + MEETING_LENGTH;
    let to_graph_dt = |dt: DateTime<Utc>| dt.format("%Y-%m-%dT%H:%M:%S").to_string();
    let mut event = json!({
        "subject": teams_subject(&request.title),
        "start": {
            "dateTime": to_graph_dt(start_time),
            "timeZone": "UTC",
        },
        "end": {
            "dateTime": to_graph_dt(end_time),
            "timeZone": "UTC",
        },
        "isOnlineMeeting": true,
        "onlineMeetingProvider": "teamsForBusiness",
        "allowNewTimeProposals": false,
        "isReminderOn": false,
    });
    if let Some(desc) = request
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        event["body"] = json!({
            "contentType": "text",
            "content": desc,
        });
    }

    let url = format!("{graph_origin}/v1.0{}/events", organizer.path);
    let resp = send_provider_request(
        client
            .post(&url)
            .bearer_auth(access_token)
            .header("Accept", "application/json")
            .json(&event),
        "Microsoft Teams calendar event request",
    )
    .await
    .map_err(|err| VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message: format!(
            "Microsoft Graph did not answer while OneUptime put the meeting on the organizer's calendar: {err}"
        ),
    })?;
    if !resp.ok {
        return Err(teams_recording_refusal(
            &resp,
            organizer,
            "put the meeting on the organizer's calendar",
        ));
    }
    let event_id = resp
        .json
        .as_ref()
        .and_then(|o| o.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VideoCallNotRecorded {
            reason: VideoCallNotRecordedReason::NotSupported,
            message:
                "Microsoft Graph put the meeting on the organizer's calendar but returned no event for it."
                    .to_owned(),
        })?
        .to_owned();

    let join_url = resp
        .json
        .as_ref()
        .and_then(|o| o.get("onlineMeeting"))
        .and_then(Value::as_object)
        .and_then(|om| om.get("joinUrl"))
        .and_then(Value::as_str)
        .filter(|u| is_teams_join_url(u))
        .map(str::to_owned);

    let setup = async {
        let Some(join_url) = join_url else {
            return Err(VideoCallNotRecorded {
                reason: VideoCallNotRecordedReason::NotSupported,
                message: format!(
                    "The organizer's calendar did not make the event a Microsoft Teams meeting. Check that {} has a Microsoft Teams license and may schedule Teams meetings.",
                    organizer.label
                ),
            });
        };
        let meeting_id = find_teams_calendar_meeting_id(
            client,
            graph_origin,
            access_token,
            organizer,
            &join_url,
            lookup_delay,
        )
        .await?;
        set_teams_recorded_meeting_options(
            client,
            graph_origin,
            access_token,
            organizer,
            lobby_bypass,
            &meeting_id,
        )
        .await?;
        Ok((join_url, meeting_id))
    }
    .await;

    match setup {
        Ok((join_url, meeting_id)) => Ok(CreatedVideoCall {
            provider: "MicrosoftTeams".to_owned(),
            join_url,
            external_meeting_id: Some(meeting_id),
            external_calendar_event_id: Some(event_id),
            not_recorded: None,
            connection_name,
        }),
        Err(refusal) => {
            delete_teams_calendar_event(client, graph_origin, access_token, organizer, &event_id)
                .await;
            Err(refusal)
        }
    }
}

async fn create_meeting_with_loaded_connection(
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    account_locks: &parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    connection_id: Uuid,
    conn: &LoadedConnection,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    if conn.provider == CUSTOM_LINK_PROVIDER {
        let join_url = conn
            .config
            .get("joinUrl")
            .and_then(Value::as_str)
            .unwrap_or_default();
        validate_meeting_link(join_url, "Meeting link")?;
        return Ok(CreatedVideoCall {
            provider: CUSTOM_LINK_PROVIDER.to_owned(),
            join_url: ou_model_hooks::js::trim(join_url).to_owned(),
            external_meeting_id: None,
            external_calendar_event_id: None,
            not_recorded: None,
            connection_name: conn.name.clone(),
        });
    }

    let client = http_client()?;
    let resolved = if conn.is_oauth {
        resolve_oauth_token(
            service,
            endpoints,
            account_locks,
            connection_id,
            conn,
            &client,
        )
        .await?
    } else {
        fetch_app_credentials_token(
            &client,
            endpoints,
            &conn.provider,
            &conn.config,
            &conn.secrets,
        )
        .await?
    };

    match conn.provider.as_str() {
        "Zoom" => {
            let base = resolved
                .api_base
                .as_deref()
                .unwrap_or(&endpoints.zoom_api_base_url)
                .trim_end_matches('/');
            let (host_user, host_label) = if conn.is_oauth {
                (
                    "me".to_owned(),
                    conn.connected_account
                        .clone()
                        .unwrap_or_else(|| "the Zoom account".to_owned()),
                )
            } else {
                let email = non_empty_str(&conn.config, "hostEmail")
                    .ok_or_else(|| "Zoom connection is missing hostEmail.".to_owned())?
                    .to_owned();
                (email.clone(), email)
            };
            let url = format!("{base}/users/{}/meetings", encode_uri_component(&host_user));
            let topic_src = if request.title.trim().is_empty() {
                "Incident call"
            } else {
                request.title.trim()
            };
            let mut settings = json!({
                "join_before_host": true,
                "jbh_time": 0,
                "waiting_room": false,
            });
            if request.record_and_transcribe {
                settings["auto_recording"] = json!("cloud");
            }
            let start_time = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            let mut body = json!({
                "topic": truncate_utf16(topic_src, ZOOM_TOPIC_MAX_LENGTH),
                "type": 2,
                "start_time": start_time,
                "duration": 60,
                "timezone": "UTC",
                "settings": settings,
            });
            if let Some(desc) = request
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body["agenda"] = json!(truncate_utf16(desc, ZOOM_AGENDA_MAX_LENGTH));
            }
            let resp = send_provider_request(
                client
                    .post(&url)
                    .bearer_auth(&resolved.access_token)
                    .header("Accept", "application/json")
                    .json(&body),
                "Zoom meeting request",
            )
            .await?;
            if !resp.ok {
                return Err(zoom_meeting_error(&resp, &host_label, conn.is_oauth));
            }
            let payload = resp.json.as_ref();
            let join_url = payload
                .and_then(|o| o.get("join_url"))
                .and_then(Value::as_str)
                .filter(|u| is_zoom_join_url(u))
                .ok_or_else(|| {
                    "Zoom created the meeting but returned no join link for it.".to_owned()
                })?
                .to_owned();
            let ext_id = payload.and_then(|o| o.get("id")).and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            });
            Ok(CreatedVideoCall {
                provider: conn.provider.clone(),
                join_url,
                external_meeting_id: ext_id,
                external_calendar_event_id: None,
                not_recorded: None,
                connection_name: conn.name.clone(),
            })
        }
        "GoogleMeet" => {
            let base = endpoints.google_meet_api_base_url.trim_end_matches('/');
            let url = format!("{base}/spaces");
            let access_type = non_empty_str(&conn.config, "accessType")
                .filter(|access| matches!(*access, "TRUSTED" | "OPEN"))
                .unwrap_or("TRUSTED");
            let mut space = json!({ "accessType": access_type, "entryPointAccess": "ALL" });
            if request.record_and_transcribe {
                space["artifactConfig"] =
                    json!({ "transcriptionConfig": { "autoTranscriptionGeneration": "ON" } });
            }
            let owner_label = if conn.is_oauth {
                conn.connected_account
                    .clone()
                    .unwrap_or_else(|| "the Google Meet account".to_owned())
            } else {
                non_empty_str(&conn.config, "impersonatedUserEmail")
                    .unwrap_or("the Google Workspace user")
                    .to_owned()
            };
            let resp = send_provider_request(
                client
                    .post(&url)
                    .bearer_auth(&resolved.access_token)
                    .header("Accept", "application/json")
                    .json(&json!({ "config": space })),
                "Google Meet request",
            )
            .await?;
            if !resp.ok {
                return Err(google_meeting_error(
                    &resp,
                    &owner_label,
                    conn.is_oauth,
                    resolved.google_delegation_hint.as_deref(),
                ));
            }
            let payload = resp.json.as_ref();
            let join_url = payload
                .and_then(|o| o.get("meetingUri"))
                .and_then(Value::as_str)
                .filter(|u| is_google_meet_url(u))
                .ok_or_else(|| {
                    "Google created the meeting space but returned no join link for it.".to_owned()
                })?
                .to_owned();
            let space_name = payload
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Ok(CreatedVideoCall {
                provider: conn.provider.clone(),
                join_url,
                external_meeting_id: space_name,
                external_calendar_event_id: None,
                not_recorded: None,
                connection_name: conn.name.clone(),
            })
        }
        "MicrosoftTeams" => {
            let graph = endpoints.microsoft_graph_origin.trim_end_matches('/');
            let organizer = if conn.is_oauth {
                TeamsOrganizer {
                    path: "/me".to_owned(),
                    label: conn
                        .connected_account
                        .clone()
                        .unwrap_or_else(|| "the Microsoft Teams account".to_owned()),
                    is_sign_in: true,
                    client_id: None,
                }
            } else {
                let uid = non_empty_str(&conn.config, "organizerUserId").ok_or_else(|| {
                    "Microsoft Teams connection is missing organizerUserId.".to_owned()
                })?;
                TeamsOrganizer {
                    path: format!("/users/{}", encode_uri_component(uid)),
                    label: uid.to_owned(),
                    is_sign_in: false,
                    client_id: non_empty_str(&conn.config, "clientId").map(str::to_owned),
                }
            };
            let lobby_bypass = non_empty_str(&conn.config, "lobbyBypass");
            if !request.record_and_transcribe {
                return create_teams_online_meeting(
                    &client,
                    graph,
                    &resolved.access_token,
                    &organizer,
                    lobby_bypass,
                    request,
                    conn.name.clone(),
                )
                .await;
            }
            match create_teams_calendar_meeting(
                &client,
                graph,
                &resolved.access_token,
                &organizer,
                lobby_bypass,
                request,
                endpoints.microsoft_teams_lookup_delay,
                conn.name.clone(),
            )
            .await
            {
                Ok(created) => Ok(created),
                Err(not_recorded) => {
                    let mut fallback = create_teams_online_meeting(
                        &client,
                        graph,
                        &resolved.access_token,
                        &organizer,
                        lobby_bypass,
                        request,
                        conn.name.clone(),
                    )
                    .await?;
                    fallback.not_recorded = Some(not_recorded);
                    Ok(fallback)
                }
            }
        }
        other => Err(format!("A {other} connection cannot start a call.")),
    }
}

/// Starts a call through the saved `VideoCallConnection` (`VideoCallConnectionService.startMeeting`):
/// a new meeting of its provider (Zoom, Google Meet, Microsoft Teams), or the standing link of a
/// Meeting link connection. Always records `lastCallStartedAt` (clearing `lastError`) on success,
/// or `lastError` / `lastErrorAt` on failure (`#15695`).
pub async fn create_meeting_for_connection(
    pool: &PgPool,
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    account_locks: &parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    connection_id: Uuid,
    project_id: Option<Uuid>,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    let conn = load_connection(service, connection_id, project_id).await?;
    match create_meeting_with_loaded_connection(
        service,
        endpoints,
        account_locks,
        connection_id,
        &conn,
        request,
    )
    .await
    {
        Ok(created) => {
            mark_call_started(pool, connection_id).await;
            Ok(created)
        }
        Err(err) => {
            record_call_error(pool, connection_id, &err).await;
            Err(err)
        }
    }
}

/// Says on the connection that it started a call, and that it works.
async fn mark_call_started(pool: &PgPool, connection_id: Uuid) {
    if let Err(err) = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "lastCallStartedAt" = NOW(),
               "lastError" = NULL,
               "lastErrorAt" = NULL,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .execute(pool)
    .await
    {
        tracing::error!(
            connection_id = %connection_id,
            error = %err,
            "Could not record the outcome of a video call on its connection"
        );
    }
}

/// Records why a connection failed to start a call (`VideoCallConnectionService.recordOutcome`).
async fn record_call_error(pool: &PgPool, connection_id: Uuid, error: &str) {
    let formatted = format_last_error(error);
    if let Err(err) = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "lastError" = $2,
               "lastErrorAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(&formatted)
    .execute(pool)
    .await
    {
        tracing::error!(
            connection_id = %connection_id,
            error = %err,
            "Could not record the failure of a video call on its connection"
        );
    }
}

/// `EventVideoCall.getSlackTeamId`: the Slack workspace a project's bot was installed into.
pub(crate) async fn slack_team_id(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<String>, String> {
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
    let slack_channel = channels
        .as_array()
        .into_iter()
        .flatten()
        .find(|channel| {
            channel.get("workspaceType").and_then(Value::as_str) == Some("Slack")
                && channel
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
        })
        .ok_or_else(|| {
            DbError::BadData(format!(
                "This {noun} has no Slack channel. A Slack huddle is held in the {noun}'s own channel, which a Slack notification rule with Create Slack Channel creates."
            ))
        })?;
    let channel_id = slack_channel
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let channel_team_id = slack_channel
        .get("teamId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_slack_id(id))
        .map(str::to_owned);
    let team_id = match channel_team_id {
        Some(tid) => tid,
        None => slack_team_id(pool, project_id)
            .await
            .map_err(DbError::Database)?
            .ok_or_else(|| {
                DbError::BadData(
                    "Slack is not connected to this project. Connect it in Project Settings > Workspace > Slack."
                        .to_owned(),
                )
            })?,
    };
    let link = slack_huddle_url(&team_id, channel_id).map_err(DbError::BadData)?;
    Ok((link, channel_id.trim().to_owned()))
}

struct LoadedEvent {
    project_id: Uuid,
    number_display: String,
    title: Option<String>,
    is_private: bool,
    link: String,
}

async fn load_event(
    pool: &PgPool,
    dashboard_url: &DashboardUrl,
    is_incident: bool,
    record_id: Uuid,
) -> Result<LoadedEvent, DbError> {
    let (table, noun, number_col, prefix_col, segment) = if is_incident {
        (
            "Incident",
            "Incident",
            "incidentNumber",
            "incidentNumberWithPrefix",
            "incidents",
        )
    } else {
        (
            "Alert",
            "Alert",
            "alertNumber",
            "alertNumberWithPrefix",
            "alerts",
        )
    };
    let sql = format!(
        r#"SELECT "projectId", "title", "isPrivate", "{number_col}", "{prefix_col}"
           FROM "{table}"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
        .ok_or_else(|| DbError::BadData(format!("{noun} not found.")))?;
    let project_id: Uuid = row
        .try_get("projectId")
        .map_err(|_| DbError::BadData(format!("{noun} not found.")))?;
    let title: Option<String> = row.try_get("title").ok().flatten();
    let is_private: bool = row.try_get::<Option<bool>, _>("isPrivate").ok().flatten() == Some(true);
    let number: Option<i64> = row
        .try_get::<Option<i64>, _>(number_col)
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<i32>, _>(number_col)
                .ok()
                .flatten()
                .map(i64::from)
        });
    let with_prefix: Option<String> = row
        .try_get::<Option<String>, _>(prefix_col)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let number_display = with_prefix.unwrap_or_else(|| match number {
        Some(n) => format!("#{n}"),
        None => "#".to_owned(),
    });
    let link = dashboard_url.add_route(&format!("/{project_id}/{segment}/{record_id}"));
    Ok(LoadedEvent {
        project_id,
        number_display,
        title,
        is_private,
        link,
    })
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
/// (`EventVideoCall.prepare`, `#14449` Finding 3, `#14888`, `#15695`): a call from one of the
/// project's video call connections starts a meeting there, or takes the connection's standing
/// link; a Slack huddle is the huddle of the record's own Slack channel; anything else is a link
/// a person gave. Whatever a request says, the meeting and the rule are OneUptime's to name, so
/// a request cannot dress a link up as the incident's Zoom meeting or its Slack huddle.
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
    /// standing link (`EventVideoCall.prepare` + `IncidentVideoCallService.onCreateSuccess` watch/notRecorded).
    async fn start_from_connection(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        mut create_by: CreateBy,
        conn_id: Uuid,
    ) -> Result<OnCreate, DbError> {
        let (event_noun, record_column) = self.record_table();
        let record_id = relation_id::read_consistent(
            &create_by.data,
            &[
                record_column,
                if self.is_incident {
                    "incident"
                } else {
                    "alert"
                },
            ],
            event_noun,
        )?
        .and_then(|s| Uuid::parse_str(&s).ok())
        .ok_or_else(|| DbError::BadData(format!("{event_noun} ID is required.")))?;

        let event = load_event(
            pool,
            &self.endpoints.dashboard_url,
            self.is_incident,
            record_id,
        )
        .await?;

        let (request_title, request_description) = meeting_request_text(
            event_noun,
            &event.number_display,
            (!event.is_private)
                .then_some(event.title.as_deref())
                .flatten(),
            &event.link,
        );

        let record_and_transcribe = if self.is_incident {
            match sqlx::query_scalar::<_, Option<bool>>(
                r#"SELECT "recordAndTranscribeIncidentCalls"
                   FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(event.project_id)
            .fetch_optional(pool)
            .await
            {
                Ok(val) => val.flatten().unwrap_or(false),
                Err(error) => {
                    tracing::error!(
                        project_id = %event.project_id,
                        incident_id = %record_id,
                        %error,
                        "Could not read whether incident calls are recorded; starting the call without recording"
                    );
                    false
                }
            }
        } else {
            false
        };

        let meeting_request = VideoCallMeetingRequest {
            title: request_title.clone(),
            description: Some(request_description),
            record_and_transcribe,
        };

        let created = create_meeting_for_connection(
            pool,
            ctx.service,
            &self.endpoints,
            &self.account_locks,
            conn_id,
            Some(event.project_id),
            &meeting_request,
        )
        .await
        .map_err(DbError::BadData)?;

        let final_title = truncate_title(non_empty_str(&create_by.data, "title")).or_else(|| {
            let fallback = if created.provider == CUSTOM_LINK_PROVIDER {
                created.connection_name.as_deref()
            } else {
                Some(request_title.as_str())
            };
            truncate_title(fallback)
        });
        match final_title {
            Some(title) => {
                create_by
                    .data
                    .insert("title".to_owned(), Value::String(title));
            }
            None => {
                create_by.data.remove("title");
            }
        }

        let can_ask_for_transcript = match created.provider.as_str() {
            "Zoom" | "GoogleMeet" => created.external_meeting_id.is_some(),
            "MicrosoftTeams" => {
                created.external_meeting_id.is_some()
                    && created.external_calendar_event_id.is_some()
            }
            _ => false,
        };

        create_by.data.insert(
            "provider".to_owned(),
            Value::String(created.provider.clone()),
        );
        create_by
            .data
            .insert("joinUrl".to_owned(), Value::String(created.join_url));
        create_by.data.insert(
            "videoCallConnectionId".to_owned(),
            Value::String(conn_id.to_string()),
        );
        create_by.data.remove("videoCallConnection");
        if let Some(ext_id) = created.external_meeting_id {
            create_by
                .data
                .insert("externalMeetingId".to_owned(), Value::String(ext_id));
        } else {
            create_by.data.remove("externalMeetingId");
        }
        if let Some(cal_id) = created.external_calendar_event_id {
            create_by
                .data
                .insert("externalCalendarEventId".to_owned(), Value::String(cal_id));
        }

        if self.is_incident && record_and_transcribe {
            if let Some(not_recorded) = created.not_recorded {
                tracing::warn!(
                    project_id = %event.project_id,
                    incident_id = %record_id,
                    provider = %created.provider,
                    reason = %not_recorded.reason.as_str(),
                    "The incident's {} call started without being recorded: {}",
                    created.provider,
                    not_recorded.message
                );
                create_by.data.insert(
                    "transcriptFetchStatus".to_owned(),
                    Value::String("Stopped".to_owned()),
                );
                create_by.data.insert(
                    "transcriptFetchReason".to_owned(),
                    Value::String(not_recorded.reason.as_str().to_owned()),
                );
                create_by.data.insert(
                    "transcriptFetchCheckedAt".to_owned(),
                    Value::String(Utc::now().to_rfc3339()),
                );
                create_by
                    .data
                    .insert("transcriptFetchNextAttemptAt".to_owned(), Value::Null);
            } else if can_ask_for_transcript {
                create_by.data.insert(
                    "transcriptFetchStatus".to_owned(),
                    Value::String("Waiting".to_owned()),
                );
                create_by
                    .data
                    .insert("transcriptFetchReason".to_owned(), Value::Null);
                create_by.data.insert(
                    "transcriptFetchNextAttemptAt".to_owned(),
                    Value::String((Utc::now() + FIRST_TRANSCRIPT_FETCH_AFTER).to_rfc3339()),
                );
            }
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
        let server_write = is_server_write(&create_by.props);
        if !server_write {
            // OneUptime says which meeting and which rule; a request does not.
            for column in [
                "externalMeetingId",
                "workspaceNotificationRuleId",
                "workspaceNotificationRule",
            ] {
                create_by.data.remove(column);
            }
        } else if let Some(rule_id) = relation_id::read_consistent(
            &create_by.data,
            &["workspaceNotificationRuleId", "workspaceNotificationRule"],
            "Workspace Notification Rule",
        )? {
            create_by.data.insert(
                "workspaceNotificationRuleId".to_owned(),
                Value::String(rule_id),
            );
            create_by.data.remove("workspaceNotificationRule");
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
        let conn_id_raw = relation_id::read_consistent(
            &create_by.data,
            &["videoCallConnectionId", "videoCallConnection"],
            "Video Call Connection",
        )?;
        let conn_id = conn_id_raw.as_deref().and_then(|s| Uuid::parse_str(s).ok());
        if conn_id.is_none() {
            create_by.data.remove("videoCallConnection");
        }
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
    fn meeting_request_text_names_the_record_and_omits_private_title() {
        let (title, desc) = meeting_request_text(
            "Incident",
            "INC-42",
            Some("  Checkout\n  is down "),
            "https://ou.test/dashboard/p1/incidents/i1",
        );
        assert_eq!(title, "INC-42: Checkout is down");
        assert_eq!(
            desc,
            "Video call for incident INC-42, started by OneUptime. Incident details: https://ou.test/dashboard/p1/incidents/i1"
        );

        let (private_title, private_desc) = meeting_request_text(
            "Incident",
            "INC-42",
            None,
            "https://ou.test/dashboard/p1/incidents/i1",
        );
        assert_eq!(private_title, "Incident INC-42");
        assert_eq!(
            private_desc,
            "Video call for incident INC-42, started by OneUptime. Incident details: https://ou.test/dashboard/p1/incidents/i1"
        );
    }

    #[test]
    fn failed_feed_markdown_matches_node_wording() {
        assert_eq!(
            failed_feed_markdown("Incident", "Sev1 *war* room", "Zoom returned 403").to_string(),
            "⚠️ The video call the **Sev1 \\*war\\* room** workspace notification rule asks for could not be started. Start one from this incident's page instead.\n\nZoom returned 403"
        );
        assert_eq!(
            failed_feed_markdown("Alert", "", "No channel").to_string(),
            "⚠️ The video call a workspace notification rule asks for could not be started. Start one from this alert's page instead.\n\nNo channel"
        );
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
    fn provider_join_urls_and_zoom_api_url_are_checked_as_node_checked_them() {
        assert!(is_zoom_join_url("https://zoom.us/j/123"));
        assert!(is_zoom_join_url("https://us02web.zoom.us/j/123"));
        assert!(is_zoom_join_url("https://acme.zoomgov.com/j/123"));
        assert!(!is_zoom_join_url("https://evilzoom.us/j/123"));
        assert!(!is_zoom_join_url("http://zoom.us/j/123"));

        assert_eq!(
            zoom_api_base_url(Some("https://us02.zoom.us"), DEFAULT_ZOOM_API_BASE),
            "https://us02.zoom.us/v2"
        );
        assert_eq!(
            zoom_api_base_url(Some("https://evil.example"), DEFAULT_ZOOM_API_BASE),
            DEFAULT_ZOOM_API_BASE
        );

        assert!(is_google_meet_url("https://meet.google.com/abc-defg-hij"));
        assert!(!is_google_meet_url("https://evil.meet.google.com/abc"));

        assert!(is_teams_join_url(
            "https://teams.microsoft.com/l/meetup-join/1"
        ));
        assert!(is_teams_join_url(
            "https://gov.teams.microsoft.us/l/meetup-join/1"
        ));
        assert!(is_teams_join_url("https://teams.live.com/meet/1"));
        assert!(is_teams_join_url(
            "https://teams.cloud.microsoft/l/meetup-join/1"
        ));
        assert!(!is_teams_join_url("https://evil.example/l/meetup-join/1"));
    }

    #[test]
    fn google_service_account_json_rejects_untrusted_token_uri_and_bad_pem() {
        let bad_host = json!({
            "client_email": "svc@proj.iam.gserviceaccount.com",
            "private_key": "not-a-pem",
            "token_uri": "https://evil.example/token",
        })
        .to_string();
        assert_eq!(
            parse_google_service_account_json(&bad_host).err().as_deref(),
            Some("Service account JSON key has a token_uri that is not on a Google host, such as https://oauth2.googleapis.com/token.")
        );

        let bad_pem = json!({
            "client_email": "svc@proj.iam.gserviceaccount.com",
            "private_key": "not-a-pem",
            "token_uri": "https://oauth2.googleapis.com/token",
        })
        .to_string();
        assert_eq!(
            parse_google_service_account_json(&bad_pem).err().as_deref(),
            Some("Service account JSON key has a private_key that is not a readable PEM private key. Paste the key file exactly as downloaded.")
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
