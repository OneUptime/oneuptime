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

mod delivery;
mod events;
#[cfg(test)]
mod tests;

pub use delivery::*;
pub use events::*;

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use chrono::DateTime;
use ou_config::EnvSource;
use ou_notifications::webhook_address::mask_webhook_address;
use serde_json::{json, Map, Value};

use crate::executors::finding_alerts::ServerAlertSubject;

/// The key `serverAlertState` keeps what the destinations have open under
/// (`SERVER_ALERT_DESTINATIONS_STATE_KEY`).
pub const SERVER_ALERT_DESTINATIONS_STATE_KEY: &str = "destinations";

/// The most destinations a server keeps (`MAX_SERVER_ALERT_DESTINATIONS`).
pub const MAX_SERVER_ALERT_DESTINATIONS: usize = 10;

/// The label of the alerts a OneUptime project is opened, and the tag of
/// Opsgenie's (`ONEUPTIME_SERVER_ALERT_LABEL`).
pub const ONEUPTIME_SERVER_ALERT_LABEL: &str = "oneuptime-server";

/// The label's color (`Red500`).
pub(super) const ONEUPTIME_SERVER_ALERT_LABEL_COLOR: &str = "#ef4444";

/// PagerDuty's Events API, by region (`PAGERDUTY_EVENTS_URLS`).
pub(super) const PAGERDUTY_EVENTS_URLS: [&str; 2] = [
    "https://events.pagerduty.com/v2/enqueue",
    "https://events.eu.pagerduty.com/v2/enqueue",
];

/// Opsgenie's Alert API, by region (`OPSGENIE_ALERTS_URLS`).
pub(super) const OPSGENIE_ALERTS_URLS: [&str; 2] = [
    "https://api.opsgenie.com/v2/alerts",
    "https://api.eu.opsgenie.com/v2/alerts",
];

/// What a refused send says when nothing more was said.
pub(super) const NO_REASON: &str = "no reason was given.";

/// What `AlertStateTimeline`'s create refuses when the alert is in that state already.
pub(super) const SAME_STATE: &str = "Alert state cannot be same as previous state.";

/// How long a destination is given to answer (`WEBHOOK_REQUEST_TIMEOUT_MS`).
pub(super) const POST_TIMEOUT: Duration = Duration::from_secs(10);

/// The waits before a post is tried again (`getWebhookRetryBackoffMs`):
/// twice, at most (`WEBHOOK_MAX_RETRIES`).
pub(super) const POST_RETRY_DELAYS: [Duration; 2] =
    [Duration::from_secs(1), Duration::from_secs(2)];

/// The longest wait a `Retry-After` is followed for (`WEBHOOK_MAX_RETRY_AFTER_MS`).
pub(super) const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);

/// The most of an answer read (`WEBHOOK_MAX_RESPONSE_BYTES`).
pub(super) const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// What a refused post says is cut to this long (`SAID_MAX_LENGTH`).
pub(super) const SAID_MAX_LENGTH: usize = 300;

/// What the refusals call the address (`targetLabel`).
pub(super) const TARGET_LABEL: &str = "Alert destination URL";

/// The User-Agent every post goes out with.
pub(super) const USER_AGENT: &str = "OneUptime-Webhook/1.0";

/// The hosts a Microsoft Teams incoming webhook is on (`MICROSOFT_TEAMS_WEBHOOK_DOMAINS`).
pub(super) const TEAMS_WEBHOOK_DOMAINS: [&str; 4] = [
    "office.com",
    "office365.com",
    "logic.azure.com",
    "environment.api.powerplatform.com",
];

pub(super) const PAGERDUTY_SUMMARY_MAX_LENGTH: usize = 1024;
pub(super) const OPSGENIE_MESSAGE_MAX_LENGTH: usize = 130;
pub(super) const OPSGENIE_ALIAS_MAX_LENGTH: usize = 512;
pub(super) const OPSGENIE_DESCRIPTION_MAX_LENGTH: usize = 15_000;
pub(super) const ALERT_TITLE_MAX_LENGTH: usize = 200;

/// What a test of a destination says (`TEST_WORDS`).
pub(super) const TEST_TITLE: &str = "Test of an alert destination";
pub(super) const TEST_WORDS: &str =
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

    pub(super) fn index(self) -> usize {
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
            .field("url", &mask_webhook_address(&self.url))
            .finish_non_exhaustive()
    }
}

/// Text, trimmed; nothing for anything else (`asText`).
pub(super) fn as_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// Whether `text` is a time JavaScript's `Date.parse` reads.
pub(super) fn is_time(text: &str) -> bool {
    DateTime::parse_from_rfc3339(text).is_ok()
}

/// A destination from what was given (`ServerAlertDestinationsUtil.fromInput`).
pub(super) fn from_input(json: &Map<String, Value>, id: String) -> Option<ServerAlertDestination> {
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
pub(super) fn read_one(value: &Value) -> Option<ServerAlertDestination> {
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
    let secret = env.encryption_secret_or_default();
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
