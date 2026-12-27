//! OneUptime Health's record, kept by the Workers (#14399): what each check
//! finds (`InstanceHealth:RecordFindings`, Node's `RecordFindings`) and the
//! week of it, emailed on Monday mornings when there is something to say
//! (`InstanceHealth:WeeklyHealthDigest`, Node's `WeeklyHealthDigest`).
//!
//! Every five minutes the Workers make OneUptime Health's checks - the
//! checks the Admin Dashboard's OneUptime Health makes - and keep what they
//! find in `ou_admin::health_history`'s record: each finding's periods, and
//! each check. A replica that cannot take the instance-health lease skips
//! the tick: two never record one check twice. A server that set no checks
//! records nothing.
//!
//! The digest also says what runs out within 30 days at its rate, from the
//! answer OneUptime Health > Capacity reads (`readForecasts`,
//! `ou_admin::instance_capacity_read`).
//!
//! Each check's answer is kept too, first, for the Admin Dashboard to serve
//! while it is younger than 5 minutes (`storeInstallationHealthAnswer`,
//! `ou_admin::stored_answer`), so loading OneUptime Health does not ask every
//! datastore again, and for the banner's counts.
//!
//! Then, from the record it just wrote, the report of each upgrade whose
//! new release has run for 15 minutes (`RecordUpgradeReports`, #12894,
//! [`crate::executors::upgrade_reports`]): one that cannot be written is
//! tried again at the next check.

use ou_runtime::job_failures::one_failed;
use std::collections::HashMap;
use std::future::Future;

use chrono::{DateTime, Datelike as _, Duration, Utc, Weekday};
use ou_admin::admin_health::{answer_of_report, AnswerFacts};
use ou_admin::health_findings::InstallationHealthReport;
use ou_admin::health_history::{self, DayScore, HealthCheck, HistoryPeriod};
use ou_admin::instance_capacity::{forecast_days, CapacityCheck, CapacityResult, CapacityValkey};
use ou_admin::instance_capacity_read::{read_capacity_answer_from, CapacitySources};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::stored_answer::store_answer;
use ou_admin::HealthSettings;
use ou_jobs::lock::SharedLock;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::finding_alerts::{
    finding_path, read_master_admins, server_name, server_url, ServerAlertSenders, ServerSenders,
    HEALTH_OVERVIEW_PATH,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::executors::upgrade_reports::record_upgrade_reports;

/// The row of the server's settings.
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// `InstanceHealth:RecordFindings`' lease.
const RECORD_FINDINGS_LEASE: &str = "oneuptime:instance-health:record-findings";

/// `InstanceHealth:WeeklyHealthDigest`'s lease.
const WEEKLY_HEALTH_DIGEST_LEASE: &str = "oneuptime:instance-health:weekly-health-digest";

/// `ServerAlerts:TellMasterAdmins`' lease, which its standby takes too.
pub const SERVER_ALERTS_LEASE: &str = "server alerts";

/// The job's name, as its log lines say it.
const RECORD_FINDINGS_JOB_NAME: &str = "InstanceHealth:RecordFindings";

/// The job's name, as its log lines say it.
const WEEKLY_HEALTH_DIGEST_JOB_NAME: &str = "InstanceHealth:WeeklyHealthDigest";

/// Runs `run` under the instance-health lease `label`, so two replicas never
/// do one job's work at once (`runWithInstanceHealthLease`): `None` when
/// another holds it, which is a quiet skip, as that one does the work. The
/// lease is in PostgreSQL, where the jobs wait: a job that is started can
/// take it, also while Valkey is away (#17707). One that cannot be asked for
/// fails the run, naming why.
pub async fn run_with_instance_health_lease<T, F, Fut>(
    deps: &ExecutorDeps,
    label: &str,
    run: F,
) -> Result<Option<T>, HandlerError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, HandlerError>>,
{
    let lease = SharedLock::try_hold(&deps.pool, label)
        .await
        .map_err(|err| {
            HandlerError::failed_because(
                format!("the instance-health lease ({label}) could not be taken: {err}"),
                &err,
            )
        })?;
    let Some(lease) = lease else {
        return Ok(None);
    };
    let outcome = run().await;
    lease.release().await;
    outcome.map(Some)
}

/// `InstanceHealth:RecordFindings`: makes OneUptime Health's checks and
/// keeps what they found (`recordFindings`), then drops what the record
/// keeps no longer. The checks recorded: 1, or 0 when another replica took
/// the tick or the server set no checks.
pub async fn record_health_findings(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(source) = deps.installation_health.clone() else {
        tracing::warn!(
            "{RECORD_FINDINGS_JOB_NAME}: this server makes no checks of OneUptime Health, so none is recorded."
        );
        return Ok(0);
    };
    let recorded = run_with_instance_health_lease(deps, RECORD_FINDINGS_LEASE, || async {
        let check = match source.evaluate_report().await {
            Some(report) => {
                let check = HealthCheck::of_report(&report);
                // Kept first: the page is served it even if the record
                // cannot be written.
                if let Some(answer) = health_answer(deps, report).await {
                    store_answer(deps.cache.as_ref(), &answer).await;
                }
                check
            }
            None => source.evaluate().await,
        };
        let recorded = health_history::record_check(&deps.pool, &check)
            .await
            .map_err(failed)?;
        if let Err(err) = health_history::prune(&deps.pool).await {
            tracing::error!(
                "{RECORD_FINDINGS_JOB_NAME}: could not drop the record's oldest rows: {err}"
            );
            one_failed("records of OneUptime Health", &err);
        }
        if let Err(err) = record_upgrade_reports(deps, Utc::now()).await {
            tracing::error!("{RECORD_FINDINGS_JOB_NAME}: could not write an upgrade report: {err}");
            one_failed("records of OneUptime Health", &err);
        }
        Ok(recorded)
    })
    .await?;
    Ok(u64::from(recorded.is_some()))
}

/// OneUptime Health's answer of `report`, as `GET /api/admin/health/doctor`
/// serves it (`InstallationHealthUtil.getAnswer`, with no address proof).
async fn health_answer(deps: &ExecutorDeps, report: InstallationHealthReport) -> Option<Value> {
    let settings = HealthSettings::from_env(&deps.env, deps.is_enterprise_edition);
    let app_version = deps.env.app_version();
    let answer = answer_of_report(
        report,
        AnswerFacts {
            pool: Some(&deps.pool),
            settings: &settings,
            app_version: &app_version,
        },
        None,
        None,
    )
    .await;
    serde_json::to_value(&answer)
        .map_err(|err| {
            tracing::warn!(error = %err, "{RECORD_FINDINGS_JOB_NAME}: could not write the answer down to keep it.");
        })
        .ok()
}

/// The week summed up: the seven whole days before the digest is sent
/// (`WEEKLY_HEALTH_DIGEST_DAYS`).
pub const WEEKLY_HEALTH_DIGEST_DAYS: i64 = 7;

/// The events listed; OneUptime Health lists the rest
/// (`WEEKLY_HEALTH_DIGEST_TOP_EVENTS`).
pub const WEEKLY_HEALTH_DIGEST_TOP_EVENTS: usize = 5;

/// A no-break space: a figure held to its unit.
const NO_BREAK_SPACE: &str = "\u{00A0}";

/// The finding a newer release is (`InstallationHealthFindingId.UpdateAvailable`).
const UPDATE_AVAILABLE: &str = "update-available";

/// Whether the digest is sent: as a master admin chose, else on a
/// self-hosted server only (`isWeeklyHealthDigestOn`).
pub fn is_weekly_health_digest_on(value: Option<bool>, is_billing_enabled: bool) -> bool {
    value.unwrap_or(!is_billing_enabled)
}

/// One finding's week: still open, or cleared in it (`WeeklyHealthDigestEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestEvent {
    /// Its key.
    pub finding_key: String,
    /// The finding's id, for the page it is fixed on.
    pub finding_id: String,
    /// Its title.
    pub title: String,
    /// Its worst level.
    pub level: InstallationHealthLevel,
    /// When it opened.
    pub opened_at: DateTime<Utc>,
    /// When it cleared; none while it is open.
    pub cleared_at: Option<DateTime<Utc>>,
    /// The page it is fixed on.
    pub admin_path: Option<String>,
}

/// What runs out within this many days is said (`WEEKLY_HEALTH_DIGEST_FORECAST_DAYS`).
pub const WEEKLY_HEALTH_DIGEST_FORECAST_DAYS: f64 = 30.0;

/// Something that runs out at its rate (`WeeklyHealthDigestForecast`):
/// "ClickHouse disk default on ch-0".
#[derive(Debug, Clone, PartialEq)]
pub struct DigestForecast {
    /// What runs out, as OneUptime Health > Capacity names it.
    pub name: String,
    /// Days until it runs out: 0 when it has.
    pub days: f64,
}

/// A capacity check's name (`INSTANCE_CAPACITY_TITLES`).
fn capacity_title(check: CapacityCheck) -> &'static str {
    match check {
        CapacityCheck::ValkeyMemory => "Valkey memory",
        CapacityCheck::QueueBacklog => "Background jobs",
        CapacityCheck::PostgresConnections => "PostgreSQL connections",
        CapacityCheck::PostgresDisk => "PostgreSQL disk",
        CapacityCheck::ClickhouseDisk => "ClickHouse disk",
        CapacityCheck::ProbeBacklog => "Global probes",
    }
}

/// What a capacity check's result is of, named as OneUptime Health >
/// Capacity names it (`getForecastName`).
fn forecast_name(result: &CapacityResult) -> String {
    if let Some(disk) = &result.clickhouse_disk {
        return [
            format!("ClickHouse disk {}", disk.disk_name),
            disk.host.clone(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" on ");
    }
    if let Some(valkey) = &result.valkey {
        return match valkey.instance {
            CapacityValkey::Valkey => "Valkey memory".to_string(),
            CapacityValkey::QueueValkey => "Queue Valkey memory".to_string(),
        };
    }
    if let Some(queue) = &result.queue {
        return format!(
            "{}: the {} queue",
            capacity_title(result.check),
            queue.queue
        );
    }
    if let Some(probe) = &result.probe {
        return format!("Global probe {}", probe.probe_name);
    }
    capacity_title(result.check).to_string()
}

/// What runs out at its rate, of OneUptime Health > Capacity's results
/// (`WeeklyHealthDigestUtil.getForecasts`, #12799).
pub fn digest_forecasts(results: &[CapacityResult]) -> Vec<DigestForecast> {
    results
        .iter()
        .filter_map(|result| {
            let forecast = result
                .clickhouse_disk
                .as_ref()
                .and_then(|disk| disk.forecast.as_ref())
                .or(result.forecast.as_ref());
            forecast_days(forecast).map(|days| DigestForecast {
                name: forecast_name(result),
                days,
            })
        })
        .collect()
}

/// What runs out soon, from the answer OneUptime Health > Capacity reads
/// (`readForecasts`): each part that could not be read says nothing.
pub async fn read_digest_forecasts(deps: &ExecutorDeps) -> Vec<DigestForecast> {
    let settings = HealthSettings::from_env(&deps.env, deps.is_enterprise_edition);
    let answer = read_capacity_answer_from(&CapacitySources {
        pool: Some(&deps.pool),
        valkey: deps.valkey.as_deref(),
        clickhouse: deps.clickhouse.as_ref(),
        settings: &settings,
    })
    .await;
    digest_forecasts(&answer.results)
}

/// A newer release than this server runs (`WeeklyHealthDigestVersion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestVersion {
    /// The release this server runs.
    pub current: String,
    /// The latest release.
    pub latest: String,
}

/// The week to sum up (`WeeklyHealthDigest`).
#[derive(Debug, Clone, PartialEq)]
pub struct WeeklyHealthDigest {
    /// The first [`WEEKLY_HEALTH_DIGEST_TOP_EVENTS`]: open first, to fix
    /// first, longest first.
    pub events: Vec<DigestEvent>,
    /// Every event.
    pub event_count: usize,
    /// The open ones to fix.
    pub open_fix_count: usize,
    /// The open ones to watch.
    pub open_warn_count: usize,
    /// The seven whole days before it was sent, oldest first.
    pub days: Vec<DayScore>,
    /// What runs out within 30 days at its rate, soonest first.
    pub forecasts: Vec<DigestForecast>,
    /// A newer release than this server runs.
    pub version: Option<DigestVersion>,
}

fn is_fix(level: InstallationHealthLevel) -> bool {
    level == InstallationHealthLevel::Fix
}

/// A value the finding said when last seen: `values.current`.
fn finding_value<'a>(period: &'a HistoryPeriod, name: &str) -> Option<&'a str> {
    period
        .finding
        .get("values")
        .and_then(|values| values.get(name))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// The week to sum up from the record's periods and days, counted in UTC,
/// or `None` when there is nothing to say: nothing open, nothing that
/// opened or cleared in the week, and nothing that runs out within 30 days
/// at its rate (`WeeklyHealthDigestUtil.getDigest`). A period still open
/// that no check saw in the week is left out, as nothing is known of it now:
/// a finding of a kind this release does not check, kept open from before
/// it ran.
pub fn get_digest(
    periods: &[HistoryPeriod],
    days: &[DayScore],
    forecasts: &[DigestForecast],
    now: DateTime<Utc>,
) -> Option<WeeklyHealthDigest> {
    let week_start = now - Duration::days(WEEKLY_HEALTH_DIGEST_DAYS);

    // Each finding once: its newest period.
    let mut events: Vec<DigestEvent> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    let mut version: Option<DigestVersion> = None;

    for period in periods {
        let cleared_at = period.closed_at.or(period.cleared_at);
        // Cleared before the week: not this week's.
        if cleared_at.is_some_and(|cleared_at| cleared_at < week_start) {
            continue;
        }
        // Open, and not seen in the week: nothing is known of it now.
        if cleared_at.is_none() && period.last_seen_at < week_start {
            continue;
        }
        let finding_id = period
            .finding_text("id")
            .or(Some(period.kind.as_str()).filter(|kind| !kind.is_empty()))
            .unwrap_or(&period.finding_key)
            .to_string();

        // A newer release still out: said once, with both versions.
        if cleared_at.is_none() && finding_id == UPDATE_AVAILABLE {
            if let (Some(current), Some(latest)) = (
                finding_value(period, "current"),
                finding_value(period, "latest"),
            ) {
                version = Some(DigestVersion {
                    current: current.to_string(),
                    latest: latest.to_string(),
                });
                continue;
            }
        }

        let event = DigestEvent {
            finding_key: period.finding_key.clone(),
            finding_id,
            title: period
                .finding_text("title")
                .unwrap_or(&period.finding_key)
                .to_string(),
            level: period.level,
            opened_at: period.opened_at,
            cleared_at,
            admin_path: period.finding_text("adminPath").map(str::to_string),
        };
        match index_of.get(&period.finding_key) {
            Some(&index) => {
                if events
                    .get(index)
                    .is_some_and(|kept| kept.opened_at >= period.opened_at)
                {
                    continue;
                }
                if let Some(kept) = events.get_mut(index) {
                    *kept = event;
                }
            }
            None => {
                index_of.insert(period.finding_key.clone(), events.len());
                events.push(event);
            }
        }
    }

    let length_of = |event: &DigestEvent| event.cleared_at.unwrap_or(now) - event.opened_at;
    // Open first, to fix first, then the longest.
    events.sort_by(|a, b| {
        a.cleared_at
            .is_some()
            .cmp(&b.cleared_at.is_some())
            .then_with(|| (!is_fix(a.level)).cmp(&!is_fix(b.level)))
            .then_with(|| length_of(b).cmp(&length_of(a)))
    });

    // What runs out within 30 days, soonest first.
    let mut forecasts: Vec<DigestForecast> = forecasts
        .iter()
        .filter(|forecast| {
            forecast.days.is_finite()
                && forecast.days >= 0.0
                && forecast.days < WEEKLY_HEALTH_DIGEST_FORECAST_DAYS
        })
        .cloned()
        .collect();
    forecasts.sort_by(|a, b| a.days.total_cmp(&b.days));

    if events.is_empty() && forecasts.is_empty() && version.is_none() {
        return None;
    }

    let open = || events.iter().filter(|event| event.cleared_at.is_none());
    let open_fix_count = open().filter(|event| is_fix(event.level)).count();
    let open_warn_count = open().filter(|event| !is_fix(event.level)).count();
    // The whole days before now: the day under way is not over.
    let whole_days: Vec<DayScore> = days
        .iter()
        .filter(|day| day.starts_at + Duration::days(1) <= now)
        .cloned()
        .collect();
    let skip = whole_days
        .len()
        .saturating_sub(usize::try_from(WEEKLY_HEALTH_DIGEST_DAYS).unwrap_or(7));
    let event_count = events.len();
    events.truncate(WEEKLY_HEALTH_DIGEST_TOP_EVENTS);
    Some(WeeklyHealthDigest {
        events,
        event_count,
        open_fix_count,
        open_warn_count,
        days: whole_days.into_iter().skip(skip).collect(),
        forecasts,
        version,
    })
}

/// "2026-12-03 14:05 UTC" (`formatTime`).
fn format_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// "Mon 2026-11-30" (`formatDay`).
fn format_day(at: DateTime<Utc>) -> String {
    let name = match at.weekday() {
        Weekday::Sun => "Sun",
        Weekday::Mon => "Mon",
        Weekday::Tue => "Tue",
        Weekday::Wed => "Wed",
        Weekday::Thu => "Thu",
        Weekday::Fri => "Fri",
        Weekday::Sat => "Sat",
    };
    format!("{name} {}", at.format("%Y-%m-%d"))
}

/// "2 h 30 min", "3 days 4 h", "12 min": each figure held to its unit by a
/// no-break space (`formatWeeklyHealthDigestDuration`).
pub fn format_duration(length: Duration) -> String {
    // Rounded to the minute, as Math.round rounds: half a minute up.
    let minutes = ((length.num_milliseconds() + 30_000).div_euclid(60_000)).max(1);
    let days = minutes / (24 * 60);
    let hours = (minutes % (24 * 60)) / 60;
    let rest = minutes % 60;
    if days > 0 {
        let day_words = format!(
            "{days}{NO_BREAK_SPACE}{}",
            if days == 1 { "day" } else { "days" }
        );
        return if hours > 0 {
            format!("{day_words} {hours}{NO_BREAK_SPACE}h")
        } else {
            day_words
        };
    }
    if hours > 0 {
        return if rest > 0 {
            format!("{hours}{NO_BREAK_SPACE}h {rest}{NO_BREAK_SPACE}min")
        } else {
            format!("{hours}{NO_BREAK_SPACE}h")
        };
    }
    format!("{rest}{NO_BREAK_SPACE}min")
}

/// The email: its subject, and its words, a line each
/// (`WeeklyHealthDigestUtil.getText`).
pub fn digest_text(
    digest: &WeeklyHealthDigest,
    server_name: &str,
    health_url: &str,
    event_url: &dyn Fn(&DigestEvent) -> String,
    now: DateTime<Utc>,
) -> (String, String) {
    let mut counts = Vec::new();
    if digest.open_fix_count > 0 {
        counts.push(format!("{} to fix", digest.open_fix_count));
    }
    if digest.open_warn_count > 0 {
        counts.push(format!("{} to watch", digest.open_warn_count));
    }
    let title = format!(
        "OneUptime Health of {server_name} this week{}",
        if counts.is_empty() {
            String::new()
        } else {
            format!(": {}", counts.join(", "))
        }
    );

    let mut lines = vec![
        format!(
            "OneUptime Health of {server_name}, the week to {}.",
            format_time(now)
        ),
        String::new(),
    ];

    if !digest.days.is_empty() {
        lines.push(
            "Daily health score - the share of each day's checks with nothing to fix:".to_string(),
        );
        for day in &digest.days {
            let score = match day.score_percent {
                None => "no checks".to_string(),
                Some(score) => format!("{}%", score.floor()),
            };
            lines.push(format!("{}: {score}", format_day(day.starts_at)));
        }
        lines.push(String::new());
    }

    if !digest.events.is_empty() {
        lines.push("What needed attention:".to_string());
        for event in &digest.events {
            let what = if is_fix(event.level) {
                "To fix"
            } else {
                "To watch"
            };
            let when = match event.cleared_at {
                Some(cleared_at) => format!(
                    "cleared {}, after {}",
                    format_time(cleared_at),
                    format_duration(cleared_at - event.opened_at)
                ),
                None => format!("open since {}", format_time(event.opened_at)),
            };
            lines.push(format!(
                "- {what}: {} - {when}. {}",
                event.title,
                event_url(event)
            ));
        }
        let more = digest.event_count.saturating_sub(digest.events.len());
        lines.push(if more > 0 {
            format!("And {more} more on OneUptime Health: {health_url}")
        } else {
            format!("OneUptime Health: {health_url}")
        });
        lines.push(String::new());
    }

    if !digest.forecasts.is_empty() {
        lines.push(format!(
            "Running out within {WEEKLY_HEALTH_DIGEST_FORECAST_DAYS}{NO_BREAK_SPACE}days at its rate:"
        ));
        for forecast in &digest.forecasts {
            let days = forecast.days.round().max(1.0);
            lines.push(if forecast.days == 0.0 {
                format!("- {}: full now.", forecast.name)
            } else {
                format!(
                    "- {}: in about {days}{NO_BREAK_SPACE}{}.",
                    forecast.name,
                    if days == 1.0 { "day" } else { "days" }
                )
            });
        }
        lines.push(String::new());
    }

    if let Some(version) = &digest.version {
        lines.push(format!(
            "OneUptime {} is out; this server runs {}.",
            version.latest, version.current
        ));
        lines.push(String::new());
    }

    lines.push(format!(
        "This email comes on Monday mornings, only when there is something to say. Master admins turn it off under Outage Notifications: {health_url}/outage-notifications"
    ));
    (title, lines.join("\n"))
}

/// Why a digest was not sent (`WeeklyHealthDigestRun.skipped`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestSkipped {
    /// A master admin turned it off, or it is off by default (Cloud).
    TurnedOff,
    /// No check ran in the week, or nothing is to say.
    NothingToSay,
    /// No master admin has an email address and no Admin Notification Email is set.
    NobodyToTell,
}

/// What a digest run did (`WeeklyHealthDigestRun`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeeklyHealthDigestRun {
    /// Why nothing was sent, when nothing was.
    pub skipped: Option<DigestSkipped>,
    /// How many took it.
    pub sent_to: u64,
}

impl WeeklyHealthDigestRun {
    fn skipped(why: DigestSkipped) -> Self {
        Self {
            skipped: Some(why),
            sent_to: 0,
        }
    }
}

/// Every master admin and the Admin Notification Email, each address once
/// (`readRecipients`).
async fn read_digest_recipients(
    pool: &PgPool,
    admin_notification_email: Option<String>,
) -> Result<Vec<String>, sqlx::Error> {
    let mut recipients: Vec<(String, String)> = Vec::new();
    let mut add = |email: String| {
        let key = email.to_lowercase();
        match recipients.iter_mut().find(|(kept, _)| *kept == key) {
            Some(kept) => kept.1 = email,
            None => recipients.push((key, email)),
        }
    };
    for admin in read_master_admins(pool).await? {
        add(admin.email);
    }
    if let Some(email) = admin_notification_email.filter(|email| !email.trim().is_empty()) {
        add(email);
    }
    Ok(recipients.into_iter().map(|(_, email)| email).collect())
}

/// The week of OneUptime Health, emailed to every master admin and the
/// Admin Notification Email when it is on, a check ran in the week and
/// there is something to say (`sendWeeklyHealthDigest`), one email each.
pub async fn send_digest(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    now: DateTime<Utc>,
) -> Result<WeeklyHealthDigestRun, HandlerError> {
    let config: Option<(Option<bool>, Option<String>)> = sqlx::query_as(
        r#"SELECT "isWeeklyHealthDigestOn", "adminNotificationEmail"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    let (is_on, admin_notification_email) = config.unwrap_or_default();
    if !is_weekly_health_digest_on(is_on, deps.billing_enabled) {
        return Ok(WeeklyHealthDigestRun::skipped(DigestSkipped::TurnedOff));
    }

    // The week's seven whole days, and today's, in UTC.
    let history = health_history::read_history(
        &deps.pool,
        WEEKLY_HEALTH_DIGEST_DAYS + 1,
        ("UTC".to_string(), ou_tz::Tz::UTC),
        now,
        false,
    )
    .await
    .map_err(failed)?;
    // No check ran in the week: what the record holds is not this week's.
    let week_start = now - Duration::days(WEEKLY_HEALTH_DIGEST_DAYS);
    let has_checked = history
        .last_check_at
        .is_some_and(|last_check_at| last_check_at >= week_start);
    // What runs out soon is read whether or not a check ran: it is the
    // capacity page's answer now, not the record's.
    let forecasts = read_digest_forecasts(deps).await;
    let (periods, days): (&[HistoryPeriod], &[DayScore]) = if has_checked {
        (&history.periods, &history.days)
    } else {
        (&[], &[])
    };
    let Some(digest) = get_digest(periods, days, &forecasts, now) else {
        return Ok(WeeklyHealthDigestRun::skipped(DigestSkipped::NothingToSay));
    };

    let recipients = read_digest_recipients(&deps.pool, admin_notification_email)
        .await
        .map_err(failed)?;
    if recipients.is_empty() {
        tracing::warn!(
            "{WEEKLY_HEALTH_DIGEST_JOB_NAME}: no master admin has an email address and no Admin Notification Email is set, so the weekly health digest reached nobody."
        );
        return Ok(WeeklyHealthDigestRun::skipped(DigestSkipped::NobodyToTell));
    }

    let is_enterprise_edition = deps.is_enterprise_edition;
    let event_url = |event: &DigestEvent| {
        server_url(
            deps,
            &finding_path(
                &event.finding_id,
                event.admin_path.as_deref(),
                is_enterprise_edition,
            ),
        )
    };
    let (title, body) = digest_text(
        &digest,
        &server_name(deps),
        &server_url(deps, HEALTH_OVERVIEW_PATH),
        &event_url,
        now,
    );

    let mut sent_to = 0;
    for to in &recipients {
        if senders.email(to, &title, &body).await {
            sent_to += 1;
        }
    }
    Ok(WeeklyHealthDigestRun {
        skipped: None,
        sent_to,
    })
}

/// `InstanceHealth:WeeklyHealthDigest`: the week of OneUptime Health, under
/// the instance-health lease. The emails that went out.
pub async fn send_weekly_health_digest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let run = run_with_instance_health_lease(deps, WEEKLY_HEALTH_DIGEST_LEASE, || async {
        send_digest(deps, &ServerSenders::new(deps), Utc::now()).await
    })
    .await?;
    Ok(run.map_or(0, |run| run.sent_to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn period(
        key: &str,
        level: InstallationHealthLevel,
        opened_at: DateTime<Utc>,
        last_seen_at: DateTime<Utc>,
        closed_at: Option<DateTime<Utc>>,
    ) -> HistoryPeriod {
        let finding = json!({
            "id": key,
            "level": if level == InstallationHealthLevel::Fix { "fix" } else { "warn" },
            "title": format!("Title of {key}"),
            "adminPath": "/admin/health/clickhouse",
            "values": {"current": "18.8.0", "latest": "18.9.0"},
        });
        HistoryPeriod {
            finding_key: key.to_string(),
            kind: ou_admin::health_catalogue::finding_kind(key),
            level,
            last_level: level,
            opened_at,
            last_seen_at,
            cleared_at: closed_at,
            closed_at,
            check_count: 3,
            finding: finding.clone(),
            worst_finding: finding,
            fix_since: None,
        }
    }

    fn day(starts_at: DateTime<Utc>, score_percent: Option<f64>) -> DayScore {
        DayScore {
            starts_at,
            check_count: if score_percent.is_some() { 288 } else { 0 },
            checks_without_fix: 0,
            checks_with_warning: 0,
            score_percent,
        }
    }

    #[test]
    fn the_digest_is_on_until_turned_off_on_a_self_hosted_server_only() {
        assert!(is_weekly_health_digest_on(None, false));
        assert!(!is_weekly_health_digest_on(None, true));
        assert!(is_weekly_health_digest_on(Some(true), true));
        assert!(!is_weekly_health_digest_on(Some(false), false));
    }

    #[test]
    fn a_week_with_nothing_open_and_nothing_cleared_has_nothing_to_say() -> TestResult {
        let now = at("2026-12-14T08:00:00Z")?;
        // Cleared before the week.
        let old = period(
            "valkey",
            InstallationHealthLevel::Fix,
            at("2026-12-01T08:00:00Z")?,
            at("2026-12-02T08:00:00Z")?,
            Some(at("2026-12-02T08:00:00Z")?),
        );
        // Open, and no check saw it in the week.
        let stale = period(
            "postgres-wraparound",
            InstallationHealthLevel::Fix,
            at("2026-11-01T08:00:00Z")?,
            at("2026-11-20T08:00:00Z")?,
            None,
        );
        assert_eq!(get_digest(&[old, stale], &[], &[], now), None);
        Ok(())
    }

    #[test]
    fn the_week_lists_what_is_open_first_to_fix_first_longest_first() -> TestResult {
        let now = at("2026-12-14T08:00:00Z")?;
        let periods = vec![
            period(
                "clickhouse",
                InstallationHealthLevel::Fix,
                at("2026-12-10T08:00:00Z")?,
                at("2026-12-10T10:30:00Z")?,
                Some(at("2026-12-10T10:30:00Z")?),
            ),
            period(
                "queue-backlog-Worker",
                InstallationHealthLevel::Warn,
                at("2026-12-12T08:00:00Z")?,
                now,
                None,
            ),
            period(
                "valkey",
                InstallationHealthLevel::Fix,
                at("2026-12-13T08:00:00Z")?,
                now,
                None,
            ),
            period(
                "update-available",
                InstallationHealthLevel::Warn,
                at("2026-12-01T08:00:00Z")?,
                now,
                None,
            ),
        ];
        let days: Vec<DayScore> = (0..8)
            .map(|offset| -> Result<DayScore, chrono::ParseError> {
                let starts_at = at("2026-12-06T00:00:00Z")? + Duration::days(offset);
                Ok(day(starts_at, (offset != 2).then_some(99.65)))
            })
            .collect::<Result<_, _>>()?;
        let digest = get_digest(&periods, &days, &[], now).ok_or("a digest")?;
        let keys: Vec<&str> = digest
            .events
            .iter()
            .map(|event| event.finding_key.as_str())
            .collect();
        assert_eq!(keys, ["valkey", "queue-backlog-Worker", "clickhouse"]);
        assert_eq!(digest.open_fix_count, 1);
        assert_eq!(digest.open_warn_count, 1);
        assert_eq!(
            digest.version,
            Some(DigestVersion {
                current: "18.8.0".to_string(),
                latest: "18.9.0".to_string()
            })
        );
        // The seven whole days: not the day under way.
        assert_eq!(digest.days.len(), 7);
        assert_eq!(
            digest.days.first().map(|day| day.starts_at),
            Some(at("2026-12-07T00:00:00Z")?)
        );

        let (title, body) = digest_text(
            &digest,
            "status.example.com",
            "https://status.example.com/admin/health",
            &|event: &DigestEvent| format!("https://status.example.com/x/{}", event.finding_id),
            now,
        );
        assert_eq!(
            title,
            "OneUptime Health of status.example.com this week: 1 to fix, 1 to watch"
        );
        let expected = [
            "OneUptime Health of status.example.com, the week to 2026-12-14 08:00 UTC.",
            "",
            "Daily health score - the share of each day's checks with nothing to fix:",
            "Mon 2026-12-07: 99%",
            "Tue 2026-12-08: no checks",
            "Wed 2026-12-09: 99%",
            "Thu 2026-12-10: 99%",
            "Fri 2026-12-11: 99%",
            "Sat 2026-12-12: 99%",
            "Sun 2026-12-13: 99%",
            "",
            "What needed attention:",
            "- To fix: Title of valkey - open since 2026-12-13 08:00 UTC. https://status.example.com/x/valkey",
            "- To watch: Title of queue-backlog-Worker - open since 2026-12-12 08:00 UTC. https://status.example.com/x/queue-backlog-Worker",
            "- To fix: Title of clickhouse - cleared 2026-12-10 10:30 UTC, after 2\u{a0}h 30\u{a0}min. https://status.example.com/x/clickhouse",
            "OneUptime Health: https://status.example.com/admin/health",
            "",
            "OneUptime 18.9.0 is out; this server runs 18.8.0.",
            "",
            "This email comes on Monday mornings, only when there is something to say. Master admins turn it off under Outage Notifications: https://status.example.com/admin/health/outage-notifications",
        ]
        .join("\n");
        assert_eq!(body, expected);
        Ok(())
    }

    #[test]
    fn each_finding_is_listed_once_by_its_newest_period() -> TestResult {
        let now = at("2026-12-14T08:00:00Z")?;
        let periods = vec![
            period(
                "valkey",
                InstallationHealthLevel::Warn,
                at("2026-12-12T08:00:00Z")?,
                at("2026-12-12T09:00:00Z")?,
                Some(at("2026-12-12T09:00:00Z")?),
            ),
            period(
                "valkey",
                InstallationHealthLevel::Fix,
                at("2026-12-09T08:00:00Z")?,
                at("2026-12-09T09:00:00Z")?,
                Some(at("2026-12-09T09:00:00Z")?),
            ),
        ];
        let digest = get_digest(&periods, &[], &[], now).ok_or("a digest")?;
        assert_eq!(digest.event_count, 1);
        assert_eq!(
            digest.events.first().map(|event| event.level),
            Some(InstallationHealthLevel::Warn)
        );
        assert_eq!(digest.open_fix_count + digest.open_warn_count, 0);
        Ok(())
    }

    /// Among what cleared, what was to fix comes before what was to watch,
    /// however long that lasted; of one level, the longest first. Five are
    /// listed, and the rest counted.
    #[test]
    fn what_cleared_is_listed_to_fix_first_then_the_longest_and_five_at_most() -> TestResult {
        let now = at("2026-12-14T08:00:00Z")?;
        let cleared = |key: &str, level: InstallationHealthLevel, hours: i64| {
            let opened_at = now - Duration::days(4);
            let over = opened_at + Duration::hours(hours);
            period(key, level, opened_at, over, Some(over))
        };
        let (fix, warn) = (InstallationHealthLevel::Fix, InstallationHealthLevel::Warn);
        let mut periods = vec![
            cleared("watched-for-days", warn, 48),
            cleared("fixed-in-an-hour", fix, 1),
            cleared("fixed-in-a-day", fix, 24),
        ];
        let listed = |digest: &WeeklyHealthDigest| {
            digest
                .events
                .iter()
                .map(|event| event.finding_key.clone())
                .collect::<Vec<_>>()
        };
        let text = |digest: &WeeklyHealthDigest| {
            digest_text(
                digest,
                "status.example.com",
                "https://status.example.com/admin/health",
                &|_| String::new(),
                now,
            )
        };
        let digest = get_digest(&periods, &[], &[], now).ok_or("a digest")?;
        assert_eq!(
            listed(&digest),
            ["fixed-in-a-day", "fixed-in-an-hour", "watched-for-days"]
        );
        // Nothing is open: the subject counts nothing.
        let (title, body) = text(&digest);
        assert_eq!(title, "OneUptime Health of status.example.com this week");
        assert!(!body.contains("more on OneUptime Health"), "{body}");

        periods.extend((2..6).map(|hours| cleared(&format!("fixed-in-{hours}"), fix, hours)));
        let digest = get_digest(&periods, &[], &[], now).ok_or("a digest")?;
        assert_eq!(digest.event_count, 7);
        assert_eq!(
            listed(&digest),
            [
                "fixed-in-a-day",
                "fixed-in-5",
                "fixed-in-4",
                "fixed-in-3",
                "fixed-in-2"
            ]
        );
        let (_, body) = text(&digest);
        assert!(
            body.contains(
                "\nAnd 2 more on OneUptime Health: https://status.example.com/admin/health\n"
            ),
            "{body}"
        );
        Ok(())
    }

    /// A newer release that was installed in the week is a finding that
    /// cleared, and no newer release any more.
    #[test]
    fn a_release_installed_in_the_week_is_said_as_what_cleared() -> TestResult {
        let now = at("2026-12-14T08:00:00Z")?;
        let installed_at = at("2026-12-10T08:00:00Z")?;
        let digest = get_digest(
            &[period(
                "update-available",
                InstallationHealthLevel::Warn,
                at("2026-11-20T08:00:00Z")?,
                installed_at,
                Some(installed_at),
            )],
            &[],
            &[],
            now,
        )
        .ok_or("a digest")?;
        assert_eq!(digest.version, None);
        assert_eq!(
            digest
                .events
                .iter()
                .map(|event| (event.title.as_str(), event.cleared_at))
                .collect::<Vec<_>>(),
            [("Title of update-available", Some(installed_at))]
        );
        Ok(())
    }

    #[test]
    fn what_runs_out_within_30_days_is_said_soonest_first() -> TestResult {
        use ou_admin::instance_capacity::{
            evaluate_clickhouse_disk, evaluate_postgres, evaluate_probes, evaluate_queues,
            evaluate_valkey, to_forecast, ClickhouseDiskReading, ForecastBasis, Growth,
            PostgresReading, ProbeReading, QueueReading, ValkeyReading,
        };
        let now = at("2026-12-14T08:00:00Z")?;
        let in_days = |days: f64| {
            to_forecast(
                Growth::Days(days),
                Some(1.0),
                Some(ForecastBasis::Samples),
                now,
            )
        };
        let disk = ClickhouseDiskReading {
            host: "ch-0".to_string(),
            disk_name: "default".to_string(),
            used_bytes: 50.0,
            total_bytes: 100.0,
            forecast: Some(in_days(12.4)),
        };
        let mut results = vec![
            evaluate_clickhouse_disk(Some(&[disk]), None, None, false),
            evaluate_valkey(
                &[ValkeyReading {
                    instance: CapacityValkey::QueueValkey,
                    used_bytes: Some(10.0),
                    max_bytes: Some(100.0),
                }],
                85.0,
                false,
            ),
            evaluate_queues(
                &[QueueReading {
                    queue: "Telemetry".to_string(),
                    oldest_waiting_ms: Some(1000.0),
                }],
                false,
                false,
            ),
            evaluate_postgres(
                Some(PostgresReading {
                    in_use: 99.0,
                    max: 100.0,
                }),
                false,
            ),
            evaluate_probes(
                Some(&[ProbeReading {
                    probe_id: "p".to_string(),
                    probe_name: "eu-west".to_string(),
                    monitors: 50.0,
                    late: 0.0,
                }]),
                Some(true),
                false,
            ),
        ];
        results[1].forecast = Some(in_days(0.6));
        results[2].forecast = Some(in_days(45.0));
        results[3].forecast = Some(to_forecast(Growth::Full, None, None, now));
        results[4].forecast = Some(to_forecast(Growth::NotGrowing, None, None, now));
        let forecasts = digest_forecasts(&results);
        assert_eq!(
            forecasts,
            vec![
                DigestForecast {
                    name: "ClickHouse disk default on ch-0".to_string(),
                    days: 12.4
                },
                DigestForecast {
                    name: "Queue Valkey memory".to_string(),
                    days: 0.6
                },
                DigestForecast {
                    name: "Background jobs: the Telemetry queue".to_string(),
                    days: 45.0
                },
                DigestForecast {
                    name: "PostgreSQL connections".to_string(),
                    days: 0.0
                },
            ]
        );
        assert_eq!(forecast_name(&results[4]), "Global probe eu-west");

        // Nothing open, nothing that cleared: the forecasts alone are something to say.
        let digest = get_digest(&[], &[], &forecasts, now).ok_or("a digest")?;
        assert_eq!(
            digest
                .forecasts
                .iter()
                .map(|forecast| forecast.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "PostgreSQL connections",
                "Queue Valkey memory",
                "ClickHouse disk default on ch-0"
            ]
        );
        let (title, body) = digest_text(
            &digest,
            "status.example.com",
            "https://status.example.com/admin/health",
            &|_| String::new(),
            now,
        );
        assert_eq!(title, "OneUptime Health of status.example.com this week");
        assert!(body.contains(
            "Running out within 30\u{a0}days at its rate:\n- PostgreSQL connections: full now.\n- Queue Valkey memory: in about 1\u{a0}day.\n- ClickHouse disk default on ch-0: in about 12\u{a0}days.\n"
        ), "{body}");
        // Nothing runs out within 30 days, or not known when: nothing to say.
        for (days, is_said) in [
            (29.9, true),
            (30.0, false),
            (45.0, false),
            (-1.0, false),
            (f64::NAN, false),
            (f64::INFINITY, false),
        ] {
            let forecast = DigestForecast {
                name: "Valkey memory".to_string(),
                days,
            };
            assert_eq!(
                get_digest(&[], &[], &[forecast], now).is_some(),
                is_said,
                "{days} days"
            );
        }
        Ok(())
    }

    #[test]
    fn a_duration_is_said_in_days_hours_and_minutes() {
        assert_eq!(format_duration(Duration::seconds(10)), "1\u{a0}min");
        assert_eq!(format_duration(Duration::seconds(90)), "2\u{a0}min");
        assert_eq!(format_duration(Duration::minutes(60)), "1\u{a0}h");
        assert_eq!(
            format_duration(Duration::minutes(150)),
            "2\u{a0}h 30\u{a0}min"
        );
        assert_eq!(format_duration(Duration::days(1)), "1\u{a0}day");
        assert_eq!(
            format_duration(Duration::days(3) + Duration::hours(4) + Duration::minutes(5)),
            "3\u{a0}days 4\u{a0}h"
        );
    }
}
