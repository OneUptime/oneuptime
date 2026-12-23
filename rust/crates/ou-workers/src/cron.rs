//! Cron scheduling metadata (`JobDictionary` / `ScheduledJobRegistry`),
//! deterministic 32-bit FNV-1a cron staggering, 5- and 6-field cron parsing &
//! next-tick evaluation, and `BasicCron` local non-overlapping in-process runner
//! (used by `ServerAlerts:Standby`).

use crate::queues::{QueueName, WorkerQueuesSetting, DEFAULT_JOB_TIMEOUT_MS};
use async_trait::async_trait;
use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, LocalResult, SecondsFormat, TimeZone, Timelike,
    Utc,
};
use ou_cache::CacheBackend;
use ou_runtime::app_metrics::cron as cron_metrics;
use ou_runtime::faults::caught;
use ou_tz::Tz;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::watch;

/// 32-bit FNV-1a offset basis (`0x811c9dc5`).
pub const FNV1A_OFFSET_BASIS: u32 = 0x811c_9dc5;

/// 32-bit FNV-1a prime (`0x01000193`).
pub const FNV1A_PRIME: u32 = 0x0100_0193;

/// Job name for the local in-process standby alert check (`ServerAlerts:Standby`).
pub const SERVER_ALERTS_STANDBY_JOB_NAME: &str = "ServerAlerts:Standby";

/// Elapsed time without a queue-driven `ServerAlerts:TellMasterAdmins` run before
/// `ServerAlerts:Standby` kicks in (7 minutes = 420,000 ms).
pub const SERVER_ALERTS_STANDBY_AFTER_MS: u64 = 7 * 60 * 1000;

/// Standard OneUptime cron schedule expressions matching `packages/Common/Utils/CronTime.ts`.
pub mod cron_time {
    /// Every 5 seconds (6-field).
    pub const EVERY_FIVE_SECONDS: &str = "*/5 * * * * *";
    /// Every 10 seconds (6-field).
    pub const EVERY_TEN_SECONDS: &str = "*/10 * * * * *";
    /// Every 30 seconds (6-field).
    pub const EVERY_THIRTY_SECONDS: &str = "*/30 * * * * *";
    /// Every minute (5-field).
    pub const EVERY_MINUTE: &str = "* * * * *";
    /// Every 2 minutes (5-field).
    pub const EVERY_TWO_MINUTES: &str = "*/2 * * * *";
    /// Every 5 minutes (5-field).
    pub const EVERY_FIVE_MINUTE: &str = "*/5 * * * *";
    /// Every 15 minutes (5-field).
    pub const EVERY_FIFTEEN_MINUTE: &str = "*/15 * * * *";
    /// Every 30 minutes (5-field).
    pub const EVERY_THIRTY_MINUTES: &str = "*/30 * * * *";
    /// Every hour at minute 0 (5-field).
    pub const EVERY_HOUR: &str = "0 * * * *";
    /// Every 3 hours at minute 0 (5-field).
    pub const EVERY_THREE_HOURS: &str = "0 */3 * * *";
    /// Daily at 08:00 UTC (5-field).
    pub const EVERY_DAY: &str = "0 8 * * *";
    /// Weekly on Sunday 00:00 UTC (5-field).
    pub const EVERY_WEEK: &str = "0 0 * * 0";
    /// Weekly on Monday 08:00 UTC (5-field).
    pub const EVERY_MONDAY_MORNING: &str = "0 8 * * 1";
}

/// The 19 cron job names routed automatically to `QueueName::WorkerCritical`
/// (plus `SelfHeartbeat:Send`, which explicitly specifies `QueueName::WorkerCritical`,
/// giving 20 total `WorkerCritical` jobs).
pub const CRITICAL_CRON_JOB_NAMES: [&str; 19] = [
    "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
    "OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout",
    "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions",
    "OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds",
    "UserOnCallLog:ExecutePendingExecutions",
    "UserOnCallLog:TimeoutStuckExecutions",
    "UserOnCallLogTimeline:SettleStuckNotifications",
    "IncomingRequestMonitor:CheckHeartbeat",
    "IncomingEmailMonitor:CheckOnlineStatus",
    "ServerMonitor:CheckOnlineStatus",
    "Probe:UpdateConnectionStatus",
    "ProbeStatusMonitor:CheckProbeStatus",
    "NetworkDeviceMonitor:CheckStalePolls",
    "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp",
    "IncidentSla:CheckSlaBreaches",
    "ScheduledMaintenance:ChangeStateToOngoing",
    "ScheduledMaintenance:ChangeStateToEnded",
    "TelemetryMonitor:MonitorTelemetryMonitor",
    "InstanceHealth:EvaluateInstanceCapacity",
];

/// The 19 bulk subscriber/rollup/summary cron job names routed to `QueueName::WorkerNotifications`.
pub const NOTIFICATION_CRON_JOB_NAMES: [&str; 19] = [
    "Announcement:SendNotificationToSubscribers",
    "Announcement:SendUpdateNotificationToSubscribers",
    "ScheduledMaintenance:SendNotificationToSubscribers",
    "ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled",
    "ScheduledMaintenancePublicNote:SendNotificationToSubscribers",
    "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers",
    "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers",
    "StatusPage:SendReportToSubscribers",
    "Incident:SendNotificationToSubscribers",
    "Incident:SendPostmortemNotificationToSubscribers",
    "IncidentPublicNote:SendNotificationToSubscribers",
    "IncidentPublicNote:SendUpdateNotificationToSubscribers",
    "IncidentStateTimeline:SendNotificationToSubscribers",
    "IncidentEpisode:SendNotificationToSubscribers",
    "IncidentEpisodePublicNote:SendNotificationToSubscribers",
    "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
    "IncidentEpisodeStateTimeline:SendNotificationToSubscribers",
    "EmailRollup:FlushDueRollups",
    "WorkspaceNotificationSummary:SendSummary",
];

/// Returns `true` if `job_name` is in [`CRITICAL_CRON_JOB_NAMES`].
pub fn is_critical_cron_job_name(job_name: &str) -> bool {
    CRITICAL_CRON_JOB_NAMES.contains(&job_name)
}

/// Returns `true` if `job_name` is in [`NOTIFICATION_CRON_JOB_NAMES`].
pub fn is_notification_cron_job_name(job_name: &str) -> bool {
    NOTIFICATION_CRON_JOB_NAMES.contains(&job_name)
}

/// Resolves which queue a scheduled job runs on (`resolveCronQueueName` in `Cron.ts`).
pub fn resolve_cron_queue_name(job_name: &str, explicit: Option<QueueName>) -> QueueName {
    if let Some(queue) = explicit {
        return queue;
    }
    if is_critical_cron_job_name(job_name) {
        return QueueName::WorkerCritical;
    }
    if is_notification_cron_job_name(job_name) {
        return QueueName::WorkerNotifications;
    }
    QueueName::Worker
}

/// Deterministic 32-bit FNV-1a hash of a cron job name (`hashCronJobName` in `Cron.ts`).
///
/// Every worker pod computes the exact same hash and staggered schedule without
/// coordination, preserving schedule idempotency during rolling upgrades. It
/// hashes UTF-16 code units, as Node's `charCodeAt` does, so a name outside
/// ASCII staggers alike on Rust and Node workers.
pub fn hash_cron_job_name(job_name: &str) -> u32 {
    let mut hash = FNV1A_OFFSET_BASIS;
    for unit in job_name.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Deterministically staggers non-critical 5-field `:00` cron schedules across
/// seconds (`1..=59`) and minute phases (`(hash >> 8) % step` / `(hash >> 8) % 60`),
/// matching `staggerCronSchedule` in `packages/App/FeatureSet/Workers/Utils/Cron.ts`
/// byte-for-byte.
///
/// 6-field sub-minute schedules and schedules naming an explicit non-zero minute
/// (e.g. `15 * * * *`, `1 * * * *`, `30 2 * * *`, `*/7 * * * *`) are returned
/// trimmed and unmodified.
pub fn stagger_cron_schedule(job_name: &str, schedule: &str) -> String {
    let trimmed = schedule.trim();
    let fields: Vec<&str> = trimmed.split_whitespace().collect();

    if fields.len() != 5 {
        return trimmed.to_string();
    }

    let minute = fields[0];
    let hour = fields[1];
    let day_of_month = fields[2];
    let month = fields[3];
    let day_of_week = fields[4];

    let hash = hash_cron_job_name(job_name);
    // 1..=59 so staggered crons never land on the :00 burst.
    let second_offset = 1 + (hash % 59);

    // Every minute: "* * * * *" or "*/1 * * * *"
    if (minute == "*" || minute == "*/1")
        && hour == "*"
        && day_of_month == "*"
        && month == "*"
        && day_of_week == "*"
    {
        return format!("{second_offset} * * * * *");
    }

    // Every N minutes where N divides 60 (e.g. */2, */5, */10, */15, */30).
    // Node's `/^\*\/(\d+)$/`: only digits after the slash, so "*/+5" stays.
    let step = minute
        .strip_prefix("*/")
        .filter(|digits| is_whole_number(digits))
        .and_then(|digits| digits.parse::<u32>().ok());
    if let Some(step) = step {
        if hour == "*"
            && day_of_month == "*"
            && month == "*"
            && day_of_week == "*"
            && (2..=30).contains(&step)
            && 60 % step == 0
        {
            let minute_offset = (hash >> 8) % step;
            let mut minutes = Vec::new();
            let mut m = minute_offset;
            while m < 60 {
                minutes.push(m.to_string());
                m += step;
            }
            return format!("{second_offset} {} * * * *", minutes.join(","));
        }
    }

    // Top-of-hour: "0 * * * *" or "0 */N * * *"
    if minute == "0" && day_of_month == "*" && month == "*" && day_of_week == "*" {
        let minute_offset = (hash >> 8) % 60;
        return format!("{second_offset} {minute_offset} {hour} * * *");
    }

    // Daily/weekly at minute 0 with a numeric hour: "0 8 * * *", "0 0 * * 0", "0 8 * * 1"
    if minute == "0" && is_whole_number(hour) {
        let minute_offset = (hash >> 8) % 60;
        return format!(
            "{second_offset} {minute_offset} {hour} {day_of_month} {month} {day_of_week}"
        );
    }

    trimmed.to_string()
}

/// Node's `/^\d+$/`: one or more ASCII digits and nothing else.
fn is_whole_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Computes the effective schedule for a cron job, skipping staggering for
/// `WorkerCritical` jobs or when staggering is disabled.
pub fn effective_cron_schedule(
    job_name: &str,
    queue: QueueName,
    schedule: &str,
    stagger_enabled: bool,
) -> String {
    let is_critical = queue == QueueName::WorkerCritical || is_critical_cron_job_name(job_name);
    if !is_critical && stagger_enabled {
        stagger_cron_schedule(job_name, schedule)
    } else {
        schedule.trim().to_string()
    }
}

/// Errors produced when parsing a 5-field or 6-field cron expression.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CronParseError {
    /// Expression did not have 5 or 6 whitespace-separated fields.
    #[error("cron expression '{expression}' must have 5 or 6 fields, found {found}")]
    InvalidFieldCount {
        /// Raw expression string.
        expression: String,
        /// Number of whitespace-delimited fields encountered.
        found: usize,
    },
    /// A field token was syntactically invalid or out of range.
    #[error("invalid cron field '{field_name}' value '{token}': {reason}")]
    InvalidField {
        /// Field name (`second`, `minute`, `hour`, `day_of_month`, `month`, `day_of_week`).
        field_name: &'static str,
        /// Offending token.
        token: String,
        /// Detailed explanation.
        reason: String,
    },
}

/// Parsed 5-field or 6-field cron expression with UTC next-tick evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpression {
    raw: String,
    is_six_field: bool,
    seconds: BTreeSet<u32>,
    minutes: BTreeSet<u32>,
    hours: BTreeSet<u32>,
    days_of_month: BTreeSet<u32>,
    months: BTreeSet<u32>,
    days_of_week: BTreeSet<u32>,
    dom_is_wildcard: bool,
    dow_is_wildcard: bool,
}

impl CronExpression {
    /// Parses a standard 5-field (`min hour dom month dow`) or 6-field
    /// (`sec min hour dom month dow`) cron expression.
    pub fn parse(expression: &str) -> Result<Self, CronParseError> {
        let trimmed = expression.trim();
        let fields: Vec<&str> = trimmed.split_whitespace().collect();
        let (is_six_field, sec_str, min_str, hour_str, dom_str, month_str, dow_str) =
            match fields.as_slice() {
                [min, hour, dom, month, dow] => (false, "0", *min, *hour, *dom, *month, *dow),
                [sec, min, hour, dom, month, dow] => (true, *sec, *min, *hour, *dom, *month, *dow),
                _ => {
                    return Err(CronParseError::InvalidFieldCount {
                        expression: trimmed.to_string(),
                        found: fields.len(),
                    });
                }
            };

        let seconds = parse_cron_field("second", sec_str, 0, 59, false)?;
        let minutes = parse_cron_field("minute", min_str, 0, 59, false)?;
        let hours = parse_cron_field("hour", hour_str, 0, 23, false)?;
        let days_of_month = parse_cron_field("day_of_month", dom_str, 1, 31, false)?;
        let months = parse_cron_field("month", month_str, 1, 12, false)?;
        let days_of_week = parse_cron_field("day_of_week", dow_str, 0, 7, true)?;

        Ok(Self {
            raw: trimmed.to_string(),
            is_six_field,
            seconds,
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_is_wildcard: dom_str == "*",
            dow_is_wildcard: dow_str == "*",
        })
    }

    /// Original trimmed expression string.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns `true` if parsed from a 6-field sub-minute expression.
    pub const fn is_six_field(&self) -> bool {
        self.is_six_field
    }

    /// Returns `true` if `dt` matches this cron expression (at 1-second resolution).
    pub fn matches(&self, dt: DateTime<Utc>) -> bool {
        if !self.seconds.contains(&dt.second())
            || !self.minutes.contains(&dt.minute())
            || !self.hours.contains(&dt.hour())
            || !self.months.contains(&dt.month())
        {
            return false;
        }
        let dom_match = self.days_of_month.contains(&dt.day());
        let dow = dt.weekday().num_days_from_sunday();
        let dow_match = self.days_of_week.contains(&dow);

        match (self.dom_is_wildcard, self.dow_is_wildcard) {
            (true, true) => true,
            (true, false) => dow_match,
            (false, true) => dom_match,
            (false, false) => dom_match || dow_match,
        }
    }

    /// Computes the earliest UTC timestamp strictly after `after` matching this schedule.
    /// Searches up to 4 years ahead (covering leap years).
    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut year = after.year();
        let max_year = year + 4;
        // Start strictly 1 second after `after` (truncated to whole seconds);
        // past the last representable second there is no next run.
        let start = Utc
            .with_ymd_and_hms(
                after.year(),
                after.month(),
                after.day(),
                after.hour(),
                after.minute(),
                after.second(),
            )
            .single()?
            .checked_add_signed(ChronoDuration::seconds(1))?;

        let mut month = start.month();
        let mut day = start.day();
        let mut hour = start.hour();
        let mut minute = start.minute();
        let mut second = start.second();
        year = start.year();

        while year <= max_year {
            // Find next valid month >= month
            let Some(&next_month) = self.months.range(month..).next() else {
                year += 1;
                month = 1;
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            };
            if next_month != month {
                month = next_month;
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
            }

            let dim = days_in_month(year, month);
            if day > dim {
                month += 1;
                if month > 12 {
                    year += 1;
                    month = 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }

            let Some(date_midnight) = Utc.with_ymd_and_hms(year, month, day, 0, 0, 0).single()
            else {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            };
            let dom_ok = self.days_of_month.contains(&day);
            let dow_ok = self
                .days_of_week
                .contains(&date_midnight.weekday().num_days_from_sunday());
            let day_matches = match (self.dom_is_wildcard, self.dow_is_wildcard) {
                (true, true) => true,
                (true, false) => dow_ok,
                (false, true) => dom_ok,
                (false, false) => dom_ok || dow_ok,
            };

            if !day_matches {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }

            let Some(&next_hour) = self.hours.range(hour..).next() else {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            };
            if next_hour != hour {
                hour = next_hour;
                minute = 0;
                second = 0;
            }

            let Some(&next_min) = self.minutes.range(minute..).next() else {
                hour += 1;
                minute = 0;
                second = 0;
                if hour > 23 {
                    day += 1;
                    hour = 0;
                }
                continue;
            };
            if next_min != minute {
                minute = next_min;
                second = 0;
            }

            let Some(&next_sec) = self.seconds.range(second..).next() else {
                minute += 1;
                second = 0;
                if minute > 59 {
                    hour += 1;
                    minute = 0;
                    if hour > 23 {
                        day += 1;
                        hour = 0;
                    }
                }
                continue;
            };

            return Utc
                .with_ymd_and_hms(year, month, day, hour, minute, next_sec)
                .single();
        }

        None
    }

    /// Computes the earliest UTC timestamp strictly after `after` matching this
    /// schedule on the wall clock of `tz`, following cron's DST conventions
    /// (`RunbookSchedule.ts`):
    /// - skipped spring-forward wall times run once right after the gap;
    /// - repeated fall-back wall times run once on the first pass (or on both
    ///   passes when the schedule matches every hour of the day).
    pub fn next_after_in_tz(&self, after: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
        let start_utc = Utc
            .with_ymd_and_hms(
                after.year(),
                after.month(),
                after.day(),
                after.hour(),
                after.minute(),
                after.second(),
            )
            .single()?
            .checked_add_signed(ChronoDuration::seconds(1))?;
        let start_local = start_utc.with_timezone(&tz);

        let mut year = start_local.year();
        let max_year = year + 8;
        let mut month = start_local.month();
        let mut day = start_local.day();
        let mut hour = start_local.hour();
        let mut minute = start_local.minute();
        let mut second = start_local.second();
        let every_hour = self.hours.len() == 24;

        while year <= max_year {
            let Some(&next_month) = self.months.range(month..).next() else {
                year += 1;
                month = 1;
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            };
            if next_month != month {
                month = next_month;
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
            }

            let dim = days_in_month(year, month);
            if day > dim {
                month += 1;
                if month > 12 {
                    year += 1;
                    month = 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }

            let Some(date_midnight) = Utc.with_ymd_and_hms(year, month, day, 0, 0, 0).single()
            else {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            };
            let dom_ok = self.days_of_month.contains(&day);
            let dow_ok = self
                .days_of_week
                .contains(&date_midnight.weekday().num_days_from_sunday());
            let day_matches = match (self.dom_is_wildcard, self.dow_is_wildcard) {
                (true, true) => true,
                (true, false) => dow_ok,
                (false, true) => dom_ok,
                (false, false) => dom_ok || dow_ok,
            };
            if !day_matches {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }

            let Some(&next_hour) = self.hours.range(hour..).next() else {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            };
            if next_hour != hour {
                hour = next_hour;
                minute = 0;
                second = 0;
            }

            let Some(&next_min) = self.minutes.range(minute..).next() else {
                hour += 1;
                minute = 0;
                second = 0;
                if hour > 23 {
                    day += 1;
                    hour = 0;
                }
                continue;
            };
            if next_min != minute {
                minute = next_min;
                second = 0;
            }

            let Some(&next_sec) = self.seconds.range(second..).next() else {
                minute += 1;
                second = 0;
                if minute > 59 {
                    hour += 1;
                    minute = 0;
                    if hour > 23 {
                        day += 1;
                        hour = 0;
                    }
                }
                continue;
            };

            let resolved: Option<DateTime<Utc>> =
                match tz.with_ymd_and_hms(year, month, day, hour, minute, next_sec) {
                    LocalResult::Single(dt) => {
                        let utc = dt.with_timezone(&Utc);
                        (utc > after).then_some(utc)
                    }
                    LocalResult::Ambiguous(earliest, latest) => {
                        let e_utc = earliest.with_timezone(&Utc);
                        let l_utc = latest.with_timezone(&Utc);
                        if e_utc > after {
                            Some(e_utc)
                        } else if every_hour && l_utc > after {
                            Some(l_utc)
                        } else {
                            None
                        }
                    }
                    LocalResult::None => {
                        // Spring-forward gap: advance past the nonexistent wall time to the
                        // first valid instant in the zone.
                        let mut shifted = None;
                        let base_naive = chrono::NaiveDate::from_ymd_opt(year, month, day)
                            .and_then(|d| d.and_hms_opt(hour, minute, next_sec))?;
                        for mins in 1..=180_i64 {
                            let cand = base_naive + ChronoDuration::minutes(mins);
                            if let Some(dt) = cand.and_local_timezone(tz).earliest() {
                                let utc = dt.with_timezone(&Utc);
                                if utc > after {
                                    shifted = Some(utc);
                                }
                                break;
                            }
                        }
                        shifted
                    }
                };

            if let Some(dt_utc) = resolved {
                return Some(dt_utc);
            }

            // Candidate was at or before `after` (e.g. second half of fall-back hour); step forward.
            second = next_sec + 1;
            if second > 59 {
                minute += 1;
                second = 0;
                if minute > 59 {
                    hour += 1;
                    minute = 0;
                    if hour > 23 {
                        day += 1;
                        hour = 0;
                    }
                }
            }
        }

        None
    }

    /// Computes the nominal period in seconds between two consecutive ticks
    /// (matching `CronTab.getIntervalInSeconds`).
    pub fn interval_seconds(&self) -> Option<u64> {
        let anchor = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single()?;
        let first = self.next_after(anchor)?;
        let second = self.next_after(first)?;
        let diff = second.signed_duration_since(first).num_seconds();
        u64::try_from(diff).ok().filter(|&s| s > 0)
    }
}

/// Days in `month` (1-12) of `year`, proleptic Gregorian.
fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn parse_cron_field(
    field_name: &'static str,
    raw: &str,
    min: u32,
    max: u32,
    is_dow: bool,
) -> Result<BTreeSet<u32>, CronParseError> {
    let mut values = BTreeSet::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(CronParseError::InvalidField {
                field_name,
                token: raw.to_string(),
                reason: "empty list element".to_string(),
            });
        }

        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                let step_val = rhs
                    .parse::<u32>()
                    .map_err(|_| CronParseError::InvalidField {
                        field_name,
                        token: part.to_string(),
                        reason: "step must be a positive integer".to_string(),
                    })?;
                if step_val == 0 {
                    return Err(CronParseError::InvalidField {
                        field_name,
                        token: part.to_string(),
                        reason: "step must be >= 1".to_string(),
                    });
                }
                (lhs, step_val)
            }
            None => (part, 1),
        };

        let (start, end) = if range_part == "*" {
            (min, if is_dow { 6 } else { max })
        } else if let Some((a_str, b_str)) = range_part.split_once('-') {
            let a = parse_bound(field_name, part, a_str, min, max)?;
            let b = parse_bound(field_name, part, b_str, min, max)?;
            if a > b {
                return Err(CronParseError::InvalidField {
                    field_name,
                    token: part.to_string(),
                    reason: format!("range start {a} exceeds end {b}"),
                });
            }
            (a, b)
        } else {
            let val = parse_bound(field_name, part, range_part, min, max)?;
            if part.contains('/') {
                (val, if is_dow { 6 } else { max })
            } else {
                (val, val)
            }
        };

        // `end` is at most 59, so a step that saturates at u32::MAX ends the walk.
        let mut cur = start;
        while cur <= end {
            let normalized = if is_dow && cur == 7 { 0 } else { cur };
            values.insert(normalized);
            cur = cur.saturating_add(step);
        }
    }

    Ok(values)
}

fn parse_bound(
    field_name: &'static str,
    full_token: &str,
    raw: &str,
    min: u32,
    max: u32,
) -> Result<u32, CronParseError> {
    let v = raw
        .parse::<u32>()
        .map_err(|_| CronParseError::InvalidField {
            field_name,
            token: full_token.to_string(),
            reason: format!("'{raw}' is not a valid unsigned integer"),
        })?;
    if v < min || v > max {
        return Err(CronParseError::InvalidField {
            field_name,
            token: full_token.to_string(),
            reason: format!("value {v} outside allowed range {min}..={max}"),
        });
    }
    Ok(v)
}

/// Metadata recorded in `ScheduledJobRegistry` / `JobDictionary` for every cron job,
/// regardless of whether this pod consumes the job's queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledJobRegistration {
    /// Canonical job name (e.g. `"IncidentSla:CheckSlaBreaches"`).
    pub job_name: String,
    /// Raw cron schedule expression as declared by the job.
    pub schedule: String,
    /// Effective schedule after applying FNV-1a staggering (or raw for critical/6-field).
    pub effective_schedule: String,
    /// Target queue resolved for this job.
    pub queue_name: QueueName,
    /// `true` when on `WorkerCritical` or in `CRITICAL_CRON_JOB_NAMES`.
    pub is_critical: bool,
    /// Dispatcher job name (e.g. `"OwnerNotifications:Dispatch"`) when job has no own schedule.
    pub dispatched_by: Option<String>,
    /// Whether overlapping runs are allowed (invariant: `false` across all 370+ jobs).
    pub allow_overlap: bool,
    /// Whether this job requests an immediate rollout-deduplicated run on startup.
    pub run_on_startup: bool,
    /// Execution timeout in milliseconds (defaults to 5 minutes).
    pub timeout_ms: u64,
    /// Logical domain label for OneUptime Health & metrics.
    pub domain: String,
    /// `true` for Enterprise Edition jobs.
    pub is_enterprise: bool,
}

/// Options provided when registering a scheduled cron job via `JobDictionary::register_cron`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronOptions {
    /// Raw cron schedule expression.
    pub schedule: String,
    /// Whether to enqueue an immediate startup run (deduplicated per release in prod).
    pub run_on_startup: bool,
    /// Optional custom timeout in ms (defaults to 5m = 300,000ms).
    pub timeout_ms: Option<u64>,
    /// Optional explicit queue override.
    pub queue_name: Option<QueueName>,
    /// Allow overlapping runs (default `false`).
    pub allow_overlap: bool,
    /// Optional dispatcher job name (when set, job has no own cron schedule).
    pub dispatched_by: Option<String>,
    /// Logical domain label.
    pub domain: String,
    /// Whether this job is Enterprise Edition.
    pub is_enterprise: bool,
}

impl CronOptions {
    /// Constructs default `CronOptions` for `schedule` (5m timeout, `allow_overlap = false`).
    pub fn new(schedule: impl Into<String>) -> Self {
        Self {
            schedule: schedule.into(),
            run_on_startup: false,
            timeout_ms: None,
            queue_name: None,
            allow_overlap: false,
            dispatched_by: None,
            domain: "General".to_string(),
            is_enterprise: false,
        }
    }
}

/// Result of registering a scheduled job with `JobDictionary::register_cron`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CronRegistrationOutcome {
    /// Job is dispatched on demand by `dispatcher_job_name`; no standalone schedule created.
    DispatchedBy {
        /// Owning dispatcher job name.
        dispatcher_job_name: String,
    },
    /// Metadata and handler registered, but schedule skipped because `DISABLE_QUEUE_WORKERS=true`.
    MetadataOnlyDisabledWorkers,
    /// Metadata and handler registered, but schedule skipped because `WORKER_QUEUES` excludes `queue`.
    MetadataOnlyExcludedQueue {
        /// Excluded queue.
        queue: QueueName,
    },
    /// Metadata, handler, and active schedule registered on this process.
    Scheduled {
        /// Target queue.
        queue: QueueName,
        /// Effective schedule expression (after staggering if applicable).
        effective_schedule: String,
        /// Whether a rollout-deduplicated startup run should be enqueued.
        run_on_startup: bool,
    },
}

/// Context passed into a registered `WorkerJobHandler`.
///
/// Built by the runtime for each run, or with [`WorkerJobContext::new`]
/// elsewhere: a field added later breaks no caller.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WorkerJobContext {
    /// Job name being executed.
    pub job_name: String,
    /// Queue the job ran on.
    pub queue: QueueName,
    /// JSON payload attached to the job.
    pub payload: Value,
    /// Cooperative deadline for the run.
    pub deadline: crate::execution::JobDeadline,
    /// Partial/multi-step error report flushed after cron lock release.
    pub report: crate::execution::CronRunReport,
    /// Attempt number (1-indexed).
    pub attempt: i32,
    /// How many attempts the job has in all: the `max_attempts` it was
    /// queued with (Node's `job.opts.attempts`).
    pub max_attempts: i32,
}

impl WorkerJobContext {
    /// A first and only attempt at `job_name` on `queue`, with `payload`,
    /// until `deadline`, and an empty report.
    pub fn new(
        job_name: impl Into<String>,
        queue: QueueName,
        payload: Value,
        deadline: crate::execution::JobDeadline,
    ) -> Self {
        Self {
            job_name: job_name.into(),
            queue,
            payload,
            deadline,
            report: crate::execution::CronRunReport::new(),
            attempt: 1,
            max_attempts: 1,
        }
    }

    /// The same run as attempt `attempt` of `max_attempts`.
    #[must_use]
    pub fn with_attempt(mut self, attempt: i32, max_attempts: i32) -> Self {
        self.attempt = attempt;
        self.max_attempts = max_attempts;
        self
    }

    /// Whether no attempt is left after this one, so a failure now is final:
    /// Node's `job.attemptsMade + 1 >= job.opts.attempts`.
    pub fn is_last_attempt(&self) -> bool {
        self.attempt >= self.max_attempts
    }
}

/// Error returned by a `WorkerJobHandler`.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HandlerError {
    /// Cooperative deadline or wall timeout triggered.
    #[error("job timed out: {0}")]
    Timeout(String),
    /// General job failure.
    #[error("job failed: {0}")]
    Failed(String),
    /// A one-off job whose turn has not come, as what it must come after is still being
    /// done: its queue runs it again after `wait`, and the run is not one of its attempts.
    /// A scheduled job has no turn to wait for: its run fails.
    #[error("job waits for its turn: {reason}")]
    NotItsTurn {
        /// How long until it looks again.
        wait: Duration,
        /// What it waits for.
        reason: String,
    },
    /// A failure for an error that had causes of its own
    /// ([`HandlerError::caused_by`]): what the failed job keeps in place of
    /// the stack trace Node kept of a JavaScript error.
    #[error("job failed: {message}")]
    Caused {
        /// What the job failed with, as [`HandlerError::Failed`] says it.
        message: String,
        /// The errors that caused it, outermost first, each in its own words.
        causes: Vec<String>,
    },
}

/// The most causes a [`HandlerError::Caused`] keeps.
const MAX_CAUSES: usize = 16;

impl HandlerError {
    /// A failure for `err`, keeping the errors that caused it (its
    /// `source()`s): [`HandlerError::Caused`], or [`HandlerError::Failed`]
    /// where it has no cause its own words do not already say.
    pub fn caused_by(err: &(dyn std::error::Error + 'static)) -> Self {
        Self::failed_because(err.to_string(), err)
    }

    /// A failure said in `message`, caused by `err`: `err` and the errors
    /// that caused it are kept, but for those `message` or a cause before
    /// already says; [`HandlerError::Failed`] where none is left.
    pub fn failed_because(
        message: impl Into<String>,
        err: &(dyn std::error::Error + 'static),
    ) -> Self {
        let message = message.into();
        let mut said = message.clone();
        let mut causes = Vec::new();
        let mut next = Some(err);
        while let Some(cause) = next {
            if causes.len() == MAX_CAUSES {
                break;
            }
            let words = cause.to_string();
            let words = words.trim();
            if !words.is_empty() && !said.contains(words) {
                said.push('\n');
                said.push_str(words);
                causes.push(words.to_string());
            }
            next = cause.source();
        }
        if causes.is_empty() {
            Self::Failed(message)
        } else {
            Self::Caused { message, causes }
        }
    }

    /// What the job failed with, without the words saying how
    /// (Node's `error.message`).
    pub fn message(&self) -> &str {
        match self {
            Self::Timeout(message)
            | Self::Failed(message)
            | Self::NotItsTurn {
                reason: message, ..
            }
            | Self::Caused { message, .. } => message,
        }
    }

    /// The errors that caused it, outermost first; none where it kept none.
    pub fn causes(&self) -> &[String] {
        match self {
            Self::Caused { causes, .. } => causes,
            Self::Timeout(_) | Self::Failed(_) | Self::NotItsTurn { .. } => &[],
        }
    }
}

/// Asynchronous handler trait stored inside [`JobDictionary`].
#[async_trait]
pub trait WorkerJobHandler: Send + Sync + fmt::Debug {
    /// Executes the job within the provided context.
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError>;
}

/// Runs `handler` on `ctx`. A panic in it fails the run, as an error thrown in one of Node's
/// jobs did: the queue tries it again or sets it aside, and the worker goes on to the next.
pub(crate) async fn run_handler(
    handler: &dyn WorkerJobHandler,
    ctx: WorkerJobContext,
) -> Result<(), HandlerError> {
    let job_name = ctx.job_name.clone();
    caught(handler.run(ctx)).await.unwrap_or_else(|panicked| {
        Err(HandlerError::Failed(format!(
            "{job_name} ended on {panicked}"
        )))
    })
}

/// Function-backed adapter implementing [`WorkerJobHandler`].
pub struct FnJobHandler<F> {
    name: String,
    func: F,
}

impl<F> fmt::Debug for FnJobHandler<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FnJobHandler")
            .field("name", &self.name)
            .finish()
    }
}

impl<F, Fut> FnJobHandler<F>
where
    F: Fn(WorkerJobContext) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<(), HandlerError>> + Send + 'static,
{
    /// Wraps an async closure as a [`WorkerJobHandler`].
    pub fn new(name: impl Into<String>, func: F) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            func,
        })
    }
}

#[async_trait]
impl<F, Fut> WorkerJobHandler for FnJobHandler<F>
where
    F: Fn(WorkerJobContext) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<(), HandlerError>> + Send + 'static,
{
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        (self.func)(ctx).await
    }
}

/// Thread-safe registry of worker job handlers, timeouts, dispatched flags, and
/// scheduled-job metadata (combined `JobDictionary` + `ScheduledJobRegistry`).
///
/// Metadata is ALWAYS registered even when `DISABLE_QUEUE_WORKERS=true` or when
/// `WORKER_QUEUES` leaves a job's queue to another deployment tier.
#[derive(Default)]
pub struct JobDictionary {
    handlers: RwLock<HashMap<String, Arc<dyn WorkerJobHandler>>>,
    timeouts_ms: RwLock<HashMap<String, u64>>,
    dispatched: RwLock<BTreeSet<String>>,
    scheduled: RwLock<Vec<ScheduledJobRegistration>>,
    active_schedules: RwLock<BTreeMap<String, (QueueName, String)>>,
}

impl fmt::Debug for JobDictionary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobDictionary")
            .field("handler_count", &self.handlers.read().len())
            .field("scheduled_count", &self.scheduled.read().len())
            .field("dispatched_count", &self.dispatched.read().len())
            .field("active_schedule_count", &self.active_schedules.read().len())
            .finish()
    }
}

impl JobDictionary {
    /// Creates an empty [`JobDictionary`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a one-off or manually invoked job handler without a cron schedule.
    pub fn register_handler(
        &self,
        job_name: impl Into<String>,
        timeout_ms: Option<u64>,
        handler: Arc<dyn WorkerJobHandler>,
    ) {
        let name = job_name.into();
        if let Some(ms) = timeout_ms {
            self.timeouts_ms.write().insert(name.clone(), ms);
        }
        self.handlers.write().insert(name, handler);
    }

    /// Registers a scheduled cron job (`RunCron` parity).
    ///
    /// ALWAYS populates the handler, timeout, and `ScheduledJobRegistration` metadata
    /// even when `disable_queue_workers` is `true` or `worker_queues` omits the job's queue.
    pub fn register_cron(
        &self,
        job_name: impl Into<String>,
        options: CronOptions,
        handler: Arc<dyn WorkerJobHandler>,
        disable_queue_workers: bool,
        worker_queues: &WorkerQueuesSetting,
        stagger_enabled: bool,
    ) -> CronRegistrationOutcome {
        let name = job_name.into();
        let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_JOB_TIMEOUT_MS);
        let queue_name = resolve_cron_queue_name(&name, options.queue_name);
        let is_critical =
            queue_name == QueueName::WorkerCritical || is_critical_cron_job_name(&name);
        let eff_schedule = if options.dispatched_by.is_some() {
            options.schedule.trim().to_string()
        } else {
            effective_cron_schedule(&name, queue_name, &options.schedule, stagger_enabled)
        };

        self.timeouts_ms.write().insert(name.clone(), timeout_ms);
        self.handlers.write().insert(name.clone(), handler);

        if options.dispatched_by.is_some() {
            self.dispatched.write().insert(name.clone());
        }

        let reg = ScheduledJobRegistration {
            job_name: name.clone(),
            schedule: options.schedule.trim().to_string(),
            effective_schedule: eff_schedule.clone(),
            queue_name,
            is_critical,
            dispatched_by: options.dispatched_by.clone(),
            allow_overlap: options.allow_overlap,
            run_on_startup: options.run_on_startup,
            timeout_ms,
            domain: options.domain,
            is_enterprise: options.is_enterprise,
        };

        // Registering a job again replaces its entry where it stands, as
        // `JobDictionary.setScheduled`'s Map keeps a key's first position.
        {
            let mut list = self.scheduled.write();
            match list.iter_mut().find(|existing| existing.job_name == name) {
                Some(slot) => *slot = reg,
                None => list.push(reg),
            }
        }

        if let Some(dispatcher_job_name) = options.dispatched_by {
            return CronRegistrationOutcome::DispatchedBy {
                dispatcher_job_name,
            };
        }

        if disable_queue_workers {
            return CronRegistrationOutcome::MetadataOnlyDisabledWorkers;
        }

        if !worker_queues.is_worked_here(queue_name) {
            return CronRegistrationOutcome::MetadataOnlyExcludedQueue { queue: queue_name };
        }

        self.active_schedules
            .write()
            .insert(name, (queue_name, eff_schedule.clone()));

        CronRegistrationOutcome::Scheduled {
            queue: queue_name,
            effective_schedule: eff_schedule,
            run_on_startup: options.run_on_startup,
        }
    }

    /// Returns `true` if a handler is registered for `job_name`.
    pub fn has(&self, job_name: &str) -> bool {
        self.handlers.read().contains_key(job_name)
    }

    /// Returns the registered handler for `job_name`, if present.
    pub fn get_handler(&self, job_name: &str) -> Option<Arc<dyn WorkerJobHandler>> {
        self.handlers.read().get(job_name).cloned()
    }

    /// Returns the configured timeout for `job_name` in milliseconds (default 5 minutes).
    pub fn timeout_ms(&self, job_name: &str) -> u64 {
        self.timeouts_ms
            .read()
            .get(job_name)
            .copied()
            .unwrap_or(DEFAULT_JOB_TIMEOUT_MS)
    }

    /// Returns `true` if `job_name` is run by a dispatcher (no schedule of its own).
    pub fn is_dispatched(&self, job_name: &str) -> bool {
        self.dispatched.read().contains(job_name)
    }

    /// Returns metadata for a specific scheduled job, if registered.
    pub fn get_scheduled(&self, job_name: &str) -> Option<ScheduledJobRegistration> {
        self.scheduled
            .read()
            .iter()
            .find(|registration| registration.job_name == job_name)
            .cloned()
    }

    /// Returns all scheduled job registrations in registration order.
    pub fn scheduled_jobs(&self) -> Vec<ScheduledJobRegistration> {
        self.scheduled.read().clone()
    }

    /// Returns all active schedules registered on this process `(job_name -> (queue, effective_schedule))`.
    pub fn active_schedules(&self) -> BTreeMap<String, (QueueName, String)> {
        self.active_schedules.read().clone()
    }

    /// Total number of registered job handlers (scheduled + one-off).
    pub fn handler_count(&self) -> usize {
        self.handlers.read().len()
    }
}

/// Alias emphasizing the OneUptime Health scheduled-job metadata view.
pub type ScheduledJobRegistry = JobDictionary;

// ============================================================================
// BasicCron: Local non-overlapping in-process runner (for ServerAlerts:Standby)
// ============================================================================

/// Options for registering a local in-process [`BasicCronRegistry`] job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasicCronOptions {
    /// 5-field or 6-field cron schedule expression.
    pub schedule: String,
    /// Whether to execute immediately on registration.
    pub run_on_startup: bool,
    /// Optional deterministic per-process jitter applied before scheduled ticks.
    pub jitter_ms: u64,
}

impl BasicCronOptions {
    /// Creates standard options for `schedule` with `run_on_startup = false`, zero jitter.
    pub fn new(schedule: impl Into<String>) -> Self {
        Self {
            schedule: schedule.into(),
            run_on_startup: false,
            jitter_ms: 0,
        }
    }
}

/// Async tick function run by a [`BasicCronRegistry`] entry.
#[async_trait]
pub trait BasicCronTask: Send + Sync + fmt::Debug {
    /// Executes one tick of the local cron job.
    async fn tick(&self) -> Result<(), String>;
}

/// Function adapter for [`BasicCronTask`].
pub struct FnBasicCronTask<F> {
    name: String,
    func: F,
}

impl<F> fmt::Debug for FnBasicCronTask<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FnBasicCronTask")
            .field("name", &self.name)
            .finish()
    }
}

impl<F, Fut> FnBasicCronTask<F>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    /// Wraps an async closure as a [`BasicCronTask`].
    pub fn new(name: impl Into<String>, func: F) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            func,
        })
    }
}

#[async_trait]
impl<F, Fut> BasicCronTask for FnBasicCronTask<F>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    async fn tick(&self) -> Result<(), String> {
        (self.func)().await
    }
}

struct BasicCronEntry {
    job_name: String,
    is_running: AtomicBool,
    run_again_requested: AtomicBool,
    task: Arc<dyn BasicCronTask>,
    shutdown_tx: watch::Sender<bool>,
}

impl BasicCronEntry {
    /// Executes a guarded non-overlapping tick.
    ///
    /// Matches `BasicCron.ts`:
    /// - If a tick is already in flight and `is_out_of_schedule` is `true` (`run_now`),
    ///   coalesces a single follow-up re-run (`run_again_requested = true`) and returns `false`.
    /// - If a tick is already in flight on a scheduled tick, skips overlapping run and returns `false`.
    /// - Never propagates task errors (logs and keeps scheduler alive).
    async fn run_guarded_tick(&self, is_out_of_schedule: bool) -> bool {
        if self
            .is_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            if is_out_of_schedule {
                self.run_again_requested.store(true, Ordering::SeqCst);
                tracing::debug!(
                    "BasicCron job '{}' is already running; coalesced one follow-up run",
                    self.job_name
                );
            } else {
                tracing::warn!(
                    "BasicCron job '{}' still running from previous tick; skipping overlapping run",
                    self.job_name
                );
            }
            return false;
        }

        loop {
            let started = Instant::now();
            let ticked = caught(self.task.tick())
                .await
                .unwrap_or_else(|panicked| Err(panicked.to_string()));
            let outcome = match ticked {
                Ok(()) => cron_metrics::Outcome::Success,
                Err(err) => {
                    tracing::error!(job = %self.job_name, error = %err, "BasicCron tick failed");
                    cron_metrics::Outcome::Error
                }
            };
            cron_metrics::record_run(
                &self.job_name,
                cron_metrics::Runner::Timer,
                outcome,
                started.elapsed(),
            );
            if !self.run_again_requested.swap(false, Ordering::SeqCst) {
                break;
            }
        }

        self.is_running.store(false, Ordering::SeqCst);
        true
    }
}

/// Waits `duration`, or until shutdown is asked for; `false` on shutdown.
/// A zero wait does not wait (`if (jitterMs > 0) await Sleep.sleep(jitterMs)`).
/// Shutdown comes first, so a timer that fires as shutdown is asked for stops.
async fn wait_unless_shut_down(duration: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    if duration.is_zero() {
        return true;
    }
    tokio::select! {
        biased;
        _ = shutdown.changed() => false,
        () = tokio::time::sleep(duration) => true,
    }
}

/// One job's timer (`BasicCron.ts`): a tick at startup when asked for, then
/// one at each time the schedule names, each after the job's jitter, until
/// shutdown or until the schedule names no later time.
async fn run_basic_cron(
    entry: Arc<BasicCronEntry>,
    expr: CronExpression,
    jitter: Duration,
    run_on_startup: bool,
    mut shutdown: watch::Receiver<bool>,
) {
    if run_on_startup {
        if !wait_unless_shut_down(jitter, &mut shutdown).await {
            return;
        }
        entry.run_guarded_tick(false).await;
    }

    while let Some(wait) = next_basic_cron_wait(&expr, Utc::now()) {
        if !wait_unless_shut_down(wait, &mut shutdown).await
            || !wait_unless_shut_down(jitter, &mut shutdown).await
        {
            return;
        }
        entry.run_guarded_tick(false).await;
    }
}

/// How long from `now` until `expr`'s next tick (at least 1ms), or `None`
/// when it names no later time.
fn next_basic_cron_wait(expr: &CronExpression, now: DateTime<Utc>) -> Option<Duration> {
    let next_tick = expr.next_after(now)?;
    let wait_ms = next_tick
        .signed_duration_since(now)
        .num_milliseconds()
        .max(1);
    Some(Duration::from_millis(u64::try_from(wait_ms).unwrap_or(1)))
}

/// Registry of local in-process non-overlapping cron timers (`BasicCron.ts` parity).
#[derive(Default)]
pub struct BasicCronRegistry {
    entries: RwLock<HashMap<String, Arc<BasicCronEntry>>>,
}

impl fmt::Debug for BasicCronRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BasicCronRegistry")
            .field("job_count", &self.entries.read().len())
            .finish()
    }
}

impl BasicCronRegistry {
    /// Creates an empty [`BasicCronRegistry`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers and starts a local non-overlapping cron timer.
    pub fn schedule(
        &self,
        job_name: impl Into<String>,
        options: BasicCronOptions,
        task: Arc<dyn BasicCronTask>,
    ) -> Result<(), CronParseError> {
        self.schedule_named(job_name.into(), options, task)
    }

    fn schedule_named(
        &self,
        name: String,
        options: BasicCronOptions,
        task: Arc<dyn BasicCronTask>,
    ) -> Result<(), CronParseError> {
        let expr = CronExpression::parse(&options.schedule)?;
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let entry = Arc::new(BasicCronEntry {
            job_name: name.clone(),
            is_running: AtomicBool::new(false),
            run_again_requested: AtomicBool::new(false),
            task,
            shutdown_tx,
        });

        self.entries.write().insert(name, Arc::clone(&entry));
        tokio::spawn(run_basic_cron(
            entry,
            expr,
            Duration::from_millis(options.jitter_ms),
            options.run_on_startup,
            shutdown_rx,
        ));
        Ok(())
    }

    /// Triggers an out-of-schedule guarded run (`runBasicCronJobNow` parity).
    ///
    /// Returns `true` if this call ran the tick, or `false` if the job does not exist
    /// or was already running (in which case one follow-up run is coalesced).
    pub async fn run_now(&self, job_name: &str) -> bool {
        let entry = self.entries.read().get(job_name).cloned();
        match entry {
            Some(e) => e.run_guarded_tick(true).await,
            None => false,
        }
    }

    /// Triggers a scheduled (non-coalescing) tick immediately (useful for testing).
    pub async fn trigger_scheduled_tick(&self, job_name: &str) -> bool {
        let entry = self.entries.read().get(job_name).cloned();
        match entry {
            Some(e) => e.run_guarded_tick(false).await,
            None => false,
        }
    }

    /// Stops all registered local cron timers cleanly.
    pub fn shutdown_all(&self) {
        let entries: Vec<Arc<BasicCronEntry>> = self.entries.read().values().cloned().collect();
        for entry in entries {
            let _ = entry.shutdown_tx.send(true);
        }
    }

    /// Returns the names of all registered local cron jobs.
    pub fn job_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.entries.read().keys().cloned().collect();
        names.sort();
        names
    }
}

// ============================================================================
// ServerAlerts:Standby (7-minute local failover outside the queue subsystem)
// ============================================================================

/// Read/write store tracking when `ServerAlerts:TellMasterAdmins` last succeeded.
#[async_trait]
pub trait ServerAlertsCheckStore: Send + Sync + fmt::Debug {
    /// Returns the UTC timestamp of the last successful `ServerAlerts:TellMasterAdmins` run.
    async fn last_run(&self) -> Result<Option<DateTime<Utc>>, String>;
    /// Records a successful run timestamp.
    async fn record_run(&self, at: DateTime<Utc>) -> Result<(), String>;
}

/// In-memory [`ServerAlertsCheckStore`] implementation.
#[derive(Debug, Default)]
pub struct InMemoryServerAlertsCheckStore {
    last: RwLock<Option<DateTime<Utc>>>,
    fail_reads: AtomicBool,
}

impl InMemoryServerAlertsCheckStore {
    /// Creates an empty store with no recorded run yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures whether `last_run()` simulates an unreachable store error.
    pub fn set_fail_reads(&self, fail: bool) {
        self.fail_reads.store(fail, Ordering::SeqCst);
    }
}

#[async_trait]
impl ServerAlertsCheckStore for InMemoryServerAlertsCheckStore {
    async fn last_run(&self) -> Result<Option<DateTime<Utc>>, String> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err("check store unavailable".to_string());
        }
        Ok(*self.last.read())
    }

    async fn record_run(&self, at: DateTime<Utc>) -> Result<(), String> {
        *self.last.write() = Some(at);
        Ok(())
    }
}

/// Valkey key where Node's `OwnCheckRuns` keeps when `ServerAlerts:TellMasterAdmins`
/// last succeeded (`GlobalCache.formatKey("own-check-last-run", "server-alerts")`).
pub const OWN_CHECK_SERVER_ALERTS_KEY: &str = ou_admin::own_work::SERVER_ALERTS_RUN_KEY;

/// How long an `OwnCheckRuns` record is kept (7 days, `OWN_CHECK_RUN_TTL_IN_SECONDS`).
pub const OWN_CHECK_RUN_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// [`ServerAlertsCheckStore`] backed by a shared [`CacheBackend`] (Valkey),
/// reading and writing Node's `OwnCheckRuns` key so every replica shares one
/// dead-man's switch timestamp.
#[derive(Clone)]
pub struct CacheServerAlertsCheckStore {
    cache: Arc<dyn CacheBackend>,
    key: String,
}

impl fmt::Debug for CacheServerAlertsCheckStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheServerAlertsCheckStore")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl CacheServerAlertsCheckStore {
    /// Reads and writes [`OWN_CHECK_SERVER_ALERTS_KEY`] in `cache`.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache,
            key: OWN_CHECK_SERVER_ALERTS_KEY.to_string(),
        }
    }

    /// Overrides the cache key (for parallel Valkey tests).
    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = key.into();
        self
    }
}

#[async_trait]
impl ServerAlertsCheckStore for CacheServerAlertsCheckStore {
    async fn last_run(&self) -> Result<Option<DateTime<Utc>>, String> {
        let raw = self
            .cache
            .get(&self.key)
            .await
            .map_err(|err| err.to_string())?;
        Ok(raw
            .as_deref()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|dt| dt.with_timezone(&Utc)))
    }

    async fn record_run(&self, at: DateTime<Utc>) -> Result<(), String> {
        let iso = at.to_rfc3339_opts(SecondsFormat::Millis, true);
        self.cache
            .set(&self.key, iso, OWN_CHECK_RUN_TTL)
            .await
            .map_err(|err| err.to_string())
    }
}

/// Evaluates whether `ServerAlerts:Standby` must take over for a stalled queue tier.
///
/// Mirrors `runServerAlertsStandby` in `Jobs/ServerAlerts/ServerAlertsStandby.ts`:
/// - Does nothing until process `uptime_ms >= SERVER_ALERTS_STANDBY_AFTER_MS` (7 minutes).
/// - Stands by if `check_store.last_run()` fails to read (unreachable datastore).
/// - Stands by if `last_run` succeeded within the past 7 minutes.
/// - Otherwise invokes `run_locked_alert_check()`, records the run on success, and returns `true`.
pub async fn run_server_alerts_standby<F, Fut>(
    now: DateTime<Utc>,
    uptime_ms: u64,
    check_store: &dyn ServerAlertsCheckStore,
    run_locked_alert_check: F,
) -> bool
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    if !server_alerts_standby_is_due(now, uptime_ms, check_store).await {
        return false;
    }
    let outcome = run_locked_alert_check().await;
    record_server_alerts_standby(now, check_store, outcome).await;
    true
}

/// Whether the master admins' alerts have gone unrun from the queues for
/// long enough that this server runs them itself.
async fn server_alerts_standby_is_due(
    now: DateTime<Utc>,
    uptime_ms: u64,
    check_store: &dyn ServerAlertsCheckStore,
) -> bool {
    if uptime_ms < SERVER_ALERTS_STANDBY_AFTER_MS {
        return false;
    }

    let last_run = match check_store.last_run().await {
        Ok(ts) => ts,
        Err(err) => {
            tracing::debug!(
                "{SERVER_ALERTS_STANDBY_JOB_NAME}: could not read last ServerAlerts run ({err}); standing by"
            );
            return false;
        }
    };

    if let Some(prev) = last_run {
        let elapsed_ms = now.signed_duration_since(prev).num_milliseconds();
        if elapsed_ms < i64::try_from(SERVER_ALERTS_STANDBY_AFTER_MS).unwrap_or(i64::MAX) {
            return false;
        }
    }

    tracing::warn!(
        "{SERVER_ALERTS_STANDBY_JOB_NAME}: ServerAlerts:TellMasterAdmins overdue (>7m, last_run={last_run:?}); running standby check in-process"
    );
    true
}

/// Records a standby check that ran, or logs why it failed.
async fn record_server_alerts_standby(
    now: DateTime<Utc>,
    check_store: &dyn ServerAlertsCheckStore,
    outcome: Result<(), String>,
) {
    match outcome {
        Ok(()) => {
            let _ = check_store.record_run(now).await;
        }
        Err(err) => {
            tracing::error!(
                "{SERVER_ALERTS_STANDBY_JOB_NAME}: standby master-admin alert check failed: {err}"
            );
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use chrono::TimeZone;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn cron_next_after_in_tz_handles_dst_gaps_ambiguous_hours_rollovers_and_dom_dow(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ny: Tz = "America/New_York".parse()?;
        let utc_tz: Tz = "UTC".parse()?;

        // 1. Spring-forward gap: 2026-03-08 02:30 America/New_York does not exist (clocks jump 02:00 -> 03:00 EDT).
        let spring_expr = CronExpression::parse("30 2 8 3 *")?;
        let before = Utc
            .with_ymd_and_hms(2026, 3, 8, 6, 0, 0)
            .single()
            .ok_or("bad dt")?;
        let next = spring_expr.next_after_in_tz(before, ny);
        assert!(next.is_some_and(|dt| dt > before));

        // 2. Fall-back ambiguous hour: 2026-11-01 01:30 America/New_York occurs twice (05:30Z EDT & 06:30Z EST).
        //    a) Fixed hour (01:30): fires on first occurrence (05:30Z), skips second pass (from 06:00Z) to 2027!
        let fixed_fb = CronExpression::parse("30 1 1 11 *")?;
        let before_first = Utc
            .with_ymd_and_hms(2026, 11, 1, 5, 0, 0)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(
            fixed_fb.next_after_in_tz(before_first, ny),
            Utc.with_ymd_and_hms(2026, 11, 1, 5, 30, 0).single()
        );
        let start_second_pass = Utc
            .with_ymd_and_hms(2026, 11, 1, 6, 0, 0)
            .single()
            .ok_or("bad dt")?;
        let skipped = fixed_fb.next_after_in_tz(start_second_pass, ny);
        assert!(skipped.is_some_and(|dt| dt.year() == 2027));

        //    b) Fixed hour at 01:59:59 during second pass exercises second > 59 -> minute > 59 -> hour rollover!
        let fixed_fb_sec = CronExpression::parse("59 59 1 1 11 *")?;
        let sec_pass_late = Utc
            .with_ymd_and_hms(2026, 11, 1, 6, 59, 50)
            .single()
            .ok_or("bad dt")?;
        assert!(fixed_fb_sec
            .next_after_in_tz(sec_pass_late, ny)
            .is_some_and(|dt| dt.year() == 2027));

        //    c) Every hour (*): fires on second pass of 01:30 EST (06:30Z)!
        let every_hr = CronExpression::parse("30 * * * *")?;
        assert_eq!(
            every_hr.next_after_in_tz(start_second_pass, ny),
            Utc.with_ymd_and_hms(2026, 11, 1, 6, 30, 0).single()
        );

        // 3. Year rollover (Dec -> Jan), month rollover (Dec 31 day>dim -> year+1, Feb 29), DOM/DOW, second/minute/hour rollover!
        let jan_expr = CronExpression::parse("0 0 1 1 *")?;
        let dec = Utc
            .with_ymd_and_hms(2026, 12, 31, 23, 59, 59)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(
            jan_expr.next_after_in_tz(dec, utc_tz),
            Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).single()
        );

        // Dec 31 23:59:59 with a schedule that rolls day > 31 inside December (month 12 -> month 13 -> year + 1)
        let dec_only = CronExpression::parse("0 0 0 15 12 *")?;
        let dec31_late = Utc
            .with_ymd_and_hms(2026, 12, 31, 23, 59, 0)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(
            dec_only.next_after_in_tz(dec31_late, utc_tz),
            Utc.with_ymd_and_hms(2027, 12, 15, 0, 0, 0).single()
        );

        let feb29 = CronExpression::parse("0 0 29 2 *")?;
        let start_feb = Utc
            .with_ymd_and_hms(2026, 2, 28, 12, 0, 0)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(
            feb29.next_after_in_tz(start_feb, utc_tz),
            Utc.with_ymd_and_hms(2028, 2, 29, 0, 0, 0).single()
        );

        let dow_only = CronExpression::parse("15 10 * * 1")?;
        let sun = Utc
            .with_ymd_and_hms(2026, 1, 4, 23, 50, 0)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(
            dow_only.next_after_in_tz(sun, utc_tz),
            Utc.with_ymd_and_hms(2026, 1, 5, 10, 15, 0).single()
        );

        let dom_and_dow = CronExpression::parse("10 0 15 1 1")?;
        let jan1 = Utc
            .with_ymd_and_hms(2026, 1, 1, 23, 59, 0)
            .single()
            .ok_or("bad dt")?;
        assert!(dom_and_dow.next_after_in_tz(jan1, utc_tz).is_some());

        // Six-field second > max_sec -> minute > 59 -> hour > 23 -> day + 1!
        let six_field_late = CronExpression::parse("5 59 23 * * *")?;
        let late_sec = Utc
            .with_ymd_and_hms(2026, 1, 1, 23, 59, 30)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(
            six_field_late.next_after_in_tz(late_sec, utc_tz),
            Utc.with_ymd_and_hms(2026, 1, 2, 23, 59, 5).single()
        );
        assert_eq!(six_field_late.interval_seconds(), Some(86_400));

        // Impossible date (Feb 31) returns None after exhausting max_year.
        let impossible = CronExpression::parse("0 0 31 2 *")?;
        let jan1_zero = Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .ok_or("bad dt")?;
        assert_eq!(impossible.next_after_in_tz(jan1_zero, utc_tz), None);

        // CacheServerAlertsCheckStore Debug & with_key
        let store = CacheServerAlertsCheckStore::new(Arc::new(LocalCacheBackend::new(8)))
            .with_key("custom:server-alerts:key");
        assert!(format!("{store:?}").contains("custom:server-alerts:key"));
        Ok(())
    }
}
