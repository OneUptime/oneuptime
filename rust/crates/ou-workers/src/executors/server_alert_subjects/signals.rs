//! Server alert subject signal types, evaluators, and datastore readers.

use super::wording::*;
use super::*;
use crate::executors::finding_alerts::{
    for_how_long, ServerAlertChannel, ServerAlertCondition, ServerAlertSettings,
    ServerAlertSubject, SERVER_ALERT_SEE_WHY,
};
use crate::executors::server_sending_states::{
    read_extended_channel_states, ServerExtendedChannelState, ServerSendingStates,
};
use crate::probe_behind::{read_global_probes_behind, GlobalProbeBehind, BEHIND_ON_DEVICE_POLLS};
use chrono::{DateTime, Duration, Utc};
use ou_admin::clickhouse_health::INSERT_BACKPRESSURE_KEY;
use ou_admin::custom_channels::{read_custom_channels_that_are_on, CustomChannelFact};
use ou_admin::global_probes_disconnected::{
    read_global_probes_disconnected, DisconnectedGlobalProbe, GlobalProbesDisconnected,
};
use ou_admin::own_work::{read_global_runners, GlobalRunner};
use ou_admin::probe_scheduling::PROBE_SCHEDULING_METRICS_KEY;
use ou_admin::probe_work_refusals::{read_work_refusals, ProbeWorkRefusals};
use ou_admin::valkey_health::{
    read_valkey_health, valkey_pressure, ValkeyPressure, COUNTER_READINGS_KEY,
    DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::server_products::SERVER_PRODUCTS_ENV_VAR;
use ou_jobs::{PgJobQueue, OVERDUE_SCHEDULED_JOB_AFTER};
use ou_notifications::workspace_app_health::{
    read_workspace_app_health, MicrosoftTeamsAppSettings, SlackAppSettings, WorkspaceAppStatus,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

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
pub(super) fn global_probes_behind_text(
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
pub(super) const PROBES_NAMED: usize = 2;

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
pub(super) fn notice_of(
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
pub(super) fn probe_label(id: &Uuid, name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        id.to_string()
    } else {
        name.to_string()
    }
}

/// "1 monitor is", "3 monitors are".
pub(super) fn monitors_are(count: u64) -> String {
    if count == 1 {
        "1 monitor is".to_string()
    } else {
        format!("{count} monitors are")
    }
}

/// A global probe's monitors, in a message (`getMonitorsText`): how many no
/// other probe checks, and how many are checked from fewer probes than set.
pub(super) fn probe_monitors_text(probe: &DisconnectedGlobalProbe) -> String {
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
pub(super) fn list_probe_names(names: &[String]) -> String {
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
pub(super) fn global_probes_disconnected_text(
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
pub(super) async fn read_global_probes(
    pool: &PgPool,
) -> Result<Option<GlobalProbesCount>, sqlx::Error> {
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
pub(super) async fn read_background_work(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Option<BackgroundWorkSignal> {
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
pub(super) async fn read_postgres_connections(pool: &PgPool) -> Option<PostgresConnectionsSignal> {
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
pub(super) struct ClickhouseDiskRow {
    pub(super) host: String,
    pub(super) disk_name: String,
    #[serde(deserialize_with = "number")]
    pub(super) free_space: f64,
    #[serde(deserialize_with = "number")]
    pub(super) total_space: f64,
}

/// A number ClickHouse answers as a number or as a string.
pub(super) fn number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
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
pub(super) async fn read_clickhouse_disk(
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
pub(super) async fn read_valkey_pressure(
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
/// the server's cache while it does. None when the cache did not answer, where
/// Node said it does not.
pub(super) async fn read_clickhouse_backpressure(cache: &dyn CacheBackend) -> Option<bool> {
    match tokio::time::timeout(READ_TIMEOUT, cache.get(INSERT_BACKPRESSURE_KEY)).await {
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
/// nothing of its subject this time, and changes nothing. `cache` is where
/// the server's processes write what they see, `valkey` the same where that is
/// a Valkey, for its own pressure. `env` is the server's environment, for
/// `SERVER_PRODUCTS` and the line from which ingest refuses telemetry;
/// `features` says whether custom channels are active, and nothing is said of
/// them while they are not.
#[allow(clippy::too_many_arguments)]
pub async fn read_subject_signals(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    cache: &dyn CacheBackend,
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
    // views they write (`ProbeSchedulingFleetMetrics.readWorkRefusals`).
    let probe_work_refusals = read_work_refusals(cache, PROBE_SCHEDULING_METRICS_KEY, now).await;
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
        clickhouse_backpressure: read_clickhouse_backpressure(cache).await,
        postgres_connections: read_postgres_connections(pool).await,
        clickhouse_disk: read_clickhouse_disk(pool, clickhouse).await,
        extended_channels,
        custom_channels,
    }
}
