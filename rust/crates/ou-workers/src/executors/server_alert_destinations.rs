//! The alert destinations master admins add under Outage Notifications
//! (#12789, #14399; Node's `ServerAlertDestinations`,
//! `ServerAlertDestinationEvents`, `ServerAlertDestinationPost`,
//! `ServerAlertOneUptimeProject`, `ServerAlertDestinationSender` and the
//! Workers' `TellDestinations`): a signed webhook, a Slack or Microsoft
//! Teams channel, PagerDuty, Opsgenie, a project on another OneUptime, or a
//! project on this server - each told what the master admins are told, as
//! events it can open an incident from and resolve it by.
//!
//! What a destination that opens incidents (PagerDuty, Opsgenie, a
//! OneUptime project) has open is kept under `GlobalConfig."serverAlertState"`'s
//! `destinations`, destination by destination and event by event: what it
//! did not take when it cleared is resolved again on every look until it
//! takes it.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::EnvSource;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, parse_retry_after,
    sign_oneuptime_webhook, trusting_process_roots, AddressTier, PinnedDnsResolver, SsrfError,
    SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::custom_channel::ssrf_policy_from_webhook_env;
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient, SlackError};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsError};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{redirect, Client};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use url::{Host, Url};
use uuid::Uuid;

use crate::executors::finding_alerts::{
    finding_path, FindingAlertChange, FindingAlertItem, FindingAlertMessage, ServerAlertSubject,
    HEALTH_OVERVIEW_PATH,
};
use crate::executors::support::{table, ExecutorDeps};

/// The key `serverAlertState` keeps what the destinations have open under
/// (`SERVER_ALERT_DESTINATIONS_STATE_KEY`).
pub const SERVER_ALERT_DESTINATIONS_STATE_KEY: &str = "destinations";

/// The most destinations a server keeps (`MAX_SERVER_ALERT_DESTINATIONS`).
pub const MAX_SERVER_ALERT_DESTINATIONS: usize = 10;

/// The label of the alerts a OneUptime project is opened, and the tag of
/// Opsgenie's (`ONEUPTIME_SERVER_ALERT_LABEL`).
pub const ONEUPTIME_SERVER_ALERT_LABEL: &str = "oneuptime-server";

/// The label's color (`Red500`).
const ONEUPTIME_SERVER_ALERT_LABEL_COLOR: &str = "#ef4444";

/// PagerDuty's Events API, by region (`PAGERDUTY_EVENTS_URLS`).
const PAGERDUTY_EVENTS_URLS: [&str; 2] = [
    "https://events.pagerduty.com/v2/enqueue",
    "https://events.eu.pagerduty.com/v2/enqueue",
];

/// Opsgenie's Alert API, by region (`OPSGENIE_ALERTS_URLS`).
const OPSGENIE_ALERTS_URLS: [&str; 2] = [
    "https://api.opsgenie.com/v2/alerts",
    "https://api.eu.opsgenie.com/v2/alerts",
];

/// What a refused send says when nothing more was said.
const NO_REASON: &str = "no reason was given.";

/// What `AlertStateTimeline`'s create refuses when the alert is in that state already.
const SAME_STATE: &str = "Alert state cannot be same as previous state.";

/// How long a destination is given to answer (`WEBHOOK_REQUEST_TIMEOUT_MS`).
const POST_TIMEOUT: Duration = Duration::from_secs(10);

/// The waits before a post is tried again (`getWebhookRetryBackoffMs`):
/// twice, at most (`WEBHOOK_MAX_RETRIES`).
const POST_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

/// The longest wait a `Retry-After` is followed for (`WEBHOOK_MAX_RETRY_AFTER_MS`).
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);

/// The most of an answer read (`WEBHOOK_MAX_RESPONSE_BYTES`).
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// What a refused post says is cut to this long (`SAID_MAX_LENGTH`).
const SAID_MAX_LENGTH: usize = 300;

/// What the refusals call the address (`targetLabel`).
const TARGET_LABEL: &str = "Alert destination URL";

/// The User-Agent every post goes out with.
const USER_AGENT: &str = "OneUptime-Webhook/1.0";

/// The hosts a Microsoft Teams incoming webhook is on (`MICROSOFT_TEAMS_WEBHOOK_DOMAINS`).
const TEAMS_WEBHOOK_DOMAINS: [&str; 4] = [
    "office.com",
    "office365.com",
    "logic.azure.com",
    "environment.api.powerplatform.com",
];

const PAGERDUTY_SUMMARY_MAX_LENGTH: usize = 1024;
const OPSGENIE_MESSAGE_MAX_LENGTH: usize = 130;
const OPSGENIE_ALIAS_MAX_LENGTH: usize = 512;
const OPSGENIE_DESCRIPTION_MAX_LENGTH: usize = 15_000;
const ALERT_TITLE_MAX_LENGTH: usize = 200;

/// What a test of a destination says (`TEST_WORDS`).
const TEST_TITLE: &str = "Test of an alert destination";
const TEST_WORDS: &str =
    "This is a test from the Outage Notifications card. Nothing is wrong, and it is resolved at once.";

// ============================================================================
// The destinations
// ============================================================================

/// Where a destination sends (`ServerAlertDestinationKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationKind {
    /// A signed webhook.
    Webhook,
    /// A Slack channel's incoming webhook.
    Slack,
    /// A Microsoft Teams channel's incoming webhook or workflow.
    MicrosoftTeams,
    /// PagerDuty's Events API.
    PagerDuty,
    /// Opsgenie's Alert API.
    Opsgenie,
    /// A project on another OneUptime, through its API.
    RemoteOneUptime,
    /// A project on this server.
    ProjectOnThisServer,
}

impl DestinationKind {
    const ALL: [Self; 7] = [
        Self::Webhook,
        Self::Slack,
        Self::MicrosoftTeams,
        Self::PagerDuty,
        Self::Opsgenie,
        Self::RemoteOneUptime,
        Self::ProjectOnThisServer,
    ];

    /// Its name, as Node keeps it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoftTeams",
            Self::PagerDuty => "pagerDuty",
            Self::Opsgenie => "opsgenie",
            Self::RemoteOneUptime => "remoteOneUptime",
            Self::ProjectOnThisServer => "projectOnThisServer",
        }
    }

    /// The kind of `name`, as Node names it.
    pub fn read(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// PagerDuty's and Opsgenie's region (`ServerAlertDestinationRegion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DestinationRegion {
    /// The US service.
    #[default]
    Us,
    /// The EU service.
    Eu,
}

impl DestinationRegion {
    /// Its name, as Node keeps it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Us => "us",
            Self::Eu => "eu",
        }
    }

    /// The region kept or sent (`isRegion`), the US one for anything else.
    pub(crate) fn read(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("eu") => Self::Eu,
            _ => Self::Us,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Us => 0,
            Self::Eu => 1,
        }
    }
}

/// One alert destination, as Node keeps it (`ServerAlertDestination`):
/// what a kind does not use is empty.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerAlertDestination {
    /// Its id.
    pub id: String,
    /// Where it sends.
    pub kind: DestinationKind,
    /// What master admins call it.
    pub name: String,
    /// A webhook's, a channel's or another OneUptime's address.
    pub url: String,
    /// A webhook's shared secret: every event is signed with it.
    pub secret: String,
    /// PagerDuty's or Opsgenie's key, or another OneUptime's API key.
    pub key: String,
    /// PagerDuty's or Opsgenie's region.
    pub region: DestinationRegion,
    /// The project on this server.
    pub project_id: String,
    /// The on-call policy a OneUptime project's alerts page.
    pub on_call_policy_id: String,
    /// When it was added; empty when that is not known.
    pub added_at: String,
}

impl fmt::Debug for ServerAlertDestination {
    /// Never its secret, its key or its whole address.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerAlertDestination")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("url", &mask_address(&self.url))
            .finish_non_exhaustive()
    }
}

/// Text, trimmed; nothing for anything else (`asText`).
fn as_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// Whether `text` is a time JavaScript's `Date.parse` reads.
fn is_time(text: &str) -> bool {
    DateTime::parse_from_rfc3339(text).is_ok()
}

/// A destination from what was given (`ServerAlertDestinationsUtil.fromInput`).
fn from_input(json: &Map<String, Value>, id: String) -> Option<ServerAlertDestination> {
    let kind = DestinationKind::read(json.get("kind").and_then(Value::as_str)?)?;
    let mut destination = ServerAlertDestination {
        id,
        kind,
        name: as_text(json.get("name")),
        url: String::new(),
        secret: String::new(),
        key: String::new(),
        region: DestinationRegion::Us,
        project_id: String::new(),
        on_call_policy_id: String::new(),
        added_at: String::new(),
    };
    match kind {
        DestinationKind::Webhook => {
            destination.url = as_text(json.get("url"));
            destination.secret = as_text(json.get("secret"));
        }
        DestinationKind::Slack | DestinationKind::MicrosoftTeams => {
            destination.url = as_text(json.get("url"));
        }
        DestinationKind::PagerDuty | DestinationKind::Opsgenie => {
            destination.key = as_text(json.get("key"));
            destination.region = DestinationRegion::read(json.get("region"));
        }
        DestinationKind::RemoteOneUptime => {
            destination.url = as_text(json.get("url")).trim_end_matches('/').to_string();
            destination.key = as_text(json.get("key"));
        }
        DestinationKind::ProjectOnThisServer => {
            destination.project_id = as_text(json.get("projectId"));
        }
    }
    if matches!(
        kind,
        DestinationKind::RemoteOneUptime | DestinationKind::ProjectOnThisServer
    ) {
        destination.on_call_policy_id = as_text(json.get("onCallPolicyId"));
    }
    Some(destination)
}

/// One kept destination (`ServerAlertDestinationsUtil.readOne`).
fn read_one(value: &Value) -> Option<ServerAlertDestination> {
    let json = value.as_object()?;
    let id = as_text(json.get("id"));
    if id.is_empty() {
        return None;
    }
    let mut destination = from_input(json, id)?;
    let added_at = as_text(json.get("addedAt"));
    destination.added_at = if is_time(&added_at) {
        added_at
    } else {
        String::new()
    };
    Some(destination)
}

/// The destinations kept (`ServerAlertDestinationsUtil.read`): each read
/// alone, so one that cannot be read is left out and the rest are not;
/// each id once; at most [`MAX_SERVER_ALERT_DESTINATIONS`].
pub fn read_destinations(value: Option<&Value>) -> Vec<ServerAlertDestination> {
    let parsed;
    let list = match value {
        Some(Value::String(text)) => {
            let Ok(read) = serde_json::from_str::<Value>(text) else {
                return Vec::new();
            };
            parsed = read;
            &parsed
        }
        Some(value) => value,
        None => return Vec::new(),
    };
    let Some(list) = list.as_array() else {
        return Vec::new();
    };
    let mut destinations: Vec<ServerAlertDestination> = Vec::new();
    for entry in list {
        if let Some(destination) = read_one(entry) {
            if !destinations.iter().any(|one| one.id == destination.id) {
                destinations.push(destination);
            }
        }
    }
    destinations.truncate(MAX_SERVER_ALERT_DESTINATIONS);
    destinations
}

/// The key a server with no `ENCRYPTION_SECRET` encrypts with (Node's
/// `EncryptionSecret`).
const DEFAULT_ENCRYPTION_SECRET: &str = "secret";

/// The destinations `GlobalConfig."serverAlertDestinations"` keeps: the
/// column is encrypted with the server's encryption secret (or the one it
/// had before); a list written before it was is read as it is.
pub fn read_stored_destinations(raw: Option<&str>, env: &EnvSource) -> Vec<ServerAlertDestination> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Vec::new();
    };
    if raw.starts_with('[') {
        return read_destinations(Some(&Value::String(raw.to_string())));
    }
    let secret = env
        .encryption_secret()
        .unwrap_or_else(|| DEFAULT_ENCRYPTION_SECRET.to_string());
    let previous = env.previous_encryption_secret();
    match ou_crypto::decrypt_with_rotation(raw, &secret, previous.as_deref()) {
        Ok(plain) => read_destinations(Some(&Value::String(plain))),
        Err(err) => {
            tracing::warn!(error = %err, "Could not decrypt the server's alert destinations; none is told this time.");
            Vec::new()
        }
    }
}

/// How many destinations there are, apart from the projects on this server
/// (`ServerAlertDestinationReach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DestinationReach {
    /// Destinations off this server.
    pub elsewhere: usize,
    /// Projects on this server.
    pub on_this_server: usize,
}

/// The destinations' reach, or none with no destination (`getReachOf`).
pub fn reach_of(destinations: &[ServerAlertDestination]) -> Option<DestinationReach> {
    if destinations.is_empty() {
        return None;
    }
    let on_this_server = destinations
        .iter()
        .filter(|destination| is_on_this_server(destination))
        .count();
    Some(DestinationReach {
        elsewhere: destinations.len() - on_this_server,
        on_this_server,
    })
}

/// A project on this server (`isOnThisServer`).
pub fn is_on_this_server(destination: &ServerAlertDestination) -> bool {
    destination.kind == DestinationKind::ProjectOnThisServer
}

/// Whether the destination can be told of `subject` (`canCarry`): a project
/// on this server is paged through this server, never told of what stopped it.
pub fn can_carry(destination: &ServerAlertDestination, subject: ServerAlertSubject) -> bool {
    !is_on_this_server(destination) || !subject.is_paged_through_this_server()
}

/// Whether the destination opens incidents its test resolves at once (`opensIncidents`).
pub fn opens_incidents(destination: &ServerAlertDestination) -> bool {
    matches!(
        destination.kind,
        DestinationKind::PagerDuty
            | DestinationKind::Opsgenie
            | DestinationKind::RemoteOneUptime
            | DestinationKind::ProjectOnThisServer
    )
}

// ============================================================================
// What the destinations have open
// ============================================================================

/// What one destination has open of one event (`ServerAlertDestinationOpen`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationOpen {
    /// When it was opened.
    pub opened_at: String,
    /// The OneUptime alert it opened.
    pub alert_id: Option<String>,
    /// It cleared, and the destination did not take that: resolved again on every look.
    pub is_resolve_pending: bool,
}

/// What one destination has open, by event key.
pub type DestinationOpens = BTreeMap<String, DestinationOpen>;

/// What every destination has open, by its id (`ServerAlertDestinationState`).
pub type DestinationState = BTreeMap<String, DestinationOpens>;

/// What the destinations kept have open (`ServerAlertDestinationsUtil.readState`):
/// of a destination removed, nothing.
pub fn read_destination_state(
    value: Option<&Value>,
    destinations: &[ServerAlertDestination],
) -> DestinationState {
    let json = value.and_then(Value::as_object);
    let mut state = DestinationState::new();
    for destination in destinations {
        let Some(opens) = json
            .and_then(|json| json.get(&destination.id))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let mut kept = DestinationOpens::new();
        for (key, open) in opens {
            let open = open.as_object();
            let Some(opened_at) = open
                .and_then(|open| open.get("openedAt"))
                .and_then(Value::as_str)
                .filter(|opened_at| is_time(opened_at))
            else {
                continue;
            };
            kept.insert(
                key.clone(),
                DestinationOpen {
                    opened_at: opened_at.to_string(),
                    alert_id: open
                        .and_then(|open| open.get("alertId"))
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_string),
                    is_resolve_pending: open
                        .and_then(|open| open.get("isResolvePending"))
                        .and_then(Value::as_bool)
                        == Some(true),
                },
            );
        }
        if !kept.is_empty() {
            state.insert(destination.id.clone(), kept);
        }
    }
    state
}

/// What the destinations have open, as `serverAlertState` keeps it.
pub fn destination_state_json(state: &DestinationState) -> Value {
    let mut json = Map::new();
    for (id, opens) in state {
        let mut kept = Map::new();
        for (key, open) in opens {
            let mut entry = Map::new();
            entry.insert("openedAt".to_string(), json!(open.opened_at));
            if let Some(alert_id) = &open.alert_id {
                entry.insert("alertId".to_string(), json!(alert_id));
            }
            if open.is_resolve_pending {
                entry.insert("isResolvePending".to_string(), json!(true));
            }
            kept.insert(key.clone(), Value::Object(entry));
        }
        json.insert(id.clone(), Value::Object(kept));
    }
    Value::Object(json)
}

// ============================================================================
// The events
// ============================================================================

/// What an event says happened (`ServerAlertDestinationEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationEventType {
    /// It opened.
    Opened,
    /// It is still open, a day on.
    Reminder,
    /// It cleared.
    Cleared,
    /// A test from the Outage Notifications card.
    Test,
}

impl DestinationEventType {
    /// Its name, as the events say it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Reminder => "reminder",
            Self::Cleared => "cleared",
            Self::Test => "test",
        }
    }
}

/// One event a destination is told (`ServerAlertDestinationEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationEvent {
    /// What happened.
    pub event: DestinationEventType,
    /// What it is about: a finding's key, `outage:<subject>`, or a test's.
    pub finding_key: String,
    /// How much it asks.
    pub level: InstallationHealthLevel,
    /// Its title.
    pub title: String,
    /// What is wrong.
    pub words: String,
    /// What to do.
    pub fix: String,
    /// The Admin Dashboard page it is seen on.
    pub admin_url: String,
    /// Its guide.
    pub guide_url: Option<String>,
    /// This server's name.
    pub server: String,
    /// When it was told.
    pub at: String,
    /// When what it tells of began.
    pub opened_at: Option<String>,
}

/// Where the events link to (`ServerAlertDestinationLinks`): this server's
/// address, and whether its Enterprise pages are drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationLinks {
    /// `HTTP_PROTOCOL://HOST`.
    pub origin: String,
    /// The Enterprise Edition runs.
    pub is_enterprise_edition: bool,
}

impl DestinationLinks {
    /// This server's links (`ServerAlertLinks.getDestinationLinks`).
    pub fn of(deps: &ExecutorDeps) -> Self {
        Self {
            origin: crate::executors::finding_alerts::server_url(deps, ""),
            is_enterprise_edition: deps.is_enterprise_edition,
        }
    }

    /// A path of this server, as a URL (`ServerAlertLinks.getUrl`).
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    /// OneUptime Health's address.
    pub fn health_url(&self) -> String {
        self.url(HEALTH_OVERVIEW_PATH)
    }

    /// The page a finding's alert opens.
    pub fn finding_url(&self, item: &FindingAlertItem) -> String {
        let id = if item.finding_id.is_empty() {
            &item.finding_key
        } else {
            &item.finding_id
        };
        self.url(&finding_path(
            id,
            item.admin_path.as_deref(),
            self.is_enterprise_edition,
        ))
    }
}

/// Text cut to `max_length` characters, ending with "…" when it was cut (`cut`).
fn cut(text: &str, max_length: usize) -> String {
    if text.chars().count() <= max_length {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max_length.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The events of a message about OneUptime Health's findings, one a
/// finding (`ServerAlertDestinationEvents.fromFindingMessage`).
pub fn from_finding_message(
    message: &FindingAlertMessage,
    server: &str,
    links: &DestinationLinks,
    now: DateTime<Utc>,
) -> Vec<DestinationEvent> {
    let event = match message.change {
        FindingAlertChange::Cleared => DestinationEventType::Cleared,
        FindingAlertChange::StillOpen => DestinationEventType::Reminder,
        FindingAlertChange::Opened => DestinationEventType::Opened,
    };
    message
        .items
        .iter()
        .map(|item| DestinationEvent {
            event,
            finding_key: item.finding_key.clone(),
            level: item.level,
            title: item.title.clone(),
            words: item.sentence.clone(),
            fix: item.fix.clone(),
            admin_url: links.finding_url(item),
            guide_url: item
                .guide_path
                .as_deref()
                .filter(|path| !path.is_empty())
                .map(|path| links.url(path)),
            server: server.to_string(),
            at: iso(now),
            opened_at: [item.since.as_str(), item.opened_at.as_str()]
                .into_iter()
                .find(|at| !at.is_empty())
                .map(str::to_string),
        })
        .collect()
}

/// What an outage of one of the server's own subjects is keyed by at a
/// destination (`getOutageEventKey`).
pub fn outage_event_key(subject: ServerAlertSubject) -> String {
    format!("outage:{}", subject.name())
}

/// The event a message about one of the server's own subjects is
/// (`ServerAlertDestinationEvents.fromSubjectMessage`): opened, a reminder,
/// or cleared, in the message's words.
pub fn from_subject_message(
    message: &SubjectEventMessage<'_>,
    server: &str,
    links: &DestinationLinks,
    now: DateTime<Utc>,
) -> DestinationEvent {
    let event = if message.is_working {
        DestinationEventType::Cleared
    } else if message.is_reminder {
        DestinationEventType::Reminder
    } else {
        DestinationEventType::Opened
    };
    DestinationEvent {
        event,
        finding_key: outage_event_key(message.subject),
        level: InstallationHealthLevel::Fix,
        title: message.title.to_string(),
        words: message.body.to_string(),
        fix: String::new(),
        admin_url: links.health_url(),
        guide_url: None,
        server: server.to_string(),
        at: iso(now),
        opened_at: message.since.map(str::to_string),
    }
}

/// A message about one of the server's own subjects, as a destination is told it.
#[derive(Debug, Clone, Copy)]
pub struct SubjectEventMessage<'a> {
    /// What it is about.
    pub subject: ServerAlertSubject,
    /// It works again.
    pub is_working: bool,
    /// It fails still, a day on.
    pub is_reminder: bool,
    /// Since when master admins were first told it fails.
    pub since: Option<&'a str>,
    /// Its title.
    pub title: &'a str,
    /// Its words.
    pub body: &'a str,
}

/// The event a destination's test sends (`getTestEvent`).
pub fn test_event(server: &str, links: &DestinationLinks, now: DateTime<Utc>) -> DestinationEvent {
    DestinationEvent {
        event: DestinationEventType::Test,
        finding_key: format!("test-{}", now.timestamp_millis()),
        level: InstallationHealthLevel::Warn,
        title: format!("{TEST_TITLE} on {server}"),
        words: TEST_WORDS.to_string(),
        fix: String::new(),
        admin_url: links.health_url(),
        guide_url: None,
        server: server.to_string(),
        at: iso(now),
        opened_at: Some(iso(now)),
    }
}

fn level_name(level: InstallationHealthLevel) -> &'static str {
    match level {
        InstallationHealthLevel::Fix => "fix",
        InstallationHealthLevel::Warn => "warn",
        InstallationHealthLevel::Info => "info",
    }
}

/// What a webhook is posted (`toWebhookPayload`).
pub fn webhook_payload(event: &DestinationEvent) -> Value {
    json!({
        "event": event.event.name(),
        "findingKey": event.finding_key,
        "level": level_name(event.level),
        "title": event.title,
        "words": event.words,
        "fix": event.fix,
        "adminUrl": event.admin_url,
        "guideUrl": event.guide_url,
        "server": event.server,
        "at": event.at,
        "openedAt": event.opened_at,
    })
}

/// The event a webhook's `X-OneUptime-Event` names (`getWebhookEventType`).
pub fn webhook_event_type(event: &DestinationEvent) -> String {
    format!("server-alert.{}", event.event.name())
}

/// What PagerDuty and Opsgenie know an event's incident by (`getDedupKey`).
pub fn dedup_key(event: &DestinationEvent) -> String {
    format!("oneuptime:{}:{}", event.server, event.finding_key)
}

/// Whether the event opens (or keeps open) what it tells of (`isOpening`).
pub fn is_opening(event: &DestinationEvent) -> bool {
    event.event != DestinationEventType::Cleared
}

/// The event's links: OneUptime Health, and its guide.
fn event_links(event: &DestinationEvent) -> Vec<(String, &'static str)> {
    let mut links = vec![(event.admin_url.clone(), "Open in OneUptime Health")];
    if let Some(guide_url) = &event.guide_url {
        links.push((guide_url.clone(), "Read the guide"));
    }
    links
}

/// What PagerDuty's Events API is posted (`toPagerDuty`).
pub fn pagerduty_body(event: &DestinationEvent, routing_key: &str, resolve: bool) -> Value {
    let dedup_key = dedup_key(event);
    if resolve {
        return json!({
            "routing_key": routing_key,
            "event_action": "resolve",
            "dedup_key": dedup_key,
        });
    }
    let severity = if event.event == DestinationEventType::Test {
        "info"
    } else if event.level == InstallationHealthLevel::Fix {
        "critical"
    } else {
        "warning"
    };
    json!({
        "routing_key": routing_key,
        "event_action": "trigger",
        "dedup_key": dedup_key,
        "payload": {
            "summary": cut(&format!("{} ({})", event.title, event.server), PAGERDUTY_SUMMARY_MAX_LENGTH),
            "source": event.server,
            "severity": severity,
            "component": "OneUptime",
            "class": event.finding_key,
            "custom_details": {
                "words": event.words,
                "fix": event.fix,
                "adminUrl": event.admin_url,
                "guideUrl": event.guide_url,
                "openedAt": event.opened_at,
            },
        },
        "client": "OneUptime",
        "client_url": event.admin_url,
        "links": event_links(event)
            .into_iter()
            .map(|(href, text)| json!({"href": href, "text": text}))
            .collect::<Vec<_>>(),
    })
}

/// What Opsgenie knows an event's alert by (`getOpsgenieAlias`).
pub fn opsgenie_alias(event: &DestinationEvent) -> String {
    cut(&dedup_key(event), OPSGENIE_ALIAS_MAX_LENGTH)
}

/// The event in words, with no Markdown (`toPlainDescription`).
fn plain_description(event: &DestinationEvent) -> String {
    let mut lines = vec![event.words.clone()];
    if !event.fix.is_empty() {
        lines.push(format!("What to do: {}", event.fix));
    }
    for (href, text) in event_links(event) {
        lines.push(format!("{text}: {href}"));
    }
    lines.join("\n\n")
}

/// What Opsgenie is posted to open an alert (`toOpsgenieCreate`).
pub fn opsgenie_create(event: &DestinationEvent) -> Value {
    let priority = if event.event == DestinationEventType::Test {
        "P5"
    } else if event.level == InstallationHealthLevel::Fix {
        "P1"
    } else {
        "P3"
    };
    let mut details = Map::new();
    details.insert("findingKey".to_string(), json!(event.finding_key));
    details.insert("adminUrl".to_string(), json!(event.admin_url));
    if let Some(guide_url) = &event.guide_url {
        details.insert("guideUrl".to_string(), json!(guide_url));
    }
    json!({
        "message": cut(&event.title, OPSGENIE_MESSAGE_MAX_LENGTH),
        "alias": opsgenie_alias(event),
        "description": cut(&plain_description(event), OPSGENIE_DESCRIPTION_MAX_LENGTH),
        "priority": priority,
        "source": format!("OneUptime ({})", event.server),
        "entity": event.server,
        "tags": [ONEUPTIME_SERVER_ALERT_LABEL],
        "details": details,
    })
}

/// What Opsgenie is posted to close an alert (`toOpsgenieClose`).
pub fn opsgenie_close(event: &DestinationEvent) -> Value {
    json!({
        "source": format!("OneUptime ({})", event.server),
        "note": if event.event == DestinationEventType::Test {
            "Test over.".to_string()
        } else {
            format!("Cleared: {}", cut(&event.title, OPSGENIE_MESSAGE_MAX_LENGTH))
        },
    })
}

/// The title of the alert a OneUptime project is opened (`toAlertTitle`).
pub fn alert_title(event: &DestinationEvent) -> String {
    cut(
        &format!("{} ({})", event.title, event.server),
        ALERT_TITLE_MAX_LENGTH,
    )
}

/// The event's links as Markdown, apart (`getLinkLine`).
fn link_line(event: &DestinationEvent) -> MarkdownText {
    let links: Vec<MarkdownText> = event_links(event)
        .iter()
        .map(|(href, text)| FeedMarkdown::link(MarkdownArg::Text(text), href))
        .collect();
    let items: Vec<MarkdownArg<'_>> = links.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&items, " · ")
}

/// The description of the alert a OneUptime project is opened (`toAlertDescription`).
pub fn alert_description(event: &DestinationEvent) -> String {
    let mut lines: Vec<MarkdownText> = vec![FeedMarkdown::builder().text(&event.words).build()];
    if !event.fix.is_empty() {
        lines.push(
            FeedMarkdown::builder()
                .lit("**What to do:** ")
                .text(&event.fix)
                .build(),
        );
    }
    lines.push(link_line(event));
    lines
        .iter()
        .map(MarkdownText::as_str)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One chat message of every event (`toChatMarkdown`): the title, each
/// thing in a line, and OneUptime Health's link.
pub fn chat_markdown(title: &str, events: &[DestinationEvent], health_url: &str) -> String {
    let mut lines: Vec<MarkdownText> = vec![FeedMarkdown::builder()
        .lit("**")
        .text(title)
        .lit("**")
        .build()];
    for event in events {
        let thing = if event.fix.is_empty() {
            FeedMarkdown::builder()
                .lit("**")
                .text(&event.title)
                .lit("**: ")
                .text(&event.words)
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("**")
                .text(&event.title)
                .lit("**: ")
                .text(&event.words)
                .lit(" ")
                .text(&event.fix)
                .build()
        };
        if event.guide_url.is_some() || event.admin_url != health_url {
            let links = link_line(event);
            lines.push(
                FeedMarkdown::builder()
                    .markdown(&thing)
                    .lit(" ")
                    .markdown(&links)
                    .build(),
            );
        } else {
            lines.push(thing);
        }
    }
    lines.push(FeedMarkdown::link(
        MarkdownArg::Text("Open OneUptime Health"),
        health_url,
    ));
    lines
        .iter()
        .map(MarkdownText::as_str)
        .collect::<Vec<_>>()
        .join("\n\n")
}

// ============================================================================
// Posting to a destination
// ============================================================================

/// An address as a log keeps it (`WebhookAddressMask.mask`): its scheme,
/// host and port, and "/•••" when anything else was left out - a user and
/// password, a path, a query or a fragment, where a webhook's address
/// carries its secret. Anything else is the mask alone; nothing is nothing.
pub fn mask_address(address: &str) -> String {
    const MASK: &str = "•••";
    let text = address.trim();
    if text.is_empty() {
        return String::new();
    }
    let Some((scheme, rest)) = text.split_once(':') else {
        return MASK.to_string();
    };
    let scheme = scheme.to_ascii_lowercase();
    let default_port: u16 = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return MASK.to_string(),
    };
    // The authority follows any slashes, and ends where the path, the query
    // or the fragment starts.
    let rest = rest.trim_start_matches(['/', '\\']);
    let (authority, tail) = rest.split_at(rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len()));
    let (user_info, host_and_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    let (host, port) = host_and_port.split_once(':').unwrap_or((host_and_port, ""));
    let port = if port.is_empty() {
        Some(default_port)
    } else if port.bytes().all(|b| b.is_ascii_digit()) {
        port.parse::<u16>().ok()
    } else {
        None
    };
    let is_readable_host = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b));
    let (true, Some(port)) = (is_readable_host, port) else {
        return MASK.to_string();
    };
    let host = host.to_ascii_lowercase();
    let origin = if port == default_port {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    };
    let (path, after_path) = tail.split_at(tail.find(['?', '#']).unwrap_or(tail.len()));
    let (before_fragment, fragment) = after_path.split_once('#').unwrap_or((after_path, ""));
    let query = before_fragment.strip_prefix('?').unwrap_or(before_fragment);
    let has_more = !user_info.is_empty()
        || !matches!(path, "" | "/" | "\\")
        || !query.is_empty()
        || !fragment.is_empty();
    if has_more {
        format!("{origin}/{MASK}")
    } else {
        origin
    }
}

/// `text` with the address masked wherever it says it (`WebhookAddressMask.maskIn`).
fn mask_in(text: &str, address: &str) -> String {
    let raw = address.trim();
    if text.is_empty() || raw.is_empty() {
        return text.to_string();
    }
    text.replace(raw, &mask_address(raw))
}

/// What a post came to (`ServerAlertDestinationPostResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct PostResult {
    /// The destination took it: it answered 2xx.
    pub took: bool,
    /// What it answered; 0 when it was not reached.
    pub status_code: u16,
    /// Why it did not take it.
    pub said: Option<String>,
    /// What it answered, as JSON.
    pub data: Option<Value>,
}

impl PostResult {
    fn not_taken(said: &str, url: &str, status_code: u16) -> Self {
        Self {
            took: false,
            status_code,
            said: Some(mask_in(said, url).chars().take(SAID_MAX_LENGTH).collect()),
            data: None,
        }
    }
}

/// What a refused answer says (`HTTPErrorResponse.message`): its `data`,
/// `message` or `error`, as text.
fn answer_message(body: &[u8]) -> String {
    let Ok(Value::Object(json)) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    for key in ["data", "message", "error"] {
        let message = match json.get(key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(Value::Object(nested)) => {
                match nested.get("message").or_else(|| nested.get("error")) {
                    Some(Value::String(text)) if !text.is_empty() => text.clone(),
                    _ => Value::Object(nested.clone()).to_string(),
                }
            }
            Some(Value::Array(list)) => Value::Array(list.clone()).to_string(),
            Some(other) => other.to_string(),
        };
        if !message.is_empty() {
            return message;
        }
    }
    String::new()
}

/// What went wrong with a request, in its own words, without its address.
fn request_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        return format!("timeout of {}ms exceeded", POST_TIMEOUT.as_millis());
    }
    let mut source: Option<&dyn std::error::Error> = std::error::Error::source(err);
    let mut deepest = None;
    while let Some(err) = source {
        deepest = Some(err.to_string());
        source = err.source();
    }
    deepest.unwrap_or_else(|| err.to_string())
}

/// Reads an answer up to [`MAX_RESPONSE_BYTES`].
async fn read_answer(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| request_error(&err))? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(format!(
                "maxContentLength size of {MAX_RESPONSE_BYTES} exceeded"
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Posts to destinations as Node's `ServerAlertDestinationPost` does:
/// the address checked as a webhook's is - a private network only when
/// `ALLOW_PRIVATE_NETWORK_WEBHOOKS` or `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`
/// lets it - and dialed only at the addresses checked; JSON, signed with a
/// secret when there is one; tried again, twice at most, when it was never
/// reached or answered 429 or 5xx.
#[derive(Debug, Clone)]
pub struct DestinationPoster {
    policy: SsrfPolicy,
    retry_delays: [Duration; 2],
}

impl DestinationPoster {
    /// Under `policy`.
    pub fn new(policy: SsrfPolicy) -> Self {
        Self {
            policy,
            retry_delays: POST_RETRY_DELAYS,
        }
    }

    /// Under the webhook settings of `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(ssrf_policy_from_webhook_env(
            env.get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                .as_deref(),
            env.get_non_empty("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST")
                .as_deref(),
        ))
    }

    /// Waits `delays` before trying again, in place of 1s and 2s.
    #[must_use]
    pub fn with_retry_delays(mut self, delays: [Duration; 2]) -> Self {
        self.retry_delays = delays;
        self
    }

    /// The address checked, and the addresses it may be dialed at
    /// (`SafeWebhookRequest.resolveTarget`); or why it may not be.
    async fn resolve_target(&self, raw_url: &str) -> Result<(Url, Vec<IpAddr>), String> {
        let invalid = || {
            format!("{TARGET_LABEL} is not a valid URL. Use the full address, such as https://example.com.")
        };
        let parsed = Url::parse(raw_url.trim()).map_err(|_| invalid())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!("{TARGET_LABEL} must use http or https protocol."));
        }
        let port = parsed.port_or_known_default().unwrap_or(443);
        // What the address says it is, before any name is resolved: an IP
        // typed as it is, or a name that is never anywhere else.
        let (literal_tier, ips) = match parsed.host() {
            None => return Err(format!("{TARGET_LABEL} must include a host.")),
            Some(Host::Ipv4(ip)) => (Some(classify_ip(IpAddr::V4(ip))), vec![IpAddr::V4(ip)]),
            Some(Host::Ipv6(ip)) => (Some(classify_ip(IpAddr::V6(ip))), vec![IpAddr::V6(ip)]),
            Some(Host::Domain(domain)) if is_forbidden_hostname(domain) => {
                (Some(AddressTier::Forbidden), Vec::new())
            }
            Some(Host::Domain(domain))
                if !self.policy.allow_private_networks
                    && !self.policy.allowlist.iter().any(|e| e.matches_host(domain))
                    && is_private_hostname(domain) =>
            {
                (Some(AddressTier::Private), Vec::new())
            }
            Some(Host::Domain(domain)) => {
                let mut ips: Vec<IpAddr> = Vec::new();
                if let Ok(addresses) = tokio::net::lookup_host((domain, port)).await {
                    for address in addresses {
                        if !ips.contains(&address.ip()) {
                            ips.push(address.ip());
                        }
                    }
                }
                (None, ips)
            }
        };
        match self.policy.validate_url_and_ips(parsed.as_str(), &ips) {
            Ok(url) => Ok((url, ips)),
            Err(SsrfError::InvalidUrl(_)) => Err(invalid()),
            Err(SsrfError::DisallowedProtocol(_)) => {
                Err(format!("{TARGET_LABEL} must use http or https protocol."))
            }
            // An address typed as it is says what it is; one a name resolved
            // to says nothing of what DNS answered.
            Err(SsrfError::Blocked(_)) if literal_tier == Some(AddressTier::Private) => {
                Err(format!(
                    "{TARGET_LABEL} points to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
                ))
            }
            Err(SsrfError::Blocked(_)) if literal_tier.is_some() => Err(format!(
                "{TARGET_LABEL} points to a private, loopback, or link-local address and is not allowed."
            )),
            Err(_) => Err(format!("{TARGET_LABEL} could not be reached.")),
        }
    }

    /// Posts `body` to `url` (`ServerAlertDestinationPost.send`).
    pub async fn post(
        &self,
        url: &str,
        body: &Value,
        headers: &[(&'static str, String)],
        secret: Option<&str>,
        event_type: Option<&str>,
    ) -> PostResult {
        let (target, ips) = match self.resolve_target(url).await {
            Ok(target) => target,
            Err(said) => return PostResult::not_taken(&said, url, 0),
        };
        let text = body.to_string();
        let mut header_map = HeaderMap::new();
        header_map.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        header_map.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        let mut named: Vec<(HeaderName, String)> = headers
            .iter()
            .map(|(name, value)| (HeaderName::from_static(name), value.clone()))
            .collect();
        if let Some(event_type) = event_type.filter(|event_type| !event_type.is_empty()) {
            named.push((
                HeaderName::from_static("x-oneuptime-event"),
                event_type.to_string(),
            ));
        }
        if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
            named.push((
                HeaderName::from_static("x-oneuptime-signature"),
                sign_oneuptime_webhook(secret, text.as_bytes()),
            ));
        }
        for (name, value) in named {
            match HeaderValue::from_str(&value) {
                Ok(value) => {
                    header_map.insert(name, value);
                }
                Err(_) => {
                    return PostResult::not_taken(
                        &format!("The {name} header could not be sent."),
                        url,
                        0,
                    )
                }
            }
        }

        let mut builder = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(POST_TIMEOUT);
        if let Some(Host::Domain(domain)) = target.host() {
            builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, ips)));
        }
        let client = match builder.build() {
            Ok(client) => client,
            Err(err) => return PostResult::not_taken(&request_error(&err), url, 0),
        };

        for attempt in 0..=self.retry_delays.len() {
            let backoff = self.retry_delays.get(attempt).copied();
            let response = match client
                .post(target.clone())
                .headers(header_map.clone())
                .body(text.clone())
                .send()
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    // Never reached: tried again. Anything else may have
                    // come after the destination took it.
                    if let (true, Some(backoff)) = (err.is_connect(), backoff) {
                        tokio::time::sleep(backoff).await;
                        continue;
                    }
                    tracing::warn!(
                        "An alert destination at {} could not be reached.",
                        mask_address(url)
                    );
                    return PostResult::not_taken(&request_error(&err), url, 0);
                }
            };
            let status = response.status();
            let status_code = status.as_u16();
            if status.is_success() {
                let data = read_answer(response)
                    .await
                    .ok()
                    .and_then(|body| serde_json::from_slice::<Value>(&body).ok());
                return PostResult {
                    took: true,
                    status_code,
                    said: None,
                    data,
                };
            }
            if status_code == 429 || status.is_server_error() {
                if let Some(backoff) = backoff {
                    let wait = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| parse_retry_after(value, Utc::now(), MAX_RETRY_AFTER))
                        .unwrap_or(backoff);
                    tokio::time::sleep(wait).await;
                    continue;
                }
            }
            tracing::warn!(
                "An alert destination at {} answered {status_code}.",
                mask_address(url)
            );
            let message = read_answer(response)
                .await
                .map(|body| answer_message(&body))
                .unwrap_or_default();
            let said = if message.is_empty() {
                format!("The receiver answered {status_code}.")
            } else {
                format!("The receiver answered {status_code}: {message}")
            };
            return PostResult::not_taken(&said, url, status_code);
        }
        PostResult::not_taken("The receiver did not take it.", url, 0)
    }
}

// ============================================================================
// Sending to a destination
// ============================================================================

/// Whether a destination took something, and what it said when it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    /// It took it.
    pub took: bool,
    /// What it said.
    pub said: Option<String>,
}

impl Taken {
    fn took() -> Self {
        Self {
            took: true,
            said: None,
        }
    }

    fn refused(said: impl Into<String>) -> Self {
        Self {
            took: false,
            said: Some(said.into()),
        }
    }
}

impl From<PostResult> for Taken {
    fn from(posted: PostResult) -> Self {
        Self {
            took: posted.took,
            said: posted.said,
        }
    }
}

/// What a destination's test came to (`ServerAlertDestinationTestResult`):
/// the answer of `POST /global-config/server-alerts/destinations/test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationTestResult {
    /// It took the test.
    pub took: bool,
    /// What it said.
    pub said: Option<String>,
}

impl DestinationTestResult {
    /// As the Admin Dashboard reads it (`parseTestResult`).
    pub fn to_json(&self) -> Value {
        json!({ "took": self.took, "said": self.said })
    }
}

/// One message to one destination (`ServerAlertDestinationDelivery`).
#[derive(Debug, Clone, Copy)]
pub struct DestinationDelivery<'a> {
    /// The destination.
    pub destination: &'a ServerAlertDestination,
    /// Its events.
    pub events: &'a [DestinationEvent],
    /// The message's title, for a chat.
    pub title: &'a str,
    /// OneUptime Health's address.
    pub health_url: &'a str,
    /// What the destination has open.
    pub open: &'a DestinationOpens,
    /// Now.
    pub now: DateTime<Utc>,
}

/// What a message to a destination came to (`ServerAlertDestinationOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationOutcome {
    /// It took it.
    pub took: bool,
    /// What it said when it did not.
    pub said: Option<String>,
    /// What it has open now.
    pub open: DestinationOpens,
}

/// Where PagerDuty and Opsgenie are posted, by region: Node's own
/// addresses, which a test puts its stand-in in place of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationEndpoints {
    /// PagerDuty's Events API, US and EU.
    pub pagerduty: [String; 2],
    /// Opsgenie's Alert API, US and EU.
    pub opsgenie: [String; 2],
}

impl Default for DestinationEndpoints {
    fn default() -> Self {
        Self {
            pagerduty: PAGERDUTY_EVENTS_URLS.map(str::to_string),
            opsgenie: OPSGENIE_ALERTS_URLS.map(str::to_string),
        }
    }
}

/// The alert a OneUptime project was opened, or why it was not (`ServerAlertOpened`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AlertOpened {
    alert_id: Option<String>,
    said: Option<String>,
}

/// An id as the API writes it: text, or an `ObjectID`'s `{ value }`.
fn read_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

/// A list's items, as the API answers it (`readList`).
fn read_list(data: Option<&Value>) -> Vec<&Map<String, Value>> {
    data.and_then(Value::as_object)
        .and_then(|data| data.get("data"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// A path segment as `encodeURIComponent` writes it.
fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// What a failed database read or write says.
fn db_said(err: impl fmt::Display) -> String {
    err.to_string()
}

/// Sends to the destinations (`ServerAlertDestinationSender`): webhooks,
/// PagerDuty, Opsgenie and other OneUptimes through [`DestinationPoster`];
/// Slack and Microsoft Teams through their incoming webhooks; a project on
/// this server through the records' service, its hooks and all.
#[derive(Clone)]
pub struct ServerAlertDestinationSender {
    pool: PgPool,
    service: Arc<PgService>,
    poster: DestinationPoster,
    endpoints: DestinationEndpoints,
    slack: SlackClient,
    teams: MicrosoftTeamsClient,
}

impl fmt::Debug for ServerAlertDestinationSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerAlertDestinationSender")
            .field("poster", &self.poster)
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl ServerAlertDestinationSender {
    /// Through the server's own settings.
    pub fn new(deps: &ExecutorDeps) -> Self {
        let cloud =
            MicrosoftTeamsCloud::parse(deps.env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
                .unwrap_or(MicrosoftTeamsCloud::Commercial);
        Self {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            poster: DestinationPoster::from_env(&deps.env),
            endpoints: DestinationEndpoints::default(),
            slack: SlackClient::new("https://slack.com/api", true),
            teams: MicrosoftTeamsClient::new(cloud, true),
        }
    }

    /// Posts through `poster`.
    #[must_use]
    pub fn with_poster(mut self, poster: DestinationPoster) -> Self {
        self.poster = poster;
        self
    }

    /// Posts PagerDuty's and Opsgenie's events to `endpoints`.
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: DestinationEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Posts to Slack and Microsoft Teams wherever their address says, not
    /// only on their own hosts: for a test's stand-in.
    #[must_use]
    pub fn with_chat_hosts_unchecked(mut self) -> Self {
        let mut slack = SlackClient::new("https://slack.com/api", false);
        slack.retry_max_attempts = 0;
        let mut teams = MicrosoftTeamsClient::new(self.teams.cloud, false);
        teams.retry_max_attempts = 0;
        self.slack = slack;
        self.teams = teams;
        self
    }

    /// One message to one destination (`ServerAlertDestinationSender.send`):
    /// a chat is posted one message of every event; anything else is sent
    /// each event, and took it when it took every one.
    pub async fn send(&self, delivery: DestinationDelivery<'_>) -> DestinationOutcome {
        let mut open = delivery.open.clone();
        if matches!(
            delivery.destination.kind,
            DestinationKind::Slack | DestinationKind::MicrosoftTeams
        ) {
            let taken = self
                .send_chat(
                    delivery.destination,
                    &chat_markdown(delivery.title, delivery.events, delivery.health_url),
                )
                .await;
            return DestinationOutcome {
                took: taken.took,
                said: taken.said,
                open,
            };
        }
        let mut took = true;
        let mut said: Option<String> = None;
        for event in delivery.events {
            let taken = self
                .send_event(delivery.destination, event, &mut open, delivery.now)
                .await;
            if !taken.took {
                took = false;
                said = said.or(taken.said);
            }
        }
        DestinationOutcome { took, said, open }
    }

    /// What the destination did not take when it cleared, resolved again
    /// (`ServerAlertDestinationSender.resolvePending`): what it has open now.
    pub async fn resolve_pending(
        &self,
        destination: &ServerAlertDestination,
        open: &DestinationOpens,
        server: &str,
        health_url: &str,
        now: DateTime<Utc>,
    ) -> DestinationOpens {
        let mut open = open.clone();
        let pending: Vec<(String, String)> = open
            .iter()
            .filter(|(_, one)| one.is_resolve_pending)
            .map(|(key, one)| (key.clone(), one.opened_at.clone()))
            .collect();
        for (key, opened_at) in pending {
            let event = DestinationEvent {
                event: DestinationEventType::Cleared,
                finding_key: key.clone(),
                level: InstallationHealthLevel::Fix,
                title: key,
                words: String::new(),
                fix: String::new(),
                admin_url: health_url.to_string(),
                guide_url: None,
                server: server.to_string(),
                at: iso(now),
                opened_at: Some(opened_at),
            };
            self.send_event(destination, &event, &mut open, now).await;
        }
        open
    }

    /// A test of the destination (`ServerAlertDestinationSender.sendTest`):
    /// what opens an incident is resolved at once.
    pub async fn send_test(
        &self,
        destination: &ServerAlertDestination,
        server: &str,
        links: &DestinationLinks,
        now: DateTime<Utc>,
    ) -> DestinationTestResult {
        let event = test_event(server, links, now);
        let health_url = links.health_url();
        let outcome = self
            .send(DestinationDelivery {
                destination,
                events: std::slice::from_ref(&event),
                title: &event.title,
                health_url: &health_url,
                open: &DestinationOpens::new(),
                now,
            })
            .await;
        if outcome.took && opens_incidents(destination) {
            let cleared = DestinationEvent {
                event: DestinationEventType::Cleared,
                ..event.clone()
            };
            let mut open = outcome.open.clone();
            let resolved = self.send_event(destination, &cleared, &mut open, now).await;
            if !resolved.took {
                return DestinationTestResult {
                    took: true,
                    said: Some(format!(
                        "The test was opened, but could not be resolved: {}",
                        resolved.said.as_deref().unwrap_or(NO_REASON)
                    )),
                };
            }
        }
        DestinationTestResult {
            took: outcome.took,
            said: if outcome.took { None } else { outcome.said },
        }
    }

    /// One chat message through a channel's incoming webhook (`sendChat`).
    async fn send_chat(&self, destination: &ServerAlertDestination, markdown: &str) -> Taken {
        let taken = self.post_chat(destination, markdown).await;
        // A channel's address is its credential: never said back.
        Taken {
            took: taken.took,
            said: taken.said.map(|said| mask_in(&said, &destination.url)),
        }
    }

    async fn post_chat(&self, destination: &ServerAlertDestination, markdown: &str) -> Taken {
        let answered = |code: u16, body: &str| {
            let message = answer_message(body.as_bytes());
            if message.is_empty() {
                Taken::refused(format!("The receiver answered {code}."))
            } else {
                Taken::refused(message)
            }
        };
        if destination.kind == DestinationKind::Slack {
            return match self
                .slack
                .send_incoming_webhook(&destination.url, &markdown_to_slack_mrkdwn(markdown), None)
                .await
            {
                Ok(()) => Taken::took(),
                Err(SlackError::Validation(_)) => Taken::refused(
                    "Slack Webhook URL must start with https://hooks.slack.com/services/",
                ),
                Err(SlackError::Api { code, message }) => answered(
                    code.trim_start_matches("HTTP ").parse().unwrap_or(0),
                    &message,
                ),
                Err(SlackError::Transport(said)) => Taken::refused(said),
            };
        }
        match self
            .teams
            .send_incoming_webhook(&destination.url, "", markdown)
            .await
        {
            Ok(()) => Taken::took(),
            Err(TeamsError::UntrustedWebhookUrl(_)) => Taken::refused(format!(
                "Microsoft Teams Webhook URL must be an https URL on {}.",
                TEAMS_WEBHOOK_DOMAINS.join(" or ")
            )),
            Err(TeamsError::Api {
                status_code,
                message,
                ..
            }) => answered(status_code, &message),
            Err(err) => Taken::refused(err.to_string()),
        }
    }

    /// One event to a destination that is told event by event (`sendEvent`),
    /// keeping what it has open in `open`.
    async fn send_event(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
        open: &mut DestinationOpens,
        now: DateTime<Utc>,
    ) -> Taken {
        let opening = is_opening(event);
        let key = event.finding_key.clone();
        match destination.kind {
            DestinationKind::Webhook => self
                .poster
                .post(
                    &destination.url,
                    &webhook_payload(event),
                    &[],
                    Some(&destination.secret),
                    Some(&webhook_event_type(event)),
                )
                .await
                .into(),
            DestinationKind::PagerDuty => {
                let posted: Taken = self
                    .poster
                    .post(
                        &self.endpoints.pagerduty[destination.region.index()],
                        &pagerduty_body(event, &destination.key, !opening),
                        &[],
                        None,
                        None,
                    )
                    .await
                    .into();
                keep_open(open, &key, opening, posted.took, now);
                posted
            }
            DestinationKind::Opsgenie => {
                let alerts_url = &self.endpoints.opsgenie[destination.region.index()];
                let (url, body) = if opening {
                    (alerts_url.clone(), opsgenie_create(event))
                } else {
                    (
                        format!(
                            "{alerts_url}/{}/close?identifierType=alias",
                            encode_uri_component(&opsgenie_alias(event))
                        ),
                        opsgenie_close(event),
                    )
                };
                let posted: Taken = self
                    .poster
                    .post(
                        &url,
                        &body,
                        &[("authorization", format!("GenieKey {}", destination.key))],
                        None,
                        None,
                    )
                    .await
                    .into();
                keep_open(open, &key, opening, posted.took, now);
                posted
            }
            DestinationKind::RemoteOneUptime | DestinationKind::ProjectOnThisServer => {
                let opened = open.get(&key).cloned();
                if opening {
                    if let Some(alert_id) = opened.as_ref().and_then(|one| one.alert_id.clone()) {
                        open.insert(
                            key,
                            DestinationOpen {
                                opened_at: opened
                                    .map(|one| one.opened_at)
                                    .unwrap_or_else(|| iso(now)),
                                alert_id: Some(alert_id),
                                is_resolve_pending: false,
                            },
                        );
                        return Taken::took();
                    }
                    let result = self.open_alert(destination, event).await;
                    if let Some(alert_id) = &result.alert_id {
                        open.insert(
                            key,
                            DestinationOpen {
                                opened_at: iso(now),
                                alert_id: Some(alert_id.clone()),
                                is_resolve_pending: false,
                            },
                        );
                    }
                    return Taken {
                        took: result.alert_id.is_some(),
                        said: result.said,
                    };
                }
                let Some((opened, alert_id)) =
                    opened.and_then(|one| one.alert_id.clone().map(|id| (one, id)))
                else {
                    open.remove(&key);
                    return Taken::took();
                };
                let resolved = self.resolve_alert(destination, &alert_id).await;
                if resolved.took {
                    open.remove(&key);
                } else {
                    open.insert(
                        key,
                        DestinationOpen {
                            is_resolve_pending: true,
                            ..opened
                        },
                    );
                }
                resolved
            }
            DestinationKind::Slack | DestinationKind::MicrosoftTeams => Taken {
                took: false,
                said: None,
            },
        }
    }

    /// Opens an alert in the destination's OneUptime project.
    async fn open_alert(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
    ) -> AlertOpened {
        if destination.kind == DestinationKind::RemoteOneUptime {
            return self.open_remote_alert(destination, event).await;
        }
        match self.open_alert_on_this_server(destination, event).await {
            Ok(opened) => opened,
            Err(said) => AlertOpened {
                alert_id: None,
                said: Some(said),
            },
        }
    }

    /// Resolves an alert of the destination's OneUptime project.
    async fn resolve_alert(&self, destination: &ServerAlertDestination, alert_id: &str) -> Taken {
        if destination.kind == DestinationKind::RemoteOneUptime {
            return self.resolve_remote_alert(destination, alert_id).await;
        }
        match self.resolve_alert_on_this_server(alert_id).await {
            Ok(taken) => taken,
            Err(said) => Taken::refused(said),
        }
    }

    /// An alert in a project on this server, at the project's first
    /// severity, labelled and paging the policy chosen
    /// (`ProjectOnThisServerTarget.open`): created as OneUptime creates
    /// one, so its hooks page and notify as they do for any alert.
    async fn open_alert_on_this_server(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
    ) -> Result<AlertOpened, String> {
        let project_id = Uuid::parse_str(&destination.project_id)
            .map_err(|_| "The project to open the alert in is not an ID.".to_string())?;
        let severity: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        let Some(severity) = severity else {
            return Ok(AlertOpened {
                alert_id: None,
                said: Some("The project has no alert severity to open the alert at.".to_string()),
            });
        };
        let mut data: PgRow = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("title".to_string(), json!(alert_title(event)));
        data.insert("description".to_string(), json!(alert_description(event)));
        data.insert("alertSeverityId".to_string(), json!(severity.to_string()));
        data.insert("isCreatedAutomatically".to_string(), json!(true));
        if let Some(label) = self.label_on_this_server(project_id).await {
            data.insert("labels".to_string(), json!([{ "_id": label.to_string() }]));
        }
        if let Ok(policy) = Uuid::parse_str(&destination.on_call_policy_id) {
            data.insert(
                "onCallDutyPolicies".to_string(),
                json!([{ "_id": policy.to_string() }]),
            );
        }
        let created = self
            .service
            .create_with(
                table("Alert")?,
                CreateBy::new(data, InteractionProps::root()),
            )
            .await
            .map_err(db_said)?;
        Ok(AlertOpened {
            alert_id: read_id(created.record.get("_id")),
            said: None,
        })
    }

    /// The project's `oneuptime-server` label, made when it has none (`getLabel`).
    async fn label_on_this_server(&self, project_id: Uuid) -> Option<Uuid> {
        let found: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Label"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(ONEUPTIME_SERVER_ALERT_LABEL)
        .fetch_optional(&self.pool)
        .await;
        if let Ok(Some(found)) = found {
            return Some(found);
        }
        let mut data: PgRow = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("name".to_string(), json!(ONEUPTIME_SERVER_ALERT_LABEL));
        data.insert(
            "color".to_string(),
            json!(ONEUPTIME_SERVER_ALERT_LABEL_COLOR),
        );
        data.insert(
            "description".to_string(),
            json!("Alerts OneUptime opens about the server it runs on (Outage Notifications)."),
        );
        let created = self
            .service
            .create_with(
                table("Label").ok()?,
                CreateBy::new(data, InteractionProps::root()),
            )
            .await
            .ok()?;
        read_id(created.record.get("_id")).and_then(|id| Uuid::parse_str(&id).ok())
    }

    /// The alert resolved, by a state timeline entry of the project's
    /// resolved state (`ProjectOnThisServerTarget.resolve`); an alert that is
    /// gone, or resolved already, is taken.
    async fn resolve_alert_on_this_server(&self, alert_id: &str) -> Result<Taken, String> {
        let alert_id = Uuid::parse_str(alert_id)
            .map_err(|_| "The alert to resolve is not an ID.".to_string())?;
        let project_id: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "projectId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        let Some(project_id) = project_id.flatten() else {
            return Ok(Taken::took());
        };
        let resolved: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertState"
               WHERE "projectId" = $1 AND "isResolvedState" = TRUE AND "deletedAt" IS NULL
               ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        let Some(resolved) = resolved else {
            return Ok(Taken::refused(
                "Resolved Alert State not found for this project",
            ));
        };
        let last: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "alertStateId" FROM "AlertStateTimeline"
               WHERE "alertId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        if last.flatten() == Some(resolved) {
            return Ok(Taken::took());
        }
        let mut data: PgRow = Map::new();
        data.insert("alertId".to_string(), json!(alert_id.to_string()));
        data.insert("alertStateId".to_string(), json!(resolved.to_string()));
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("isOwnerNotified".to_string(), json!(false));
        match self
            .service
            .create_with(
                table("AlertStateTimeline")?,
                CreateBy::new(data, InteractionProps::root()),
            )
            .await
        {
            Ok(_) => Ok(Taken::took()),
            Err(DbError::BadData(message)) if message == SAME_STATE => Ok(Taken::took()),
            Err(err) => Ok(Taken::refused(db_said(err))),
        }
    }

    /// A call to the other OneUptime's API, with its project API key.
    async fn call_remote(
        &self,
        destination: &ServerAlertDestination,
        route: &str,
        body: &Value,
    ) -> PostResult {
        self.poster
            .post(
                &format!("{}/api{route}", destination.url.trim_end_matches('/')),
                body,
                &[("apikey", destination.key.clone())],
                None,
                None,
            )
            .await
    }

    /// An alert in a project on another OneUptime (`RemoteOneUptimeTarget.open`).
    async fn open_remote_alert(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
    ) -> AlertOpened {
        let severities = self
            .call_remote(
                destination,
                "/alert-severity/get-list",
                &json!({
                    "query": {},
                    "select": {"_id": true, "order": true},
                    "sort": {"order": "ASC"},
                    "limit": 1,
                    "skip": 0,
                }),
            )
            .await;
        if !severities.took {
            return AlertOpened {
                alert_id: None,
                said: severities.said,
            };
        }
        let Some(severity_id) = read_list(severities.data.as_ref())
            .first()
            .and_then(|severity| read_id(severity.get("_id")))
        else {
            return AlertOpened {
                alert_id: None,
                said: Some("The project has no alert severity to open the alert at.".to_string()),
            };
        };
        let label_id = self.remote_label_id(destination).await;
        let mut data = Map::new();
        data.insert("title".to_string(), json!(alert_title(event)));
        data.insert("description".to_string(), json!(alert_description(event)));
        data.insert("alertSeverityId".to_string(), json!(severity_id));
        if let Some(label_id) = label_id {
            data.insert("labels".to_string(), json!([{ "_id": label_id }]));
        }
        if !destination.on_call_policy_id.is_empty() {
            data.insert(
                "onCallDutyPolicies".to_string(),
                json!([{ "_id": destination.on_call_policy_id }]),
            );
        }
        let created = self
            .call_remote(destination, "/alert", &json!({ "data": data }))
            .await;
        if !created.took {
            return AlertOpened {
                alert_id: None,
                said: created.said,
            };
        }
        match read_id(created.data.as_ref().and_then(|data| data.get("_id"))) {
            Some(alert_id) => AlertOpened {
                alert_id: Some(alert_id),
                said: None,
            },
            None => AlertOpened {
                alert_id: None,
                said: Some("The OneUptime did not say which alert it opened.".to_string()),
            },
        }
    }

    /// The other OneUptime's `oneuptime-server` label, made when it has none.
    async fn remote_label_id(&self, destination: &ServerAlertDestination) -> Option<String> {
        let found = self
            .call_remote(
                destination,
                "/label/get-list",
                &json!({
                    "query": {"name": ONEUPTIME_SERVER_ALERT_LABEL},
                    "select": {"_id": true},
                    "limit": 1,
                    "skip": 0,
                }),
            )
            .await;
        if found.took {
            if let Some(id) = read_list(found.data.as_ref())
                .first()
                .and_then(|label| read_id(label.get("_id")))
            {
                return Some(id);
            }
        }
        let created = self
            .call_remote(
                destination,
                "/label",
                &json!({
                    "data": {
                        "name": ONEUPTIME_SERVER_ALERT_LABEL,
                        "color": ONEUPTIME_SERVER_ALERT_LABEL_COLOR,
                        "description": "Alerts OneUptime opens about a server it runs on (Outage Notifications).",
                    },
                }),
            )
            .await;
        if !created.took {
            return None;
        }
        read_id(created.data.as_ref().and_then(|data| data.get("_id")))
    }

    /// An alert of another OneUptime resolved (`RemoteOneUptimeTarget.resolve`).
    async fn resolve_remote_alert(
        &self,
        destination: &ServerAlertDestination,
        alert_id: &str,
    ) -> Taken {
        let states = self
            .call_remote(
                destination,
                "/alert-state/get-list",
                &json!({
                    "query": {"isResolvedState": true},
                    "select": {"_id": true, "order": true},
                    "sort": {"order": "ASC"},
                    "limit": 1,
                    "skip": 0,
                }),
            )
            .await;
        if !states.took {
            return Taken {
                took: false,
                said: states.said,
            };
        }
        let Some(state_id) = read_list(states.data.as_ref())
            .first()
            .and_then(|state| read_id(state.get("_id")))
        else {
            return Taken::refused("The project has no resolved alert state.");
        };
        self.call_remote(
            destination,
            "/alert-state-timeline",
            &json!({ "data": { "alertId": alert_id, "alertStateId": state_id } }),
        )
        .await
        .into()
    }
}

/// What PagerDuty or Opsgenie has open, once an event was posted (`keepOpen`).
fn keep_open(
    open: &mut DestinationOpens,
    key: &str,
    is_opening: bool,
    took: bool,
    now: DateTime<Utc>,
) {
    let opened = open.get(key).cloned();
    if is_opening {
        if took {
            open.insert(
                key.to_string(),
                DestinationOpen {
                    opened_at: opened.map(|one| one.opened_at).unwrap_or_else(|| iso(now)),
                    alert_id: None,
                    is_resolve_pending: false,
                },
            );
        }
        return;
    }
    if took {
        open.remove(key);
    } else if let Some(opened) = opened {
        open.insert(
            key.to_string(),
            DestinationOpen {
                is_resolve_pending: true,
                ..opened
            },
        );
    }
}

// ============================================================================
// Telling the destinations
// ============================================================================

/// The destinations, as `ServerAlerts:TellMasterAdmins` tells them
/// (`TellDestinations`): what each has open, read from what was kept, and
/// kept again once it changed.
#[derive(Debug)]
pub struct TellDestinations<'a> {
    destinations: Vec<ServerAlertDestination>,
    sender: &'a ServerAlertDestinationSender,
    server: String,
    links: DestinationLinks,
    now: DateTime<Utc>,
    stored: Value,
    state: DestinationState,
}

impl<'a> TellDestinations<'a> {
    /// The destinations, and what `stored` says they have open.
    pub fn new(
        destinations: Vec<ServerAlertDestination>,
        stored: Option<&Value>,
        sender: &'a ServerAlertDestinationSender,
        server: &str,
        links: DestinationLinks,
        now: DateTime<Utc>,
    ) -> Self {
        let state = read_destination_state(stored, &destinations);
        Self {
            destinations,
            sender,
            server: server.to_string(),
            links,
            now,
            stored: stored.cloned().unwrap_or_else(|| json!({})),
            state,
        }
    }

    /// What they have open changed from what was kept.
    pub fn has_state_changed(&self) -> bool {
        destination_state_json(&self.state) != self.stored
    }

    /// Any has anything open.
    pub fn has_open(&self) -> bool {
        !self.state.is_empty()
    }

    /// What they have open, to keep.
    pub fn to_json(&self) -> Value {
        destination_state_json(&self.state)
    }

    /// What they have open.
    pub fn state(&self) -> &DestinationState {
        &self.state
    }

    /// What a destination did not take when it cleared, resolved again
    /// (`TellDestinations.resolvePending`).
    pub async fn resolve_pending(&mut self) {
        let health_url = self.links.health_url();
        for destination in &self.destinations {
            let Some(open) = self.state.get(&destination.id) else {
                continue;
            };
            if !open.values().any(|one| one.is_resolve_pending) {
                continue;
            }
            let open = self
                .sender
                .resolve_pending(destination, open, &self.server, &health_url, self.now)
                .await;
            keep(&mut self.state, &destination.id, open);
        }
    }

    /// A message about OneUptime Health's findings (`TellDestinations.tellFindings`):
    /// whether any destination took it.
    pub async fn tell_findings(&mut self, message: &FindingAlertMessage, title: &str) -> bool {
        let events = from_finding_message(message, &self.server, &self.links, self.now);
        self.tell(ServerAlertSubject::HealthFindings, title, &events)
            .await
    }

    /// A message about one of the server's own subjects
    /// (`TellDestinations.tellSubject`): whether any destination took it.
    pub async fn tell_subject(&mut self, message: &SubjectEventMessage<'_>) -> bool {
        let event = from_subject_message(message, &self.server, &self.links, self.now);
        self.tell(message.subject, message.title, std::slice::from_ref(&event))
            .await
    }

    async fn tell(
        &mut self,
        subject: ServerAlertSubject,
        title: &str,
        events: &[DestinationEvent],
    ) -> bool {
        let health_url = self.links.health_url();
        let mut took = false;
        for destination in &self.destinations {
            if !can_carry(destination, subject) {
                continue;
            }
            let open = self.state.get(&destination.id).cloned().unwrap_or_default();
            let outcome = self
                .sender
                .send(DestinationDelivery {
                    destination,
                    events,
                    title,
                    health_url: &health_url,
                    open: &open,
                    now: self.now,
                })
                .await;
            keep(&mut self.state, &destination.id, outcome.open);
            if outcome.took {
                took = true;
            } else {
                tracing::warn!(
                    "The alert destination {} did not take a message about {}: {}",
                    destination.name,
                    subject.name(),
                    outcome.said.as_deref().unwrap_or(NO_REASON)
                );
            }
        }
        took
    }
}

/// What a destination has open kept; nothing kept of one with nothing open.
fn keep(state: &mut DestinationState, id: &str, open: DestinationOpens) {
    if open.is_empty() {
        state.remove(id);
    } else {
        state.insert(id.to_string(), open);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn links() -> DestinationLinks {
        DestinationLinks {
            origin: "https://status.example.com".to_string(),
            is_enterprise_edition: false,
        }
    }

    #[test]
    fn destinations_are_read_one_by_one_each_id_once_and_ten_at_most() {
        let mut list = vec![
            json!({"id": "a", "kind": "webhook", "name": " Ops ", "url": " https://hooks.example.com/x ", "secret": "s", "addedAt": "2026-12-01T00:00:00.000Z"}),
            json!({"id": "a", "kind": "slack", "name": "Again", "url": "https://hooks.slack.com/services/T/B/C"}),
            json!({"id": "b", "kind": "nothing", "name": "Unknown"}),
            json!({"kind": "webhook", "name": "No id"}),
            json!({"id": "c", "kind": "remoteOneUptime", "name": "Other", "url": "https://oneuptime.example.com///", "key": "k", "onCallPolicyId": "p", "addedAt": "yesterday"}),
            json!({"id": "d", "kind": "pagerDuty", "name": "PD", "key": "k", "region": "eu"}),
        ];
        for index in 0..10 {
            list.push(json!({"id": format!("more-{index}"), "kind": "opsgenie", "name": "More", "key": "k"}));
        }
        let read = read_destinations(Some(&Value::Array(list)));
        assert_eq!(read.len(), MAX_SERVER_ALERT_DESTINATIONS);
        let ids: Vec<&str> = read.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(&ids[..4], &["a", "c", "d", "more-0"]);
        let webhook = &read[0];
        assert_eq!(webhook.kind, DestinationKind::Webhook);
        assert_eq!(webhook.name, "Ops");
        assert_eq!(webhook.url, "https://hooks.example.com/x");
        assert_eq!(webhook.added_at, "2026-12-01T00:00:00.000Z");
        let remote = &read[1];
        assert_eq!(remote.url, "https://oneuptime.example.com");
        assert_eq!(remote.on_call_policy_id, "p");
        assert_eq!(remote.added_at, "");
        assert_eq!(read[2].region, DestinationRegion::Eu);
        assert_eq!(read[3].region, DestinationRegion::Us);
        // Kept as text too, and nothing that is not a list.
        let text = Value::String(r#"[{"id":"x","kind":"slack","name":"S","url":"u"}]"#.into());
        assert_eq!(read_destinations(Some(&text)).len(), 1);
        assert!(read_destinations(Some(&json!({"id": "x"}))).is_empty());
        assert!(read_destinations(Some(&Value::String("not json".into()))).is_empty());
    }

    #[test]
    fn a_project_on_this_server_is_never_told_of_what_pages_through_this_server() {
        let read = read_destinations(Some(&json!([
            {"id": "a", "kind": "projectOnThisServer", "name": "Here", "projectId": "p"},
            {"id": "b", "kind": "webhook", "name": "Hook", "url": "https://x.example.com"},
        ])));
        assert_eq!(
            reach_of(&read),
            Some(DestinationReach {
                elsewhere: 1,
                on_this_server: 1
            })
        );
        assert_eq!(reach_of(&[]), None);
        assert!(can_carry(&read[0], ServerAlertSubject::HealthFindings));
        assert!(!can_carry(&read[0], ServerAlertSubject::Email));
        assert!(can_carry(&read[1], ServerAlertSubject::Email));
        assert!(opens_incidents(&read[0]));
        assert!(!opens_incidents(&read[1]));
    }

    #[test]
    fn what_the_destinations_have_open_is_read_for_the_destinations_kept() {
        let destinations = read_destinations(Some(&json!([
            {"id": "a", "kind": "pagerDuty", "name": "PD", "key": "k"},
        ])));
        let stored = json!({
            "a": {
                "self-heartbeat": {"openedAt": "2026-12-01T00:00:00.000Z", "alertId": "", "isResolvePending": true},
                "no-time": {"openedAt": "never"},
                "outage:email": {"openedAt": "2026-12-01T00:00:00.000Z", "alertId": "alert-1", "isResolvePending": false},
            },
            "removed": {"x": {"openedAt": "2026-12-01T00:00:00.000Z"}},
        });
        let state = read_destination_state(Some(&stored), &destinations);
        assert_eq!(
            destination_state_json(&state),
            json!({
                "a": {
                    "self-heartbeat": {"openedAt": "2026-12-01T00:00:00.000Z", "isResolvePending": true},
                    "outage:email": {"openedAt": "2026-12-01T00:00:00.000Z", "alertId": "alert-1"},
                },
            })
        );
    }

    #[test]
    fn a_test_event_is_posted_to_pagerduty_and_opsgenie_in_their_words() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let event = test_event("status.example.com", &links(), now);
        assert_eq!(
            event.finding_key,
            format!("test-{}", now.timestamp_millis())
        );
        assert_eq!(
            webhook_payload(&event),
            json!({
                "event": "test",
                "findingKey": event.finding_key,
                "level": "warn",
                "title": "Test of an alert destination on status.example.com",
                "words": TEST_WORDS,
                "fix": "",
                "adminUrl": "https://status.example.com/admin/health",
                "guideUrl": null,
                "server": "status.example.com",
                "at": "2026-12-16T10:00:00.000Z",
                "openedAt": "2026-12-16T10:00:00.000Z",
            })
        );
        assert_eq!(webhook_event_type(&event), "server-alert.test");
        let trigger = pagerduty_body(&event, "routing-key", false);
        assert_eq!(trigger["event_action"], "trigger");
        assert_eq!(
            trigger["dedup_key"],
            format!("oneuptime:status.example.com:{}", event.finding_key)
        );
        assert_eq!(trigger["payload"]["severity"], "info");
        assert_eq!(
            trigger["payload"]["summary"],
            "Test of an alert destination on status.example.com (status.example.com)"
        );
        assert_eq!(
            trigger["links"],
            json!([{"href": "https://status.example.com/admin/health", "text": "Open in OneUptime Health"}])
        );
        assert_eq!(
            pagerduty_body(&event, "routing-key", true),
            json!({"routing_key": "routing-key", "event_action": "resolve", "dedup_key": trigger["dedup_key"]})
        );
        let create = opsgenie_create(&event);
        assert_eq!(create["priority"], "P5");
        assert_eq!(create["tags"], json!(["oneuptime-server"]));
        assert_eq!(
            create["description"],
            format!(
                "{TEST_WORDS}\n\nOpen in OneUptime Health: https://status.example.com/admin/health"
            )
        );
        assert_eq!(
            opsgenie_close(&event),
            json!({"source": "OneUptime (status.example.com)", "note": "Test over."})
        );
        Ok(())
    }

    #[test]
    fn long_titles_are_cut_with_an_ellipsis() {
        assert_eq!(cut("abcdef", 6), "abcdef");
        assert_eq!(cut("abcdefg", 6), "abcde…");
        assert_eq!(
            encode_uri_component("oneuptime:a b/c"),
            "oneuptime%3Aa%20b%2Fc"
        );
    }

    #[test]
    fn a_chat_is_one_message_of_every_event_with_its_links() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let event = DestinationEvent {
            event: DestinationEventType::Opened,
            finding_key: "tls".to_string(),
            level: InstallationHealthLevel::Fix,
            title: "TLS *certificate*".to_string(),
            words: "It expires [soon].".to_string(),
            fix: "Renew it.".to_string(),
            admin_url: "https://status.example.com/admin/settings/tls".to_string(),
            guide_url: Some("https://status.example.com/docs/tls".to_string()),
            server: "status.example.com".to_string(),
            at: iso(now),
            opened_at: None,
        };
        let markdown = chat_markdown(
            "To fix on status.example.com: TLS",
            std::slice::from_ref(&event),
            "https://status.example.com/admin/health",
        );
        let lines: Vec<&str> = markdown.split("\n\n").collect();
        assert_eq!(lines.len(), 3, "{markdown}");
        assert!(lines[0].starts_with("**To fix on status"), "{markdown}");
        assert!(lines[1].contains(r"TLS \*certificate\*"), "{markdown}");
        assert!(lines[1].contains("[Open in OneUptime Health](https://status.example.com/admin/settings/tls) · [Read the guide](https://status.example.com/docs/tls)"), "{markdown}");
        assert_eq!(
            lines[2],
            "[Open OneUptime Health](https://status.example.com/admin/health)"
        );
        let description = alert_description(&event);
        assert!(
            description.contains("**What to do:** Renew it."),
            "{description}"
        );
        Ok(())
    }

    #[test]
    fn an_address_is_masked_to_its_origin() {
        assert_eq!(mask_address(""), "");
        assert_eq!(
            mask_address("https://hooks.example.com"),
            "https://hooks.example.com"
        );
        assert_eq!(
            mask_address("https://hooks.example.com/secret?x=1"),
            "https://hooks.example.com/•••"
        );
        assert_eq!(mask_address("ftp://x"), "•••");
        assert_eq!(
            mask_in(
                "Could not reach https://hooks.example.com/secret now",
                "https://hooks.example.com/secret"
            ),
            "Could not reach https://hooks.example.com/••• now"
        );
    }

    #[test]
    fn what_pagerduty_has_open_is_kept_until_it_takes_the_resolve() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let mut open = DestinationOpens::new();
        keep_open(&mut open, "k", true, false, now);
        assert!(open.is_empty());
        keep_open(&mut open, "k", true, true, now);
        assert_eq!(open["k"].opened_at, "2026-12-16T10:00:00.000Z");
        keep_open(&mut open, "k", false, false, now);
        assert!(open["k"].is_resolve_pending);
        keep_open(&mut open, "k", false, true, now);
        assert!(open.is_empty());
        Ok(())
    }

    #[test]
    fn a_refused_answer_says_what_its_body_says() {
        assert_eq!(answer_message(br#"{"message":"Bad key"}"#), "Bad key");
        assert_eq!(answer_message(br#"{"error":{"message":"Nope"}}"#), "Nope");
        assert_eq!(answer_message(br#"{"data":{"x":1}}"#), r#"{"x":1}"#);
        assert_eq!(answer_message(b"no_service"), "");
    }
}
