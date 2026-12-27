//! Server alert subject message wording, backups checks, and capacity-log dedup.

use super::gone::gone_text;
use super::planning::*;
use super::signals::*;
use super::*;
use crate::executors::finding_alerts::{
    for_how_long, ServerAlertCondition, ServerAlertSubject, SERVER_ALERT_SEE_WHY,
};
use crate::executors::server_sending_states::ServerChannelState;
use chrono::{DateTime, Duration, Utc};
use ou_admin::custom_channels::CustomChannelFact;
use ou_admin::health_catalogue::catalogue;
use ou_admin::own_work::GlobalRunner;
use ou_admin::probe_work_refusals::{refused_probe_count, refusing_since, ProbeWorkRefusals};
use ou_admin::server_setup_backups::{
    evaluate_backups, read_backup_schedule, read_backup_script_run, read_last_backup, BackupFacts,
    BackupMadeBy, BackupScheduleStop, BackupsStatus, BACKUPS_FEATURE, BACKUP_STALE_AFTER_DAYS,
};
use ou_admin::valkey_health::ValkeyPressure;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_notifications::twilio_errors::twilio_error_code_meaning;
use ou_notifications::workspace_app_health::{
    WorkspaceApp, WorkspaceAppProblem, WorkspaceAppState, WorkspaceAppStatus,
};
use serde_json::Value;
use sqlx::PgPool;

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
    if message.is_gone {
        let count = message.about.as_ref().map_or(0, Vec::len);
        return gone_text(message.subject, count, server, signals);
    }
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
pub(super) fn channel_text(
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
pub(super) fn custom_channels_text(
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
pub(super) const CUSTOM_CHANNELS_NAMED: usize = 2;

/// Failing, working, or nothing to say (`WorkspaceAppAlerts.isFailing`).
/// An app not set up, not checked yet, set up in part, or failing without
/// ever having worked with these settings is OneUptime Health's finding and
/// Server Setup's line, said to whoever sets it up: not an outage.
pub(super) fn workspace_app_is_failing(status: &WorkspaceAppStatus) -> Option<bool> {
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
pub(super) fn workspace_app_problem_words(problem: WorkspaceAppProblem) -> Option<&'static str> {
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
pub(super) fn workspace_app_text(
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
    /// There is a backup, or a master admin's word that there is one.
    pub is_set_up: bool,
    pub is_failing: bool,
    /// Out of date: no backup for longer than [`BACKUP_STALE_AFTER_DAYS`],
    /// or scheduled backups that stopped ([`Self::schedule_stop`]).
    pub is_stale: bool,
    /// Why the last backup failed, in OneUptime's own words, or the command the backups of a
    /// Kubernetes install need since 18.8.0, when they said nothing since (#18753).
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
/// master admin's word; not set up while there is none; nothing to say of a
/// failed backup the server made itself, which the Enterprise Edition's own
/// `BackupNotifications` emails. What restoring them proved is said by the
/// step and OneUptime Health alone (`getBackupsCheck`).
pub fn backups_signal(facts: &BackupFacts, now: DateTime<Utc>) -> Option<BackupsSignal> {
    let check = evaluate_backups(facts, now);
    let signal = BackupsSignal {
        is_set_up: true,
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
            reason: check.is_command_changed.then(|| {
                catalogue()
                    .word("setupKubernetesBackups.commandChanged")
                    .to_string()
            }),
            schedule_stop: check.schedule_stop,
            ..signal
        }),
        BackupsStatus::Done => Some(signal),
        BackupsStatus::Confirmed => Some(BackupsSignal {
            last_backup_at: None,
            is_confirmed: true,
            ..signal
        }),
        BackupsStatus::NotSetUp => Some(BackupsSignal {
            is_set_up: false,
            ..signal
        }),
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
pub(super) fn is_reminded_daily(subject: ServerAlertSubject, signals: &SubjectSignals) -> bool {
    subject != ServerAlertSubject::Backups
        || signals
            .backups
            .as_ref()
            .and_then(|backups| backups.schedule_stop)
            != Some(BackupScheduleStop::TurnedOff)
}

/// Where a backups message says to look (`BackupAlerts`' `SEE_WHY`).
pub(super) const BACKUPS_SEE_WHY: &str = "See Server Setup in the Admin Dashboard.";

/// The server's backups (`BackupAlerts.getText`): failing, in the step's own
/// sentence; stopped - on a schedule, and why - for how long, never since
/// what time; or working again.
pub(super) fn backups_text(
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
    if let Some(stale) = stale {
        // They may well run: the server is only told nothing of them.
        if let (Some(what_to_change), Some(ago)) = (&stale.reason, &ago) {
            return (
                format!("Backups of {server} stopped reporting"),
                format!("OneUptime has heard of no backup of {server} for {ago}. {what_to_change} {BACKUPS_SEE_WHY}"),
            );
        }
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
pub(super) const REFUSING_REPLICAS_NAMED: usize = 2;

/// App replicas refusing the probes their work (`getWorkRefusedText`): one
/// by name, or how many and two of them, for how long, and how many probes
/// they refused; or that they hand probes their work again.
pub(super) fn probe_work_refused_text(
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
pub(super) fn valkey_pressure_text(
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
        Some(reason) => format!("Valkey on {server} is under pressure ({reason}), risking lost locks, counts and cached data. {SERVER_ALERT_SEE_WHY}"),
        None => format!("Valkey on {server} is under memory or eviction pressure, risking lost locks, counts and cached data. {SERVER_ALERT_SEE_WHY}"),
    };
    (format!("Valkey on {server} is under pressure"), body)
}

/// How a message names a global Runner (`GlobalRunnerHeartbeatsUtil.getLabel`):
/// "Global Runner eu-west", or its name alone when that already says Runner;
/// its id when it has no name.
pub(super) fn global_runner_label(runner: &GlobalRunner) -> String {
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
pub(super) fn global_runners_text(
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
    let total = outage
        .map_or(0, |outage| outage.ran.len())
        .max(offline.len());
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

pub(super) fn background_work_text(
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

pub(super) fn postgres_connections_text(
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

pub(super) fn clickhouse_disk_text(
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
pub(super) fn capacity_event_of(subject: ServerAlertSubject) -> Option<&'static str> {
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
