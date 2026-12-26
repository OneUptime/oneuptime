//! Telling master admins when OneUptime Health finds something to fix, and
//! when it is over (#14399; Node's `FindingAlerts`, `TellFindings` and the
//! findings' part of `TellMasterAdmins`).
//!
//! The Workers keep the record of every finding, period by period
//! (`ou_admin::health_history`), so `ServerAlerts:TellMasterAdmins` reads it
//! and tells each fix-level finding, by its key, under the rules every
//! outage notification keeps:
//!
//!   - once it opens, after [`FINDING_ALERT_MIN_CHECKS`] checks saw it, so
//!     one that comes and goes within a check is not told;
//!   - once a day while it stays something to fix;
//!   - once it clears - its period closes - with how long it lasted,
//!     counted from the first period told of;
//!   - at most one message about a finding an hour, but that it cleared,
//!     which goes out on the next look after the message that it needs
//!     fixing, through the channels master admins chose, and when none
//!     takes it, tried again an hour later.
//!
//! What a subject of its own tells (`FINDING_KINDS_TOLD_ELSEWHERE`) is left
//! to it, and what an email of the Workers' own already told every master
//! admin is not emailed to them again. Findings that open, stay or
//! clear at once are told together, one message a change. What was told is
//! kept under `GlobalConfig."serverAlertState"`'s `findings`, beside what
//! the rest of the server keeps there, finding by finding, and forgotten a
//! week after one cleared.
//!
//! A message goes out through the channels master admins chose that can
//! send now (`ServerAlertsUtil.getChannels`): never through one of the
//! server's own channels that is not set up or is failing; to the alert
//! destinations they added (`server_alert_destinations`), each of which is
//! told every finding as an event it can open an incident from and resolve.
//!
//! Before the findings, the server's own subjects are told
//! (`server_alert_subjects`): its email, SMS, calls, push, WhatsApp and
//! Telegram, its custom channels, its Slack and Microsoft Teams apps, its global
//! probes - none reporting, one behind, or one stopped while another
//! reports - and global Runners, its background work, Valkey, PostgreSQL's
//! connections, ClickHouse's insert backpressure and its disk. Node's other
//! subjects are not told yet: what was kept of them in `serverAlertState`
//! is kept as it is, and the findings that stand for them are told as
//! findings until they are.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_admin::health_history::{self, iso, HistoryPeriod, MAX_PERIODS};
use ou_admin::status_health::InstallationHealthLevel;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{ExpoPlatform, ExpoPushTarget, PushDeliveryLevel};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::cron::{HandlerError, OWN_CHECK_RUN_TTL, OWN_CHECK_SERVER_ALERTS_KEY};
use crate::execution::JobDeadline;
use crate::executors::health_record::{run_with_instance_health_lease, SERVER_ALERTS_LEASE};
use crate::executors::server_alert_destinations::{
    outage_event_key, reach_of, read_stored_destinations, DestinationLinks, DestinationReach,
    ServerAlertDestinationSender, SubjectEventMessage, TellDestinations,
    SERVER_ALERT_DESTINATIONS_STATE_KEY,
};
use crate::executors::server_alert_subjects::{
    after_sending as subject_after_sending, is_told_by_capacity_email, plan as subject_plan,
    raise_global_probes_behind_alarm, read_subject_signals, read_subject_states,
    subject_state_json, text as subject_text, SubjectSignals, SubjectStates,
};
use crate::executors::server_sending_states::{
    read_server_sending_states, ServerSendingChannel, ServerSendingStates,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{
    ChannelDeliveryOutcome, ChannelDispatcher, NotificationAbout, PushPresentation,
};

/// The row of the server's settings.
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Checks that must see a finding before it is told.
pub const FINDING_ALERT_MIN_CHECKS: i64 = 2;

/// How long a fix-level finding stays open before master admins are told
/// again (`SERVER_ALERT_REMINDER_MS`).
const FINDING_ALERT_REMINDER: Duration = Duration::hours(24);

/// A finding the record last saw longer ago than this is not told of, nor
/// reminded: the record has stopped, and what it holds may no longer be so.
const FINDING_ALERT_SEEN_WITHIN: Duration = Duration::minutes(20);

/// What was told of a finding that cleared is forgotten after this long.
const FINDING_ALERT_FORGET_AFTER: Duration = Duration::days(7);

/// At most one message about a finding in this long, but the all-clear
/// after a message that it needs fixing (`SERVER_ALERT_MIN_INTERVAL_MS`).
const SERVER_ALERT_MIN_INTERVAL: Duration = Duration::hours(1);

/// The findings told in one message by name; the rest are counted.
const FINDINGS_NAMED: usize = 3;

/// The key `serverAlertState` keeps what was told of each finding under.
pub const FINDING_ALERTS_STATE_KEY: &str = "findings";

/// The server setup checklist's steps: `setup-email`, `setup-backups`.
const SETUP_FINDING_PREFIX: &str = "setup-";

/// The kinds of finding a subject of its own tells (`ServerAlerts`,
/// `server_alert_subjects`), or that are of no use to tell
/// (`FINDING_KINDS_TOLD_ELSEWHERE`).
pub const FINDING_KINDS_TOLD_ELSEWHERE: [&str; 17] = [
    // WhatsApp and Telegram (`ServerAlertSubject::WhatsApp`, `Telegram`).
    "extended-sending-channel-failing",
    // `ServerAlertSubject::CustomChannels`.
    "custom-channel-failing",
    // `ServerAlertSubject::SlackApp` and `MicrosoftTeamsApp` (#13056).
    "workspace-app-failing",
    // `ServerAlertSubject::GlobalProbesBehind` (#9500).
    "global-probe-behind",
    "global-probe-devices-behind",
    // `ServerAlertSubject::GlobalProbesDisconnected` (#12953).
    "global-probe-disconnected",
    // `ServerAlertSubject::GlobalRunners` (#12963).
    "global-runner-silent",
    // `ServerAlertSubject::ProbeWorkRefused`.
    "probe-work-refused",
    // The background work.
    "no-queue-workers",
    "scheduled-jobs-overdue",
    // `ServerAlertSubject::ValkeyPressure`.
    "valkey-memory",
    "valkey-eviction-policy",
    "valkey-evictions",
    "postgres-connections",
    // `ServerAlertSubject::ClickhouseBackpressure`.
    "clickhouse-insert-backpressure",
    "clickhouse-disk",
    // Whom these reach: nothing to tell through them.
    "outage-notifications-reach-nobody",
];

/// Where the words say to look, until the job gives OneUptime Health's
/// address in its place (`SERVER_ALERT_SEE_WHY`).
pub const SERVER_ALERT_SEE_WHY: &str = "See OneUptime Health in the Admin Dashboard.";

/// OneUptime Health's first page (`INSTALLATION_HEALTH_ADMIN_PATHS.overview`).
pub const HEALTH_OVERVIEW_PATH: &str = "/admin/health";

/// What a finding or a subject is, as master admins were told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAlertCondition {
    /// No longer to fix - or, with no `told_at`, nothing yet.
    Working,
    /// To fix.
    Failing,
}

impl ServerAlertCondition {
    /// Its name, as Node keeps it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Failing => "failing",
        }
    }

    /// The condition a kept value names.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str) {
            Some("working") => Some(Self::Working),
            Some("failing") => Some(Self::Failing),
            _ => None,
        }
    }
}

/// What an outage notification is about (`ServerAlertSubject`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAlertSubject {
    /// The server's email.
    Email,
    /// The server's SMS.
    Sms,
    /// The server's phone calls.
    Call,
    /// The server's push notifications.
    Push,
    /// The server's WhatsApp.
    WhatsApp,
    /// The server's Telegram.
    Telegram,
    /// A custom notification channel that stops delivering pages.
    CustomChannels,
    /// The server's Slack app.
    SlackApp,
    /// The server's Microsoft Teams app.
    MicrosoftTeamsApp,
    /// The global probes.
    GlobalProbes,
    /// A global probe behind on its work.
    GlobalProbesBehind,
    /// A global probe that stopped reporting while another still reports.
    GlobalProbesDisconnected,
    /// A global Runner that stopped heartbeating.
    GlobalRunners,
    /// App replicas refusing the probes their work.
    ProbeWorkRefused,
    /// No server takes the background work, or its scheduled jobs are late.
    BackgroundWork,
    /// Valkey under pressure.
    ValkeyPressure,
    /// PostgreSQL near its connections' limit.
    PostgresConnections,
    /// ClickHouse refusing telemetry under backpressure.
    ClickhouseBackpressure,
    /// ClickHouse's disk almost full.
    ClickhouseDisk,
    /// The backups.
    Backups,
    /// What OneUptime Health finds to fix that nothing above tells.
    HealthFindings,
}

impl ServerAlertSubject {
    /// Its name, as Node keeps it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Push => "push",
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
            Self::CustomChannels => "customChannels",
            Self::SlackApp => "slackApp",
            Self::MicrosoftTeamsApp => "microsoftTeamsApp",
            Self::GlobalProbes => "globalProbes",
            Self::GlobalProbesBehind => "globalProbesBehind",
            Self::GlobalProbesDisconnected => "globalProbesDisconnected",
            Self::GlobalRunners => "globalRunners",
            Self::ProbeWorkRefused => "probeWorkRefused",
            Self::BackgroundWork => "backgroundWork",
            Self::ValkeyPressure => "valkeyPressure",
            Self::PostgresConnections => "postgresConnections",
            Self::ClickhouseBackpressure => "clickhouseBackpressure",
            Self::ClickhouseDisk => "clickhouseDisk",
            Self::Backups => "backups",
            Self::HealthFindings => "healthFindings",
        }
    }

    /// Whether it stops a project on this server from paging its on-call
    /// (`isServerAlertPagedThroughThisServer`): its pages go out through the
    /// server's own channels, by its background work, from PostgreSQL and
    /// Valkey - a project on this server is never told of it.
    pub fn is_paged_through_this_server(self) -> bool {
        matches!(
            self,
            Self::Email
                | Self::Sms
                | Self::Call
                | Self::Push
                | Self::WhatsApp
                | Self::Telegram
                | Self::CustomChannels
                | Self::MicrosoftTeamsApp
                | Self::BackgroundWork
                | Self::ValkeyPressure
                | Self::PostgresConnections
        )
    }

    /// The server's own channel it is about, when an outage notification
    /// goes by it (`ServerChannelAlerts.getSendingChannel`): never sent
    /// through it.
    fn sending_channel(self) -> Option<ServerSendingChannel> {
        match self {
            Self::Sms => Some(ServerSendingChannel::Sms),
            Self::Call => Some(ServerSendingChannel::Call),
            Self::Push => Some(ServerSendingChannel::Push),
            _ => None,
        }
    }
}

/// The channels a message to master admins goes out through (`ServerAlertChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAlertChannel {
    /// A push to the master admins' own devices.
    Push,
    /// An SMS to the number master admins gave.
    Sms,
    /// An email to the Admin Notification Email.
    Email,
    /// The alert destinations master admins added, over the network.
    Destinations,
    /// Each master admin's own email: only when nothing else took it.
    MasterAdmins,
}

impl ServerAlertChannel {
    /// Its name, as Node logs it and the Admin Dashboard reads it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::Sms => "sms",
            Self::Email => "email",
            Self::Destinations => "destinations",
            Self::MasterAdmins => "masterAdmins",
        }
    }

    /// The server's own channel it sends through (`SENDING_CHANNEL_OF`):
    /// none for the alert destinations.
    fn sending_channel(self) -> Option<ServerSendingChannel> {
        match self {
            Self::Push => Some(ServerSendingChannel::Push),
            Self::Sms => Some(ServerSendingChannel::Sms),
            Self::Email | Self::MasterAdmins => Some(ServerSendingChannel::Email),
            Self::Destinations => None,
        }
    }
}

/// Where the alerts go, from what master admins chose (`ServerAlertSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerAlertSettings {
    /// The number texted.
    pub sms_number: Option<String>,
    /// Pushes to the master admins' devices.
    pub is_push_on: bool,
    /// The address emailed.
    pub admin_notification_email: Option<String>,
    /// Each master admin's own email, when nothing else took a message.
    pub is_master_admins_fallback_on: bool,
    /// The alert destinations added; none when there is none.
    pub destinations: Option<DestinationReach>,
}

impl ServerAlertSettings {
    /// What master admins chose (`getServerAlertSettings`): push on a
    /// self-hosted server until they say otherwise; on a server that bills
    /// its projects, nothing until its operator turns push on or gives a
    /// number - the Admin Notification Email alone does not opt in. The
    /// alert destinations are a choice of their own: they carry the alerts
    /// on a server that bills too.
    pub fn of(
        sms_number: Option<String>,
        is_push_on: Option<bool>,
        admin_notification_email: Option<String>,
        is_billing_enabled: bool,
        destinations: Option<DestinationReach>,
    ) -> Self {
        let sms_number = sms_number.filter(|number| !number.is_empty());
        if is_billing_enabled && is_push_on != Some(true) && sms_number.is_none() {
            return Self {
                destinations,
                ..Self::default()
            };
        }
        Self {
            sms_number,
            is_push_on: is_push_on.unwrap_or(!is_billing_enabled),
            admin_notification_email: admin_notification_email.filter(|email| !email.is_empty()),
            is_master_admins_fallback_on: true,
            destinations,
        }
    }

    /// The channels a message about `subject` goes out through, in the
    /// order they are tried (`ServerAlertsUtil.getChannels`): those chosen,
    /// but the channel it is about, and those of the server's own channels
    /// that cannot send now - not set up, or failing. The alert
    /// destinations go out over the network: one elsewhere carries every
    /// subject, a project on this server none that stops it paging.
    pub fn channels_for(
        &self,
        subject: ServerAlertSubject,
        sending: &ServerSendingStates,
    ) -> Vec<ServerAlertChannel> {
        let mut chosen = Vec::new();
        if self.is_push_on {
            chosen.push(ServerAlertChannel::Push);
        }
        if self.sms_number.is_some() {
            chosen.push(ServerAlertChannel::Sms);
        }
        if self.admin_notification_email.is_some() {
            chosen.push(ServerAlertChannel::Email);
        }
        let reach = self.destinations.unwrap_or_default();
        if reach.elsewhere > 0
            || (reach.on_this_server > 0 && !subject.is_paged_through_this_server())
        {
            chosen.push(ServerAlertChannel::Destinations);
        }
        if self.is_master_admins_fallback_on && subject != ServerAlertSubject::Email {
            chosen.push(ServerAlertChannel::MasterAdmins);
        }
        chosen
            .into_iter()
            .filter(|channel| {
                if subject == ServerAlertSubject::Email && *channel == ServerAlertChannel::Email {
                    return false;
                }
                let Some(sending_channel) = channel.sending_channel() else {
                    return true;
                };
                if subject.sending_channel() == Some(sending_channel) {
                    return false;
                }
                sending.can_send_now(sending_channel)
            })
            .collect()
    }
}

/// What was last told of one finding (`FindingAlertFindingState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingAlertFindingState {
    /// Failing: that it needs fixing. Working: that it no longer does - or,
    /// with no `told_at`, nothing yet: it was tried, and no channel took it.
    pub told: ServerAlertCondition,
    /// The period told of, by when it opened: a later period is told anew.
    pub opened_at: String,
    /// When what was told began, for how long it lasted.
    pub since: String,
    /// When it was told.
    pub told_at: Option<String>,
    /// When it was last tried.
    pub tried_at: Option<String>,
}

/// What was told of each finding, by its key.
pub type FindingAlertState = BTreeMap<String, FindingAlertFindingState>;

/// A time as the state keeps one: a string a date can be read from.
fn read_time(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| parse_time(text).is_some())
        .map(str::to_string)
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// A time of the state, as milliseconds since 1970; 0 when there is none
/// (`timeOf`).
fn time_of(value: Option<&str>) -> DateTime<Utc> {
    value.and_then(parse_time).unwrap_or(DateTime::UNIX_EPOCH)
}

/// What is kept, read strictly (`FindingAlertsUtil.readState`): a finding
/// whose state cannot be read is as if nothing had been told of it.
pub fn read_state(value: Option<&Value>) -> FindingAlertState {
    let mut state = FindingAlertState::new();
    let Some(entries) = value.and_then(Value::as_object) else {
        return state;
    };
    for (key, entry) in entries {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let (Some(told), Some(opened_at)) = (
            ServerAlertCondition::read(entry.get("told")),
            read_time(entry.get("openedAt")),
        ) else {
            continue;
        };
        state.insert(
            key.clone(),
            FindingAlertFindingState {
                told,
                since: read_time(entry.get("since")).unwrap_or_else(|| opened_at.clone()),
                opened_at,
                told_at: read_time(entry.get("toldAt")),
                tried_at: read_time(entry.get("triedAt")),
            },
        );
    }
    state
}

/// The state as `serverAlertState` keeps it.
pub fn state_json(state: &FindingAlertState) -> Value {
    let mut entries = Map::new();
    for (key, told) in state {
        entries.insert(
            key.clone(),
            json!({
                "told": told.told.name(),
                "openedAt": told.opened_at,
                "since": told.since,
                "toldAt": told.told_at,
                "triedAt": told.tried_at,
            }),
        );
    }
    Value::Object(entries)
}

/// What changed of the findings a message tells of (`FindingAlertChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingAlertChange {
    /// Fix-level findings that opened.
    Opened,
    /// Open still, a day after they were last told.
    StillOpen,
    /// Gone: their periods closed.
    Cleared,
}

impl FindingAlertChange {
    /// Its name, as Node logs it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::StillOpen => "stillOpen",
            Self::Cleared => "cleared",
        }
    }

    fn condition(self) -> ServerAlertCondition {
        match self {
            Self::Cleared => ServerAlertCondition::Working,
            Self::Opened | Self::StillOpen => ServerAlertCondition::Failing,
        }
    }
}

/// One finding a message tells of (`FindingAlertItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingAlertItem {
    /// Its key.
    pub finding_key: String,
    /// Its kind: `queue-backlog`.
    pub kind: String,
    /// Its title.
    pub title: String,
    /// What is wrong, in OneUptime Health's words.
    pub sentence: String,
    /// When its period opened.
    pub opened_at: String,
    /// When what is told of it began.
    pub since: String,
    /// When it cleared; none while it is open.
    pub cleared_at: Option<String>,
    /// The finding's id.
    pub finding_id: String,
    /// Its level.
    pub level: InstallationHealthLevel,
    /// What to do.
    pub fix: String,
    /// The Admin Dashboard page it is fixed on.
    pub admin_path: Option<String>,
    /// Its guide.
    pub guide_path: Option<String>,
}

/// One message: what changed, the findings, and the channels that may carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingAlertMessage {
    /// What changed.
    pub change: FindingAlertChange,
    /// The findings it tells of.
    pub items: Vec<FindingAlertItem>,
    /// The channels that may carry it, in the order they are tried.
    pub channels: Vec<ServerAlertChannel>,
}

/// What to tell now, and the state to keep (`FindingAlertPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingAlertPlan {
    /// The messages.
    pub messages: Vec<FindingAlertMessage>,
    /// The state with what was forgotten or moved; written only when it changed.
    pub state: FindingAlertState,
    /// The state changed.
    pub has_state_changed: bool,
}

/// Whether a finding is told of here: something to fix at its worst, and
/// neither a step of the server setup checklist nor a kind a subject of
/// its own tells (`FindingAlertsUtil.isToldOf`).
pub fn is_told_of(period: &HistoryPeriod) -> bool {
    period.level == InstallationHealthLevel::Fix
        && !period.finding_key.starts_with(SETUP_FINDING_PREFIX)
        && !FINDING_KINDS_TOLD_ELSEWHERE.contains(&period.kind.as_str())
}

/// Whether an hour has gone by since the finding was last told or tried
/// (`ServerAlertsUtil.isDue`).
fn is_due(told: &FindingAlertFindingState, now: DateTime<Utc>) -> bool {
    let last = time_of(told.told_at.as_deref()).max(time_of(told.tried_at.as_deref()));
    now - last >= SERVER_ALERT_MIN_INTERVAL
}

/// Whether a message that the finding is `condition` now can go out
/// (`ServerAlertsUtil.isMessageDue`): the all-clear after a message that it
/// needs fixing, on the next look, which is its first try since; anything
/// else an hour after it was last told or tried.
fn is_message_due(
    told: &FindingAlertFindingState,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    is_first_all_clear(told, condition) || is_due(told, now)
}

fn is_first_all_clear(told: &FindingAlertFindingState, condition: ServerAlertCondition) -> bool {
    if condition != ServerAlertCondition::Working || told.told != ServerAlertCondition::Failing {
        return false;
    }
    let Some(told_at) = told.told_at.as_deref().and_then(parse_time) else {
        return false;
    };
    told.tried_at
        .as_deref()
        .and_then(parse_time)
        .is_none_or(|tried_at| tried_at <= told_at)
}

fn to_item(period: &HistoryPeriod, since: String, cleared_at: Option<String>) -> FindingAlertItem {
    let title = period
        .finding_text("title")
        .unwrap_or(&period.finding_key)
        .to_string();
    let sentence = period
        .finding_text("sentence")
        .map_or_else(|| title.clone(), str::to_string);
    FindingAlertItem {
        finding_key: period.finding_key.clone(),
        kind: period.kind.clone(),
        sentence,
        title,
        opened_at: iso(period.opened_at),
        since,
        cleared_at,
        finding_id: period
            .finding_text("id")
            .unwrap_or(&period.finding_key)
            .to_string(),
        level: period.level,
        fix: period
            .finding_text("fixSentence")
            .unwrap_or_default()
            .to_string(),
        admin_path: period.finding_text("adminPath").map(str::to_string),
        guide_path: period.finding_text("guidePath").map(str::to_string),
    }
}

/// What to tell now (`FindingAlertsUtil.plan`), from the record's periods -
/// every one open, and those that closed lately, newest first, as
/// [`health_history::read_periods`] reads them - and what was told. Pure.
pub fn plan(
    periods: &[HistoryPeriod],
    state: &FindingAlertState,
    channels: &[ServerAlertChannel],
    now: DateTime<Utc>,
) -> FindingAlertPlan {
    let mut state = state.clone();
    let mut has_state_changed = false;

    // Each finding's newest open period, and its closed ones, newest first.
    let mut open: Vec<&HistoryPeriod> = Vec::new();
    let mut open_keys: BTreeSet<&str> = BTreeSet::new();
    let mut closed: HashMap<&str, Vec<&HistoryPeriod>> = HashMap::new();
    for period in periods.iter().filter(|period| is_told_of(period)) {
        if period.closed_at.is_none() {
            if open_keys.insert(period.finding_key.as_str()) {
                open.push(period);
            }
            continue;
        }
        closed
            .entry(period.finding_key.as_str())
            .or_default()
            .push(period);
    }

    let mut opened = Vec::new();
    let mut still_open = Vec::new();
    let mut cleared = Vec::new();

    for period in &open {
        // Not seen lately: the record stopped, and nothing is known of it now.
        if now - period.last_seen_at > FINDING_ALERT_SEEN_WITHIN {
            continue;
        }
        let told = state.get(&period.finding_key).cloned();
        if let Some(told) = told
            .as_ref()
            .filter(|told| told.told == ServerAlertCondition::Failing)
        {
            // It cleared and came back before that was told: still the one told of.
            let opened_at = iso(period.opened_at);
            if told.opened_at != opened_at {
                state.insert(
                    period.finding_key.clone(),
                    FindingAlertFindingState {
                        opened_at,
                        ..told.clone()
                    },
                );
                has_state_changed = true;
            }
            if period.last_level == InstallationHealthLevel::Fix
                && now - time_of(told.told_at.as_deref()) >= FINDING_ALERT_REMINDER
                && is_due(told, now)
            {
                still_open.push(to_item(period, told.since.clone(), None));
            }
            continue;
        }

        if period.last_level != InstallationHealthLevel::Fix
            || period.check_count < FINDING_ALERT_MIN_CHECKS
        {
            continue;
        }
        // Told it cleared, or tried, within the hour: it waits for the hour.
        if told.as_ref().is_some_and(|told| !is_due(told, now)) {
            continue;
        }
        opened.push(to_item(period, iso(period.opened_at), None));
    }

    // In the order Node read them in: as PostgreSQL keeps a jsonb object's
    // keys, shorter first.
    let mut told_before: Vec<(String, FindingAlertFindingState)> = state
        .iter()
        .map(|(key, told)| (key.clone(), told.clone()))
        .collect();
    told_before.sort_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    for (key, told) in &told_before {
        if told.told != ServerAlertCondition::Failing || open_keys.contains(key.as_str()) {
            continue;
        }
        let periods = closed
            .get(key.as_str())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let period = periods
            .iter()
            .find(|candidate| iso(candidate.opened_at) == told.opened_at)
            .or_else(|| periods.first());
        // Nothing is known of it any more: forgotten, untold.
        let Some(period) = period else {
            state.remove(key);
            has_state_changed = true;
            continue;
        };
        // On the next look after it was told, so its alerts close.
        if !is_message_due(told, ServerAlertCondition::Working, now) {
            continue;
        }
        cleared.push(to_item(
            period,
            told.since.clone(),
            period.closed_at.map(iso),
        ));
    }

    // What cleared, or was only tried, long ago is forgotten.
    let told_now: Vec<(String, FindingAlertFindingState)> = state
        .iter()
        .map(|(key, told)| (key.clone(), told.clone()))
        .collect();
    for (key, told) in told_now {
        let last = time_of(told.told_at.as_deref()).max(time_of(told.tried_at.as_deref()));
        if told.told == ServerAlertCondition::Working
            && !open_keys.contains(key.as_str())
            && now - last > FINDING_ALERT_FORGET_AFTER
        {
            state.remove(&key);
            has_state_changed = true;
        }
    }

    let mut messages = Vec::new();
    // No channel can carry them: nothing is sent, and they wait for one.
    if !channels.is_empty() {
        for (change, items) in [
            (FindingAlertChange::Opened, opened),
            (FindingAlertChange::StillOpen, still_open),
            (FindingAlertChange::Cleared, cleared),
        ] {
            if !items.is_empty() {
                messages.push(FindingAlertMessage {
                    change,
                    items,
                    channels: channels.to_vec(),
                });
            }
        }
    }

    FindingAlertPlan {
        messages,
        state,
        has_state_changed,
    }
}

/// The state once a message was tried (`FindingAlertsUtil.afterSending`):
/// told, when any channel carried it; else only tried, so it is tried again
/// an hour later at the soonest.
pub fn after_sending(
    state: &FindingAlertState,
    message: &FindingAlertMessage,
    is_told: bool,
    now: DateTime<Utc>,
) -> FindingAlertState {
    let mut state = state.clone();
    let now = iso(now);
    for item in &message.items {
        let next = match state.get(&item.finding_key) {
            Some(previous) if !is_told => FindingAlertFindingState {
                tried_at: Some(now.clone()),
                ..previous.clone()
            },
            None if !is_told => FindingAlertFindingState {
                told: ServerAlertCondition::Working,
                opened_at: item.opened_at.clone(),
                since: item.since.clone(),
                told_at: None,
                tried_at: Some(now.clone()),
            },
            _ => FindingAlertFindingState {
                told: message.change.condition(),
                opened_at: item.opened_at.clone(),
                since: item.since.clone(),
                told_at: Some(now.clone()),
                tried_at: Some(now.clone()),
            },
        };
        state.insert(item.finding_key.clone(), next);
    }
    state
}

/// How long, in the largest whole unit that fits (`forHowLong`): "12
/// minutes", "11 hours", "2 days".
pub fn for_how_long(length: Duration) -> String {
    let minutes = length.num_minutes().max(0);
    let (count, unit) = if minutes < 60 {
        (minutes.max(1), "minute")
    } else if minutes < 2 * 24 * 60 {
        (minutes / 60, "hour")
    } else {
        (minutes / (24 * 60), "day")
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// How long a finding lasted: to when it cleared, or to now while it is open.
fn lasted(item: &FindingAlertItem, now: DateTime<Utc>) -> String {
    let end = item
        .cleared_at
        .as_deref()
        .map_or(now, |cleared_at| time_of(Some(cleared_at)));
    for_how_long(end - time_of(Some(&item.since)))
}

/// "PostgreSQL, TLS certificate and 2 more", each name once (`getNames`).
fn names(items: &[FindingAlertItem]) -> String {
    let mut titles: Vec<&str> = Vec::new();
    for item in items {
        if !titles.contains(&item.title.as_str()) {
            titles.push(&item.title);
        }
    }
    let named: Vec<&str> = titles.iter().take(FINDINGS_NAMED).copied().collect();
    let more = titles.len() - named.len();
    if more > 0 {
        return format!("{} and {more} more", named.join(", "));
    }
    match named.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => (*last).to_string(),
        None => String::new(),
    }
}

/// The message's words: a title and a body short enough for an SMS where
/// it can be (`FindingAlertsUtil.getText`). One finding is said in
/// OneUptime Health's own sentence; several by name.
pub fn text(message: &FindingAlertMessage, server: &str, now: DateTime<Utc>) -> (String, String) {
    let items = &message.items;
    let only = match items.as_slice() {
        [only] => Some(only),
        _ => None,
    };
    match (message.change, only) {
        (FindingAlertChange::Cleared, Some(first)) => (
            format!("No longer to fix on {server}: {}", first.title),
            format!(
                "On {server}, OneUptime Health no longer finds this: {}. It lasted {}.",
                first.title,
                lasted(first, now)
            ),
        ),
        (FindingAlertChange::Cleared, None) => {
            let each_lasted: Vec<String> = items
                .iter()
                .take(FINDINGS_NAMED)
                .map(|item| format!("{} ({})", item.title, lasted(item, now)))
                .collect();
            let more = items.len().saturating_sub(FINDINGS_NAMED);
            (
                format!("{} things no longer to fix on {server}", items.len()),
                format!(
                    "On {server}, OneUptime Health no longer finds these: {}{}.",
                    each_lasted.join(", "),
                    if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    }
                ),
            )
        }
        (FindingAlertChange::StillOpen, Some(first)) => (
            format!("Still to fix on {server}: {}", first.title),
            format!(
                "On {server}, for {}: {} {SERVER_ALERT_SEE_WHY}",
                lasted(first, now),
                first.sentence
            ),
        ),
        (FindingAlertChange::StillOpen, None) => (
            format!("{} things still to fix on {server}", items.len()),
            format!(
                "On {server}, {} things have needed fixing for a day or more: {}. {SERVER_ALERT_SEE_WHY}",
                items.len(),
                names(items)
            ),
        ),
        (FindingAlertChange::Opened, Some(first)) => (
            format!("To fix on {server}: {}", first.title),
            format!("On {server}: {} {SERVER_ALERT_SEE_WHY}", first.sentence),
        ),
        (FindingAlertChange::Opened, None) => (
            format!("{} things to fix on {server}", items.len()),
            format!(
                "On {server}, {} things need fixing: {}. {SERVER_ALERT_SEE_WHY}",
                items.len(),
                names(items)
            ),
        ),
    }
}

/// The words with OneUptime Health's address wherever they say to see it
/// (`linkServerAlertSeeWhy`).
pub fn link_see_why(body: &str, health_url: Option<&str>) -> String {
    match health_url {
        Some(url) => body.replace(
            SERVER_ALERT_SEE_WHY,
            &format!("See OneUptime Health: {url}"),
        ),
        None => body.to_string(),
    }
}

/// The Admin Dashboard's pages an Enterprise plugin draws, and the findings
/// each draws on every edition (`ENTERPRISE_HEALTH_PAGES`).
const ENTERPRISE_HEALTH_PAGES: [(&str, &[&str]); 3] = [
    (
        "/admin/health/postgres",
        &[
            "postgres-blocked-queries",
            "telemetry-lost-scrub-rules-unreadable",
        ],
    ),
    ("/admin/health/redis", &[]),
    (
        "/admin/health/queues",
        &[
            "background-jobs-failing",
            "queue-backlog",
            "telemetry-lost-body-expired",
        ],
    ),
];

/// The page a finding's alert opens (`getFindingAlertPath`): the page it
/// is fixed on, unless the Community Edition does not draw it there; else
/// OneUptime Health's first page.
pub fn finding_path(
    finding_id: &str,
    admin_path: Option<&str>,
    is_enterprise_edition: bool,
) -> String {
    let Some(admin_path) = admin_path.filter(|path| !path.is_empty()) else {
        return HEALTH_OVERVIEW_PATH.to_string();
    };
    let Some((_, drawn_on_every_edition)) = ENTERPRISE_HEALTH_PAGES
        .iter()
        .find(|(path, _)| *path == admin_path)
    else {
        return admin_path.to_string();
    };
    let is_drawn = is_enterprise_edition
        || drawn_on_every_edition.iter().any(|id| {
            finding_id == *id
                || finding_id
                    .strip_prefix(id)
                    .is_some_and(|rest| rest.starts_with('-'))
        });
    if is_drawn {
        admin_path.to_string()
    } else {
        HEALTH_OVERVIEW_PATH.to_string()
    }
}

/// The page a message's push opens: the one finding's, or OneUptime
/// Health's first page (`ServerAlertLinks.getFindingsPath`).
fn findings_path(message: &FindingAlertMessage, is_enterprise_edition: bool) -> String {
    match message.items.as_slice() {
        [only] => finding_path(
            &only.finding_id,
            only.admin_path.as_deref(),
            is_enterprise_edition,
        ),
        _ => HEALTH_OVERVIEW_PATH.to_string(),
    }
}

/// The tag of a push about `items`: the same for every message about these findings, and for no
/// other. A digest of their keys, as a push has little room.
fn findings_tag(items: &[FindingAlertItem]) -> String {
    let keys = BTreeSet::from_iter(items.iter().map(|item| item.finding_key.as_str()));
    let digest = Sha256::digest(Vec::from_iter(keys).join("\n"));
    format!("findings:{}", hex::encode(digest))
}

/// How a message to master admins is sent (`ServerAlertSenders`); the
/// tests stand in for it.
#[async_trait]
pub trait ServerAlertSenders: Send + Sync {
    /// A push to every device a master admin signed in to the OneUptime app
    /// on, opening `click_action`: whether any took it. A browser puts it in
    /// the place of the last one with the same `tag`.
    async fn push(&self, title: &str, body: &str, click_action: &str, tag: &str) -> bool;
    /// An SMS through the server's own SMS settings: whether it took it.
    async fn sms(&self, to: &str, text: &str) -> bool;
    /// An email through the server's own email settings: whether it took it.
    async fn email(&self, to: &str, title: &str, body: &str) -> bool;
}

/// Plain text as HTML (`SafeHtml.escape`).
fn escape_html(text: &str) -> String {
    ou_config::escape::escape_html(text)
}

/// A body of lines as the simple email's message: escaped, a line break
/// for each line.
pub fn email_message(body: &str) -> String {
    escape_html(body)
        .replace("\r\n", "\n")
        .replace('\n', "<br>\n")
}

/// What a way says when it gave no reason (`SERVER_ALERT_NOT_SENT_REASONS.noReason`).
pub const NO_REASON: &str = "No reason was given.";

/// What a push says when no master admin has a device
/// (`SERVER_ALERT_NOT_SENT_REASONS.noMasterAdminDevice`).
pub const NO_MASTER_ADMIN_DEVICE: &str =
    "No master admin has a device push reaches: sign in to the OneUptime app as a master admin.";

/// What one way did with a message (`ServerAlertSendOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendOutcome {
    /// It took it.
    pub took: bool,
    /// Why not, in the provider's or the server's words; none when it took it.
    pub said: Option<String>,
}

impl SendOutcome {
    /// Taken.
    pub fn took() -> Self {
        Self {
            took: true,
            said: None,
        }
    }

    /// Not taken, for `said` - or for no reason given.
    pub fn refused(said: &str) -> Self {
        let said = said.trim();
        Self {
            took: false,
            said: Some(if said.is_empty() { NO_REASON } else { said }.to_string()),
        }
    }

    fn of(outcome: ChannelDeliveryOutcome) -> Self {
        if outcome.sent {
            Self::took()
        } else {
            Self::refused(&outcome.status_message)
        }
    }
}

/// The server's own channels, as the job and the Outage Notifications
/// card's Send Test send (`ServerAlertSending`): never a project's
/// settings, so no project sends or pays for it.
#[derive(Clone)]
pub struct ServerSenders {
    pool: PgPool,
    dispatcher: ChannelDispatcher,
}

impl fmt::Debug for ServerSenders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSenders").finish_non_exhaustive()
    }
}

impl ServerSenders {
    /// Through the server's own settings.
    pub fn new(deps: &ExecutorDeps) -> Self {
        Self {
            pool: deps.pool.clone(),
            dispatcher: ChannelDispatcher::from_executor_deps(deps),
        }
    }
}

/// One of the master admins' devices.
struct PushDevice {
    token: String,
    device_type: String,
    name: String,
    user_id: Option<Uuid>,
}

/// The verified push devices of the master admins who can be told, each
/// token once (`MasterAdminRecipients.readDevices`).
async fn read_master_admin_devices(pool: &PgPool) -> Result<Vec<PushDevice>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT p."deviceToken", p."deviceType", p."deviceName", p."userId"
           FROM "UserPush" p
           INNER JOIN "User" u ON u."_id" = p."userId"
           WHERE p."isVerified" = TRUE AND p."deletedAt" IS NULL
             AND u."isMasterAdmin" = TRUE AND u."isDisabled" = FALSE
             AND u."isBlocked" = FALSE AND u."deletedAt" IS NULL
           ORDER BY p."createdAt" ASC"#,
    )
    .fetch_all(pool)
    .await?;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut devices = Vec::new();
    for row in rows {
        let token: String = row.try_get("deviceToken")?;
        let token = token.trim().to_string();
        if token.is_empty() || !seen.insert(token.clone()) {
            continue;
        }
        let device_type: Option<String> = row.try_get("deviceType")?;
        let name: Option<String> = row.try_get("deviceName")?;
        devices.push(PushDevice {
            token,
            device_type: device_type
                .filter(|kind| !kind.trim().is_empty())
                .unwrap_or_else(|| "web".to_string()),
            name: name
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Device".to_string()),
            user_id: row.try_get("userId")?,
        });
    }
    Ok(devices)
}

/// How many devices push reaches, and how many master admins they belong to
/// (`MasterAdminDevices`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MasterAdminDeviceCounts {
    /// The master admins' verified devices, each token once.
    pub devices: usize,
    /// The master admins with one of them.
    pub master_admins_with_devices: usize,
}

/// The devices push reaches, counted as `MasterAdminRecipients.readDevices`
/// counts them.
pub async fn master_admin_device_counts(
    pool: &PgPool,
) -> Result<MasterAdminDeviceCounts, sqlx::Error> {
    let devices = read_master_admin_devices(pool).await?;
    let owners: BTreeSet<Uuid> = devices.iter().filter_map(|device| device.user_id).collect();
    Ok(MasterAdminDeviceCounts {
        devices: devices.len(),
        master_admins_with_devices: owners.len(),
    })
}

impl ServerSenders {
    /// A push to every device a master admin signed in to the OneUptime app
    /// on, opening `click_action`, tagged `tag`: taken when any device took it;
    /// else what the first that did not said.
    pub async fn send_push(
        &self,
        title: &str,
        body: &str,
        click_action: &str,
        tag: &str,
    ) -> SendOutcome {
        let devices = match read_master_admin_devices(&self.pool).await {
            Ok(devices) => devices,
            Err(err) => {
                tracing::warn!(error = %err, "Could not read the master admins' devices.");
                return SendOutcome::refused(&err.to_string());
            }
        };
        if devices.is_empty() {
            return SendOutcome::refused(NO_MASTER_ADMIN_DEVICE);
        }
        let presentation = PushPresentation {
            tag: Some(tag.to_string()),
            ..PushPresentation::default()
        };
        let mut took = false;
        let mut refused: Option<String> = None;
        for device in devices {
            let platform = if device.device_type.eq_ignore_ascii_case("ios") {
                ExpoPlatform::Ios
            } else {
                ExpoPlatform::Android
            };
            let target = ExpoPushTarget {
                to: device.token,
                title: title.to_string(),
                body: body.to_string(),
                url: Some(click_action.to_string()),
                level: PushDeliveryLevel::Standard,
                sound_name: None,
                volume: None,
                platform,
                category_id: None,
                data: BTreeMap::new(),
            };
            let about = NotificationAbout {
                user_id: device.user_id,
                ..NotificationAbout::default()
            };
            let outcome = self
                .dispatcher
                .send_push_with_presentation(
                    target,
                    Some(&device.device_type),
                    Some(&device.name),
                    &about,
                    &presentation,
                )
                .await;
            if outcome.sent {
                took = true;
            } else if refused.is_none() {
                refused = Some(outcome.status_message);
            }
        }
        if took {
            SendOutcome::took()
        } else {
            SendOutcome::refused(refused.as_deref().unwrap_or_default())
        }
    }

    /// An SMS through the server's own SMS settings.
    pub async fn send_sms(&self, to: &str, text: &str) -> SendOutcome {
        SendOutcome::of(
            self.dispatcher
                .send_sms(to, text, &NotificationAbout::default())
                .await,
        )
    }

    /// An email through the server's own email settings: the simple
    /// message, its body escaped, each of its lines a line.
    pub async fn send_email(&self, to: &str, title: &str, body: &str) -> SendOutcome {
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(title));
        vars.insert("message".to_string(), json!(email_message(body)));
        let envelope = EmailEnvelope {
            subject: title.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        SendOutcome::of(
            self.dispatcher
                .send_email(to, envelope, &NotificationAbout::default(), None)
                .await,
        )
    }
}

#[async_trait]
impl ServerAlertSenders for ServerSenders {
    async fn push(&self, title: &str, body: &str, click_action: &str, tag: &str) -> bool {
        self.send_push(title, body, click_action, tag).await.took
    }

    async fn sms(&self, to: &str, text: &str) -> bool {
        self.send_sms(to, text).await.took
    }

    async fn email(&self, to: &str, title: &str, body: &str) -> bool {
        self.send_email(to, title, body).await.took
    }
}

/// A master admin who can be told: neither disabled nor blocked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterAdmin {
    /// Their user.
    pub id: Uuid,
    /// Their email.
    pub email: String,
}

/// Every master admin who can be told (`MasterAdminRecipients.readMasterAdmins`).
pub async fn read_master_admins(pool: &PgPool) -> Result<Vec<MasterAdmin>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "email" FROM "User"
           WHERE "isMasterAdmin" = TRUE AND "isDisabled" = FALSE AND "isBlocked" = FALSE
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, email)| {
            email
                .filter(|email| !email.trim().is_empty())
                .map(|email| MasterAdmin { id, email })
        })
        .collect())
}

/// The finding kinds an email of the Workers' own tells, by its stream
/// (`FINDING_KIND_EMAIL_EVENT`).
const FINDING_KIND_EMAIL_EVENT: [(&str, &str); 5] = [
    ("queue-backlog", "QueueBacklogNotification"),
    ("tls-served-certificate", "ServedCertificateNotification"),
    ("clickhouse-disk-forecast", "ClickHouseCapacityNotification"),
    (
        "valkey-persistence-failed",
        "RedisPersistenceFailureNotification",
    ),
    ("postgres-wraparound", "PostgresWraparoundNotification"),
];

/// How long an email that said a condition is over speaks for it
/// (`CAPACITY_RESOLVED_EMAIL_COVERS_MS`).
const RESOLVED_EMAIL_COVERS: Duration = Duration::hours(1);

/// The newest `InstanceHealthLog` row of an email's event: its `status`,
/// `metadata` and `createdAt`.
type EmailLogRow = (String, Option<Value>, DateTime<Utc>);

/// Whether the stream's latest row says its email told master admins
/// `condition` (`CapacityEmailCoverage.isFindingToldBy`): that it needs
/// fixing while its notification is on, that it is over within the hour
/// its resolved email went out.
fn is_finding_told_by(
    log: Option<&EmailLogRow>,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    let Some((status, metadata, created_at)) = log else {
        return false;
    };
    if condition == ServerAlertCondition::Failing {
        return status == "NotificationActive";
    }
    let delivered = metadata
        .as_ref()
        .and_then(|metadata| metadata.get("resolvedEmailDelivered"))
        .and_then(Value::as_bool)
        == Some(true);
    let age = now - *created_at;
    status == "Resolved" && delivered && age >= Duration::zero() && age < RESOLVED_EMAIL_COVERS
}

/// Whether an email of the Workers' own already told every master admin
/// each of these findings (`CapacityEmailCoverage.areFindingsToldByEmail`).
async fn are_findings_told_by_email(
    pool: &PgPool,
    kinds: &[&str],
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    if kinds.is_empty() {
        return false;
    }
    for kind in kinds {
        let Some((_, event_type)) = FINDING_KIND_EMAIL_EVENT
            .iter()
            .find(|(finding, _)| finding == kind)
        else {
            return false;
        };
        let log: Result<Option<EmailLogRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "status", "metadata", "createdAt" FROM "InstanceHealthLog"
                   WHERE "eventType" = $1 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 1"#,
        )
        .bind(event_type)
        .fetch_optional(pool)
        .await;
        match log {
            Ok(log) => {
                if !is_finding_told_by(log.as_ref(), condition, now) {
                    return false;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "Could not read whether an email told master admins of the {kind} finding; their own email says it.");
                return false;
            }
        }
    }
    true
}

/// What telling the findings did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingsTold {
    /// What was told of each finding, to keep.
    pub state: FindingAlertState,
    /// It changed.
    pub has_state_changed: bool,
    /// The messages a channel took.
    pub messages_told: u64,
}

/// How a message goes out (`TellFindings`' `send`): the server's name, the
/// address of OneUptime Health, the edition, and the senders.
#[derive(Clone, Copy)]
pub struct FindingAlertsOut<'a> {
    /// This server's name: its HOST, or OneUptime.
    pub server_name: &'a str,
    /// OneUptime Health's address, when HOST is set.
    pub health_url: Option<&'a str>,
    /// The Enterprise Edition runs: the pages its plugins draw open.
    pub is_enterprise_edition: bool,
    /// Who sends.
    pub senders: &'a dyn ServerAlertSenders,
}

impl fmt::Debug for FindingAlertsOut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FindingAlertsOut")
            .field("server_name", &self.server_name)
            .field("health_url", &self.health_url)
            .field("is_enterprise_edition", &self.is_enterprise_edition)
            .finish_non_exhaustive()
    }
}

/// Tells master admins what OneUptime Health finds (`tellFindings`): reads
/// the record, tells what [`plan`] says through each channel that can send
/// now in turn - each master admin's own email only when nothing else took
/// the message, and not at all while an email of the Workers' own already
/// said every finding in it - and answers the state to keep. A record that
/// cannot be read tells nothing this time, and what was told is kept as it
/// was.
pub async fn tell_findings(
    pool: &PgPool,
    stored_state: Option<&Value>,
    settings: &ServerAlertSettings,
    sending: &ServerSendingStates,
    out: FindingAlertsOut<'_>,
    destinations: &mut TellDestinations<'_>,
    now: DateTime<Utc>,
) -> FindingsTold {
    let stored = read_state(stored_state);
    let periods = match health_history::read_periods(
        pool,
        now - FINDING_ALERT_FORGET_AFTER,
        MAX_PERIODS,
    )
    .await
    {
        Ok(periods) => periods,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read what OneUptime Health finds; master admins are told nothing of it this time.");
            return FindingsTold {
                state: stored,
                has_state_changed: false,
                messages_told: 0,
            };
        }
    };
    let channels = settings.channels_for(ServerAlertSubject::HealthFindings, sending);
    let plan = plan(&periods, &stored, &channels, now);
    let mut state = plan.state;
    let mut has_state_changed = plan.has_state_changed;
    let mut messages_told = 0;

    for message in &plan.messages {
        let (title, body) = text(message, out.server_name, now);
        let body = link_see_why(&body, out.health_url);
        let mut sent_through: Vec<ServerAlertChannel> = Vec::new();
        for channel in &message.channels {
            let took = match channel {
                ServerAlertChannel::Push => {
                    out.senders
                        .push(
                            &title,
                            &body,
                            &findings_path(message, out.is_enterprise_edition),
                            &findings_tag(&message.items),
                        )
                        .await
                }
                ServerAlertChannel::Sms => match settings.sms_number.as_deref() {
                    Some(number) => out.senders.sms(number, &body).await,
                    None => false,
                },
                ServerAlertChannel::Email => match settings.admin_notification_email.as_deref() {
                    Some(email) => out.senders.email(email, &title, &body).await,
                    None => false,
                },
                // Each finding an event of its own, to every destination.
                ServerAlertChannel::Destinations => {
                    destinations.tell_findings(message, &title).await
                }
                ServerAlertChannel::MasterAdmins => {
                    // Each master admin's own email only when nothing else took it.
                    if !sent_through.is_empty() {
                        continue;
                    }
                    // An email of the Workers' own said it to them already:
                    // told. Not a reminder, which no such email says.
                    let kinds: Vec<&str> = message
                        .items
                        .iter()
                        .map(|item| item.kind.as_str())
                        .collect();
                    if message.change != FindingAlertChange::StillOpen
                        && are_findings_told_by_email(pool, &kinds, message.change.condition(), now)
                            .await
                    {
                        true
                    } else {
                        email_master_admins(pool, out.senders, &title, &body).await
                    }
                }
            };
            if took {
                sent_through.push(*channel);
            }
        }

        if sent_through.is_empty() {
            tracing::warn!(
                operator_notice = true,
                "Master admins could not be told of what OneUptime Health finds ({}): no channel took the message. It is tried again within the hour.",
                message.change.name()
            );
        } else {
            messages_told += 1;
        }
        state = after_sending(&state, message, !sent_through.is_empty(), now);
        has_state_changed = true;
    }

    FindingsTold {
        state,
        has_state_changed,
        messages_told,
    }
}

/// What telling the server's own subjects did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectsTold {
    /// What was told of each subject told here, to keep.
    pub state: SubjectStates,
    /// It changed.
    pub has_state_changed: bool,
    /// The messages a channel took.
    pub messages_told: u64,
}

/// Tells master admins what the server runs on stopped, or works again
/// (`tellMasterAdmins`, its subjects' part): each message through each of
/// its channels in turn - each master admin's own email only when nothing
/// else took it, and not while a capacity email of the Workers' own speaks
/// for it - and answers the state to keep.
pub async fn tell_subjects(
    pool: &PgPool,
    signals: &SubjectSignals,
    stored: &SubjectStates,
    settings: &ServerAlertSettings,
    out: FindingAlertsOut<'_>,
    destinations: &mut TellDestinations<'_>,
    now: DateTime<Utc>,
) -> SubjectsTold {
    let plan = subject_plan(signals, stored, settings, now);
    let mut state = plan.state;
    let mut has_state_changed = plan.has_state_changed;
    let mut messages_told = 0;

    for message in &plan.messages {
        let (title, body) = subject_text(message, out.server_name, signals, now);
        let body = link_see_why(&body, out.health_url);
        let mut sent_through: Vec<ServerAlertChannel> = Vec::new();
        for channel in &message.channels {
            let took = match channel {
                ServerAlertChannel::Push => {
                    let tag = outage_event_key(message.subject);
                    let push = out.senders.push(&title, &body, HEALTH_OVERVIEW_PATH, &tag);
                    push.await
                }
                ServerAlertChannel::Sms => match settings.sms_number.as_deref() {
                    Some(number) => out.senders.sms(number, &body).await,
                    None => false,
                },
                ServerAlertChannel::Email => match settings.admin_notification_email.as_deref() {
                    Some(email) => out.senders.email(email, &title, &body).await,
                    None => false,
                },
                ServerAlertChannel::Destinations => {
                    destinations
                        .tell_subject(&SubjectEventMessage {
                            subject: message.subject,
                            is_working: message.condition == ServerAlertCondition::Working,
                            is_reminder: message.is_reminder,
                            since: message.since.as_deref(),
                            title: &title,
                            body: &body,
                        })
                        .await
                }
                ServerAlertChannel::MasterAdmins => {
                    // Each master admin's own email only when nothing else took it.
                    if !sent_through.is_empty() {
                        continue;
                    }
                    // A capacity email said it to them already: told. Not a
                    // reminder, which a capacity email says once.
                    if !message.is_reminder
                        && is_told_by_capacity_email(pool, message.subject, message.condition, now)
                            .await
                    {
                        true
                    } else {
                        email_master_admins(pool, out.senders, &title, &body).await
                    }
                }
            };
            if took {
                sent_through.push(*channel);
            }
        }

        // The only trace that an outage reached nobody.
        if sent_through.is_empty() {
            tracing::warn!(
                operator_notice = true,
                "Master admins could not be told that {} is {}: no channel took the message. It is tried again within the hour.",
                message.subject.name(),
                message.condition.name()
            );
        } else {
            messages_told += 1;
        }
        state = subject_after_sending(&state, message, !sent_through.is_empty(), now);
        has_state_changed = true;
    }

    SubjectsTold {
        state,
        has_state_changed,
        messages_told,
    }
}

/// Each master admin's own email, one by one: taken when any of them took it.
async fn email_master_admins(
    pool: &PgPool,
    senders: &dyn ServerAlertSenders,
    title: &str,
    body: &str,
) -> bool {
    let admins = match read_master_admins(pool).await {
        Ok(admins) => admins,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read the master admins to email.");
            return false;
        }
    };
    let mut took = false;
    for admin in admins {
        if senders.email(&admin.email, title, body).await {
            took = true;
        }
    }
    took
}

/// This server's name in what it tells (`Host || "OneUptime"`).
pub fn server_name(deps: &ExecutorDeps) -> String {
    deps.env
        .get_non_empty("HOST")
        .unwrap_or_else(|| "OneUptime".to_string())
}

/// A path of this server, as a URL (`ServerAlertLinks.getUrl`).
pub fn server_url(deps: &ExecutorDeps, path: &str) -> String {
    let protocol = deps.env.http_protocol();
    let host = deps.env.get_non_empty("HOST").unwrap_or_default();
    format!("{protocol}://{}{path}", host.trim_end_matches('/'))
}

/// OneUptime Health's address for the words, when HOST is set
/// (`ServerAlertLinks.getHealthUrlForText`).
pub fn health_url_for_text(deps: &ExecutorDeps) -> Option<String> {
    deps.env
        .get_non_empty("HOST")
        .map(|_| server_url(deps, HEALTH_OVERVIEW_PATH))
}

/// What master admins chose, and what was told (`GlobalConfig`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlertConfig {
    /// `serverAlertPhoneNumber`.
    pub sms_number: Option<String>,
    /// `isServerAlertPushOn`.
    pub is_push_on: Option<bool>,
    /// `adminNotificationEmail`.
    pub admin_notification_email: Option<String>,
    /// `serverAlertState`.
    pub state: Option<Value>,
    /// `serverAlertDestinations`, as it is kept: encrypted.
    pub destinations: Option<String>,
}

/// What master admins chose for the outage notifications, and what was told.
pub async fn read_alert_config(pool: &PgPool) -> Result<AlertConfig, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "serverAlertPhoneNumber", "isServerAlertPushOn",
                  "adminNotificationEmail", "serverAlertState",
                  "serverAlertDestinations"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(AlertConfig::default());
    };
    Ok(AlertConfig {
        sms_number: row.try_get("serverAlertPhoneNumber")?,
        is_push_on: row.try_get("isServerAlertPushOn")?,
        admin_notification_email: row.try_get("adminNotificationEmail")?,
        state: row.try_get("serverAlertState")?,
        destinations: row.try_get("serverAlertDestinations")?,
    })
}

/// `serverAlertState` with what was told of each subject told here and of
/// each finding, and what the alert destinations have open when any has
/// anything - none kept when none has: every other key as it was (the
/// subjects not told here), and an old list in its place made an object, as
/// Node keeps it.
pub fn state_with(
    stored: Option<&Value>,
    subjects: &SubjectStates,
    findings: &FindingAlertState,
    destinations: Option<Value>,
) -> Value {
    let mut state = stored
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (subject, told) in subjects {
        state.insert((*subject).to_string(), subject_state_json(told));
    }
    state.insert(FINDING_ALERTS_STATE_KEY.to_string(), state_json(findings));
    match destinations {
        Some(destinations) => {
            state.insert(
                SERVER_ALERT_DESTINATIONS_STATE_KEY.to_string(),
                destinations,
            );
        }
        None => {
            state.remove(SERVER_ALERT_DESTINATIONS_STATE_KEY);
        }
    }
    Value::Object(state)
}

/// What master admins are told of OneUptime Health's findings now
/// (`tellMasterAdmins`, its findings' part): the messages a channel took.
pub async fn tell_master_admins(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    tell_master_admins_with(deps, senders, &ServerAlertDestinationSender::new(deps), now).await
}

/// [`tell_master_admins`], sending to the alert destinations through
/// `destination_sender`: first what a destination did not take when it
/// cleared, resolved again; then what the server runs on that stopped or
/// works again, and the findings, through every channel master admins
/// chose; what was told, and what each destination has open, kept when it
/// changed.
pub async fn tell_master_admins_with(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    destination_sender: &ServerAlertDestinationSender,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    tell_master_admins_as(deps, senders, destination_sender, None, now).await
}

/// Where the subjects stand, from where the server's own channels stand,
/// in place of reading them (Node's `clusterSignals` option).
pub type SubjectSignalsOf = dyn Fn(ServerSendingStates) -> SubjectSignals + Send + Sync;

/// [`tell_master_admins_with`], the subjects standing where `signals` says
/// when it is given (for the tests, as Node's `clusterSignals`), else read.
pub async fn tell_master_admins_as(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    destination_sender: &ServerAlertDestinationSender,
    signals: Option<&SubjectSignalsOf>,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let config = read_alert_config(&deps.pool).await.map_err(failed)?;
    // Where the alerts go beside the master admins.
    let destination_list = read_stored_destinations(config.destinations.as_deref(), &deps.env);
    let settings = ServerAlertSettings::of(
        config.sms_number.clone(),
        config.is_push_on,
        config.admin_notification_email.clone(),
        deps.billing_enabled,
        reach_of(&destination_list),
    );
    let server = server_name(deps);
    let mut destinations = TellDestinations::new(
        destination_list,
        config
            .state
            .as_ref()
            .and_then(|state| state.get(SERVER_ALERT_DESTINATIONS_STATE_KEY)),
        destination_sender,
        &server,
        DestinationLinks::of(deps),
        now,
    );
    // What cleared while a destination did not answer, resolved there now.
    destinations.resolve_pending().await;

    let sending = read_server_sending_states(&deps.pool, &deps.env)
        .await
        .map_err(failed)?;
    let health_url = health_url_for_text(deps);
    let out = FindingAlertsOut {
        server_name: &server,
        health_url: health_url.as_deref(),
        is_enterprise_edition: deps.is_enterprise_edition,
        senders,
    };

    // What the server runs on that stopped, or works again (`ServerAlertsUtil.plan`).
    let signals = match signals {
        Some(signals) => signals(sending.clone()),
        None => {
            read_subject_signals(
                &deps.pool,
                deps.clickhouse.as_ref(),
                deps.cache.as_ref(),
                deps.valkey.as_deref(),
                &deps.env,
                deps.enterprise_features.as_ref(),
                sending.clone(),
                now,
            )
            .await
        }
    };
    // The alarm in the server log while a global probe has been behind for minutes.
    raise_global_probes_behind_alarm(&signals, &settings, now);
    let subjects = tell_subjects(
        &deps.pool,
        &signals,
        &read_subject_states(config.state.as_ref()),
        &settings,
        out,
        &mut destinations,
        now,
    )
    .await;

    // What OneUptime Health finds to fix, through the same channels.
    let stored = config
        .state
        .as_ref()
        .and_then(|state| state.get(FINDING_ALERTS_STATE_KEY));
    let told = tell_findings(
        &deps.pool,
        stored,
        &settings,
        &sending,
        out,
        &mut destinations,
        now,
    )
    .await;

    if subjects.has_state_changed || told.has_state_changed || destinations.has_state_changed() {
        let open = destinations.has_open().then(|| destinations.to_json());
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "serverAlertState" = $2, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(state_with(
            config.state.as_ref(),
            &subjects.state,
            &told.state,
            open,
        ))
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }
    Ok(subjects.messages_told + told.messages_told)
}

/// `ServerAlerts:TellMasterAdmins` and `ServerAlerts:Standby`: one look,
/// under the instance-health lease so two servers never tell twice
/// (`runTellMasterAdminsWithLock`), recorded once it is done where Node's
/// `OwnCheckRuns` keeps it, so OneUptime Health and the standby see it ran.
/// The messages a channel took.
pub async fn tell_master_admins_server_alerts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let told = run_with_instance_health_lease(deps, SERVER_ALERTS_LEASE, || async {
        let now = Utc::now();
        let told = tell_master_admins(deps, &ServerSenders::new(deps), now).await?;
        let _ = deps
            .cache
            .set(
                OWN_CHECK_SERVER_ALERTS_KEY,
                now.to_rfc3339_opts(SecondsFormat::Millis, true),
                OWN_CHECK_RUN_TTL,
            )
            .await;
        Ok(told)
    })
    .await?;
    Ok(told.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::seed_row;
    use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration as StdDuration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn period(
        key: &str,
        opened_at: DateTime<Utc>,
        last_seen_at: DateTime<Utc>,
        closed_at: Option<DateTime<Utc>>,
        check_count: i64,
    ) -> HistoryPeriod {
        let finding = json!({
            "id": key,
            "level": "fix",
            "title": format!("Title of {key}"),
            "words": "",
            "sentence": format!("{key} is wrong."),
            "fixSentence": "Fix it.",
            "adminPath": "/admin/health/clickhouse",
            "guidePath": null,
        });
        HistoryPeriod {
            finding_key: key.to_string(),
            kind: ou_admin::health_catalogue::finding_kind(key),
            level: InstallationHealthLevel::Fix,
            last_level: InstallationHealthLevel::Fix,
            opened_at,
            last_seen_at,
            cleared_at: closed_at,
            closed_at,
            check_count,
            finding: finding.clone(),
            worst_finding: finding,
        }
    }

    fn self_hosted() -> Vec<ServerAlertChannel> {
        ServerAlertSettings::of(None, None, None, false, None).channels_for(
            ServerAlertSubject::HealthFindings,
            &ServerSendingStates::default(),
        )
    }

    fn channels(settings: &ServerAlertSettings) -> Vec<ServerAlertChannel> {
        settings.channels_for(
            ServerAlertSubject::HealthFindings,
            &ServerSendingStates::default(),
        )
    }

    #[test]
    fn settings_are_push_and_master_admins_on_a_self_hosted_server() {
        assert_eq!(
            self_hosted(),
            vec![ServerAlertChannel::Push, ServerAlertChannel::MasterAdmins]
        );
        // On a server that bills, nothing until its operator chooses.
        let cloud = ServerAlertSettings::of(None, None, Some("ops@example.com".into()), true, None);
        assert!(channels(&cloud).is_empty());
        let cloud = ServerAlertSettings::of(
            Some("+15550000000".into()),
            None,
            Some("ops@example.com".into()),
            true,
            None,
        );
        assert_eq!(
            channels(&cloud),
            vec![
                ServerAlertChannel::Sms,
                ServerAlertChannel::Email,
                ServerAlertChannel::MasterAdmins
            ]
        );
        // The alert destinations carry the alerts there too.
        let reach = DestinationReach {
            elsewhere: 1,
            on_this_server: 0,
        };
        let cloud = ServerAlertSettings::of(None, None, None, true, Some(reach));
        assert_eq!(channels(&cloud), vec![ServerAlertChannel::Destinations]);
    }

    #[test]
    fn a_message_never_goes_through_a_channel_that_cannot_send_now() {
        use crate::executors::server_sending_states::{state_of, PUSH_TURNED_OFF};
        let settings = ServerAlertSettings::of(
            Some("+15550000000".into()),
            Some(true),
            Some("ops@example.com".into()),
            false,
            Some(DestinationReach {
                elsewhere: 0,
                on_this_server: 1,
            }),
        );
        let all = channels(&settings);
        assert_eq!(
            all,
            vec![
                ServerAlertChannel::Push,
                ServerAlertChannel::Sms,
                ServerAlertChannel::Email,
                ServerAlertChannel::Destinations,
                ServerAlertChannel::MasterAdmins,
            ]
        );
        // Push turned off, SMS failing, email not set up: the destinations alone.
        let sending = ServerSendingStates {
            push: state_of(Some(PUSH_TURNED_OFF), None),
            sms: state_of(
                None,
                Some(&json!({"failingSince": "2026-12-16T09:00:00.000Z"})),
            ),
            email: state_of(Some("Nothing is set up for email."), None),
            ..ServerSendingStates::default()
        };
        assert_eq!(
            settings.channels_for(ServerAlertSubject::HealthFindings, &sending),
            vec![ServerAlertChannel::Destinations]
        );
        // A message about the email goes neither by it nor to the master
        // admins' own email; one about push not by push; neither reaches a
        // project on this server, whose pages they stop.
        assert_eq!(
            settings.channels_for(ServerAlertSubject::Email, &ServerSendingStates::default()),
            vec![ServerAlertChannel::Push, ServerAlertChannel::Sms]
        );
        assert_eq!(
            settings.channels_for(ServerAlertSubject::Push, &ServerSendingStates::default()),
            vec![
                ServerAlertChannel::Sms,
                ServerAlertChannel::Email,
                ServerAlertChannel::MasterAdmins,
            ]
        );
        assert_eq!(
            settings.channels_for(ServerAlertSubject::Backups, &ServerSendingStates::default()),
            all
        );
    }

    #[test]
    fn a_finding_seen_by_two_checks_is_told_once_it_opens() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let opened = at("2026-12-16T09:50:00Z")?;
        let periods = vec![
            period("clickhouse", opened, now, None, 2),
            // Seen once: it may come and go within a check.
            period("valkey", opened, now, None, 1),
            // Not seen lately: the record stopped.
            period(
                "migrations-pending",
                opened,
                at("2026-12-16T09:30:00Z")?,
                None,
                5,
            ),
            // Told elsewhere in Node.
            period("no-queue-workers", opened, now, None, 5),
            // Told by their own subjects: WhatsApp, and the custom channels.
            period(
                "extended-sending-channel-failing-whatsapp",
                opened,
                now,
                None,
                5,
            ),
            period(
                "custom-channel-failing-1f0c2a3e-0000-4000-8000-000000000001",
                opened,
                now,
                None,
                5,
            ),
        ];
        let plan = plan(&periods, &FindingAlertState::new(), &self_hosted(), now);
        assert_eq!(plan.messages.len(), 1);
        let message = &plan.messages[0];
        assert_eq!(message.change, FindingAlertChange::Opened);
        assert_eq!(message.items.len(), 1);
        assert_eq!(message.items[0].finding_key, "clickhouse");
        assert_eq!(message.items[0].since, "2026-12-16T09:50:00.000Z");
        let (title, body) = text(message, "status.example.com", now);
        assert_eq!(title, "To fix on status.example.com: Title of clickhouse");
        assert_eq!(
            body,
            "On status.example.com: clickhouse is wrong. See OneUptime Health in the Admin Dashboard."
        );
        assert_eq!(
            link_see_why(&body, Some("https://status.example.com/admin/health")),
            "On status.example.com: clickhouse is wrong. See OneUptime Health: https://status.example.com/admin/health"
        );

        let state = after_sending(&plan.state, message, true, now);
        let told = state.get("clickhouse").ok_or("told")?;
        assert_eq!(told.told, ServerAlertCondition::Failing);
        assert_eq!(told.told_at.as_deref(), Some("2026-12-16T10:00:00.000Z"));

        // The next look tells nothing new.
        let again = plan_after(&periods, &state, at("2026-12-16T10:05:00Z")?);
        assert!(again.messages.is_empty());
        Ok(())
    }

    fn plan_after(
        periods: &[HistoryPeriod],
        state: &FindingAlertState,
        now: DateTime<Utc>,
    ) -> FindingAlertPlan {
        plan(periods, state, &self_hosted(), now)
    }

    #[test]
    fn a_finding_told_is_told_again_a_day_later_and_when_it_clears() -> TestResult {
        let opened = at("2026-12-15T09:00:00Z")?;
        let told_at = at("2026-12-15T09:10:00Z")?;
        let mut state = FindingAlertState::new();
        state.insert(
            "clickhouse".to_string(),
            FindingAlertFindingState {
                told: ServerAlertCondition::Failing,
                opened_at: iso(opened),
                since: iso(opened),
                told_at: Some(iso(told_at)),
                tried_at: Some(iso(told_at)),
            },
        );

        // A day after it was told, it still needs fixing.
        let now = at("2026-12-16T09:15:00Z")?;
        let open = vec![period("clickhouse", opened, now, None, 300)];
        let reminder = plan_after(&open, &state, now);
        assert_eq!(reminder.messages.len(), 1);
        assert_eq!(reminder.messages[0].change, FindingAlertChange::StillOpen);
        let (title, body) = text(&reminder.messages[0], "OneUptime", now);
        assert_eq!(title, "Still to fix on OneUptime: Title of clickhouse");
        assert_eq!(
            body,
            "On OneUptime, for 24 hours: clickhouse is wrong. See OneUptime Health in the Admin Dashboard."
        );

        // It cleared: told on the next look, with how long it lasted.
        let closed_at = at("2026-12-15T12:00:00Z")?;
        let gone = vec![period("clickhouse", opened, closed_at, Some(closed_at), 30)];
        let now = at("2026-12-15T12:05:00Z")?;
        let cleared = plan_after(&gone, &state, now);
        assert_eq!(cleared.messages.len(), 1);
        assert_eq!(cleared.messages[0].change, FindingAlertChange::Cleared);
        let (title, body) = text(&cleared.messages[0], "OneUptime", now);
        assert_eq!(title, "No longer to fix on OneUptime: Title of clickhouse");
        assert_eq!(
            body,
            "On OneUptime, OneUptime Health no longer finds this: Title of clickhouse. It lasted 3 hours."
        );
        let state = after_sending(&state, &cleared.messages[0], true, now);
        assert_eq!(
            state.get("clickhouse").map(|told| told.told),
            Some(ServerAlertCondition::Working)
        );

        // A week after, it is forgotten.
        let forgotten = plan_after(&gone, &state, at("2026-12-22T12:06:00Z")?);
        assert!(forgotten.has_state_changed);
        assert!(forgotten.state.is_empty());
        Ok(())
    }

    #[test]
    fn a_message_no_channel_took_is_tried_again_an_hour_later() -> TestResult {
        let opened = at("2026-12-16T09:50:00Z")?;
        let now = at("2026-12-16T10:00:00Z")?;
        let periods = vec![period("clickhouse", opened, now, None, 2)];
        let first = plan_after(&periods, &FindingAlertState::new(), now);
        let state = after_sending(&first.state, &first.messages[0], false, now);
        let tried = state.get("clickhouse").ok_or("tried")?;
        assert_eq!(tried.told, ServerAlertCondition::Working);
        assert_eq!(tried.told_at, None);

        let soon = at("2026-12-16T10:30:00Z")?;
        let periods = vec![period("clickhouse", opened, soon, None, 8)];
        assert!(plan_after(&periods, &state, soon).messages.is_empty());
        let later = at("2026-12-16T11:00:00Z")?;
        let periods = vec![period("clickhouse", opened, later, None, 14)];
        assert_eq!(plan_after(&periods, &state, later).messages.len(), 1);
        Ok(())
    }

    #[test]
    fn several_findings_are_told_by_name() -> TestResult {
        let opened = at("2026-12-16T09:00:00Z")?;
        let now = at("2026-12-16T10:00:00Z")?;
        let periods: Vec<HistoryPeriod> = [
            "clickhouse",
            "valkey",
            "postgres",
            "migrations-pending",
            "background-jobs-failing",
        ]
        .iter()
        .map(|key| period(key, opened, now, None, 3))
        .collect();
        let plan = plan_after(&periods, &FindingAlertState::new(), now);
        let (title, body) = text(&plan.messages[0], "OneUptime", now);
        assert_eq!(title, "5 things to fix on OneUptime");
        assert_eq!(
            body,
            "On OneUptime, 5 things need fixing: Title of clickhouse, Title of valkey, Title of postgres and 2 more. See OneUptime Health in the Admin Dashboard."
        );
        let two = FindingAlertMessage {
            items: plan.messages[0].items[..2].to_vec(),
            ..plan.messages[0].clone()
        };
        assert_eq!(names(&two.items), "Title of clickhouse and Title of valkey");

        // Multi-finding Cleared (>3 items -> "and 2 more") & <=3 items, plus multi-finding StillOpen!
        let cleared_many = FindingAlertMessage {
            change: FindingAlertChange::Cleared,
            ..plan.messages[0].clone()
        };
        let (ct_many, cb_many) = text(&cleared_many, "OneUptime", now);
        assert_eq!(ct_many, "5 things no longer to fix on OneUptime");
        assert!(cb_many.contains("and 2 more"));
        let cleared_two = FindingAlertMessage {
            change: FindingAlertChange::Cleared,
            ..two.clone()
        };
        let (_ct_two, cb_two) = text(&cleared_two, "OneUptime", now);
        assert!(!cb_two.contains("more"));
        let still_many = FindingAlertMessage {
            change: FindingAlertChange::StillOpen,
            ..plan.messages[0].clone()
        };
        let (st_many, sb_many) = text(&still_many, "OneUptime", now);
        assert_eq!(st_many, "5 things still to fix on OneUptime");
        assert!(sb_many.contains("for a day or more"));
        Ok(())
    }

    #[test]
    fn how_long_is_said_in_the_largest_whole_unit() {
        assert_eq!(for_how_long(Duration::seconds(10)), "1 minute");
        assert_eq!(for_how_long(Duration::minutes(12)), "12 minutes");
        assert_eq!(for_how_long(Duration::minutes(61)), "1 hour");
        assert_eq!(for_how_long(Duration::hours(47)), "47 hours");
        assert_eq!(for_how_long(Duration::hours(50)), "2 days");
        assert_eq!(for_how_long(Duration::minutes(-5)), "1 minute");
    }

    #[test]
    fn the_state_is_read_strictly_and_kept_beside_the_rest() {
        let stored = json!({
            "email": {"told": "failing", "toldAt": "2026-12-16T09:00:00.000Z"},
            "findings": {
                "clickhouse": {"told": "failing", "openedAt": "2026-12-16T09:00:00.000Z", "toldAt": "2026-12-16T09:01:00.000Z"},
                "broken": {"told": "maybe", "openedAt": "2026-12-16T09:00:00.000Z"},
                "no-time": {"told": "working", "openedAt": "yesterday"}
            }
        });
        let state = read_state(stored.get(FINDING_ALERTS_STATE_KEY));
        assert_eq!(state.len(), 1);
        let told = state.get("clickhouse").cloned();
        assert_eq!(
            told,
            Some(FindingAlertFindingState {
                told: ServerAlertCondition::Failing,
                opened_at: "2026-12-16T09:00:00.000Z".to_string(),
                since: "2026-12-16T09:00:00.000Z".to_string(),
                told_at: Some("2026-12-16T09:01:00.000Z".to_string()),
                tried_at: None,
            })
        );
        let kept = state_with(Some(&stored), &SubjectStates::new(), &state, None);
        assert_eq!(kept["email"], stored["email"]);
        assert_eq!(kept["findings"]["clickhouse"]["triedAt"], Value::Null);
        assert!(kept["findings"].get("broken").is_none());
        assert!(kept.get(SERVER_ALERT_DESTINATIONS_STATE_KEY).is_none());
        // The list an earlier release wrote becomes Node's object.
        let from_list = state_with(
            Some(&json!(["clickhouse"])),
            &SubjectStates::new(),
            &state,
            None,
        );
        assert!(from_list.is_object());
        assert_eq!(from_list["findings"]["clickhouse"]["told"], "failing");
        // What the destinations have open is kept while any has anything.
        let open = json!({"a": {"self-heartbeat": {"openedAt": "2026-12-16T09:00:00.000Z"}}});
        let with_open = state_with(
            Some(&stored),
            &SubjectStates::new(),
            &state,
            Some(open.clone()),
        );
        assert_eq!(with_open[SERVER_ALERT_DESTINATIONS_STATE_KEY], open);
        let closed = state_with(Some(&with_open), &SubjectStates::new(), &state, None);
        assert!(closed.get(SERVER_ALERT_DESTINATIONS_STATE_KEY).is_none());
        assert_eq!(closed["email"], stored["email"]);
    }

    #[test]
    fn an_alert_opens_the_findings_page_the_edition_draws() {
        assert_eq!(
            finding_path("clickhouse", Some("/admin/health/clickhouse"), false),
            "/admin/health/clickhouse"
        );
        assert_eq!(
            finding_path("postgres", Some("/admin/health/postgres"), false),
            "/admin/health"
        );
        assert_eq!(
            finding_path("postgres", Some("/admin/health/postgres"), true),
            "/admin/health/postgres"
        );
        assert_eq!(
            finding_path("queue-backlog-Worker", Some("/admin/health/queues"), false),
            "/admin/health/queues"
        );
        assert_eq!(finding_path("valkey", None, true), "/admin/health");
    }

    #[test]
    fn a_body_is_emailed_escaped_a_line_break_for_each_line() {
        assert_eq!(
            email_message("A <b> & \"c\" 'd'\nnext\r\nlast"),
            "A &lt;b&gt; &amp; &quot;c&quot; &#39;d&#39;<br>\nnext<br>\nlast"
        );
    }

    #[test]
    fn an_email_speaks_for_a_finding_while_its_notification_is_on() -> TestResult {
        let now = at("2026-12-16T10:00:00Z")?;
        let active = (
            "NotificationActive".to_string(),
            None,
            at("2026-12-16T08:00:00Z")?,
        );
        assert!(is_finding_told_by(
            Some(&active),
            ServerAlertCondition::Failing,
            now
        ));
        assert!(!is_finding_told_by(
            Some(&active),
            ServerAlertCondition::Working,
            now
        ));
        let resolved = (
            "Resolved".to_string(),
            Some(json!({"resolvedEmailDelivered": true})),
            at("2026-12-16T09:30:00Z")?,
        );
        assert!(is_finding_told_by(
            Some(&resolved),
            ServerAlertCondition::Working,
            now
        ));
        assert!(!is_finding_told_by(
            Some(&resolved),
            ServerAlertCondition::Working,
            at("2026-12-16T10:31:00Z")?
        ));
        assert!(!is_finding_told_by(
            None,
            ServerAlertCondition::Failing,
            now
        ));
        Ok(())
    }

    struct CountingSenders {
        allow: bool,
        pushes: AtomicUsize,
        sms: AtomicUsize,
        emails: AtomicUsize,
    }

    #[async_trait]
    impl ServerAlertSenders for CountingSenders {
        async fn push(&self, _title: &str, _body: &str, _action: &str, _tag: &str) -> bool {
            self.pushes.fetch_add(1, Ordering::SeqCst);
            self.allow
        }
        async fn sms(&self, _to: &str, _text: &str) -> bool {
            self.sms.fetch_add(1, Ordering::SeqCst);
            self.allow
        }
        async fn email(&self, _to: &str, _title: &str, _body: &str) -> bool {
            self.emails.fetch_add(1, Ordering::SeqCst);
            self.allow
        }
    }

    #[tokio::test]
    async fn live_server_senders_tell_findings_tell_subjects_and_job_end_to_end() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
        let mut deps = ExecutorDeps::new(pool.clone(), pg_service, cache);
        if let Ok(ch_url) = std::env::var("OU_TEST_CLICKHOUSE_URL") {
            if let Ok(ch) = ClickHouseClient::new(ClickHouseConfig::new(ch_url)) {
                deps = deps.with_clickhouse(ch);
            }
        }
        if let Ok(vk_url) = std::env::var("OU_TEST_VALKEY_URL") {
            if let Ok(vk) = ValkeyCacheBackend::connect(&vk_url).await {
                deps = deps.with_valkey(Arc::new(vk));
            }
        }
        let now = Utc::now();

        // 1. ServerSenders with no master-admin devices, then iOS + Android devices, SMS, Email.
        let senders = ServerSenders::new(&deps);
        assert!(format!("{senders:?}").contains("ServerSenders"));
        let push_none = senders.send_push("T", "B", "/admin/health", "a").await;
        assert!(!push_none.took);

        let admin_id = Uuid::new_v4();
        seed_row(
            &pool,
            "",
            "User",
            json!({
                "_id": admin_id,
                "email": "master@example.com",
                "name": "Master",
                "isMasterAdmin": true,
                "isDisabled": false,
                "isBlocked": false
            }),
        )
        .await?;
        let push_proj_id = Uuid::new_v4();
        let push_pid_str = push_proj_id.to_string();
        seed_row(
            &pool,
            &push_pid_str,
            "Project",
            json!({ "_id": push_proj_id, "name": "PushProj", "slug": "push-proj" }),
        )
        .await?;
        for (dtype, tok) in [
            ("ios", "ExponentPushToken[ios]"),
            ("android", "ExponentPushToken[and]"),
        ] {
            seed_row(
                &pool,
                &push_pid_str,
                "UserPush",
                json!({
                    "userId": admin_id,
                    "deviceToken": tok,
                    "deviceType": dtype,
                    "deviceName": "Phone",
                    "isVerified": true
                }),
            )
            .await?;
        }
        // Without Expo mock or SMS/SMTP configured, all three fail cleanly and exercise ServerSenders.
        assert!(!senders.push("Title", "Body", "/admin/health", "a").await);
        assert!(!senders.sms("+15551234567", "Body").await);
        assert!(!senders.email("master@example.com", "Title", "Body").await);
        let admins = read_master_admins(&pool).await?;
        assert_eq!(admins.len(), 1);
        assert_eq!(admins[0].email, "master@example.com");

        // 2. are_findings_told_by_email against live InstanceHealthLog.
        assert!(!are_findings_told_by_email(&pool, &[], ServerAlertCondition::Failing, now).await);
        assert!(
            !are_findings_told_by_email(
                &pool,
                &["unknown-kind"],
                ServerAlertCondition::Failing,
                now
            )
            .await
        );
        seed_row(
            &pool,
            "",
            "InstanceHealthLog",
            json!({
                "eventType": "QueueBacklogNotification",
                "status": "NotificationActive",
                "message": "Queue backlog notification active",
                "metadata": {},
                "createdAt": now.to_rfc3339()
            }),
        )
        .await?;
        assert!(
            are_findings_told_by_email(
                &pool,
                &["queue-backlog"],
                ServerAlertCondition::Failing,
                now
            )
            .await
        );
        assert!(
            !are_findings_told_by_email(
                &pool,
                &["queue-backlog"],
                ServerAlertCondition::Working,
                now
            )
            .await
        );

        // 3. Seed an open HealthFindingHistory period (check_count = 3) so tell_findings fires!
        let opened = now - Duration::minutes(10);
        let finding_json = json!({
            "id": "tls-cert",
            "level": "fix",
            "title": "TLS cert expiring",
            "sentence": "TLS cert expires tomorrow.",
            "fixSentence": "Renew it.",
            "adminPath": "/admin/health"
        });
        sqlx::query(
            r#"INSERT INTO "InstanceHealthFindingPeriod"
               ("_id", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt",
                "checkCount", "clearCheckCount", "worstFinding", "lastFinding", "version",
                "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'fix', 'fix', $4, $5, 3, 0, $6::jsonb, $6::jsonb, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind("tls-cert")
        .bind("tls-cert")
        .bind(opened)
        .bind(now)
        .bind(&finding_json)
        .execute(&pool)
        .await?;

        // Configure GlobalConfig with SendGrid + SMS + Admin Email + Push enabled (and clear failing health recorded by step 1), and run tell_master_admins_with!
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "serverAlertPhoneNumber" = '+15550001111',
                   "isServerAlertPushOn" = TRUE,
                   "adminNotificationEmail" = 'ops@example.com',
                   "emailServerType" = 'Sendgrid',
                   "sendgridApiKey" = 'sg-test-key',
                   "sendgridFromEmail" = 'noreply@example.com',
                   "sendgridFromName" = 'OneUptime',
                   "serverSendingHealth" = NULL
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;
        let dest_sender = ServerAlertDestinationSender::new(&deps);
        let ok_senders = CountingSenders {
            allow: true,
            pushes: AtomicUsize::new(0),
            sms: AtomicUsize::new(0),
            emails: AtomicUsize::new(0),
        };
        let told = tell_master_admins_with(&deps, &ok_senders, &dest_sender, now).await?;
        assert!(told >= 1);
        assert!(
            ok_senders.pushes.load(Ordering::SeqCst)
                + ok_senders.sms.load(Ordering::SeqCst)
                + ok_senders.emails.load(Ordering::SeqCst)
                >= 1
        );

        // Also exercise all-channels-refused branch in tell_findings + MasterAdmins fallback!
        let fail_senders = CountingSenders {
            allow: false,
            pushes: AtomicUsize::new(0),
            sms: AtomicUsize::new(0),
            emails: AtomicUsize::new(0),
        };
        let settings = ServerAlertSettings::of(
            Some("+15550001111".into()),
            Some(true),
            Some("ops@example.com".into()),
            false,
            None,
        );
        let out = FindingAlertsOut {
            server_name: "OneUptime",
            health_url: Some("https://status.example.com/admin/health"),
            is_enterprise_edition: false,
            senders: &fail_senders,
        };
        assert!(format!("{out:?}").contains("FindingAlertsOut"));
        let mut dests = TellDestinations::new(
            Vec::new(),
            None,
            &dest_sender,
            "OneUptime",
            DestinationLinks::of(&deps),
            now,
        );
        let res_fail = tell_findings(
            &pool,
            None,
            &settings,
            &ServerSendingStates::default(),
            out,
            &mut dests,
            now,
        )
        .await;
        assert_eq!(res_fail.messages_told, 0);
        assert!(res_fail.has_state_changed);
        // Exercise Push, Sms, Email channels when all server sending states have no setup problem.
        let working_all = ServerSendingStates {
            email: crate::executors::server_sending_states::state_of(None, None),
            sms: crate::executors::server_sending_states::state_of(None, None),
            call: crate::executors::server_sending_states::state_of(None, None),
            push: crate::executors::server_sending_states::state_of(None, None),
        };
        let out_ok = FindingAlertsOut {
            senders: &ok_senders,
            ..out
        };
        let res_ok = tell_findings(
            &pool,
            None,
            &settings,
            &working_all,
            out_ok,
            &mut dests,
            now,
        )
        .await;
        assert_eq!(res_ok.messages_told, 1);

        // 4. tell_master_admins_server_alerts with expired deadline & live lease!
        let expired = JobDeadline::with_timeout(StdDuration::from_secs(60));
        expired.end(DeadlineReason::Timeout("expired".into()));
        assert_eq!(tell_master_admins_server_alerts(&deps, &expired).await?, 0);
        let _ = tell_master_admins_server_alerts(&deps, &JobDeadline::none()).await?;
        Ok(())
    }
}
