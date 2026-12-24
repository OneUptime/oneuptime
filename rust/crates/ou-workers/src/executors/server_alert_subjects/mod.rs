//! The server's own outage notification subjects (Node's
//! `Types/ServerSending/ServerAlerts.ts`, `ServerAlertsUtil.plan`, and
//! `Workers/Jobs/ServerAlerts/TellMasterAdmins.ts`): master admins are told
//! when something the server runs on stops working, and when it works again.
//!
//! Each subject is told by Node's rules: only a change, the first look
//! noting where it stands (and telling one that fails already, but the
//! server's own SMS, calls and push, which it only notes); a day on, again,
//! while it fails still; at most one message about it an hour, but the
//! all-clear after a message that it stopped, which goes out on the next
//! look; never through the channel it is about; and when no channel takes
//! it, tried again an hour later. What is deleted or switched off while it
//! fails is over, but does not work again: the alert destinations close what
//! they have open about it, and nobody else hears of it. What was told is kept in
//! `GlobalConfig."serverAlertState"` under each subject's name, as Node kept
//! it.
//!
//! The subjects told here, with Node's readers:
//! - `email`, `sms`, `call`, `push`: where the server's own channels stand
//!   (`ServerSendingStatus`, [`read_server_sending_states`]);
//! - `whatsapp`, `telegram`: where the server's own WhatsApp and Telegram
//!   stand (`ServerChannelAlerts`, [`read_extended_channel_states`]);
//! - `customChannels`: a custom notification channel that is on stops
//!   delivering pages (`CustomChannelAlerts`, `read_custom_channels_that_are_on`);
//! - `slackApp`, `microsoftTeamsApp`: the server's own Slack or Microsoft
//!   Teams app, which worked with its settings, stops working: Slack's
//!   requests refused for their signature or its client credentials refused;
//!   Entra refusing the Teams app, the Bot Framework refusing its bot, or the
//!   bot refusing what Teams sends it (`WorkspaceAppAlerts`, read from the
//!   entries the apps' code and `MicrosoftTeams:CheckApp` write, by
//!   [`SlackAppSettings::status`] and [`MicrosoftTeamsAppSettings::status`]);
//! - `globalProbes`: none of the server's global probes reports
//!   (`ServerSendingStatus.getGlobalProbesStatus`);
//! - `globalProbesBehind`: a reporting global probe falls behind on its
//!   monitor checks or device polls (`GlobalProbesBehind`,
//!   [`read_global_probes_behind`]), with an alarm in the server log while
//!   one has been behind for minutes ([`global_probes_behind_alarm`]);
//! - `globalProbesDisconnected`: a global probe stops reporting while
//!   another still reports, each one named once
//!   (`GlobalProbesDisconnectedUtil`, [`read_global_probes_disconnected`]);
//! - `probeWorkRefused`: an App replica answers most probe requests for
//!   work busy, its episode of refusing them kept in the view it writes to
//!   Valkey (`ProbeWorkRefusals`, [`read_work_refusals`]);
//! - `globalRunners`: a global Runner that heartbeated once is marked
//!   offline by `Runner:UpdateLiveStatus` (`GlobalRunnerHeartbeats.getOutage`,
//!   `read_global_runners`);
//! - `valkeyPressure`: Valkey under memory or eviction pressure
//!   (`evaluateValkeyPressure`, [`valkey_pressure`] of
//!   [`read_valkey_health`]);
//! - `backgroundWork`: no server takes jobs from paging's, notifications' or
//!   the scheduled jobs' queue, or their scheduled jobs are late
//!   (`QueueLiveness`, read from `ou_jobs`);
//! - `postgresConnections`: PostgreSQL's connections nearly all used
//!   (`readPostgresConnectionCounts`);
//! - `clickhouseBackpressure`: ClickHouse pushes back on the telemetry's
//!   inserts, so ingest pauses (`TelemetryInsertBackpressure.isActive`,
//!   the marker the telemetry writer keeps in Valkey);
//! - `clickhouseDisk`: ClickHouse's fullest disk almost full
//!   (`readClickhouseDisks`, `readClickhouseDiskSettings`);
//! - `backups`: the server's backups fail or stop, as the server setup
//!   checklist's Backups step reads them (`BackupAlerts`, [`read_backups`]);
//!   told again a day on, but scheduled backups a master admin turned off,
//!   told once (#13089).

mod gone;
mod planning;
mod signals;
mod telling;
#[cfg(test)]
mod tests;
mod wording;

pub use gone::is_outage_over;
pub use planning::*;
pub use signals::*;
pub use telling::*;
pub use wording::*;

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::executors::finding_alerts::{ServerAlertCondition, ServerAlertSubject};

/// At most one message about a subject an hour (`SERVER_ALERT_MIN_INTERVAL_MS`).
pub const SERVER_ALERT_MIN_INTERVAL: Duration = Duration::hours(1);

/// A subject that fails still is told again a day after it was last told
/// (`SERVER_ALERT_REMINDER_MS`).
pub const SERVER_ALERT_REMINDER: Duration = Duration::hours(24);

/// The subjects told here, in Node's order (`SUBJECTS`).
pub const SUBJECTS_TOLD: [ServerAlertSubject; 20] = [
    ServerAlertSubject::Email,
    ServerAlertSubject::Sms,
    ServerAlertSubject::Call,
    ServerAlertSubject::Push,
    ServerAlertSubject::WhatsApp,
    ServerAlertSubject::Telegram,
    ServerAlertSubject::CustomChannels,
    ServerAlertSubject::SlackApp,
    ServerAlertSubject::MicrosoftTeamsApp,
    ServerAlertSubject::GlobalProbes,
    ServerAlertSubject::GlobalProbesBehind,
    ServerAlertSubject::GlobalProbesDisconnected,
    ServerAlertSubject::GlobalRunners,
    ServerAlertSubject::ProbeWorkRefused,
    ServerAlertSubject::BackgroundWork,
    ServerAlertSubject::ValkeyPressure,
    ServerAlertSubject::PostgresConnections,
    ServerAlertSubject::ClickhouseBackpressure,
    ServerAlertSubject::ClickhouseDisk,
    ServerAlertSubject::Backups,
];

/// The queues of paging, notifications and the scheduled jobs (`BACKGROUND_WORK_QUEUES`).
pub const BACKGROUND_WORK_QUEUES: [&str; 3] = ["WorkerCritical", "WorkerNotifications", "Worker"];

/// The order queues are named in (`QUEUE_NAMING_ORDER`).
pub(super) const QUEUE_NAMING_ORDER: [&str; 5] = [
    PAGING_QUEUE,
    NOTIFICATIONS_QUEUE,
    "Worker",
    "RecordCreatedFollowUp",
    "MonitorIngest",
];

/// On-call paging's queue (`PAGING_QUEUE`).
pub(super) const PAGING_QUEUE: &str = "WorkerCritical";

/// Subscriber notifications' queue (`NOTIFICATIONS_QUEUE`).
pub(super) const NOTIFICATIONS_QUEUE: &str = "WorkerNotifications";

/// PostgreSQL's connections nearly full at this share (`POSTGRES_CONNECTIONS_FIX_PERCENT`).
pub const POSTGRES_CONNECTIONS_FIX_PERCENT: f64 = 90.0;

/// Healthy again only below this share (`POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT`).
pub const POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT: f64 = 80.0;

/// ClickHouse's disk is near its limit at this share unless a master admin
/// chose another (`CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT`).
pub(super) const CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT: f64 = 80.0;

/// And critical at this share at least (`CLICKHOUSE_DISK_CRITICAL_PERCENT`).
pub(super) const CLICKHOUSE_DISK_CRITICAL_PERCENT: f64 = 90.0;

/// Room again this far below critical (`CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT`).
pub(super) const CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT: f64 = 5.0;

/// How long a read of a datastore may take before nothing is said of it.
pub(super) const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long an email that said a condition is over speaks for it
/// (`CAPACITY_RESOLVED_EMAIL_COVERS_MS`).
pub(super) const CAPACITY_RESOLVED_EMAIL_COVERS: Duration = Duration::hours(1);

pub(super) const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

// ============================================================================
// What was told
// ============================================================================

/// What is kept of one subject (`ServerAlertSubjectState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectState {
    /// What it was last told as.
    pub told: ServerAlertCondition,
    /// When it was last told, through any channel.
    pub told_at: Option<String>,
    /// When it was last tried, told or not.
    pub tried_at: Option<String>,
    /// Of a thing told of one by one, those named (kept as it was read).
    pub about: Option<Vec<String>>,
    /// While it fails: when master admins were first told it stopped.
    pub since: Option<String>,
}

/// What is kept of each subject, by its name (`ServerAlertState`).
pub type SubjectStates = BTreeMap<&'static str, SubjectState>;

pub(super) fn read_time(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|_| text.to_string())
}

pub(super) fn read_subject_state(value: Option<&Value>) -> Option<SubjectState> {
    let json = value.and_then(Value::as_object)?;
    let told = ServerAlertCondition::read(json.get("told"))?;
    let about = json.get("about").and_then(Value::as_array).map(|about| {
        about
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    });
    let since = read_time(json.get("since")).filter(|_| told == ServerAlertCondition::Failing);
    Some(SubjectState {
        told,
        told_at: read_time(json.get("toldAt")),
        tried_at: read_time(json.get("triedAt")),
        about,
        since,
    })
}

/// What `serverAlertState` keeps of the subjects told here
/// (`ServerAlertsUtil.readState`); anything that does not read is left out.
pub fn read_subject_states(stored: Option<&Value>) -> SubjectStates {
    let Some(stored) = stored.and_then(Value::as_object) else {
        return SubjectStates::new();
    };
    SUBJECTS_TOLD
        .iter()
        .filter_map(|subject| {
            read_subject_state(stored.get(subject.name())).map(|state| (subject.name(), state))
        })
        .collect()
}

/// One subject's state as Node writes it.
pub fn subject_state_json(state: &SubjectState) -> Value {
    let mut json = Map::new();
    json.insert("told".to_string(), json!(state.told.name()));
    json.insert("toldAt".to_string(), json!(state.told_at));
    json.insert("triedAt".to_string(), json!(state.tried_at));
    if let Some(about) = &state.about {
        json.insert("about".to_string(), json!(about));
    }
    if let Some(since) = &state.since {
        json.insert("since".to_string(), json!(since));
    }
    Value::Object(json)
}

pub(super) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(super) fn parse(at: Option<&str>) -> Option<DateTime<Utc>> {
    at.and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}
