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
//! it, tried again an hour later. What was told is kept in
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

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_jobs::{PgJobQueue, OVERDUE_SCHEDULED_JOB_AFTER};
use ou_notifications::twilio_errors::twilio_error_code_meaning;
use ou_notifications::workspace_app_health::{
    read_workspace_app_health, MicrosoftTeamsAppSettings, SlackAppSettings, WorkspaceApp,
    WorkspaceAppProblem, WorkspaceAppState, WorkspaceAppStatus,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::executors::finding_alerts::{
    for_how_long, ServerAlertChannel, ServerAlertCondition, ServerAlertSettings,
    ServerAlertSubject, SERVER_ALERT_SEE_WHY,
};
use crate::executors::server_sending_states::{
    read_extended_channel_states, ServerChannelState, ServerExtendedChannel,
    ServerExtendedChannelState, ServerSendingState, ServerSendingStates,
};
use crate::probe_behind::{read_global_probes_behind, GlobalProbeBehind, BEHIND_ON_DEVICE_POLLS};
use ou_admin::clickhouse_health::INSERT_BACKPRESSURE_KEY;
use ou_admin::custom_channels::{read_custom_channels_that_are_on, CustomChannelFact};
use ou_admin::global_probes_disconnected::{
    read_global_probes_disconnected, DisconnectedGlobalProbe, GlobalProbesDisconnected,
};
use ou_admin::own_work::{read_global_runners, GlobalRunner};
use ou_admin::probe_scheduling::PROBE_SCHEDULING_METRICS_KEY;
use ou_admin::probe_work_refusals::{
    read_work_refusals, refused_probe_count, refusing_since, ProbeWorkRefusals,
};
use ou_admin::server_setup_backups::{
    evaluate_backups, read_backup_schedule, read_backup_script_run, read_last_backup, BackupFacts,
    BackupMadeBy, BackupScheduleStop, BackupsStatus, BACKUPS_FEATURE, BACKUP_STALE_AFTER_DAYS,
};
use ou_admin::valkey_health::{
    read_valkey_health, valkey_pressure, ValkeyPressure, COUNTER_READINGS_KEY,
    DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::server_products::SERVER_PRODUCTS_ENV_VAR;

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
const QUEUE_NAMING_ORDER: [&str; 5] = [
    PAGING_QUEUE,
    NOTIFICATIONS_QUEUE,
    "Worker",
    "RecordCreatedFollowUp",
    "MonitorIngest",
];

/// On-call paging's queue (`PAGING_QUEUE`).
const PAGING_QUEUE: &str = "WorkerCritical";

/// Subscriber notifications' queue (`NOTIFICATIONS_QUEUE`).
const NOTIFICATIONS_QUEUE: &str = "WorkerNotifications";

/// PostgreSQL's connections nearly full at this share (`POSTGRES_CONNECTIONS_FIX_PERCENT`).
pub const POSTGRES_CONNECTIONS_FIX_PERCENT: f64 = 90.0;

/// Healthy again only below this share (`POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT`).
pub const POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT: f64 = 80.0;

/// ClickHouse's disk is near its limit at this share unless a master admin
/// chose another (`CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT`).
const CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT: f64 = 80.0;

/// And critical at this share at least (`CLICKHOUSE_DISK_CRITICAL_PERCENT`).
const CLICKHOUSE_DISK_CRITICAL_PERCENT: f64 = 90.0;

/// Room again this far below critical (`CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT`).
const CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT: f64 = 5.0;

/// How long a read of a datastore may take before nothing is said of it.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long an email that said a condition is over speaks for it
/// (`CAPACITY_RESOLVED_EMAIL_COVERS_MS`).
const CAPACITY_RESOLVED_EMAIL_COVERS: Duration = Duration::hours(1);

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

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

fn read_time(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|_| text.to_string())
}

fn read_subject_state(value: Option<&Value>) -> Option<SubjectState> {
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

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse(at: Option<&str>) -> Option<DateTime<Utc>> {
    at.and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

// ============================================================================
// Where each subject stands
// ============================================================================

/// How many global probes the server has, and how many report
/// (`ServerGlobalProbesStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalProbesCount {
    /// Its global probes.
    pub total: i64,
    /// Those connected.
    pub reporting: i64,
}

/// Whether a server takes the background work (`ServerAlertBackgroundWorkSignal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWorkSignal {
    /// A queue no server works, or scheduled jobs late.
    pub is_failing: bool,
    /// The queues no server works, in naming order.
    pub without_workers: Vec<String>,
    /// The queue with the most scheduled jobs late, and how many.
    pub overdue: Option<(String, u64)>,
}

/// PostgreSQL's connections (`ServerAlertPostgresConnectionsSignal`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostgresConnectionsSignal {
    /// At the line OneUptime Health calls something to fix.
    pub is_failing: bool,
    /// The backends connected.
    pub active_connections: i64,
    /// The connections that can be used.
    pub max_connections: i64,
    /// Their share, rounded.
    pub utilization_percent: i64,
}

/// ClickHouse's fullest disk (`ServerAlertClickhouseDiskSignal`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDiskSignal {
    /// Critical on Health > Capacity.
    pub is_failing: bool,
    /// Its ClickHouse host.
    pub host: String,
    /// Its name.
    pub disk_name: String,
    /// How full it is.
    pub percent: f64,
    /// Where it is critical.
    pub critical_percent: f64,
}

/// The global probes behind (`getBehindText`): one by what it is behind
/// on, several by name, and the all-clear with how many do not report.
fn global_probes_behind_text(
    is_failing: bool,
    server: &str,
    probes: Option<GlobalProbesCount>,
    behind: &[GlobalProbeBehind],
) -> (String, String) {
    if !is_failing {
        let total = probes.map_or(0, |probes| probes.total);
        let silent = (total - probes.map_or(0, |probes| probes.reporting)).max(0);
        let body = if silent > 0 {
            format!(
                "Global probes of {server} keep up again: none that reports is behind. {silent} of {total} {} not report.",
                if silent == 1 { "does" } else { "do" }
            )
        } else {
            format!("Global probes of {server} keep up again: none is behind.")
        };
        return (format!("Global probes of {server} keep up again"), body);
    }
    // Each probe once, with what it is behind on, in the order read.
    let mut by_probe: Vec<(Uuid, String, Vec<&str>)> = Vec::new();
    for entry in behind {
        match by_probe.iter_mut().find(|(id, _, _)| *id == entry.id) {
            Some((_, _, work)) => work.push(entry.work),
            None => {
                let name = entry.name.trim();
                let name = if name.is_empty() {
                    "A global probe".to_string()
                } else {
                    name.to_string()
                };
                by_probe.push((entry.id, name, vec![entry.work]));
            }
        }
    }
    let [(_, name, work)] = by_probe.as_slice() else {
        let names: Vec<&str> = by_probe.iter().map(|(_, name, _)| name.as_str()).collect();
        return (
            format!("{} global probes of {server} are behind", by_probe.len()),
            format!(
                "{} global probes of {server} are behind: {}. What they check is checked less often than set. {SERVER_ALERT_SEE_WHY}",
                by_probe.len(),
                names.join(", ")
            ),
        );
    };
    let on_devices = work.contains(&BEHIND_ON_DEVICE_POLLS);
    let on_monitors = work.iter().any(|work| *work != BEHIND_ON_DEVICE_POLLS);
    let what = match (on_monitors, on_devices) {
        (true, true) => "its monitors and devices are checked less often than set",
        (false, true) => "its network devices are polled less often than set",
        _ => "its monitors are checked less often than set",
    };
    (
        format!("Global probe {name} of {server} is behind"),
        format!("Global probe {name} of {server} is behind: {what}. {SERVER_ALERT_SEE_WHY}"),
    )
}

/// A global probe behind this long raises the alarm in the server log
/// (`GLOBAL_PROBES_BEHIND_ALARM_AFTER_MS`): long past a probe that restarted
/// and is catching up, and still within the first minutes of one handed
/// nothing.
pub const GLOBAL_PROBES_BEHIND_ALARM_AFTER: Duration = Duration::minutes(5);

/// The alarm the server log says while a global probe has been behind for
/// minutes, whatever master admins are told (`GlobalProbesBehind.getAlarmText`),
/// without the `Probe alarm:` before it; none while none has been behind that
/// long. `channels` are those its outage notification can go by now: none
/// says so, and where to turn one on.
pub fn global_probes_behind_alarm(
    behind: &[GlobalProbeBehind],
    channels: &[ServerAlertChannel],
    now: DateTime<Utc>,
) -> Option<String> {
    let entries: Vec<&GlobalProbeBehind> = behind
        .iter()
        .filter(|entry| now - entry.since >= GLOBAL_PROBES_BEHIND_ALARM_AFTER)
        .collect();
    if entries.is_empty() {
        return None;
    }
    let probes: Vec<String> = entries
        .iter()
        .map(|entry| {
            let name = entry.name.trim();
            let name = if name.is_empty() {
                entry.id.to_string()
            } else {
                name.to_string()
            };
            let work = if entry.work == BEHIND_ON_DEVICE_POLLS {
                "network device polls"
            } else {
                "monitor checks"
            };
            let by = entry
                .behind_by_ms
                .filter(|by| *by > 0)
                .map(|by| format!(", behind by {}", for_how_long(Duration::milliseconds(by))))
                .unwrap_or_default();
            format!("{name} on {work} since {}{by}", iso(entry.since))
        })
        .collect();
    let told = if channels.is_empty() {
        "No master admin is told: no Outage Notifications channel can carry it. Turn one on in the Admin Dashboard, under Settings > Emails.".to_string()
    } else {
        let words: Vec<&str> = channels
            .iter()
            .map(|channel| match channel {
                ServerAlertChannel::Push => "push",
                ServerAlertChannel::Sms => "SMS",
                ServerAlertChannel::Email => "the Admin Notification Email",
                ServerAlertChannel::Destinations => "the alert destinations",
                ServerAlertChannel::MasterAdmins => "their own email when nothing else takes it",
            })
            .collect();
        format!(
            "Master admins are told by {} (Outage Notifications).",
            words.join(", ")
        )
    };
    let mut ids: Vec<Uuid> = entries.iter().map(|entry| entry.id).collect();
    ids.sort();
    ids.dedup();
    let subject = if ids.len() == 1 {
        "a global probe has been behind".to_string()
    } else {
        format!("{} global probes have been behind", ids.len())
    };
    Some(format!(
        "{subject} for {} minutes or more: {}. Their checks wait more than a minute past their time, so they run less often than set, or not at all. OneUptime Health in the Admin Dashboard lists them, and /metrics/probe-scheduling shows how the App replicas hand out probe work. {told}",
        GLOBAL_PROBES_BEHIND_ALARM_AFTER.num_minutes(),
        probes.join("; ")
    ))
}

/// Says the alarm in the server log as Node's `ProbeAlarmLog` does: an
/// error line, found by `Probe alarm:` and the `oneuptime.probe.alarm`
/// attribute, each time the job looks while it lasts. Never in the way of
/// telling master admins.
pub fn raise_global_probes_behind_alarm(
    signals: &SubjectSignals,
    settings: &ServerAlertSettings,
    now: DateTime<Utc>,
) {
    let Some(behind) = signals.global_probes_behind.as_deref() else {
        return;
    };
    let channels = settings.channels_for(ServerAlertSubject::GlobalProbesBehind, &signals.sending);
    if let Some(text) = global_probes_behind_alarm(behind, &channels, now) {
        tracing::error!(
            oneuptime.probe.alarm = "global-probes-behind",
            "Probe alarm: {text}"
        );
    }
}

/// The global probes a message names; the rest are counted (`PROBES_NAMED`).
const PROBES_NAMED: usize = 2;

/// Each global probe said to have stopped, the one stopped longest first
/// (`GlobalProbesDisconnectedUtil.getStopped`): none while none reports -
/// the `globalProbes` subject says that.
pub fn stopped_global_probes(facts: &GlobalProbesDisconnected) -> Vec<&DisconnectedGlobalProbe> {
    if facts.reporting.is_empty() {
        return Vec::new();
    }
    let mut stopped: Vec<&DisconnectedGlobalProbe> = facts.disconnected.iter().collect();
    stopped.sort_by_key(|probe| probe.last_alive);
    stopped
}

/// What the Outage Notifications do about the global probes that stopped,
/// against what they last told (`GlobalProbesStoppedNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedNotice {
    /// The probes a message names now, or none: nothing to tell. While one
    /// is stopped, those no message named yet; once none is, those named
    /// that report again.
    pub tell: Option<Vec<String>>,
    /// The probes the messages named to keep: while one is stopped, those
    /// still stopped, so one that is back and stops again is told of again;
    /// once none is, all of them, until a message says they report again.
    pub keep: Vec<String>,
}

/// `GlobalProbesDisconnectedUtil.getNotice`: a probe that stopped is named
/// once; once none is stopped, those named that report again are told of.
/// Those named that are gone since - deleted, or a row left behind - are
/// told of no more: a message that every probe is back would not be true of
/// them. `told` is what the messages named while failing, none when not
/// known.
pub fn stopped_notice(
    facts: &GlobalProbesDisconnected,
    told_failing: bool,
    told: Option<&[String]>,
) -> StoppedNotice {
    let stopped: Vec<String> = stopped_global_probes(facts)
        .iter()
        .map(|probe| probe.id.to_string())
        .collect();
    let named: Vec<String> = if told_failing {
        told.map(<[String]>::to_vec).unwrap_or_default()
    } else {
        Vec::new()
    };
    if !stopped.is_empty() {
        let fresh: Vec<String> = stopped
            .iter()
            .filter(|id| !named.contains(id))
            .cloned()
            .collect();
        return StoppedNotice {
            tell: (!fresh.is_empty()).then_some(fresh),
            keep: named
                .into_iter()
                .filter(|id| stopped.contains(id))
                .collect(),
        };
    }
    if !told_failing {
        return StoppedNotice {
            tell: None,
            keep: Vec::new(),
        };
    }
    // Told failing without the probes it named: said again, unnamed.
    if told.is_none() {
        return StoppedNotice {
            tell: Some(Vec::new()),
            keep: Vec::new(),
        };
    }
    let back: Vec<String> = named
        .iter()
        .filter(|id| {
            facts
                .reporting
                .iter()
                .any(|probe| probe.id.to_string() == **id)
        })
        .cloned()
        .collect();
    StoppedNotice {
        tell: (!back.is_empty()).then_some(back),
        keep: named,
    }
}

/// Of a thing told of one by one, what to do now (`ServerAlertsUtil.getNotice`):
/// the global probes that stopped, while they were read; none for every
/// other subject.
fn notice_of(
    subject: ServerAlertSubject,
    told: &SubjectState,
    signals: &SubjectSignals,
) -> Option<StoppedNotice> {
    if subject != ServerAlertSubject::GlobalProbesDisconnected {
        return None;
    }
    let facts = signals.global_probes_disconnected.as_ref()?;
    Some(stopped_notice(
        facts,
        told.told == ServerAlertCondition::Failing,
        told.about.as_deref(),
    ))
}

/// What a global probe is called: its name, or its id when it has none.
fn probe_label(id: &Uuid, name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        id.to_string()
    } else {
        name.to_string()
    }
}

/// "1 monitor is", "3 monitors are".
fn monitors_are(count: u64) -> String {
    if count == 1 {
        "1 monitor is".to_string()
    } else {
        format!("{count} monitors are")
    }
}

/// A global probe's monitors, in a message (`getMonitorsText`): how many no
/// other probe checks, and how many are checked from fewer probes than set.
fn probe_monitors_text(probe: &DisconnectedGlobalProbe) -> String {
    let unchecked = probe.unchecked;
    let fewer = probe.monitors.saturating_sub(unchecked);
    match (unchecked > 0, fewer > 0) {
        (true, true) => format!(
            "{} checked by no other probe, and {fewer} {} checked from fewer probes than set.",
            monitors_are(unchecked),
            if fewer == 1 { "is" } else { "are" }
        ),
        (true, false) => format!("{} checked by no other probe.", monitors_are(unchecked)),
        (false, true) => format!(
            "{} checked from fewer probes than set.",
            monitors_are(fewer)
        ),
        (false, false) => "No monitor uses it.".to_string(),
    }
}

/// The first names, and how many more (`listNames`): "Probe-2, Probe-3 and 2 more".
fn list_probe_names(names: &[String]) -> String {
    let named = &names[..names.len().min(PROBES_NAMED)];
    let more = names.len() - named.len();
    if more > 0 {
        return format!("{} and {more} more", named.join(", "));
    }
    match named {
        [first, second] => format!("{first} and {second}"),
        _ => named.concat(),
    }
}

/// The global probes that stopped (`GlobalProbesDisconnectedUtil.getOutageText`):
/// those the message names (`about`), with how long one has not reported and
/// what that leaves of its monitors, or those that report again.
fn global_probes_disconnected_text(
    is_failing: bool,
    server: &str,
    facts: Option<&GlobalProbesDisconnected>,
    about: &[String],
    now: DateTime<Utc>,
) -> (String, String) {
    let is_named = |id: &Uuid| about.iter().any(|named| *named == id.to_string());
    if !is_failing {
        let back: Vec<String> = facts
            .map(|facts| {
                facts
                    .reporting
                    .iter()
                    .filter(|probe| is_named(&probe.id))
                    .map(|probe| probe_label(&probe.id, &probe.name))
                    .collect()
            })
            .unwrap_or_default();
        return match back.as_slice() {
            [] => (
                format!("Global probes of {server} all report again"),
                format!("Global probes of {server} all report again."),
            ),
            [name] => (
                format!("Global probe {name} of {server} reports again"),
                format!("Global probe {name} of {server} reports again."),
            ),
            _ => (
                format!("{} global probes of {server} report again", back.len()),
                format!(
                    "{} global probes of {server} report again: {}.",
                    back.len(),
                    list_probe_names(&back)
                ),
            ),
        };
    }
    let stopped: Vec<&DisconnectedGlobalProbe> = facts
        .map(stopped_global_probes)
        .unwrap_or_default()
        .into_iter()
        .filter(|probe| is_named(&probe.id))
        .collect();
    match stopped.as_slice() {
        [] => (
            format!("A global probe of {server} stopped reporting"),
            format!("A global probe of {server} stopped reporting while another still reports. {SERVER_ALERT_SEE_WHY}"),
        ),
        [probe] => {
            let name = probe_label(&probe.id, &probe.name);
            (
                format!("Global probe {name} of {server} stopped reporting"),
                format!(
                    "Global probe {name} of {server} has not reported for {}. {} {SERVER_ALERT_SEE_WHY}",
                    for_how_long(now - probe.last_alive),
                    probe_monitors_text(probe)
                ),
            )
        }
        _ => {
            let what_it_leaves = if stopped.iter().any(|probe| probe.unchecked > 0) {
                "Some of their monitors are checked by no other probe."
            } else if stopped.iter().any(|probe| probe.monitors > 0) {
                "Their monitors are checked from fewer probes than set."
            } else {
                "No monitor uses them."
            };
            let names: Vec<String> = stopped
                .iter()
                .map(|probe| probe_label(&probe.id, &probe.name))
                .collect();
            (
                format!("{} global probes of {server} stopped reporting", stopped.len()),
                format!(
                    "{} global probes of {server} stopped reporting: {}. {what_it_leaves} {SERVER_ALERT_SEE_WHY}",
                    stopped.len(),
                    list_probe_names(&names)
                ),
            )
        }
    }
}

/// What the Outage Notifications say of the global Runners, from the marks
/// `Runner:UpdateLiveStatus` keeps (`GlobalRunnersOutage`): failing while
/// one is marked offline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalRunnersOutage {
    /// The global Runners marked offline, the one silent longest first.
    pub offline: Vec<GlobalRunner>,
    /// The global Runners that have ever heartbeated, marked or not.
    pub total: usize,
}

impl GlobalRunnersOutage {
    /// A global Runner is marked offline.
    pub fn is_failing(&self) -> bool {
        !self.offline.is_empty()
    }
}

/// `GlobalRunnerHeartbeatsUtil.getOutage`: of the global Runners that have
/// ever heartbeated, those marked offline, the one silent longest first.
/// None - nothing to say - when none has ever heartbeated: nobody started
/// one yet, which the server setup checklist says.
pub fn global_runners_outage(runners: &[GlobalRunner]) -> Option<GlobalRunnersOutage> {
    let ran: Vec<&GlobalRunner> = runners
        .iter()
        .filter(|runner| runner.last_alive.is_some())
        .collect();
    if ran.is_empty() {
        return None;
    }
    let mut offline: Vec<GlobalRunner> = ran
        .iter()
        .filter(|runner| runner.marked_offline_at.is_some())
        .map(|runner| (*runner).clone())
        .collect();
    offline.sort_by_key(|runner| runner.last_alive);
    Some(GlobalRunnersOutage {
        offline,
        total: ran.len(),
    })
}

/// Where the subjects told here stand; one not read says nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct SubjectSignals {
    /// The server's own channels.
    pub sending: ServerSendingStates,
    /// Its global probes; none when it has none.
    pub global_probes: Option<GlobalProbesCount>,
    /// Its background work.
    pub background_work: Option<BackgroundWorkSignal>,
    /// Valkey's memory and evictions; none when it was not read, or while
    /// its memory is between the near-limit and the fix lines.
    pub valkey_pressure: Option<ValkeyPressure>,
    /// PostgreSQL's connections.
    pub postgres_connections: Option<PostgresConnectionsSignal>,
    /// Whether ClickHouse pushes back on the telemetry's inserts; none when
    /// Valkey, which holds the marker, was not read.
    pub clickhouse_backpressure: Option<bool>,
    /// ClickHouse's disk.
    pub clickhouse_disk: Option<ClickhouseDiskSignal>,
    /// Where its WhatsApp and Telegram stand; none when they were not read.
    pub extended_channels: Option<Vec<ServerExtendedChannelState>>,
    /// The custom notification channels that are on; none when they were not
    /// read (`ServerAlertCustomChannelsSignal`).
    pub custom_channels: Option<Vec<CustomChannelFact>>,
    /// The connected global probes behind, each kind of work an entry; none
    /// when they were not read (`globalProbesBehind`).
    pub global_probes_behind: Option<Vec<GlobalProbeBehind>>,
    /// The global probes, those stopped and those reporting; none when they
    /// were not read (`globalProbesDisconnected`).
    pub global_probes_disconnected: Option<GlobalProbesDisconnected>,
    /// The global Runners marked offline; none when they were not read, no
    /// global Runner ever heartbeated, or no Runner work runs on the server.
    pub global_runners: Option<GlobalRunnersOutage>,
    /// Where the server's Slack app stands; none when it was not read
    /// (`ServerAlertWorkspaceAppsSignal`).
    pub slack_app: Option<WorkspaceAppStatus>,
    /// The App replicas refusing the probes their work; none when Valkey,
    /// which holds their views, was not read (`probeWorkRefusals`).
    pub probe_work_refusals: Option<ProbeWorkRefusals>,
    /// Where the server's Microsoft Teams app stands; none when it was not
    /// read (`ServerAlertWorkspaceAppsSignal`).
    pub microsoft_teams_app: Option<WorkspaceAppStatus>,
    /// Where the server's backups stand; none when they could not be read,
    /// or there is nothing to say of them (`ServerAlertBackupsSignal`).
    pub backups: Option<BackupsSignal>,
}

impl SubjectSignals {
    /// Only the server's own channels read.
    pub fn of_sending(sending: ServerSendingStates) -> Self {
        Self {
            sending,
            global_probes: None,
            background_work: None,
            valkey_pressure: None,
            postgres_connections: None,
            clickhouse_backpressure: None,
            clickhouse_disk: None,
            extended_channels: None,
            custom_channels: None,
            global_probes_behind: None,
            global_probes_disconnected: None,
            global_runners: None,
            slack_app: None,
            probe_work_refusals: None,
            microsoft_teams_app: None,
            backups: None,
        }
    }
}

/// The queues' verdict (`QueueWorkersHealthUtil.judge`, `evaluateBackgroundWork`):
/// nothing to say when no queue was read.
pub fn evaluate_background_work(
    queues: &[(String, Option<u64>, Option<u64>)],
) -> Option<BackgroundWorkSignal> {
    let read: Vec<&(String, Option<u64>, Option<u64>)> = queues
        .iter()
        .filter(|(_, workers, overdue)| workers.is_some() || overdue.is_some())
        .collect();
    if read.is_empty() {
        return None;
    }
    let mut without_workers: Vec<String> = Vec::new();
    let mut overdue: Option<(String, u64)> = None;
    for (name, workers, late) in read {
        if *workers == Some(0) {
            without_workers.push(name.clone());
            continue;
        }
        let count = late.unwrap_or(0);
        if count > 0 && overdue.as_ref().is_none_or(|(_, most)| count > *most) {
            overdue = Some((name.clone(), count));
        }
    }
    let rank = |name: &str| {
        QUEUE_NAMING_ORDER
            .iter()
            .position(|queue| *queue == name)
            .unwrap_or(QUEUE_NAMING_ORDER.len())
    };
    without_workers.sort_by_key(|name| rank(name));
    Some(BackgroundWorkSignal {
        is_failing: !without_workers.is_empty() || overdue.is_some(),
        without_workers,
        overdue,
    })
}

/// PostgreSQL's connections judged (`evaluatePostgresConnections`):
/// failing at 90% of the connections that can be used, working again only
/// below 80%, nothing to say in between.
pub fn evaluate_postgres_connections(
    active_connections: i64,
    max_connections: i64,
) -> Option<PostgresConnectionsSignal> {
    if max_connections <= 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let share = (active_connections as f64 / max_connections as f64) * 100.0;
    let is_failing = share >= POSTGRES_CONNECTIONS_FIX_PERCENT;
    if !is_failing && share >= POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let utilization_percent = share.round() as i64;
    Some(PostgresConnectionsSignal {
        is_failing,
        active_connections,
        max_connections,
        utilization_percent,
    })
}

/// One of ClickHouse's disks (`InstanceCapacityClickhouseDiskReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDiskReading {
    /// Its ClickHouse host.
    pub host: String,
    /// Its name.
    pub disk_name: String,
    /// What is used.
    pub used_bytes: f64,
    /// Its size.
    pub total_bytes: f64,
}

/// ClickHouse's fullest disk judged (`evaluateClickhouseDisk`): failing
/// once it is critical on Health > Capacity, working again five points
/// below that, nothing to say in between, nor when a master admin turned
/// its notification off.
pub fn evaluate_clickhouse_disk(
    disks: &[ClickhouseDiskReading],
    is_notification_on: bool,
    near_limit_percent: Option<f64>,
) -> Option<ClickhouseDiskSignal> {
    if !is_notification_on {
        return None;
    }
    let near_limit = near_limit_percent
        .filter(|percent| percent.is_finite() && (1.0..=100.0).contains(percent))
        .unwrap_or(CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT);
    let critical_percent = CLICKHOUSE_DISK_CRITICAL_PERCENT.max(near_limit);
    let fullest = disks
        .iter()
        .filter(|disk| {
            disk.used_bytes.is_finite()
                && disk.total_bytes.is_finite()
                && disk.used_bytes >= 0.0
                && disk.total_bytes > 0.0
        })
        .map(|disk| {
            let used = disk.used_bytes.min(disk.total_bytes);
            (disk, (used / disk.total_bytes) * 100.0)
        })
        .fold(
            None,
            |named: Option<(&ClickhouseDiskReading, f64)>, (disk, percent)| match named {
                Some((_, most)) if most >= percent => named,
                _ => Some((disk, percent)),
            },
        )?;
    let (disk, percent) = fullest;
    let is_failing = percent >= critical_percent;
    if !is_failing && percent >= critical_percent - CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT {
        return None;
    }
    Some(ClickhouseDiskSignal {
        is_failing,
        host: disk.host.clone(),
        disk_name: disk.disk_name.clone(),
        percent,
        critical_percent,
    })
}

/// Global probes counted (`getGlobalProbesStatus`): none when the server
/// has none.
async fn read_global_probes(pool: &PgPool) -> Result<Option<GlobalProbesCount>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT COUNT(*) AS "total",
                  COUNT(*) FILTER (WHERE "connectionStatus" = 'connected') AS "reporting"
           FROM "Probe"
           WHERE "isGlobalProbe" = TRUE AND "deletedAt" IS NULL"#,
    )
    .fetch_one(pool)
    .await?;
    let total: i64 = row.try_get("total")?;
    if total == 0 {
        return Ok(None);
    }
    Ok(Some(GlobalProbesCount {
        total,
        reporting: row.try_get("reporting")?,
    }))
}

/// Whether a server takes the background work, on time (`readBackgroundWork`).
async fn read_background_work(pool: &PgPool, now: DateTime<Utc>) -> Option<BackgroundWorkSignal> {
    match PgJobQueue::new(pool.clone())
        .queue_liveness(&BACKGROUND_WORK_QUEUES, now, OVERDUE_SCHEDULED_JOB_AFTER)
        .await
    {
        Ok(snapshots) => evaluate_background_work(
            &snapshots
                .into_iter()
                .map(|snapshot| (snapshot.queue, snapshot.workers, snapshot.overdue))
                .collect::<Vec<_>>(),
        ),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read who works the queues; master admins are told nothing of background work this time.");
            None
        }
    }
}

/// PostgreSQL's connections (`readPostgresConnections`,
/// `POSTGRES_CONNECTION_COUNTS_SQL`): the backends of every database against
/// the connections that can be used.
async fn read_postgres_connections(pool: &PgPool) -> Option<PostgresConnectionsSignal> {
    let row = sqlx::query(
        r#"SELECT
             (SELECT setting::int FROM pg_settings WHERE name = 'max_connections') AS max_connections,
             COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'superuser_reserved_connections'), 0)
               + COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0)
               AS reserved_connections,
             (SELECT COALESCE(sum(numbackends), 0) FROM pg_stat_database)::bigint AS backends"#,
    )
    .fetch_one(pool)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read PostgreSQL connection usage; master admins are told nothing of it this time.");
            return None;
        }
    };
    let max: Option<i32> = row.try_get("max_connections").ok().flatten();
    let reserved: i32 = row
        .try_get::<Option<i32>, _>("reserved_connections")
        .ok()
        .flatten()
        .unwrap_or(0)
        .max(0);
    let backends: Option<i64> = row.try_get("backends").ok().flatten();
    let usable = i64::from((max? - reserved).max(1));
    evaluate_postgres_connections(backends?, usable)
}

#[derive(Debug, Deserialize)]
struct ClickhouseDiskRow {
    host: String,
    disk_name: String,
    #[serde(deserialize_with = "number")]
    free_space: f64,
    #[serde(deserialize_with = "number")]
    total_space: f64,
}

/// A number ClickHouse answers as a number or as a string.
fn number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = Value::deserialize(deserializer)?;
    match &value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
    .ok_or_else(|| serde::de::Error::custom("not a number"))
}

/// ClickHouse's writable local disks, and what master admins chose for its
/// notification (`readClickhouseDisks`, `readClickhouseDiskSettings`).
async fn read_clickhouse_disk(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
) -> Option<ClickhouseDiskSignal> {
    let clickhouse = clickhouse?;
    let settings: Option<(Option<bool>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "clickhouseCapacityNotificationEnabled",
                  "clickhouseCapacityNotificationThresholdPercent"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (is_on, near_limit) = settings.unwrap_or((None, None));
    let sql = "SELECT hostName() AS host, name AS disk_name, free_space, total_space \
               FROM system.disks \
               WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
               ORDER BY host ASC, disk_name ASC";
    let disks = match tokio::time::timeout(
        READ_TIMEOUT,
        clickhouse.query_readonly_json_rows::<ClickhouseDiskRow>(sql, 10),
    )
    .await
    {
        Ok(Ok(disks)) => disks,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "Could not read ClickHouse's disks; master admins are told nothing of them this time.");
            return None;
        }
        Err(_) => {
            tracing::warn!("Could not read ClickHouse's disks in time; master admins are told nothing of them this time.");
            return None;
        }
    };
    let readings: Vec<ClickhouseDiskReading> = disks
        .into_iter()
        .map(|disk| ClickhouseDiskReading {
            host: disk.host,
            disk_name: disk.disk_name,
            used_bytes: (disk.total_space - disk.free_space).max(0.0),
            total_bytes: disk.total_space,
        })
        .collect();
    evaluate_clickhouse_disk(&readings, is_on != Some(false), near_limit.map(f64::from))
}

/// Valkey's memory and evictions (`readValkeyPressure`), judged from the
/// line from which ingest refuses telemetry as the ingest reads it
/// (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`); none when it could not
/// be read.
async fn read_valkey_pressure(
    valkey: Option<&ValkeyCacheBackend>,
    env: &EnvSource,
) -> Option<ValkeyPressure> {
    let valkey = valkey?;
    let mut warnings = Vec::new();
    let refused_from = u64::try_from(env.parse_int(
        "TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT",
        i64::try_from(DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT).unwrap_or(85),
        Some(0),
        Some(100),
        &mut warnings,
    ))
    .unwrap_or(DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT);
    match tokio::time::timeout(
        READ_TIMEOUT,
        read_valkey_health(valkey, COUNTER_READINGS_KEY),
    )
    .await
    {
        Ok(Ok((info, window))) => valkey_pressure(&info, window, refused_from),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "Could not read Valkey health; master admins are told nothing of Valkey pressure this time.");
            None
        }
        Err(_) => {
            tracing::warn!("Could not read Valkey health in time; master admins are told nothing of Valkey pressure this time.");
            None
        }
    }
}

/// Whether ClickHouse pushes back on the telemetry's inserts
/// (`readClickhouseBackpressure`): the marker the telemetry writer keeps in
/// Valkey while it does. None when Valkey did not answer, where Node said
/// it does not.
async fn read_clickhouse_backpressure(valkey: Option<&ValkeyCacheBackend>) -> Option<bool> {
    let valkey = valkey?;
    match tokio::time::timeout(
        READ_TIMEOUT,
        CacheBackend::get(valkey, INSERT_BACKPRESSURE_KEY),
    )
    .await
    {
        Ok(Ok(marker)) => Some(marker.is_some()),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "Could not read ClickHouse insert backpressure; master admins are told nothing of it this time.");
            None
        }
        Err(_) => {
            tracing::warn!("Could not read ClickHouse insert backpressure in time; master admins are told nothing of it this time.");
            None
        }
    }
}

/// Where the subjects told here stand now; a reader that fails says
/// nothing of its subject this time, and changes nothing. `env` is the
/// server's environment, for `SERVER_PRODUCTS` and the line from which
/// ingest refuses telemetry; `features` says whether custom channels are
/// active, and nothing is said of them while they are not.
pub async fn read_subject_signals(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    valkey: Option<&ValkeyCacheBackend>,
    env: &EnvSource,
    features: &dyn EnterpriseFeatures,
    sending: ServerSendingStates,
    now: DateTime<Utc>,
) -> SubjectSignals {
    let server_products = env.get(SERVER_PRODUCTS_ENV_VAR).unwrap_or_default();
    let global_probes = match read_global_probes(pool).await {
        Ok(probes) => probes,
        Err(err) => {
            tracing::warn!(error = %err, "Could not count the global probes; master admins are told nothing of them this time.");
            None
        }
    };
    let extended_channels = match read_extended_channel_states(pool).await {
        Ok(channels) => Some(channels),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read where WhatsApp and Telegram stand; master admins are told nothing of them this time.");
            None
        }
    };
    // Nothing while custom channels are not active (`readChannelsThatAreOn`'s null).
    let custom_channels = match read_custom_channels_that_are_on(pool, features).await {
        Ok(channels) => channels,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read the custom channels; master admins are told nothing of them this time.");
            None
        }
    };
    // Marked by `Runner:UpdateLiveStatus` (`readGlobalRunnersOutage`); none
    // while the products whose work they run are switched off.
    let global_runners = match read_global_runners(pool, server_products).await {
        Ok(runners) => global_runners_outage(&runners),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read the global Runners; master admins are told nothing of them this time.");
            None
        }
    };
    // The global probes behind (#9500).
    let global_probes_behind = match read_global_probes_behind(pool).await {
        Ok(behind) => Some(behind),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read which global probes are behind; master admins are told nothing of them this time.");
            None
        }
    };
    // A global probe that stopped while another reports (#12953).
    let global_probes_disconnected = match read_global_probes_disconnected(pool, now).await {
        Ok(facts) => Some(facts),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read the global probes that stopped; master admins are told nothing of them this time.");
            None
        }
    };
    // Both apps, where they stand (`WorkspaceAppHealthStatus.readStatuses`).
    let (slack_app, microsoft_teams_app) = match read_workspace_app_health(pool).await {
        Ok((slack, microsoft_teams)) => {
            let lookup = |name: &str| env.get(name).map(str::to_string);
            (
                Some(SlackAppSettings::from_lookup(lookup).status(slack.as_ref())),
                Some(
                    MicrosoftTeamsAppSettings::from_lookup(lookup).status(microsoft_teams.as_ref()),
                ),
            )
        }
        Err(err) => {
            tracing::warn!(error = %err, "Could not read where the Slack and Microsoft Teams apps stand; master admins are told nothing of them this time.");
            (None, None)
        }
    };
    // Each App replica's episode of refusing the probes their work, from the
    // views they write to Valkey (`ProbeSchedulingFleetMetrics.readWorkRefusals`).
    let probe_work_refusals = match valkey {
        Some(valkey) => read_work_refusals(valkey, PROBE_SCHEDULING_METRICS_KEY, now).await,
        None => None,
    };
    // Where the server's backups stand, as the setup checklist's Backups step
    // reads them (`BackupsAlertReader.read`).
    let backups = match read_backups(pool, features, now).await {
        Ok(backups) => backups,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read where the server's backups stand; master admins are told nothing of them this time.");
            None
        }
    };
    SubjectSignals {
        sending,
        backups,
        probe_work_refusals,
        global_probes,
        global_probes_behind,
        global_probes_disconnected,
        global_runners,
        slack_app,
        microsoft_teams_app,
        background_work: read_background_work(pool, now).await,
        valkey_pressure: read_valkey_pressure(valkey, env).await,
        clickhouse_backpressure: read_clickhouse_backpressure(valkey).await,
        postgres_connections: read_postgres_connections(pool).await,
        clickhouse_disk: read_clickhouse_disk(pool, clickhouse).await,
        extended_channels,
        custom_channels,
    }
}

// ============================================================================
// What to tell
// ============================================================================

fn is_channel_subject(subject: ServerAlertSubject) -> bool {
    matches!(
        subject,
        ServerAlertSubject::Sms
            | ServerAlertSubject::Call
            | ServerAlertSubject::Push
            | ServerAlertSubject::WhatsApp
            | ServerAlertSubject::Telegram
    )
}

/// Where a channel subject stands (`ServerChannelAlerts.getStatus`): the
/// server's own email, SMS, calls and push, or its WhatsApp and Telegram as
/// read from their own statuses; none when it was not read.
fn channel_state(
    subject: ServerAlertSubject,
    signals: &SubjectSignals,
) -> Option<&ServerChannelState> {
    let extended = |channel: ServerExtendedChannel| {
        signals
            .extended_channels
            .as_ref()?
            .iter()
            .find(|state| state.channel == channel)
            .map(|state| &state.state)
    };
    let sending = &signals.sending;
    match subject {
        ServerAlertSubject::Email => Some(&sending.email),
        ServerAlertSubject::Sms => Some(&sending.sms),
        ServerAlertSubject::Call => Some(&sending.call),
        ServerAlertSubject::Push => Some(&sending.push),
        ServerAlertSubject::WhatsApp => extended(ServerExtendedChannel::WhatsApp),
        ServerAlertSubject::Telegram => extended(ServerExtendedChannel::Telegram),
        _ => None,
    }
}

/// The custom channels that are on and failing, those that page everyone
/// first (`CustomChannelHealthUtil.getFailing`).
fn failing_custom_channels(channels: &[CustomChannelFact]) -> Vec<&CustomChannelFact> {
    channels
        .iter()
        .filter(|channel| channel.is_failing() && channel.pages_everyone)
        .chain(
            channels
                .iter()
                .filter(|channel| channel.is_failing() && !channel.pages_everyone),
        )
        .collect()
}

/// Failing while a custom channel that is on fails, working once none does
/// and one has delivered, nothing to say otherwise
/// (`CustomChannelAlerts.isFailing`).
fn custom_channels_condition(channels: &[CustomChannelFact]) -> Option<ServerAlertCondition> {
    if channels.iter().any(CustomChannelFact::is_failing) {
        return Some(ServerAlertCondition::Failing);
    }
    channels
        .iter()
        .any(|channel| channel.last_delivered_at.is_some())
        .then_some(ServerAlertCondition::Working)
}

fn condition_of(is_failing: bool) -> ServerAlertCondition {
    if is_failing {
        ServerAlertCondition::Failing
    } else {
        ServerAlertCondition::Working
    }
}

/// Where a subject stands now, or nothing to say of it (`getCondition`):
/// a channel neither working nor failing, a server with no global probes,
/// or a reading that was not made.
pub fn condition(
    subject: ServerAlertSubject,
    signals: &SubjectSignals,
) -> Option<ServerAlertCondition> {
    match subject {
        ServerAlertSubject::Email
        | ServerAlertSubject::Sms
        | ServerAlertSubject::Call
        | ServerAlertSubject::Push
        | ServerAlertSubject::WhatsApp
        | ServerAlertSubject::Telegram => match channel_state(subject, signals)?.state {
            ServerSendingState::Failing => Some(ServerAlertCondition::Failing),
            ServerSendingState::Working => Some(ServerAlertCondition::Working),
            _ => None,
        },
        ServerAlertSubject::CustomChannels => {
            custom_channels_condition(signals.custom_channels.as_deref()?)
        }
        ServerAlertSubject::SlackApp => {
            workspace_app_is_failing(signals.slack_app.as_ref()?).map(condition_of)
        }
        // Failing while a replica still refuses; nothing to say while one is
        // in an episode it no longer refuses in (`ProbeWorkRefused`).
        ServerAlertSubject::ProbeWorkRefused => {
            let refusals = signals.probe_work_refusals.as_ref()?;
            if refusals.is_refusing_now() {
                Some(ServerAlertCondition::Failing)
            } else if refusals.is_refusing() {
                None
            } else {
                Some(ServerAlertCondition::Working)
            }
        }
        ServerAlertSubject::MicrosoftTeamsApp => {
            workspace_app_is_failing(signals.microsoft_teams_app.as_ref()?).map(condition_of)
        }
        ServerAlertSubject::GlobalProbes => {
            let probes = signals.global_probes?;
            if probes.total <= 0 {
                return None;
            }
            Some(condition_of(probes.reporting <= 0))
        }
        ServerAlertSubject::GlobalProbesBehind => {
            // No global probe, or none reporting: there is nothing behind to say.
            let probes = signals.global_probes?;
            if probes.total <= 0 || probes.reporting <= 0 {
                return None;
            }
            let behind = signals.global_probes_behind.as_ref()?;
            Some(condition_of(!behind.is_empty()))
        }
        ServerAlertSubject::GlobalProbesDisconnected => {
            let facts = signals.global_probes_disconnected.as_ref()?;
            if facts.reporting.is_empty() {
                return None;
            }
            Some(condition_of(!stopped_global_probes(facts).is_empty()))
        }
        ServerAlertSubject::GlobalRunners => signals
            .global_runners
            .as_ref()
            .map(|outage| condition_of(outage.is_failing())),
        ServerAlertSubject::BackgroundWork => signals
            .background_work
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::ValkeyPressure => signals
            .valkey_pressure
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::PostgresConnections => signals
            .postgres_connections
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::ClickhouseBackpressure => {
            signals.clickhouse_backpressure.map(condition_of)
        }
        ServerAlertSubject::ClickhouseDisk => signals
            .clickhouse_disk
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::Backups => signals
            .backups
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        _ => None,
    }
}

/// One message about a subject (`ServerAlertMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectMessage {
    /// What it is about.
    pub subject: ServerAlertSubject,
    /// Where it stands.
    pub condition: ServerAlertCondition,
    /// The channels it goes out through, in order.
    pub channels: Vec<ServerAlertChannel>,
    /// It fails still, a day after master admins were told.
    pub is_reminder: bool,
    /// Since when master admins were first told it fails (a reminder's).
    pub since: Option<String>,
    /// Of a thing told of one by one, the ones it names: the global probes
    /// that stopped, or that report again (`about`).
    pub about: Option<Vec<String>>,
}

/// What to tell, and the state with any first look noted (`ServerAlertPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectPlan {
    /// The messages to send.
    pub messages: Vec<SubjectMessage>,
    /// What is kept, first looks noted.
    pub state: SubjectStates,
    /// It changed: written.
    pub has_state_changed: bool,
}

/// What the first look at a subject notes (`getFirstLook`): where it stands,
/// but one that fails already is noted working, so it is told once - but
/// the server's own SMS, calls and push, which it only notes.
pub fn first_look(subject: ServerAlertSubject, condition: ServerAlertCondition) -> SubjectState {
    let is_told_now = condition == ServerAlertCondition::Failing && !is_channel_subject(subject);
    SubjectState {
        told: if is_told_now {
            ServerAlertCondition::Working
        } else {
            condition
        },
        told_at: None,
        tried_at: None,
        about: None,
        since: None,
    }
}

/// Whether an hour has gone by since it was last told or tried (`isDue`).
pub fn is_due(told: &SubjectState, now: DateTime<Utc>) -> bool {
    let last = [
        parse(told.told_at.as_deref()),
        parse(told.tried_at.as_deref()),
    ]
    .into_iter()
    .flatten()
    .max();
    last.is_none_or(|last| now - last >= SERVER_ALERT_MIN_INTERVAL)
}

/// The all-clear of a subject master admins were told stopped, not yet
/// tried since (`isFirstAllClear`).
fn is_first_all_clear(told: &SubjectState, condition: ServerAlertCondition) -> bool {
    if condition != ServerAlertCondition::Working || told.told != ServerAlertCondition::Failing {
        return false;
    }
    let Some(told_at) = parse(told.told_at.as_deref()) else {
        return false;
    };
    parse(told.tried_at.as_deref()).is_none_or(|tried_at| tried_at <= told_at)
}

/// Whether a message that the subject is `condition` can go out now
/// (`isMessageDue`): the first all-clear at once, anything else an hour
/// after it was last told or tried.
pub fn is_message_due(
    told: &SubjectState,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    is_first_all_clear(told, condition) || is_due(told, now)
}

/// Whether a subject told failing, and failing still, is told again
/// (`isReminderDue`): a day after it was last told.
pub fn is_reminder_due(
    told: &SubjectState,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    if condition != ServerAlertCondition::Failing || told.told != ServerAlertCondition::Failing {
        return false;
    }
    parse(told.told_at.as_deref()).is_some_and(|told_at| now - told_at >= SERVER_ALERT_REMINDER)
}

/// What to tell of each subject told here now (`ServerAlertsUtil.plan`).
pub fn plan(
    signals: &SubjectSignals,
    stored: &SubjectStates,
    settings: &ServerAlertSettings,
    now: DateTime<Utc>,
) -> SubjectPlan {
    let mut state = stored.clone();
    let mut messages = Vec::new();
    let mut has_state_changed = false;
    for subject in SUBJECTS_TOLD {
        let Some(condition) = condition(subject, signals) else {
            continue;
        };
        let told = match state.get(subject.name()) {
            Some(told) => told.clone(),
            None => {
                let noted = first_look(subject, condition);
                state.insert(subject.name(), noted.clone());
                has_state_changed = true;
                noted
            }
        };
        // A thing told of one by one (#12953): a global probe that stopped
        // since the last message is a change too, and those named that are
        // gone since are kept no more - when none named is back, it is over
        // without a word.
        let notice = notice_of(subject, &told, signals);
        let tells = notice.as_ref().is_some_and(|notice| notice.tell.is_some());
        // Failing still, a day after it was told: told once more, unless a
        // global probe stopped since, which is a change, or a master admin
        // turned scheduled backups off, told once (#13089).
        let is_reminder =
            !tells && is_reminder_due(&told, condition, now) && is_reminded_daily(subject, signals);
        if let Some(notice) = &notice {
            let kept = if tells || told.told == condition {
                SubjectState {
                    about: if told.told == ServerAlertCondition::Failing {
                        Some(notice.keep.clone())
                    } else {
                        told.about.clone()
                    },
                    ..told.clone()
                }
            } else {
                SubjectState {
                    told: condition,
                    told_at: told.told_at.clone(),
                    tried_at: told.tried_at.clone(),
                    about: None,
                    since: None,
                }
            };
            if kept != told {
                state.insert(subject.name(), kept);
                has_state_changed = true;
            }
            if !tells && !is_reminder {
                continue;
            }
        } else if told.told == condition && !is_reminder {
            continue;
        }
        if !is_message_due(&told, condition, now) {
            continue;
        }
        let channels = settings.channels_for(subject, &signals.sending);
        // No channel can carry it: nothing is sent, and it waits for one.
        if channels.is_empty() {
            continue;
        }
        messages.push(SubjectMessage {
            subject,
            condition,
            channels,
            is_reminder,
            since: if is_reminder {
                told.since.clone().or_else(|| told.told_at.clone())
            } else {
                None
            },
            // A reminder names the global probes still stopped again.
            about: notice.and_then(|notice| {
                if is_reminder {
                    Some(notice.keep)
                } else {
                    notice.tell
                }
            }),
        });
    }
    SubjectPlan {
        messages,
        state,
        has_state_changed,
    }
}

/// The state once a message was tried (`afterSending`): told, when a
/// channel took it; else only tried, to be tried again an hour later. While
/// it fails, when master admins were first told is kept.
pub fn after_sending(
    state: &SubjectStates,
    message: &SubjectMessage,
    took: bool,
    now: DateTime<Utc>,
) -> SubjectStates {
    let mut state = state.clone();
    let at = iso(now);
    let previous = state.get(message.subject.name()).cloned();
    let next = if took {
        let since = match (message.condition, &previous) {
            (ServerAlertCondition::Working, _) => None,
            (ServerAlertCondition::Failing, Some(previous))
                if previous.told == ServerAlertCondition::Failing =>
            {
                Some(
                    previous
                        .since
                        .clone()
                        .or_else(|| previous.told_at.clone())
                        .unwrap_or_else(|| at.clone()),
                )
            }
            (ServerAlertCondition::Failing, _) => Some(at.clone()),
        };
        // Told failing, every global probe named so far (#12953).
        let about = message
            .about
            .as_ref()
            .filter(|_| message.condition == ServerAlertCondition::Failing)
            .map(|about| {
                let mut named: Vec<String> = previous
                    .as_ref()
                    .filter(|previous| previous.told == ServerAlertCondition::Failing)
                    .and_then(|previous| previous.about.clone())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| !about.contains(id))
                    .collect();
                named.extend(about.iter().cloned());
                named
            });
        SubjectState {
            told: message.condition,
            told_at: Some(at.clone()),
            tried_at: Some(at),
            about,
            since,
        }
    } else {
        SubjectState {
            told: previous
                .as_ref()
                .map_or(message.condition, |previous| previous.told),
            told_at: previous
                .as_ref()
                .and_then(|previous| previous.told_at.clone()),
            tried_at: Some(at),
            about: previous
                .as_ref()
                .and_then(|previous| previous.about.clone()),
            since: previous
                .as_ref()
                .and_then(|previous| previous.since.clone()),
        }
    };
    state.insert(message.subject.name(), next);
    state
}

// ============================================================================
// The words
// ============================================================================

/// A message's title and words (`ServerAlertsUtil.getText`), short enough
/// for an SMS; never a provider's answer that can name a recipient, but
/// Twilio's error code with what it means.
pub fn text(
    message: &SubjectMessage,
    server: &str,
    signals: &SubjectSignals,
    now: DateTime<Utc>,
) -> (String, String) {
    let is_failing = message.condition == ServerAlertCondition::Failing;
    let (title, body) = match message.subject {
        ServerAlertSubject::Sms
        | ServerAlertSubject::Call
        | ServerAlertSubject::Push
        | ServerAlertSubject::WhatsApp
        | ServerAlertSubject::Telegram => channel_text(
            message.subject,
            is_failing,
            server,
            channel_state(message.subject, signals),
            now,
        ),
        ServerAlertSubject::CustomChannels => custom_channels_text(
            is_failing,
            server,
            signals.custom_channels.as_deref().unwrap_or_default(),
        ),
        ServerAlertSubject::Backups => {
            backups_text(is_failing, server, signals.backups.as_ref(), now)
        }
        ServerAlertSubject::ProbeWorkRefused => probe_work_refused_text(
            is_failing,
            server,
            signals.probe_work_refusals.as_ref(),
            now,
        ),
        ServerAlertSubject::SlackApp => workspace_app_text(
            WorkspaceApp::Slack,
            is_failing,
            server,
            signals.slack_app.as_ref(),
        ),
        ServerAlertSubject::MicrosoftTeamsApp => workspace_app_text(
            WorkspaceApp::MicrosoftTeams,
            is_failing,
            server,
            signals.microsoft_teams_app.as_ref(),
        ),
        ServerAlertSubject::GlobalProbesBehind => global_probes_behind_text(
            is_failing,
            server,
            signals.global_probes,
            signals.global_probes_behind.as_deref().unwrap_or_default(),
        ),
        ServerAlertSubject::GlobalProbesDisconnected => global_probes_disconnected_text(
            is_failing,
            server,
            signals.global_probes_disconnected.as_ref(),
            message.about.as_deref().unwrap_or_default(),
            now,
        ),
        ServerAlertSubject::GlobalRunners => {
            global_runners_text(is_failing, server, signals.global_runners.as_ref())
        }
        ServerAlertSubject::BackgroundWork => {
            background_work_text(is_failing, server, signals.background_work.as_ref())
        }
        ServerAlertSubject::ValkeyPressure => {
            valkey_pressure_text(is_failing, server, signals.valkey_pressure.as_ref())
        }
        ServerAlertSubject::PostgresConnections => {
            postgres_connections_text(is_failing, server, signals.postgres_connections)
        }
        ServerAlertSubject::ClickhouseBackpressure => {
            if is_failing {
                (
                    format!("ClickHouse on {server} is refusing telemetry inserts"),
                    format!("ClickHouse on {server} is under insert backpressure and telemetry ingestion is paused. {SERVER_ALERT_SEE_WHY}"),
                )
            } else {
                (
                    format!("ClickHouse on {server} is accepting telemetry inserts again"),
                    format!("ClickHouse on {server} is accepting telemetry inserts again and ingestion has resumed."),
                )
            }
        }
        ServerAlertSubject::ClickhouseDisk => {
            clickhouse_disk_text(is_failing, server, signals.clickhouse_disk.as_ref())
        }
        ServerAlertSubject::Email => {
            if is_failing {
                (
                    format!("Email from {server} stopped working"),
                    format!("Email from {server} stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails."),
                )
            } else {
                (
                    format!("Email from {server} works again"),
                    format!("Email from {server} works again."),
                )
            }
        }
        _ => {
            let (total, reporting) = signals
                .global_probes
                .map_or((0, 0), |probes| (probes.total, probes.reporting));
            if is_failing {
                (
                    format!("No global probe of {server} is reporting"),
                    format!("No global probe of {server} is reporting, so the monitors they check are not checked. See them in the Admin Dashboard, under Settings > Global Probes."),
                )
            } else {
                (
                    format!("Global probes of {server} report again"),
                    format!("Global probes of {server} report again: {reporting} of {total}."),
                )
            }
        }
    };
    if !message.is_reminder {
        return (title, body);
    }
    // Still failing, a day on: the change's words, after how long.
    let still = match parse(message.since.as_deref()) {
        Some(since) => format!("Still, after {}", for_how_long(now - since)),
        None => "Still".to_string(),
    };
    (format!("{still}: {title}"), format!("{still}: {body}"))
}

/// The server's own SMS, calls, push, WhatsApp and Telegram
/// (`ServerChannelAlerts.getText`), from where the channel stands (`status`).
fn channel_text(
    subject: ServerAlertSubject,
    is_failing: bool,
    server: &str,
    status: Option<&ServerChannelState>,
    now: DateTime<Utc>,
) -> (String, String) {
    let (name, is_plural, lost, settings) = match subject {
        ServerAlertSubject::Sms => (
            "SMS",
            false,
            "on-call pages by SMS do not reach anyone",
            "Settings > Call and SMS",
        ),
        ServerAlertSubject::Call => (
            "Phone calls",
            true,
            "on-call pages by phone call do not reach anyone",
            "Settings > Call and SMS",
        ),
        ServerAlertSubject::WhatsApp => (
            "WhatsApp messages",
            true,
            "notifications by WhatsApp do not reach anyone",
            "Settings > WhatsApp",
        ),
        ServerAlertSubject::Telegram => (
            "Telegram messages",
            true,
            "notifications by Telegram do not reach anyone",
            "Settings > Telegram",
        ),
        _ => (
            "Push notifications",
            true,
            "on-call pages by push do not reach anyone's phone",
            "Settings > Push Notifications",
        ),
    };
    if !is_failing {
        return (
            format!(
                "{name} from {server} {} again",
                if is_plural { "work" } else { "works" }
            ),
            format!(
                "{name} from {server} {} out again.",
                if is_plural { "go" } else { "goes" }
            ),
        );
    }
    let failing = match parse(status.and_then(|status| status.failing_since.as_deref())) {
        Some(since) => format!(
            "{} been failing for {}",
            if is_plural { "have" } else { "has" },
            for_how_long(now - since)
        ),
        None => format!("{} failing", if is_plural { "are" } else { "is" }),
    };
    let code = if matches!(subject, ServerAlertSubject::Sms | ServerAlertSubject::Call) {
        twilio_code_words(status.and_then(|status| status.last_failure.as_deref()))
    } else {
        None
    };
    (
        format!("{name} from {server} stopped working"),
        format!(
            "{name} from {server} {failing}, so {lost}.{} See why in the Admin Dashboard, under {settings}.",
            code.map(|code| format!(" {code}")).unwrap_or_default()
        ),
    )
}

/// The custom channels (`CustomChannelAlerts.getText`): the failing ones by
/// name and why in OneUptime's words ("HTTP 503"), the first two and how
/// many more - never a URL, as the message also goes to a number and an
/// address that are nobody's in particular.
fn custom_channels_text(
    is_failing: bool,
    server: &str,
    channels: &[CustomChannelFact],
) -> (String, String) {
    if !is_failing {
        return (
            format!("Custom channels of {server} deliver pages again"),
            format!("Custom channels of {server} deliver pages again: none is failing."),
        );
    }
    let failing = failing_custom_channels(channels);
    if failing.len() <= 1 {
        let channel = failing.first();
        let name = channel.map_or("A custom channel", |channel| channel.name.as_str());
        let why = channel
            .and_then(|channel| channel.reason.as_deref())
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        let reach = if channel.is_some_and(|channel| channel.pages_everyone) {
            "It pages everyone, so on-call pages may not reach people."
        } else {
            "Pages through it do not arrive."
        };
        return (
            format!("Custom channel {name} of {server} stopped delivering pages"),
            format!("Custom channel {name} of {server} stopped delivering pages{why}. {reach} See it in the Admin Dashboard, under Settings > Custom Channels."),
        );
    }
    let named: Vec<String> = failing
        .iter()
        .take(CUSTOM_CHANNELS_NAMED)
        .map(|channel| match &channel.reason {
            Some(reason) => format!("{} ({reason})", channel.name),
            None => channel.name.clone(),
        })
        .collect();
    let more = failing.len() - named.len();
    let names = match named.split_last() {
        Some((last, first)) if more == 0 => format!("{} and {last}", first.join(", ")),
        _ => format!("{} and {more} more", named.join(", ")),
    };
    (
        format!(
            "{} custom channels of {server} stopped delivering pages",
            failing.len()
        ),
        format!(
            "{} custom channels of {server} stopped delivering pages: {names}. See them in the Admin Dashboard, under Settings > Custom Channels.",
            failing.len()
        ),
    )
}

/// The failing custom channels a message names; the rest are counted (`CHANNELS_NAMED`).
const CUSTOM_CHANNELS_NAMED: usize = 2;

/// Failing, working, or nothing to say (`WorkspaceAppAlerts.isFailing`).
/// An app not set up, not checked yet, set up in part, or failing without
/// ever having worked with these settings is OneUptime Health's finding and
/// Server Setup's line, said to whoever sets it up: not an outage.
fn workspace_app_is_failing(status: &WorkspaceAppStatus) -> Option<bool> {
    match status.state {
        WorkspaceAppState::Working => Some(false),
        WorkspaceAppState::Failing => {
            (status.outage_failure().is_some() && status.last_worked_at.is_some()).then_some(true)
        }
        WorkspaceAppState::NotSetUp | WorkspaceAppState::Untested => None,
    }
}

/// What a message says has gone wrong with an app, short enough for an SMS
/// (`WorkspaceAppAlerts`' `PROBLEM_WORDS`): never a provider's answer or a
/// setting's value, as the message also goes to a number and an address
/// that are nobody's in particular.
fn workspace_app_problem_words(problem: WorkspaceAppProblem) -> Option<&'static str> {
    match problem {
        WorkspaceAppProblem::SettingMissing => None,
        WorkspaceAppProblem::SigningSecretRefused => {
            Some("Slack's requests do not match its signing secret")
        }
        WorkspaceAppProblem::ClientCredentialsRefused => {
            Some("Slack refuses its client ID or secret")
        }
        WorkspaceAppProblem::SecretExpired => Some("its client secret expired"),
        WorkspaceAppProblem::SecretInvalid
        | WorkspaceAppProblem::AppNotFound
        | WorkspaceAppProblem::TenantNotFound
        | WorkspaceAppProblem::AppDisabled
        | WorkspaceAppProblem::SignInRefused => Some("Microsoft Entra ID refuses its sign-in"),
        WorkspaceAppProblem::BotRefused => Some("the Bot Framework refuses its bot"),
        WorkspaceAppProblem::BotAppIdMismatch => Some("Teams' messages are for another app ID"),
        WorkspaceAppProblem::BotCloudMismatch => {
            Some("Teams' messages come from another Azure cloud")
        }
    }
}

/// The server's own Slack or Microsoft Teams app (`WorkspaceAppAlerts.getText`):
/// the app and what OneUptime Health found, a title and a sentence.
fn workspace_app_text(
    app: WorkspaceApp,
    is_failing: bool,
    server: &str,
    status: Option<&WorkspaceAppStatus>,
) -> (String, String) {
    let app = format!("The {} app of {server}", app.title());
    if !is_failing {
        return (format!("{app} works again"), format!("{app} works again."));
    }
    let words = status
        .and_then(WorkspaceAppStatus::outage_failure)
        .and_then(|failure| workspace_app_problem_words(failure.problem));
    let body = match words {
        Some(words) => format!("{app} stopped working: {words}. {SERVER_ALERT_SEE_WHY}"),
        None => format!("{app} stopped working. {SERVER_ALERT_SEE_WHY}"),
    };
    (format!("{app} stopped working"), body)
}

/// Where the server's backups stand, for the Outage Notifications
/// (`ServerAlertBackupsSignal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupsSignal {
    pub is_failing: bool,
    /// Out of date: no backup for longer than [`BACKUP_STALE_AFTER_DAYS`],
    /// or scheduled backups that stopped ([`Self::schedule_stop`]).
    pub is_stale: bool,
    /// Why the last backup failed, in OneUptime's own words.
    pub reason: Option<String>,
    /// When the last backup the step read finished.
    pub last_backup_at: Option<DateTime<Utc>>,
    /// Working on a master admin's word that the server is backed up.
    pub is_confirmed: bool,
    /// Why the Enterprise Edition's scheduled backups made no backup lately,
    /// when that is why they are out of date (#13089).
    pub schedule_stop: Option<BackupScheduleStop>,
}

/// What the Backups step says, as the Outage Notifications tell it
/// (`BackupAlerts.evaluate`): failing, or out of date; working, made or on a
/// master admin's word; nothing to say while backups were never set up, or
/// of a failed backup the server made itself, which the Enterprise
/// Edition's own `BackupNotifications` emails. What restoring them proved is
/// said by the step and OneUptime Health alone (`getBackupsCheck`).
pub fn backups_signal(facts: &BackupFacts, now: DateTime<Utc>) -> Option<BackupsSignal> {
    let check = evaluate_backups(facts, now);
    let signal = BackupsSignal {
        is_failing: false,
        is_stale: false,
        reason: None,
        last_backup_at: check.time,
        is_confirmed: false,
        schedule_stop: None,
    };
    match check.status {
        BackupsStatus::Failing if check.made_by == Some(BackupMadeBy::Schedule) => None,
        BackupsStatus::Failing => Some(BackupsSignal {
            is_failing: true,
            reason: check.reason.map(str::to_string).or(check.error),
            ..signal
        }),
        BackupsStatus::Stale => Some(BackupsSignal {
            is_failing: true,
            is_stale: true,
            schedule_stop: check.schedule_stop,
            ..signal
        }),
        BackupsStatus::Done => Some(signal),
        BackupsStatus::Confirmed => Some(BackupsSignal {
            last_backup_at: None,
            is_confirmed: true,
            ..signal
        }),
        BackupsStatus::NotSetUp => None,
    }
}

/// Where the server's backups stand (`BackupsAlertReader.read`), from what
/// the setup checklist's Backups step reads: `npm run backup`'s last run, the
/// last backup the server made and the schedule it is judged by, and a
/// master admin's word that the server is backed up. An error when the last
/// backup or its schedule could not be read: backups that could not be
/// judged are never said to have failed, stopped or worked.
pub async fn read_backups(
    pool: &PgPool,
    features: &dyn EnterpriseFeatures,
    now: DateTime<Utc>,
) -> Result<Option<BackupsSignal>, sqlx::Error> {
    let row: Option<(Option<Value>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "backupScriptLastRun", "serverSetupChoices" FROM "GlobalConfig" WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    let (script_run, choices) = row.unwrap_or_default();
    // The one choice the step takes (`readChoices`): confirmed, and when.
    let confirmed_at = choices
        .as_ref()
        .and_then(|choices| choices.pointer("/choices/backups"))
        .filter(|choice| choice.get("kind").and_then(Value::as_str) == Some("confirmed"))
        .and_then(|choice| parse(choice.get("at").and_then(Value::as_str)));
    let is_enterprise = features.is_enterprise_edition();
    let facts = BackupFacts {
        last_backup: read_last_backup(pool).await?,
        // None without the Enterprise Edition, or with backups not set up (#13089).
        schedule: read_backup_schedule(
            pool,
            is_enterprise,
            features.is_feature_active(BACKUPS_FEATURE),
        )
        .await?,
        restore_drills: None,
        last_script_backup: read_backup_script_run(script_run.as_ref()),
        has_scheduled_backups: is_enterprise,
        confirmed_at,
    };
    Ok(backups_signal(&facts, now))
}

/// Whether a subject that stays failing is told again a day on
/// (`isRemindedDaily`): each is, but scheduled backups a master admin turned
/// off, which one of them chose (#13089).
fn is_reminded_daily(subject: ServerAlertSubject, signals: &SubjectSignals) -> bool {
    subject != ServerAlertSubject::Backups
        || signals
            .backups
            .as_ref()
            .and_then(|backups| backups.schedule_stop)
            != Some(BackupScheduleStop::TurnedOff)
}

/// Where a backups message says to look (`BackupAlerts`' `SEE_WHY`).
const BACKUPS_SEE_WHY: &str = "See Server Setup in the Admin Dashboard.";

/// The server's backups (`BackupAlerts.getText`): failing, in the step's own
/// sentence; stopped - on a schedule, and why - for how long, never since
/// what time; or working again.
fn backups_text(
    is_failing: bool,
    server: &str,
    signal: Option<&BackupsSignal>,
    now: DateTime<Utc>,
) -> (String, String) {
    let ago = signal
        .and_then(|signal| signal.last_backup_at)
        .map(|at| for_how_long(now - at));
    if !is_failing {
        let body = if signal.is_some_and(|signal| signal.is_confirmed) {
            format!("A master admin confirmed {server} is backed up.")
        } else if let Some(ago) = &ago {
            format!("A backup of {server} finished {ago} ago.")
        } else {
            format!("{server} is backed up again.")
        };
        return (format!("Backups of {server} work again"), body);
    }
    let stale = signal.filter(|signal| signal.is_stale);
    if let Some(stop) = stale.and_then(|signal| signal.schedule_stop) {
        let last_one = ago
            .as_ref()
            .map(|ago| format!(" The last one finished {ago} ago."))
            .unwrap_or_default();
        let said = match stop {
            BackupScheduleStop::Unlicensed => format!(
                "Scheduled backups of {server} stopped: the license no longer includes backups.{last_one}"
            ),
            BackupScheduleStop::TurnedOff => {
                format!("Scheduled backups of {server} were turned off.{last_one}")
            }
            BackupScheduleStop::Late => match &ago {
                Some(ago) => format!(
                    "The last scheduled backup of {server} finished {ago} ago, longer ago than its schedule allows."
                ),
                None => format!(
                    "Scheduled backups of {server} are late: none ran when its schedule said."
                ),
            },
        };
        return (
            format!("Backups of {server} stopped"),
            format!("{said} {BACKUPS_SEE_WHY}"),
        );
    }
    if stale.is_some() {
        let body = match &ago {
            Some(ago) => format!(
                "Nothing has backed up {server} for {ago}: its last backup is more than {BACKUP_STALE_AFTER_DAYS} days old. {BACKUPS_SEE_WHY}"
            ),
            None => format!(
                "Nothing has backed up {server} for more than {BACKUP_STALE_AFTER_DAYS} days. {BACKUPS_SEE_WHY}"
            ),
        };
        return (format!("Backups of {server} stopped"), body);
    }
    let body = match signal.and_then(|signal| signal.reason.as_deref()) {
        Some(reason) => format!("On {server}: {reason} {BACKUPS_SEE_WHY}"),
        None => format!("On {server}, the last backup did not finish. {BACKUPS_SEE_WHY}"),
    };
    (format!("Backups of {server} are failing"), body)
}

/// The replicas refusing work a message names; the rest are counted
/// (`REFUSING_REPLICAS_NAMED`).
const REFUSING_REPLICAS_NAMED: usize = 2;

/// App replicas refusing the probes their work (`getWorkRefusedText`): one
/// by name, or how many and two of them, for how long, and how many probes
/// they refused; or that they hand probes their work again.
fn probe_work_refused_text(
    is_failing: bool,
    server: &str,
    refusals: Option<&ProbeWorkRefusals>,
    now: DateTime<Utc>,
) -> (String, String) {
    if !is_failing {
        return (
            format!("App replicas of {server} hand probes their work again"),
            format!("App replicas of {server} hand probes their work again: none answers most probe requests busy."),
        );
    }
    let refusing = refusals
        .map(ProbeWorkRefusals::refusing_now)
        .unwrap_or_default();
    let when = refusing_since(&refusing)
        .map(|since| format!(" for {}", for_how_long(now - since)))
        .unwrap_or_default();
    let probes = refused_probe_count(&refusing);
    let probes_words = format!("{probes} {}", if probes == 1 { "probe" } else { "probes" });
    let lost = format!("their monitors are checked late, or not at all. {SERVER_ALERT_SEE_WHY}");
    if refusing.len() <= 1 {
        let replica = refusing
            .first()
            .map(|replica| replica.replica.as_str())
            .filter(|name| !name.is_empty())
            .map_or_else(
                || "An App replica".to_string(),
                |name| format!("App replica {name}"),
            );
        let body = if probes > 0 {
            format!("{replica} of {server} has answered most probe requests for work busy{when}, refusing {probes_words} their work: {lost}")
        } else {
            format!("{replica} of {server} has answered most probe requests for work busy{when}, so {lost}")
        };
        return (
            format!("An App replica of {server} is not handing probes their work"),
            body,
        );
    }
    let named: Vec<&str> = refusing
        .iter()
        .take(REFUSING_REPLICAS_NAMED)
        .map(|replica| replica.replica.as_str())
        .collect();
    let more = refusing.len() - named.len();
    let names = if more > 0 {
        format!("{} and {more} more", named.join(", "))
    } else {
        let (last, first) = named
            .split_last()
            .map_or(("", &[][..]), |(last, first)| (*last, first));
        format!("{} and {last}", first.join(", "))
    };
    let count = refusing.len();
    let body = if probes > 0 {
        format!("{count} App replicas of {server} have answered most probe requests for work busy{when}: {names}. They refused at least {probes_words} their work: {lost}")
    } else {
        format!("{count} App replicas of {server} have answered most probe requests for work busy{when}: {names}. So {lost}")
    };
    (
        format!("{count} App replicas of {server} are not handing probes their work"),
        body,
    )
}

/// Valkey under pressure (`getValkeyPressureText`): why, in a few words,
/// and what it risks. This release has one Valkey: never the queue Valkey.
fn valkey_pressure_text(
    is_failing: bool,
    server: &str,
    signal: Option<&ValkeyPressure>,
) -> (String, String) {
    if !is_failing {
        return (
            format!("Valkey on {server} is healthy again"),
            format!(
                "Valkey on {server} is back within its memory limit with noeviction configured."
            ),
        );
    }
    let body = match signal.and_then(|signal| signal.reason.as_deref()) {
        Some(reason) => format!("Valkey on {server} is under pressure ({reason}), risking lost background jobs and locks. {SERVER_ALERT_SEE_WHY}"),
        None => format!("Valkey on {server} is under memory or eviction pressure, risking lost background jobs and locks. {SERVER_ALERT_SEE_WHY}"),
    };
    (format!("Valkey on {server} is under pressure"), body)
}

/// How a message names a global Runner (`GlobalRunnerHeartbeatsUtil.getLabel`):
/// "Global Runner eu-west", or its name alone when that already says Runner;
/// its id when it has no name.
fn global_runner_label(runner: &GlobalRunner) -> String {
    let name = runner
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| runner.id.to_string(), str::to_string);
    if name.to_lowercase().contains("runner") {
        name
    } else {
        format!("Global Runner {name}")
    }
}

/// The global Runners (`GlobalRunnerHeartbeatsUtil.getOutageText`): one by
/// name, several counted - OneUptime Health lists each - and what happens to
/// the runbook steps meanwhile.
fn global_runners_text(
    is_failing: bool,
    server: &str,
    outage: Option<&GlobalRunnersOutage>,
) -> (String, String) {
    let offline = outage.map_or(&[][..], |outage| outage.offline.as_slice());
    let Some(first) = offline.first().filter(|_| is_failing) else {
        return (
            format!("Global Runners of {server} heartbeat again"),
            format!("Global Runners of {server} heartbeat again: none is offline."),
        );
    };
    let total = outage.map_or(0, |outage| outage.total).max(offline.len());
    let what_happens = if total > offline.len() {
        "runbook steps run on the other global Runners."
    } else {
        "runbook steps that use global Runners wait and then fail."
    };
    let which = if offline.len() == 1 {
        format!("{} of {server} is offline", global_runner_label(first))
    } else {
        format!("{} global Runners of {server} are offline", offline.len())
    };
    let body = format!("{which}: {what_happens} {SERVER_ALERT_SEE_WHY}");
    (which, body)
}

/// Twilio's error code in a failure, with what it means
/// (`ServerChannelAlerts.getTwilioCodeWords`): `Twilio error (\d{4,6})\b`,
/// a code of five or six digits.
pub fn twilio_code_words(last_failure: Option<&str>) -> Option<String> {
    let text = last_failure?;
    let start = text.find("Twilio error ")? + "Twilio error ".len();
    let code: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let next = text[start + code.len()..].chars().next();
    if !(4..=6).contains(&code.len())
        || next.is_some_and(|next| next.is_alphanumeric() || next == '_')
    {
        return None;
    }
    if !(5..=6).contains(&code.len()) || code.starts_with('0') {
        return None;
    }
    Some(match twilio_error_code_meaning(&code) {
        Some(meaning) => format!("Twilio error {code}: {meaning}"),
        None => format!("Twilio error {code}."),
    })
}

fn background_work_text(
    is_failing: bool,
    server: &str,
    signal: Option<&BackgroundWorkSignal>,
) -> (String, String) {
    if !is_failing {
        return (
            format!("Background work on {server} runs again"),
            format!("A server takes jobs from every queue of {server} again, and its scheduled jobs run on time."),
        );
    }
    let without_workers: &[String] = signal.map_or(&[], |signal| signal.without_workers.as_slice());
    if let (true, Some((name, count))) = (
        without_workers.is_empty(),
        signal.and_then(|signal| signal.overdue.as_ref()),
    ) {
        let one = *count == 1;
        return (
            format!("Background work on {server} is late"),
            format!(
                "{count} scheduled {} of the {name} queue {} more than five minutes late. {SERVER_ALERT_SEE_WHY}",
                if one { "job" } else { "jobs" },
                if one { "is" } else { "are" }
            ),
        );
    }
    let waiting = if without_workers.iter().any(|queue| queue == PAGING_QUEUE) {
        "on-call paging and escalations wait"
    } else if without_workers
        .iter()
        .any(|queue| queue == NOTIFICATIONS_QUEUE)
    {
        "subscriber notifications wait"
    } else {
        "their jobs wait"
    };
    (
        format!("Background work on {server} stopped"),
        if without_workers.is_empty() {
            format!("No server takes OneUptime's background jobs, so on-call paging and notifications wait. {SERVER_ALERT_SEE_WHY}")
        } else {
            format!(
                "No server takes jobs from {}, so {waiting}. {SERVER_ALERT_SEE_WHY}",
                without_workers.join(", ")
            )
        },
    )
}

fn postgres_connections_text(
    is_failing: bool,
    server: &str,
    signal: Option<PostgresConnectionsSignal>,
) -> (String, String) {
    if !is_failing {
        return (
            format!("PostgreSQL connections on {server} are healthy again"),
            format!("PostgreSQL connection usage on {server} is back within safe limits."),
        );
    }
    (
        format!("PostgreSQL connections on {server} are nearly full"),
        match signal {
            Some(signal) => format!(
                "PostgreSQL on {server} is using {} of {} connections ({}%), and new queries may fail. {SERVER_ALERT_SEE_WHY}",
                signal.active_connections, signal.max_connections, signal.utilization_percent
            ),
            None => format!("PostgreSQL on {server} is near its max_connections limit, and new queries may fail. {SERVER_ALERT_SEE_WHY}"),
        },
    )
}

fn clickhouse_disk_text(
    is_failing: bool,
    server: &str,
    signal: Option<&ClickhouseDiskSignal>,
) -> (String, String) {
    let disk = match signal {
        Some(signal) => format!("ClickHouse's disk {} on {}", signal.disk_name, signal.host),
        None => format!("ClickHouse's disk on {server}"),
    };
    #[allow(clippy::cast_possible_truncation)]
    let percent = signal.map(|signal| signal.percent.floor() as i64);
    if !is_failing {
        return (
            format!("ClickHouse's disk on {server} has room again"),
            match percent {
                Some(percent) => format!("{disk} is {percent}% full, no longer almost full."),
                None => format!("{disk} is no longer almost full."),
            },
        );
    }
    (
        format!("ClickHouse's disk on {server} is almost full"),
        match percent {
            Some(percent) => format!("{disk} is {percent}% full. Once it is full, ClickHouse stops saving telemetry. {SERVER_ALERT_SEE_WHY}"),
            None => format!("{disk} is almost full. Once it is full, ClickHouse stops saving telemetry. {SERVER_ALERT_SEE_WHY}"),
        },
    )
}

// ============================================================================
// What the capacity emails said
// ============================================================================

/// The capacity email that speaks of a subject (`CAPACITY_EVENT_OF`).
fn capacity_event_of(subject: ServerAlertSubject) -> Option<&'static str> {
    match subject {
        ServerAlertSubject::ValkeyPressure => Some("ValkeyCapacityNotification"),
        ServerAlertSubject::PostgresConnections => Some("PostgresConnectionCapacityNotification"),
        ServerAlertSubject::ClickhouseDisk => Some("ClickHouseCapacityNotification"),
        _ => None,
    }
}

/// The newest row of a capacity email's stream: its `status`, `metadata`
/// and `createdAt`.
pub type CapacityLogRow = (String, Option<Value>, DateTime<Utc>);

/// Whether the latest row of a capacity email's stream says it told master
/// admins the subject is `condition` (`CapacityEmailCoverage.isToldBy`):
/// while its notification is on, either way; that it is over, within the
/// hour its resolved email went out.
pub fn is_told_by(
    log: Option<&CapacityLogRow>,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    let Some((status, metadata, created_at)) = log else {
        return false;
    };
    if status == "NotificationActive" {
        return true;
    }
    let delivered = metadata
        .as_ref()
        .and_then(|metadata| metadata.get("resolvedEmailDelivered"))
        .and_then(Value::as_bool)
        == Some(true);
    let age = now - *created_at;
    condition == ServerAlertCondition::Working
        && status == "Resolved"
        && delivered
        && age >= Duration::zero()
        && age < CAPACITY_RESOLVED_EMAIL_COVERS
}

/// Whether a capacity email already told every master admin what a message
/// about `subject` says (`CapacityEmailCoverage.isToldByCapacityEmail`); a
/// stream that cannot be read leaves it to their own email.
pub async fn is_told_by_capacity_email(
    pool: &PgPool,
    subject: ServerAlertSubject,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    let Some(event_type) = capacity_event_of(subject) else {
        return false;
    };
    let log: Result<Option<CapacityLogRow>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "status", "metadata", "createdAt" FROM "InstanceHealthLog"
           WHERE "eventType" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(event_type)
    .fetch_optional(pool)
    .await;
    match log {
        Ok(log) => is_told_by(log.as_ref(), condition, now),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read whether a capacity email told master admins that {} is {}; their own email says it.", subject.name(), condition.name());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::server_sending_states::state_of;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn signals_with_email(entry: Value) -> SubjectSignals {
        SubjectSignals::of_sending(ServerSendingStates {
            email: state_of(None, Some(&entry)),
            ..ServerSendingStates::default()
        })
    }

    fn self_hosted() -> ServerAlertSettings {
        ServerAlertSettings::of(None, Some(true), None, false, None)
    }

    #[test]
    fn a_subject_failing_at_the_first_look_is_told_once_but_a_channel_is_only_noted() {
        assert_eq!(
            first_look(ServerAlertSubject::Email, ServerAlertCondition::Failing).told,
            ServerAlertCondition::Working
        );
        assert_eq!(
            first_look(ServerAlertSubject::Sms, ServerAlertCondition::Failing).told,
            ServerAlertCondition::Failing
        );
        assert_eq!(
            first_look(
                ServerAlertSubject::GlobalProbes,
                ServerAlertCondition::Working
            )
            .told,
            ServerAlertCondition::Working
        );
    }

    #[test]
    fn email_that_stops_is_told_through_push_never_through_email() -> TestResult {
        let now = at("2026-12-16T10:00:00.000Z")?;
        // The email fails: push carries it; the master admins' own email,
        // which goes through what failed, does not.
        let signals = signals_with_email(json!({"failingSince": "2026-12-16T09:00:00.000Z"}));
        let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
        assert!(plan.has_state_changed);
        assert_eq!(plan.messages.len(), 1);
        let message = &plan.messages[0];
        assert_eq!(message.subject, ServerAlertSubject::Email);
        assert_eq!(message.channels, vec![ServerAlertChannel::Push]);
        assert_eq!(
            text(message, "status.example.com", &signals, now),
            (
                "Email from status.example.com stopped working".to_string(),
                "Email from status.example.com stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails.".to_string()
            )
        );
        // Told: nothing more until it changes, or a day on.
        let told = after_sending(&plan.state, message, true, now);
        let email = told.get("email").ok_or("kept")?;
        assert_eq!(email.told, ServerAlertCondition::Failing);
        assert_eq!(email.since.as_deref(), Some("2026-12-16T10:00:00.000Z"));
        let later = plan_at(&signals, &told, now + Duration::hours(2));
        assert!(later.messages.is_empty());

        // A day on, a reminder, saying for how long.
        let day_on = now + Duration::hours(25);
        let reminder = plan_at(&signals, &told, day_on);
        assert_eq!(reminder.messages.len(), 1);
        assert!(reminder.messages[0].is_reminder);
        let (title, body) = text(
            &reminder.messages[0],
            "status.example.com",
            &signals,
            day_on,
        );
        assert_eq!(
            title,
            "Still, after 25 hours: Email from status.example.com stopped working"
        );
        assert!(
            body.starts_with("Still, after 25 hours: Email from"),
            "{body}"
        );
        let reminded = after_sending(&told, &reminder.messages[0], true, day_on);
        assert_eq!(
            reminded
                .get("email")
                .and_then(|state| state.since.as_deref()),
            Some("2026-12-16T10:00:00.000Z")
        );

        // It works again: told on the next look, though told within the hour.
        let works = signals_with_email(json!({"lastSucceededAt": "2026-12-17T11:05:00.000Z"}));
        let clear = plan_at(&works, &reminded, day_on + Duration::minutes(5));
        assert_eq!(clear.messages.len(), 1);
        assert_eq!(clear.messages[0].condition, ServerAlertCondition::Working);
        let cleared = after_sending(
            &reminded,
            &clear.messages[0],
            true,
            day_on + Duration::minutes(5),
        );
        assert_eq!(
            cleared.get("email").and_then(|state| state.since.clone()),
            None
        );
        Ok(())
    }

    fn plan_at(signals: &SubjectSignals, state: &SubjectStates, now: DateTime<Utc>) -> SubjectPlan {
        plan(signals, state, &self_hosted(), now)
    }

    #[test]
    fn a_message_no_channel_took_is_tried_again_an_hour_later() -> TestResult {
        let now = at("2026-12-16T10:00:00.000Z")?;
        let signals = signals_with_email(json!({"failingSince": "2026-12-16T09:00:00.000Z"}));
        let first = plan_at(&signals, &SubjectStates::new(), now);
        let tried = after_sending(&first.state, &first.messages[0], false, now);
        let email = tried.get("email").ok_or("kept")?;
        assert_eq!(email.told, ServerAlertCondition::Working);
        assert_eq!(email.told_at, None);
        assert!(plan_at(&signals, &tried, now + Duration::minutes(30))
            .messages
            .is_empty());
        assert_eq!(
            plan_at(&signals, &tried, now + Duration::minutes(61))
                .messages
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn nothing_is_said_of_what_was_not_read_nor_of_a_server_without_global_probes() -> TestResult {
        let now = at("2026-12-16T10:00:00.000Z")?;
        let none = SubjectSignals::of_sending(ServerSendingStates::default());
        let plan = plan_at(&none, &SubjectStates::new(), now);
        assert!(plan.messages.is_empty());
        assert!(!plan.has_state_changed);

        let mut probes = none.clone();
        probes.global_probes = Some(GlobalProbesCount {
            total: 2,
            reporting: 0,
        });
        let told = plan_at(&probes, &SubjectStates::new(), now);
        assert_eq!(told.messages[0].subject, ServerAlertSubject::GlobalProbes);
        let state = after_sending(&told.state, &told.messages[0], true, now);
        probes.global_probes = Some(GlobalProbesCount {
            total: 2,
            reporting: 1,
        });
        let back = plan_at(&probes, &state, now + Duration::minutes(5));
        assert_eq!(
            text(&back.messages[0], "status.example.com", &probes, now),
            (
                "Global probes of status.example.com report again".to_string(),
                "Global probes of status.example.com report again: 1 of 2.".to_string()
            )
        );
        Ok(())
    }

    #[test]
    fn the_queues_are_judged_and_said_by_the_most_important() -> TestResult {
        let queues = vec![
            ("Worker".to_string(), Some(0), Some(0)),
            ("WorkerCritical".to_string(), Some(0), Some(0)),
            ("WorkerNotifications".to_string(), Some(2), Some(3)),
        ];
        let signal = evaluate_background_work(&queues).ok_or("judged")?;
        assert!(signal.is_failing);
        assert_eq!(signal.without_workers, vec!["WorkerCritical", "Worker"]);
        assert_eq!(signal.overdue, Some(("WorkerNotifications".to_string(), 3)));
        assert_eq!(
            background_work_text(true, "s", Some(&signal)).1,
            format!("No server takes jobs from WorkerCritical, Worker, so on-call paging and escalations wait. {SERVER_ALERT_SEE_WHY}")
        );
        let late = evaluate_background_work(&[("Worker".to_string(), Some(1), Some(1))]);
        assert_eq!(
            late.as_ref().map(|late| background_work_text(true, "s", Some(late)).1),
            Some(format!("1 scheduled job of the Worker queue is more than five minutes late. {SERVER_ALERT_SEE_WHY}"))
        );
        assert_eq!(
            evaluate_background_work(&[("Worker".to_string(), None, None)]),
            None
        );
        assert_eq!(
            evaluate_background_work(&[("Worker".to_string(), Some(1), Some(0))])
                .map(|s| s.is_failing),
            Some(false)
        );
        Ok(())
    }

    #[test]
    fn postgres_and_clickhouse_are_told_at_their_lines_and_quiet_in_between() {
        assert_eq!(
            evaluate_postgres_connections(90, 100).map(|s| s.is_failing),
            Some(true)
        );
        assert_eq!(evaluate_postgres_connections(85, 100), None);
        assert_eq!(
            evaluate_postgres_connections(79, 100).map(|s| s.is_failing),
            Some(false)
        );
        assert_eq!(evaluate_postgres_connections(1, 0), None);
        assert_eq!(
            evaluate_postgres_connections(91, 100)
                .map(|signal| postgres_connections_text(true, "s", Some(signal)).1),
            Some(format!("PostgreSQL on s is using 91 of 100 connections (91%), and new queries may fail. {SERVER_ALERT_SEE_WHY}"))
        );

        let disk = |used: f64| ClickhouseDiskReading {
            host: "ch-1".to_string(),
            disk_name: "default".to_string(),
            used_bytes: used,
            total_bytes: 100.0,
        };
        let full = evaluate_clickhouse_disk(&[disk(50.0), disk(93.5)], true, None);
        assert_eq!(
            full.as_ref().map(|s| (s.is_failing, s.critical_percent)),
            Some((true, 90.0))
        );
        assert_eq!(
            full.as_ref().map(|signal| clickhouse_disk_text(true, "s", Some(signal)).1),
            Some(format!("ClickHouse's disk default on ch-1 is 93% full. Once it is full, ClickHouse stops saving telemetry. {SERVER_ALERT_SEE_WHY}"))
        );
        assert_eq!(evaluate_clickhouse_disk(&[disk(87.0)], true, None), None);
        assert_eq!(
            evaluate_clickhouse_disk(&[disk(84.0)], true, None).map(|s| s.is_failing),
            Some(false)
        );
        // A master admin's own line, and their notification turned off.
        assert_eq!(
            evaluate_clickhouse_disk(&[disk(93.0)], true, Some(95.0)),
            None
        );
        assert_eq!(evaluate_clickhouse_disk(&[disk(99.0)], false, None), None);
    }

    #[test]
    fn a_channel_that_stops_says_for_how_long_and_what_twilio_said() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let sending = ServerSendingStates {
            sms: state_of(
                None,
                Some(&json!({
                    "failingSince": "2026-12-16T09:00:00.000Z",
                    "lastFailure": "Not delivered: Twilio error 30007 at the carrier.",
                })),
            ),
            ..ServerSendingStates::default()
        };
        assert_eq!(
            channel_text(ServerAlertSubject::Sms, true, "s", Some(&sending.sms), now),
            (
                "SMS from s stopped working".to_string(),
                "SMS from s has been failing for 3 hours, so on-call pages by SMS do not reach anyone. Twilio error 30007: Twilio or the carrier filtered the SMS as spam. See why in the Admin Dashboard, under Settings > Call and SMS.".to_string()
            )
        );
        assert_eq!(
            channel_text(
                ServerAlertSubject::Push,
                false,
                "s",
                Some(&sending.push),
                now
            )
            .0,
            "Push notifications from s work again"
        );
        assert_eq!(
            twilio_code_words(Some("Twilio error 12345 happened")).as_deref(),
            Some("Twilio error 12345.")
        );
        assert_eq!(twilio_code_words(Some("Twilio error 1234")), None);
        assert_eq!(twilio_code_words(Some("Twilio error 01234")), None);
        assert_eq!(
            twilio_code_words(Some("Twilio error 300071")).as_deref(),
            Some("Twilio error 300071.")
        );
        Ok(())
    }

    fn custom_channel(name: &str, pages_everyone: bool, health: Value) -> CustomChannelFact {
        ou_admin::custom_channels::fact_of(name, Some(name), pages_everyone, Some(&health))
    }

    #[test]
    fn whatsapp_and_telegram_stand_where_their_own_statuses_say() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let settings = crate::executors::server_sending_states::ServerExtendedSettings {
            whatsapp_access_token: Some("token".to_string()),
            whatsapp_phone_number_id: Some("1234".to_string()),
            telegram_bot_token: Some("bot".to_string()),
        };
        let failing = json!({"failingSince": "2026-12-16T10:00:00.000Z", "lastFailure": "Meta refused: (#131030) Recipient not allowed"});
        let working = json!({"lastSucceededAt": "2026-12-16T11:00:00.000Z"});
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        signals.extended_channels = Some(vec![
            crate::executors::server_sending_states::extended_state_of(
                ServerExtendedChannel::WhatsApp,
                &settings,
                Some(&failing),
            ),
            crate::executors::server_sending_states::extended_state_of(
                ServerExtendedChannel::Telegram,
                &settings,
                Some(&working),
            ),
        ]);
        assert_eq!(
            condition(ServerAlertSubject::WhatsApp, &signals),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            condition(ServerAlertSubject::Telegram, &signals),
            Some(ServerAlertCondition::Working)
        );
        // A failing WhatsApp says for how long, never what Meta said.
        assert_eq!(
            channel_text(
                ServerAlertSubject::WhatsApp,
                true,
                "s",
                channel_state(ServerAlertSubject::WhatsApp, &signals),
                now
            ),
            (
                "WhatsApp messages from s stopped working".to_string(),
                "WhatsApp messages from s have been failing for 2 hours, so notifications by WhatsApp do not reach anyone. See why in the Admin Dashboard, under Settings > WhatsApp.".to_string()
            )
        );
        assert_eq!(
            channel_text(ServerAlertSubject::Telegram, false, "s", None, now),
            (
                "Telegram messages from s work again".to_string(),
                "Telegram messages from s go out again.".to_string()
            )
        );
        // Like SMS, a channel failing at the first look is only noted.
        assert_eq!(
            first_look(ServerAlertSubject::Telegram, ServerAlertCondition::Failing).told,
            ServerAlertCondition::Failing
        );
        // Not read, or not set up: nothing to say.
        let none = SubjectSignals::of_sending(ServerSendingStates::default());
        assert_eq!(condition(ServerAlertSubject::WhatsApp, &none), None);
        let mut unset = SubjectSignals::of_sending(ServerSendingStates::default());
        unset.extended_channels = Some(vec![
            crate::executors::server_sending_states::extended_state_of(
                ServerExtendedChannel::Telegram,
                &crate::executors::server_sending_states::ServerExtendedSettings::default(),
                Some(&failing),
            ),
        ]);
        assert_eq!(condition(ServerAlertSubject::Telegram, &unset), None);
        Ok(())
    }

    #[test]
    fn custom_channels_are_told_by_name_and_why_never_their_url() {
        let failing = |status: u64| json!({"failingSince": "2026-12-16T10:00:00.000Z", "failure": "http-status", "statusCode": status});
        let delivered = json!({"lastSucceededAt": "2026-12-16T11:00:00.000Z"});
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        // None on, or none that delivered or failed: nothing to say.
        assert_eq!(
            condition(ServerAlertSubject::CustomChannels, &signals),
            None
        );
        signals.custom_channels = Some(vec![custom_channel("Pager", true, json!({}))]);
        assert_eq!(
            condition(ServerAlertSubject::CustomChannels, &signals),
            None
        );
        signals.custom_channels = Some(vec![custom_channel("Pager", true, delivered.clone())]);
        assert_eq!(
            condition(ServerAlertSubject::CustomChannels, &signals),
            Some(ServerAlertCondition::Working)
        );
        let one = vec![
            custom_channel("Pager", false, delivered.clone()),
            custom_channel("Company app", true, failing(503)),
        ];
        assert_eq!(
            custom_channels_condition(&one),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            custom_channels_text(true, "s", &one),
            (
                "Custom channel Company app of s stopped delivering pages".to_string(),
                "Custom channel Company app of s stopped delivering pages (HTTP 503). It pages everyone, so on-call pages may not reach people. See it in the Admin Dashboard, under Settings > Custom Channels.".to_string()
            )
        );
        // Those that page everyone first, the first two named and the rest counted.
        let three = vec![
            custom_channel("Ops hook", false, failing(500)),
            custom_channel("Company app", true, failing(503)),
            custom_channel(
                "Night bell",
                false,
                json!({"failingSince": "2026-12-16T10:00:00.000Z", "failure": "timeout"}),
            ),
        ];
        assert_eq!(
            custom_channels_text(true, "s", &three).1,
            "3 custom channels of s stopped delivering pages: Company app (HTTP 503), Ops hook (HTTP 500) and 1 more. See them in the Admin Dashboard, under Settings > Custom Channels."
        );
        assert_eq!(
            custom_channels_text(true, "s", &three[..2]).1,
            "2 custom channels of s stopped delivering pages: Company app (HTTP 503) and Ops hook (HTTP 500). See them in the Admin Dashboard, under Settings > Custom Channels."
        );
        assert_eq!(
            custom_channels_text(false, "s", &[]),
            (
                "Custom channels of s deliver pages again".to_string(),
                "Custom channels of s deliver pages again: none is failing.".to_string()
            )
        );
        // Not a channel of the server's own: failing at the first look, it is told once.
        assert_eq!(
            first_look(
                ServerAlertSubject::CustomChannels,
                ServerAlertCondition::Failing
            )
            .told,
            ServerAlertCondition::Working
        );
    }

    fn global_runner(
        id: u128,
        name: Option<&str>,
        silent_minutes: Option<i64>,
        is_marked: bool,
    ) -> Result<GlobalRunner, chrono::ParseError> {
        let now = at("2026-12-16T12:00:00.000Z")?;
        Ok(GlobalRunner {
            id: Uuid::from_u128(id),
            name: name.map(str::to_string),
            last_alive: silent_minutes.map(|minutes| now - Duration::minutes(minutes)),
            marked_offline_at: is_marked.then_some(now),
        })
    }

    #[test]
    fn global_runners_are_told_from_their_offline_marks() -> TestResult {
        // None ever heartbeated: nothing to say, as nobody started one yet.
        assert_eq!(
            global_runners_outage(&[global_runner(1, Some("eu-west"), None, false)?]),
            None
        );
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        assert_eq!(condition(ServerAlertSubject::GlobalRunners, &signals), None);

        // One heartbeats, one never did: working.
        signals.global_runners = global_runners_outage(&[
            global_runner(1, Some("eu-west"), Some(1), false)?,
            global_runner(2, Some("new"), None, true)?,
        ]);
        assert_eq!(
            signals.global_runners.as_ref().map(|outage| outage.total),
            Some(1)
        );
        assert_eq!(
            condition(ServerAlertSubject::GlobalRunners, &signals),
            Some(ServerAlertCondition::Working)
        );

        // One marked offline while another heartbeats: told by name.
        let one = global_runners_outage(&[
            global_runner(1, Some("eu-west"), Some(30), true)?,
            global_runner(2, Some("us-east"), Some(1), false)?,
        ]);
        signals.global_runners = one.clone();
        assert_eq!(
            condition(ServerAlertSubject::GlobalRunners, &signals),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            global_runners_text(true, "s", one.as_ref()),
            (
                "Global Runner eu-west of s is offline".to_string(),
                "Global Runner eu-west of s is offline: runbook steps run on the other global Runners. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );

        // Every one offline: counted, the one silent longest first; a name
        // that says Runner is said alone, and one with no name by its id.
        let all = global_runners_outage(&[
            global_runner(1, Some("Global Runner"), Some(10), true)?,
            global_runner(2, Some(" "), Some(60), true)?,
        ])
        .ok_or("outage")?;
        assert_eq!(all.offline[0].id, Uuid::from_u128(2));
        assert_eq!(global_runner_label(&all.offline[1]), "Global Runner");
        assert_eq!(
            global_runner_label(&all.offline[0]),
            format!("Global Runner {}", Uuid::from_u128(2))
        );
        assert_eq!(
            global_runners_text(true, "s", Some(&all)).1,
            "2 global Runners of s are offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard."
        );
        let alone = GlobalRunnersOutage {
            offline: all.offline[1..].to_vec(),
            total: 1,
        };
        assert_eq!(
            global_runners_text(true, "s", Some(&alone)).1,
            "Global Runner of s is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard."
        );
        assert_eq!(
            global_runners_text(false, "s", Some(&all)),
            (
                "Global Runners of s heartbeat again".to_string(),
                "Global Runners of s heartbeat again: none is offline.".to_string()
            )
        );
        // Not a channel of the server's own: failing at the first look, it is told once.
        assert_eq!(
            first_look(
                ServerAlertSubject::GlobalRunners,
                ServerAlertCondition::Failing
            )
            .told,
            ServerAlertCondition::Working
        );
        Ok(())
    }

    fn teams_status(
        state: WorkspaceAppState,
        problems: &[WorkspaceAppProblem],
        last_worked_at: Option<&str>,
    ) -> WorkspaceAppStatus {
        WorkspaceAppStatus {
            app: WorkspaceApp::MicrosoftTeams,
            state,
            failures: problems
                .iter()
                .map(
                    |problem| ou_notifications::workspace_app_health::WorkspaceAppFailure {
                        problem: *problem,
                        since: Some("2026-12-16T10:00:00.000Z".to_string()),
                        code: Some("AADSTS7000222".to_string()),
                        error: None,
                        setting: None,
                        app_id: None,
                    },
                )
                .collect(),
            last_worked_at: last_worked_at.map(str::to_string),
            last_checked_at: None,
            check_problem: None,
        }
    }

    #[test]
    fn the_teams_app_is_told_when_entra_refuses_it_after_it_worked() -> TestResult {
        let worked = Some("2026-12-14T10:00:00.000Z");
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        // Not read: nothing to say.
        assert_eq!(
            condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
            None
        );
        // Not set up, not checked yet, set up in part, or never worked with
        // these settings: OneUptime Health's to say, not an outage.
        for status in [
            teams_status(WorkspaceAppState::NotSetUp, &[], None),
            teams_status(WorkspaceAppState::Untested, &[], worked),
            teams_status(
                WorkspaceAppState::Failing,
                &[WorkspaceAppProblem::SettingMissing],
                worked,
            ),
            teams_status(
                WorkspaceAppState::Failing,
                &[WorkspaceAppProblem::SecretExpired],
                None,
            ),
        ] {
            signals.microsoft_teams_app = Some(status);
            assert_eq!(
                condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
                None
            );
        }

        signals.microsoft_teams_app = Some(teams_status(WorkspaceAppState::Working, &[], worked));
        assert_eq!(
            condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
            Some(ServerAlertCondition::Working)
        );

        signals.microsoft_teams_app = Some(teams_status(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SecretExpired],
            worked,
        ));
        assert_eq!(
            condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
            Some(ServerAlertCondition::Failing)
        );
        let now = at("2026-12-16T12:00:00.000Z")?;
        // It fails at the first look: told once, by push and to the
        // destinations, never as a channel only noted.
        let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
        let teams: Vec<&SubjectMessage> = plan
            .messages
            .iter()
            .filter(|message| message.subject == ServerAlertSubject::MicrosoftTeamsApp)
            .collect();
        assert_eq!(teams.len(), 1, "{:?}", plan.messages);
        assert_eq!(
            text(teams[0], "status.example.com", &signals, now),
            (
                "The Microsoft Teams app of status.example.com stopped working".to_string(),
                "The Microsoft Teams app of status.example.com stopped working: its client secret expired. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );

        // Entra's other refusals, in one sentence; one with no words of its own, none.
        signals.microsoft_teams_app = Some(teams_status(
            WorkspaceAppState::Failing,
            &[
                WorkspaceAppProblem::SettingMissing,
                WorkspaceAppProblem::TenantNotFound,
            ],
            worked,
        ));
        assert_eq!(
            text(teams[0], "s", &signals, now).1,
            "The Microsoft Teams app of s stopped working: Microsoft Entra ID refuses its sign-in. See OneUptime Health in the Admin Dashboard."
        );
        assert_eq!(
            workspace_app_text(WorkspaceApp::MicrosoftTeams, true, "s", None).1,
            "The Microsoft Teams app of s stopped working. See OneUptime Health in the Admin Dashboard."
        );
        assert_eq!(
            workspace_app_problem_words(WorkspaceAppProblem::BotRefused),
            Some("the Bot Framework refuses its bot")
        );
        assert_eq!(
            workspace_app_text(WorkspaceApp::Slack, true, "s", Some(&teams_status(
                WorkspaceAppState::Failing,
                &[WorkspaceAppProblem::SigningSecretRefused],
                worked,
            )))
            .1,
            "The Slack app of s stopped working: Slack's requests do not match its signing secret. See OneUptime Health in the Admin Dashboard."
        );

        // And back.
        let back = SubjectMessage {
            condition: ServerAlertCondition::Working,
            ..teams[0].clone()
        };
        assert_eq!(
            text(&back, "s", &signals, now),
            (
                "The Microsoft Teams app of s works again".to_string(),
                "The Microsoft Teams app of s works again.".to_string()
            )
        );
        Ok(())
    }

    #[test]
    fn the_slack_app_is_told_when_slack_refuses_it_after_it_worked_and_when_it_works_again(
    ) -> TestResult {
        let worked = Some("2026-12-14T10:00:00.000Z");
        let slack = |state, problems: &[WorkspaceAppProblem], worked| WorkspaceAppStatus {
            app: WorkspaceApp::Slack,
            ..teams_status(state, problems, worked)
        };
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        assert_eq!(condition(ServerAlertSubject::SlackApp, &signals), None);
        // Set up in part, or refused before it ever worked: not an outage.
        for status in [
            slack(WorkspaceAppState::NotSetUp, &[], None),
            slack(WorkspaceAppState::Untested, &[], None),
            slack(
                WorkspaceAppState::Failing,
                &[WorkspaceAppProblem::SettingMissing],
                worked,
            ),
            slack(
                WorkspaceAppState::Failing,
                &[WorkspaceAppProblem::SigningSecretRefused],
                None,
            ),
        ] {
            signals.slack_app = Some(status);
            assert_eq!(condition(ServerAlertSubject::SlackApp, &signals), None);
        }
        // The Teams app says nothing of Slack's.
        signals.microsoft_teams_app = Some(teams_status(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SecretExpired],
            worked,
        ));
        signals.slack_app = Some(slack(WorkspaceAppState::Working, &[], worked));
        assert_eq!(
            condition(ServerAlertSubject::SlackApp, &signals),
            Some(ServerAlertCondition::Working)
        );

        signals.slack_app = Some(slack(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::ClientCredentialsRefused],
            worked,
        ));
        assert_eq!(
            condition(ServerAlertSubject::SlackApp, &signals),
            Some(ServerAlertCondition::Failing)
        );
        let now = at("2026-12-16T12:00:00.000Z")?;
        let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
        let told: Vec<&SubjectMessage> = plan
            .messages
            .iter()
            .filter(|message| message.subject == ServerAlertSubject::SlackApp)
            .collect();
        assert_eq!(told.len(), 1, "{:?}", plan.messages);
        assert_eq!(
            text(told[0], "status.example.com", &signals, now),
            (
                "The Slack app of status.example.com stopped working".to_string(),
                "The Slack app of status.example.com stopped working: Slack refuses its client ID or secret. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        let back = SubjectMessage {
            condition: ServerAlertCondition::Working,
            ..told[0].clone()
        };
        assert_eq!(
            text(&back, "s", &signals, now).1,
            "The Slack app of s works again."
        );
        // Told in Node's order: Slack, then Teams.
        let slack_at = SUBJECTS_TOLD
            .iter()
            .position(|subject| *subject == ServerAlertSubject::SlackApp);
        let teams_at = SUBJECTS_TOLD
            .iter()
            .position(|subject| *subject == ServerAlertSubject::MicrosoftTeamsApp);
        assert!(slack_at.is_some() && slack_at < teams_at);
        Ok(())
    }

    fn refusal(
        replica: &str,
        since: &str,
        is_refusing_now: bool,
        probes: u64,
    ) -> Result<ou_admin::probe_work_refusals::ProbeWorkRefusal, chrono::ParseError> {
        let since = at(since)?;
        Ok(ou_admin::probe_work_refusals::ProbeWorkRefusal {
            replica: replica.to_string(),
            since,
            last_refusing_at: since + Duration::minutes(5),
            is_refusing_now,
            asked: 40,
            refused: 36,
            probes,
        })
    }

    #[test]
    fn app_replicas_refusing_probe_work_are_told_by_name_for_how_long_and_back() -> TestResult {
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        // Valkey not read: nothing to say.
        assert_eq!(
            condition(ServerAlertSubject::ProbeWorkRefused, &signals),
            None
        );
        // No replica in an episode: working.
        signals.probe_work_refusals = Some(ProbeWorkRefusals {
            replicas: Vec::new(),
            replicas_reporting: 2,
        });
        assert_eq!(
            condition(ServerAlertSubject::ProbeWorkRefused, &signals),
            Some(ServerAlertCondition::Working)
        );
        // One in an episode it no longer refuses in: nothing new to say.
        signals.probe_work_refusals = Some(ProbeWorkRefusals {
            replicas: vec![refusal("app-1", "2026-12-16T10:00:00.000Z", false, 3)?],
            replicas_reporting: 2,
        });
        assert_eq!(
            condition(ServerAlertSubject::ProbeWorkRefused, &signals),
            None
        );

        // One refusing now: failing, by name, for how long, and how many probes.
        signals.probe_work_refusals = Some(ProbeWorkRefusals {
            replicas: vec![refusal("app-1", "2026-12-16T10:00:00.000Z", true, 3)?],
            replicas_reporting: 2,
        });
        assert_eq!(
            condition(ServerAlertSubject::ProbeWorkRefused, &signals),
            Some(ServerAlertCondition::Failing)
        );
        let now = at("2026-12-16T12:00:00.000Z")?;
        let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
        let told: Vec<&SubjectMessage> = plan
            .messages
            .iter()
            .filter(|message| message.subject == ServerAlertSubject::ProbeWorkRefused)
            .collect();
        assert_eq!(told.len(), 1, "{:?}", plan.messages);
        assert_eq!(
            text(told[0], "status.example.com", &signals, now),
            (
                "An App replica of status.example.com is not handing probes their work".to_string(),
                "App replica app-1 of status.example.com has answered most probe requests for work busy for 2 hours, refusing 3 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );

        // Three refusing: two named, the rest counted, the most probes any refused.
        signals.probe_work_refusals = Some(ProbeWorkRefusals {
            replicas: vec![
                refusal("app-1", "2026-12-16T10:00:00.000Z", true, 1)?,
                refusal("app-2", "2026-12-16T11:00:00.000Z", true, 8)?,
                refusal("app-3", "2026-12-16T11:30:00.000Z", true, 0)?,
            ],
            replicas_reporting: 3,
        });
        assert_eq!(
            text(told[0], "s", &signals, now),
            (
                "3 App replicas of s are not handing probes their work".to_string(),
                "3 App replicas of s have answered most probe requests for work busy for 2 hours: app-1, app-2 and 1 more. They refused at least 8 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        // Two refusing, none counted: both named.
        signals.probe_work_refusals = Some(ProbeWorkRefusals {
            replicas: vec![
                refusal("app-1", "2026-12-16T11:00:00.000Z", true, 0)?,
                refusal("app-2", "2026-12-16T11:30:00.000Z", true, 0)?,
            ],
            replicas_reporting: 2,
        });
        assert_eq!(
            text(told[0], "s", &signals, now).1,
            "2 App replicas of s have answered most probe requests for work busy for 1 hour: app-1 and app-2. So their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard."
        );
        // And back.
        let back = SubjectMessage {
            condition: ServerAlertCondition::Working,
            ..told[0].clone()
        };
        assert_eq!(
            text(&back, "s", &signals, now),
            (
                "App replicas of s hand probes their work again".to_string(),
                "App replicas of s hand probes their work again: none answers most probe requests busy.".to_string()
            )
        );
        Ok(())
    }

    #[test]
    fn the_teams_app_is_told_when_the_bot_framework_refuses_its_bot() {
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        signals.microsoft_teams_app = Some(teams_status(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::BotRefused],
            Some("2026-12-14T10:00:00.000Z"),
        ));
        assert_eq!(
            condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            workspace_app_text(
                WorkspaceApp::MicrosoftTeams,
                true,
                "s",
                signals.microsoft_teams_app.as_ref()
            )
            .1,
            "The Microsoft Teams app of s stopped working: the Bot Framework refuses its bot. See OneUptime Health in the Admin Dashboard."
        );
    }

    #[test]
    fn clickhouse_backpressure_is_told_while_its_marker_is_there() {
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        assert_eq!(
            condition(ServerAlertSubject::ClickhouseBackpressure, &signals),
            None
        );
        signals.clickhouse_backpressure = Some(true);
        let message = |condition: ServerAlertCondition| SubjectMessage {
            subject: ServerAlertSubject::ClickhouseBackpressure,
            condition,
            channels: Vec::new(),
            is_reminder: false,
            since: None,
            about: None,
        };
        assert_eq!(
            condition(ServerAlertSubject::ClickhouseBackpressure, &signals),
            Some(ServerAlertCondition::Failing)
        );
        let now = Utc::now();
        assert_eq!(
            text(&message(ServerAlertCondition::Failing), "s", &signals, now),
            (
                "ClickHouse on s is refusing telemetry inserts".to_string(),
                "ClickHouse on s is under insert backpressure and telemetry ingestion is paused. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        signals.clickhouse_backpressure = Some(false);
        assert_eq!(
            condition(ServerAlertSubject::ClickhouseBackpressure, &signals),
            Some(ServerAlertCondition::Working)
        );
        assert_eq!(
            text(&message(ServerAlertCondition::Working), "s", &signals, now),
            (
                "ClickHouse on s is accepting telemetry inserts again".to_string(),
                "ClickHouse on s is accepting telemetry inserts again and ingestion has resumed."
                    .to_string()
            )
        );
    }

    #[test]
    fn valkey_pressure_is_told_with_why() {
        let pressure = |reason: Option<&str>| ValkeyPressure {
            is_failing: reason.is_some(),
            reason: reason.map(str::to_string),
        };
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        // Not read, or between the lines: nothing to say.
        assert_eq!(
            condition(ServerAlertSubject::ValkeyPressure, &signals),
            None
        );
        signals.valkey_pressure = Some(pressure(Some("memory is at 91% of its limit")));
        assert_eq!(
            condition(ServerAlertSubject::ValkeyPressure, &signals),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            valkey_pressure_text(true, "s", signals.valkey_pressure.as_ref()),
            (
                "Valkey on s is under pressure".to_string(),
                "Valkey on s is under pressure (memory is at 91% of its limit), risking lost background jobs and locks. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        assert_eq!(
            valkey_pressure_text(true, "s", None).1,
            "Valkey on s is under memory or eviction pressure, risking lost background jobs and locks. See OneUptime Health in the Admin Dashboard."
        );
        signals.valkey_pressure = Some(pressure(None));
        assert_eq!(
            condition(ServerAlertSubject::ValkeyPressure, &signals),
            Some(ServerAlertCondition::Working)
        );
        assert_eq!(
            valkey_pressure_text(false, "s", signals.valkey_pressure.as_ref()),
            (
                "Valkey on s is healthy again".to_string(),
                "Valkey on s is back within its memory limit with noeviction configured."
                    .to_string()
            )
        );
        // Not a channel of the server's own: failing at the first look, it is told once.
        assert_eq!(
            first_look(
                ServerAlertSubject::ValkeyPressure,
                ServerAlertCondition::Failing
            )
            .told,
            ServerAlertCondition::Working
        );
    }

    fn probes(
        disconnected: &[(u128, &str, i64, u64, u64)],
        reporting: &[(u128, &str)],
    ) -> Result<GlobalProbesDisconnected, chrono::ParseError> {
        let now = at("2026-12-16T12:00:00.000Z")?;
        Ok(GlobalProbesDisconnected {
            disconnected: disconnected
                .iter()
                .map(
                    |(id, name, minutes, monitors, unchecked)| DisconnectedGlobalProbe {
                        id: Uuid::from_u128(*id),
                        name: name.to_string(),
                        last_alive: now - Duration::minutes(*minutes),
                        monitors: *monitors,
                        unchecked: *unchecked,
                    },
                )
                .collect(),
            reporting: reporting
                .iter()
                .map(
                    |(id, name)| ou_admin::global_probes_disconnected::ReportingGlobalProbe {
                        id: Uuid::from_u128(*id),
                        name: name.to_string(),
                    },
                )
                .collect(),
        })
    }

    fn ids(ids: &[u128]) -> Vec<String> {
        ids.iter()
            .map(|id| Uuid::from_u128(*id).to_string())
            .collect()
    }

    #[test]
    fn a_global_probe_that_stops_is_named_once() -> TestResult {
        // None reports: the globalProbes subject says more; nothing here.
        let none = probes(&[(1, "eu", 10, 2, 1)], &[])?;
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        signals.global_probes_disconnected = Some(none);
        assert_eq!(
            condition(ServerAlertSubject::GlobalProbesDisconnected, &signals),
            None
        );
        // All report: working; one stopped while another reports: failing.
        let all = probes(&[], &[(1, "eu"), (2, "us")])?;
        assert_eq!(stopped_notice(&all, false, None).tell, None);
        let one = probes(&[(1, "eu", 10, 3, 1)], &[(2, "us")])?;
        signals.global_probes_disconnected = Some(one.clone());
        assert_eq!(
            condition(ServerAlertSubject::GlobalProbesDisconnected, &signals),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            stopped_notice(&one, false, None),
            StoppedNotice {
                tell: Some(ids(&[1])),
                keep: Vec::new()
            }
        );
        // Named already: nothing new; another stops: only it is told.
        assert_eq!(
            stopped_notice(&one, true, Some(&ids(&[1]))),
            StoppedNotice {
                tell: None,
                keep: ids(&[1])
            }
        );
        let two = probes(&[(1, "eu", 70, 3, 1), (3, "ap", 5, 0, 0)], &[(2, "us")])?;
        assert_eq!(
            stopped_notice(&two, true, Some(&ids(&[1]))),
            StoppedNotice {
                tell: Some(ids(&[3])),
                keep: ids(&[1])
            }
        );
        // All back: those named that report again; one deleted since is not.
        let back = probes(&[], &[(1, "eu"), (2, "us")])?;
        assert_eq!(
            stopped_notice(&back, true, Some(&ids(&[1, 3]))),
            StoppedNotice {
                tell: Some(ids(&[1])),
                keep: ids(&[1, 3])
            }
        );
        let gone = probes(&[], &[(2, "us")])?;
        assert_eq!(
            stopped_notice(&gone, true, Some(&ids(&[3]))),
            StoppedNotice {
                tell: None,
                keep: ids(&[3])
            }
        );
        // Told failing by a release that named none: said again, unnamed.
        assert_eq!(
            stopped_notice(&back, true, None),
            StoppedNotice {
                tell: Some(Vec::new()),
                keep: Vec::new()
            }
        );
        Ok(())
    }

    #[test]
    fn the_plan_names_each_stopped_probe_once_and_the_ones_back() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let settings = ServerAlertSettings::of(None, None, None, false, None);
        let signals_of = |facts: GlobalProbesDisconnected| {
            let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
            signals.global_probes_disconnected = Some(facts);
            signals
        };
        let subject = ServerAlertSubject::GlobalProbesDisconnected.name();
        let mut state = SubjectStates::new();
        state.insert(
            subject,
            SubjectState {
                told: ServerAlertCondition::Working,
                told_at: None,
                tried_at: None,
                about: None,
                since: None,
            },
        );
        // One stops: told, naming it.
        let one = signals_of(probes(&[(1, "eu", 10, 3, 1)], &[(2, "us")])?);
        let first = plan(&one, &state, &settings, now);
        assert_eq!(first.messages.len(), 1);
        assert_eq!(first.messages[0].about, Some(ids(&[1])));
        assert_eq!(
            text(&first.messages[0], "s", &one, now),
            (
                "Global probe eu of s stopped reporting".to_string(),
                "Global probe eu of s has not reported for 10 minutes. 1 monitor is checked by no other probe, and 2 are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        let state = after_sending(&first.state, &first.messages[0], true, now);
        assert_eq!(
            state.get(subject).and_then(|told| told.about.clone()),
            Some(ids(&[1]))
        );

        // Within the hour, another stops: it waits for the hour.
        let two = signals_of(probes(
            &[(1, "eu", 40, 3, 1), (3, "ap", 5, 0, 0)],
            &[(2, "us")],
        )?);
        let soon = now + Duration::minutes(30);
        assert!(plan(&two, &state, &settings, soon).messages.is_empty());
        // An hour on: only the new one is named, and both are kept.
        let later = now + Duration::minutes(61);
        let second = plan(&two, &state, &settings, later);
        assert_eq!(second.messages.len(), 1);
        assert_eq!(second.messages[0].about, Some(ids(&[3])));
        assert_eq!(
            text(&second.messages[0], "s", &two, later).1,
            "Global probe ap of s has not reported for 1 hour. No monitor uses it. See OneUptime Health in the Admin Dashboard."
        );
        let state = after_sending(&second.state, &second.messages[0], true, later);
        assert_eq!(
            state.get(subject).and_then(|told| told.about.clone()),
            Some(ids(&[1, 3]))
        );

        // Both report again: the all-clear names them, on the next look.
        let back = signals_of(probes(&[], &[(1, "eu"), (2, "us"), (3, "ap")])?);
        let next = later + Duration::minutes(5);
        let third = plan(&back, &state, &settings, next);
        assert_eq!(third.messages.len(), 1);
        assert_eq!(third.messages[0].condition, ServerAlertCondition::Working);
        assert_eq!(
            text(&third.messages[0], "s", &back, next),
            (
                "2 global probes of s report again".to_string(),
                "2 global probes of s report again: eu and ap.".to_string()
            )
        );
        let state = after_sending(&third.state, &third.messages[0], true, next);
        assert_eq!(
            state.get(subject).map(|told| told.told),
            Some(ServerAlertCondition::Working)
        );

        // One that stopped and was deleted before it was back: over without a word.
        let mut failing = state.clone();
        failing.insert(
            subject,
            SubjectState {
                told: ServerAlertCondition::Failing,
                told_at: Some(iso(next)),
                tried_at: Some(iso(next)),
                about: Some(ids(&[9])),
                since: Some(iso(next)),
            },
        );
        let quiet = plan(
            &signals_of(probes(&[], &[(2, "us")])?),
            &failing,
            &settings,
            next,
        );
        assert!(quiet.messages.is_empty());
        assert!(quiet.has_state_changed);
        assert_eq!(
            quiet.state.get(subject).map(|told| told.told),
            Some(ServerAlertCondition::Working)
        );
        Ok(())
    }

    #[test]
    fn several_stopped_probes_are_named_two_and_counted() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let facts = probes(
            &[(1, "eu", 30, 1, 0), (3, " ", 20, 0, 0), (4, "sa", 10, 0, 0)],
            &[(2, "us")],
        )?;
        let id3 = Uuid::from_u128(3).to_string();
        assert_eq!(
            global_probes_disconnected_text(true, "s", Some(&facts), &ids(&[1, 3, 4]), now),
            (
                "3 global probes of s stopped reporting".to_string(),
                format!("3 global probes of s stopped reporting: eu, {id3} and 1 more. Their monitors are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.")
            )
        );
        assert_eq!(
            global_probes_disconnected_text(true, "s", Some(&facts), &[], now).1,
            "A global probe of s stopped reporting while another still reports. See OneUptime Health in the Admin Dashboard."
        );
        assert_eq!(
            global_probes_disconnected_text(false, "s", Some(&facts), &ids(&[2]), now),
            (
                "Global probe us of s reports again".to_string(),
                "Global probe us of s reports again.".to_string()
            )
        );
        assert_eq!(
            global_probes_disconnected_text(false, "s", Some(&facts), &[], now).0,
            "Global probes of s all report again"
        );
        // Not a channel of the server's own: failing at the first look, it is told once.
        assert_eq!(
            first_look(
                ServerAlertSubject::GlobalProbesDisconnected,
                ServerAlertCondition::Failing
            )
            .told,
            ServerAlertCondition::Working
        );
        Ok(())
    }

    fn behind(
        id: u128,
        name: &str,
        work: &'static str,
        minutes: i64,
        by_minutes: Option<i64>,
    ) -> Result<GlobalProbeBehind, chrono::ParseError> {
        let now = at("2026-12-16T12:00:00.000Z")?;
        Ok(GlobalProbeBehind {
            id: Uuid::from_u128(id),
            name: name.to_string(),
            since: now - Duration::minutes(minutes),
            work,
            behind_by_ms: by_minutes.map(|minutes| minutes * 60 * 1000),
        })
    }

    #[test]
    fn a_global_probe_behind_is_told_by_what_it_is_behind_on() -> TestResult {
        use crate::probe_behind::BEHIND_ON_MONITOR_CHECKS as CHECKS;
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        signals.global_probes_behind = Some(Vec::new());
        // No global probe, or none reporting: nothing behind to say.
        assert_eq!(
            condition(ServerAlertSubject::GlobalProbesBehind, &signals),
            None
        );
        signals.global_probes = Some(GlobalProbesCount {
            total: 3,
            reporting: 0,
        });
        assert_eq!(
            condition(ServerAlertSubject::GlobalProbesBehind, &signals),
            None
        );
        signals.global_probes = Some(GlobalProbesCount {
            total: 3,
            reporting: 2,
        });
        assert_eq!(
            condition(ServerAlertSubject::GlobalProbesBehind, &signals),
            Some(ServerAlertCondition::Working)
        );
        let one = vec![
            behind(1, "eu", CHECKS, 10, Some(5))?,
            behind(1, "eu", BEHIND_ON_DEVICE_POLLS, 8, None)?,
        ];
        signals.global_probes_behind = Some(one.clone());
        assert_eq!(
            condition(ServerAlertSubject::GlobalProbesBehind, &signals),
            Some(ServerAlertCondition::Failing)
        );
        assert_eq!(
            global_probes_behind_text(true, "s", signals.global_probes, &one),
            (
                "Global probe eu of s is behind".to_string(),
                "Global probe eu of s is behind: its monitors and devices are checked less often than set. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        assert_eq!(
            global_probes_behind_text(true, "s", None, &one[1..]).1,
            "Global probe eu of s is behind: its network devices are polled less often than set. See OneUptime Health in the Admin Dashboard."
        );
        let two = vec![
            behind(1, "eu", CHECKS, 10, None)?,
            behind(2, " ", CHECKS, 10, None)?,
        ];
        assert_eq!(
            global_probes_behind_text(true, "s", None, &two),
            (
                "2 global probes of s are behind".to_string(),
                "2 global probes of s are behind: eu, A global probe. What they check is checked less often than set. See OneUptime Health in the Admin Dashboard.".to_string()
            )
        );
        assert_eq!(
            global_probes_behind_text(false, "s", signals.global_probes, &[]).1,
            "Global probes of s keep up again: none that reports is behind. 1 of 3 does not report."
        );
        assert_eq!(
            global_probes_behind_text(
                false,
                "s",
                Some(GlobalProbesCount {
                    total: 2,
                    reporting: 2
                }),
                &[]
            )
            .1,
            "Global probes of s keep up again: none is behind."
        );
        Ok(())
    }

    #[test]
    fn the_alarm_says_minutes_on_which_probes_are_behind_and_who_is_told() -> TestResult {
        use crate::probe_behind::BEHIND_ON_MONITOR_CHECKS as CHECKS;
        let now = at("2026-12-16T12:00:00.000Z")?;
        // Behind for less than five minutes: no alarm.
        assert_eq!(
            global_probes_behind_alarm(&[behind(1, "eu", CHECKS, 4, None)?], &[], now),
            None
        );
        let entries = vec![
            behind(1, "eu", CHECKS, 30, Some(660))?,
            behind(1, "eu", BEHIND_ON_DEVICE_POLLS, 10, None)?,
        ];
        assert_eq!(
            global_probes_behind_alarm(&entries, &[ServerAlertChannel::Push, ServerAlertChannel::MasterAdmins], now),
            Some("a global probe has been behind for 5 minutes or more: eu on monitor checks since 2026-12-16T11:30:00.000Z, behind by 11 hours; eu on network device polls since 2026-12-16T11:50:00.000Z. Their checks wait more than a minute past their time, so they run less often than set, or not at all. OneUptime Health in the Admin Dashboard lists them, and /metrics/probe-scheduling shows how the App replicas hand out probe work. Master admins are told by push, their own email when nothing else takes it (Outage Notifications).".to_string())
        );
        let two = vec![
            behind(1, "eu", CHECKS, 30, None)?,
            behind(2, "us", CHECKS, 6, None)?,
        ];
        assert!(global_probes_behind_alarm(&two, &[], now).is_some_and(|text| text
            .starts_with("2 global probes have been behind for 5 minutes or more: eu on monitor checks")
            && text.ends_with("No master admin is told: no Outage Notifications channel can carry it. Turn one on in the Admin Dashboard, under Settings > Emails.")));
        Ok(())
    }

    #[test]
    fn the_state_reads_and_writes_as_node_keeps_it() {
        let stored = json!({
            "email": {"told": "failing", "toldAt": "2026-12-01T00:00:00.000Z", "triedAt": "2026-12-01T00:00:00.000Z", "since": "2026-11-30T00:00:00.000Z"},
            "sms": {"told": "nope"},
            "healthFindings": {"told": "failing", "toldAt": null},
            "findings": {},
        });
        let state = read_subject_states(Some(&stored));
        assert_eq!(state.keys().copied().collect::<Vec<_>>(), vec!["email"]);
        let email = state.get("email").cloned();
        assert_eq!(
            email.as_ref().map(subject_state_json),
            Some(
                json!({"told": "failing", "toldAt": "2026-12-01T00:00:00.000Z", "triedAt": "2026-12-01T00:00:00.000Z", "since": "2026-11-30T00:00:00.000Z"})
            )
        );
    }

    #[test]
    fn a_capacity_email_speaks_for_the_subject_while_it_is_on() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let active = ("NotificationActive".to_string(), None, now);
        assert!(is_told_by(
            Some(&active),
            ServerAlertCondition::Failing,
            now
        ));
        let resolved = (
            "Resolved".to_string(),
            Some(json!({"resolvedEmailDelivered": true})),
            now - Duration::minutes(30),
        );
        assert!(is_told_by(
            Some(&resolved),
            ServerAlertCondition::Working,
            now
        ));
        assert!(!is_told_by(
            Some(&resolved),
            ServerAlertCondition::Failing,
            now
        ));
        assert!(!is_told_by(
            Some(&resolved),
            ServerAlertCondition::Working,
            now + Duration::hours(1)
        ));
        assert!(!is_told_by(None, ServerAlertCondition::Failing, now));
        Ok(())
    }

    fn script_run(
        at: DateTime<Utc>,
        succeeded: bool,
    ) -> ou_admin::server_setup_backups::BackupScriptRun {
        ou_admin::server_setup_backups::BackupScriptRun {
            at,
            succeeded,
            clickhouse: None,
            is_refused_for_room: false,
            offsite: None,
            restore_checks: None,
            is_kubernetes: false,
        }
    }

    fn scripted(run: ou_admin::server_setup_backups::BackupScriptRun) -> BackupFacts {
        BackupFacts {
            last_script_backup: Some(run),
            ..BackupFacts::default()
        }
    }

    fn backups_text_of(
        is_failing: bool,
        signal: Option<&BackupsSignal>,
        now: DateTime<Utc>,
    ) -> (String, String) {
        backups_text(is_failing, "status.example.com", signal, now)
    }

    /// Node's `BackupAlerts.evaluate` and `getText`: a run that failed is
    /// failing in the step's words; a week without one, stopped, for how
    /// long; one made, or a master admin's word, works again; never set up,
    /// or a failed backup the server made itself, says nothing.
    #[test]
    fn backups_that_fail_or_stop_are_told_in_the_steps_words_and_back_again() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let failed = backups_signal(&scripted(script_run(now - Duration::hours(3), false)), now);
        assert_eq!(
            failed,
            Some(BackupsSignal {
                is_failing: true,
                is_stale: false,
                reason: Some(ou_admin::server_setup_backups::words::SCRIPT_FAILED.to_string()),
                last_backup_at: Some(now - Duration::hours(3)),
                is_confirmed: false,
                schedule_stop: None,
            })
        );
        assert_eq!(
            backups_text_of(true, failed.as_ref(), now),
            (
                "Backups of status.example.com are failing".to_string(),
                "On status.example.com: npm run backup did not finish a backup. Run it on the server to see why. See Server Setup in the Admin Dashboard.".to_string()
            )
        );
        let no_room = backups_signal(
            &scripted(ou_admin::server_setup_backups::BackupScriptRun {
                is_refused_for_room: true,
                ..script_run(now - Duration::hours(3), false)
            }),
            now,
        );
        assert_eq!(
            no_room.and_then(|signal| signal.reason).as_deref(),
            Some(ou_admin::server_setup_backups::words::SCRIPT_NO_ROOM)
        );

        let stale = backups_signal(&scripted(script_run(now - Duration::days(8), true)), now);
        assert_eq!(
            stale
                .as_ref()
                .map(|signal| (signal.is_failing, signal.is_stale, signal.schedule_stop)),
            Some((true, true, None))
        );
        assert_eq!(
            backups_text_of(true, stale.as_ref(), now),
            (
                "Backups of status.example.com stopped".to_string(),
                "Nothing has backed up status.example.com for 8 days: its last backup is more than 7 days old. See Server Setup in the Admin Dashboard.".to_string()
            )
        );

        let done = backups_signal(&scripted(script_run(now - Duration::hours(2), true)), now);
        assert_eq!(done.as_ref().map(|signal| signal.is_failing), Some(false));
        assert_eq!(
            backups_text_of(false, done.as_ref(), now),
            (
                "Backups of status.example.com work again".to_string(),
                "A backup of status.example.com finished 2 hours ago.".to_string()
            )
        );
        let confirmed = backups_signal(
            &BackupFacts {
                confirmed_at: Some(now - Duration::hours(1)),
                ..scripted(script_run(now - Duration::hours(48), false))
            },
            now,
        );
        assert_eq!(
            confirmed
                .as_ref()
                .map(|signal| (signal.is_failing, signal.is_confirmed)),
            Some((false, true))
        );
        assert_eq!(
            backups_text_of(false, confirmed.as_ref(), now).1,
            "A master admin confirmed status.example.com is backed up."
        );

        // Never set up: the step's warning is enough.
        assert_eq!(backups_signal(&BackupFacts::default(), now), None);
        // A failed backup the server made is its own BackupNotifications' to email.
        let scheduled = |succeeded: bool| BackupFacts {
            last_backup: Some(ou_admin::server_setup_backups::LastBackup {
                succeeded,
                finished_at: Some(now - Duration::hours(1)),
                error: (!succeeded).then(|| "pg_dump: connection refused".to_string()),
            }),
            has_scheduled_backups: true,
            ..BackupFacts::default()
        };
        assert_eq!(backups_signal(&scheduled(false), now), None);
        assert_eq!(
            backups_signal(&scheduled(true), now).map(|signal| signal.is_failing),
            Some(false)
        );
        Ok(())
    }

    fn scheduled_backup(
        now: DateTime<Utc>,
        hours_ago: i64,
        is_enabled: bool,
        is_licensed: bool,
        next_backup_at: Option<DateTime<Utc>>,
    ) -> BackupFacts {
        BackupFacts {
            last_backup: Some(ou_admin::server_setup_backups::LastBackup {
                succeeded: true,
                finished_at: Some(now - Duration::hours(hours_ago)),
                error: None,
            }),
            schedule: Some(ou_admin::server_setup_backups::BackupSchedule {
                is_enabled,
                frequency: ou_admin::server_setup_backups::BackupFrequency::Daily,
                next_backup_at,
                is_licensed,
            }),
            has_scheduled_backups: true,
            ..BackupFacts::default()
        }
    }

    /// Scheduled backups that stopped say why (#13089): the license, a
    /// master admin turning them off, or none for longer than the schedule
    /// allows; for how long since the last one, when that is known.
    #[test]
    fn scheduled_backups_that_stopped_say_why() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        for (facts, stop, body) in [
            (
                scheduled_backup(now, 3, true, false, None),
                BackupScheduleStop::Unlicensed,
                "Scheduled backups of status.example.com stopped: the license no longer includes backups. The last one finished 3 hours ago. See Server Setup in the Admin Dashboard.",
            ),
            (
                scheduled_backup(now, 3, false, true, None),
                BackupScheduleStop::TurnedOff,
                "Scheduled backups of status.example.com were turned off. The last one finished 3 hours ago. See Server Setup in the Admin Dashboard.",
            ),
            (
                scheduled_backup(now, 50, true, true, None),
                BackupScheduleStop::Late,
                "The last scheduled backup of status.example.com finished 2 days ago, longer ago than its schedule allows. See Server Setup in the Admin Dashboard.",
            ),
        ] {
            let signal = backups_signal(&facts, now);
            assert_eq!(
                signal.as_ref().map(|signal| (signal.is_failing, signal.is_stale, signal.schedule_stop)),
                Some((true, true, Some(stop)))
            );
            assert_eq!(
                backups_text_of(true, signal.as_ref(), now),
                ("Backups of status.example.com stopped".to_string(), body.to_string())
            );
        }
        // Late with no finish known: never for how long.
        let mut unknown = scheduled_backup(now, 0, true, true, Some(now - Duration::hours(30)));
        if let Some(last) = unknown.last_backup.as_mut() {
            last.finished_at = None;
        }
        let signal = backups_signal(&unknown, now);
        assert_eq!(
            signal.as_ref().and_then(|signal| signal.schedule_stop),
            Some(BackupScheduleStop::Late)
        );
        assert_eq!(
            signal.as_ref().and_then(|signal| signal.last_backup_at),
            None
        );
        assert_eq!(
            backups_text_of(true, signal.as_ref(), now).1,
            "Scheduled backups of status.example.com are late: none ran when its schedule said. See Server Setup in the Admin Dashboard."
        );
        // On time: working, and no stop named.
        let on_time = backups_signal(
            &scheduled_backup(now, 3, true, true, Some(now + Duration::hours(21))),
            now,
        );
        assert_eq!(
            on_time.map(|signal| (signal.is_failing, signal.schedule_stop)),
            Some((false, None))
        );
        // A master admin's word after they stopped: working again.
        let confirmed = backups_signal(
            &BackupFacts {
                confirmed_at: Some(now - Duration::hours(1)),
                ..scheduled_backup(now, 3, false, true, None)
            },
            now,
        );
        assert_eq!(
            confirmed.map(|signal| (signal.is_confirmed, signal.schedule_stop)),
            Some((true, None))
        );
        Ok(())
    }

    /// Backups that stop are told once, and again a day on while they stay
    /// stopped - but scheduled backups a master admin turned off, which are
    /// told once (#13089).
    #[test]
    fn backups_turned_off_are_told_once_and_any_other_stop_again_a_day_on() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        // The newest backup finished 50 hours ago: late for a daily schedule.
        for (stop, is_enabled) in [
            (BackupScheduleStop::TurnedOff, false),
            (BackupScheduleStop::Late, true),
        ] {
            let facts = scheduled_backup(now, 50, is_enabled, true, None);
            let signals_at = |at: DateTime<Utc>| {
                let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
                signals.backups = backups_signal(&facts, at);
                signals
            };
            let working: SubjectStates = [(
                ServerAlertSubject::Backups.name(),
                SubjectState {
                    told: ServerAlertCondition::Working,
                    told_at: Some(iso(now - Duration::days(7))),
                    tried_at: Some(iso(now - Duration::days(7))),
                    about: None,
                    since: None,
                },
            )]
            .into_iter()
            .collect();
            let told = plan_at(&signals_at(now), &working, now);
            let messages: Vec<&SubjectMessage> = told
                .messages
                .iter()
                .filter(|message| message.subject == ServerAlertSubject::Backups)
                .collect();
            assert_eq!(messages.len(), 1, "{stop:?}");
            assert_eq!(messages[0].condition, ServerAlertCondition::Failing);
            assert!(!messages[0].is_reminder);
            assert_eq!(
                signals_at(now)
                    .backups
                    .and_then(|signal| signal.schedule_stop),
                Some(stop)
            );
            let after = after_sending(&told.state, messages[0], true, now);
            let backups_at = |hours: i64| {
                let later = now + Duration::hours(hours);
                plan_at(&signals_at(later), &after, later)
                    .messages
                    .into_iter()
                    .filter(|message| message.subject == ServerAlertSubject::Backups)
                    .collect::<Vec<_>>()
            };
            assert!(backups_at(6).is_empty());
            if stop == BackupScheduleStop::TurnedOff {
                assert!(backups_at(24).is_empty());
                assert!(backups_at(24 * 7).is_empty());
            } else {
                let reminder = backups_at(24);
                assert_eq!(reminder.len(), 1);
                assert!(reminder[0].is_reminder);
                assert_eq!(
                    reminder[0].since.as_deref(),
                    Some("2026-12-16T12:00:00.000Z")
                );
            }
        }
        Ok(())
    }
}
