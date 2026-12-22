//! Backup schedule interval computation, overdue evaluation, and HA verdict rules
//! (`Common/Server/Utils/XcpNg/XcpNgBackupSchedule.ts`,
//! `Common/Utils/XcpNg/XcpNgBackupOverdue.ts`, and
//! `Common/Utils/XcpNg/XcpNgHighAvailability.ts` at `9d77202ce4e`).

use crate::xcp_ng_events::types::XcpNgBackupSchedule;
use chrono::{DateTime, Datelike, Offset, TimeZone, Utc};
use ou_tz::Tz;
use std::collections::BTreeSet;

const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
const HORIZON_MS: i64 = 400 * DAY_MS;
const MAX_RUNS_PER_SCHEDULE: usize = 500;

/// Minimum grace period past a VM's backup interval (`XCP_NG_BACKUP_MIN_GRACE_SECONDS`: 1 hour).
pub const XCP_NG_BACKUP_MIN_GRACE_SECONDS: i64 = 60 * 60;
/// Fractional share of a VM's backup interval added as grace (`XCP_NG_BACKUP_GRACE_SHARE`).
pub const XCP_NG_BACKUP_GRACE_SHARE: f64 = 0.25;

const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAY_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// Parsed 5-field cron schedule (`XcpNgCronSpec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgCronSpec {
    pub minutes: Vec<u8>,
    pub hours: Vec<u8>,
    pub days_of_month: BTreeSet<u8>,
    pub months: BTreeSet<u8>,
    pub days_of_week: BTreeSet<u8>,
    pub any_day_of_month: bool,
    pub any_day_of_week: bool,
}

fn read_field_value(text: &str, names: Option<&[&str]>, name_base: u8) -> Option<u8> {
    if text.is_empty() {
        return None;
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse::<u8>().ok();
    }
    let lowered = text.to_ascii_lowercase();
    let idx = names?.iter().position(|&n| n == lowered)?;
    u8::try_from(idx).ok()?.checked_add(name_base)
}

fn parse_cron_field(
    text: &str,
    min: u8,
    max: u8,
    names: Option<&[&str]>,
    name_base: u8,
) -> Option<BTreeSet<u8>> {
    let mut values = BTreeSet::new();
    for item in text.split(',') {
        if item.is_empty() {
            return None;
        }
        let parts: Vec<&str> = item.split('/').collect();
        if parts.len() > 2 {
            return None;
        }
        let range_text = parts[0];
        let step_text = parts.get(1).copied();
        let step: u8 = match step_text {
            Some(s) => {
                if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed = s.parse::<u8>().ok()?;
                if parsed < 1 {
                    return None;
                }
                parsed
            }
            None => 1,
        };

        let (start, end) = if range_text == "*" {
            (min, max)
        } else {
            let bounds: Vec<&str> = range_text.split('-').collect();
            if bounds.len() > 2 {
                return None;
            }
            let first = read_field_value(bounds[0], names, name_base)?;
            let last = if let Some(bound_end) = bounds.get(1) {
                read_field_value(bound_end, names, name_base)?
            } else if step_text.is_some() {
                max
            } else {
                first
            };
            (first, last)
        };

        if start < min || end > max || start > end {
            return None;
        }
        let mut val = start;
        loop {
            values.insert(val);
            match val.checked_add(step) {
                Some(next) if next <= end => val = next,
                _ => break,
            }
        }
    }

    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

/// Parses a 5-field Xen Orchestra cron expression (`parseXcpNgCron`).
pub fn parse_xcp_ng_cron(cron: &str) -> Option<XcpNgCronSpec> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }

    let minutes = parse_cron_field(fields[0], 0, 59, None, 0)?;
    let hours = parse_cron_field(fields[1], 0, 23, None, 0)?;
    let days_of_month = parse_cron_field(fields[2], 1, 31, None, 1)?;
    let months = parse_cron_field(fields[3], 1, 12, Some(&MONTH_NAMES), 1)?;
    let week_days = parse_cron_field(fields[4], 0, 7, Some(&DAY_NAMES), 0)?;

    let days_of_week: BTreeSet<u8> = week_days
        .into_iter()
        .map(|d| if d == 7 { 0 } else { d })
        .collect();

    let any_day_of_month = days_of_month.len() == 31;
    let any_day_of_week = days_of_week.len() == 7;

    Some(XcpNgCronSpec {
        minutes: minutes.into_iter().collect(),
        hours: hours.into_iter().collect(),
        days_of_month,
        months,
        days_of_week,
        any_day_of_month,
        any_day_of_week,
    })
}

fn runs_on_day(spec: &XcpNgCronSpec, day_ms: i64) -> bool {
    let Some(dt) = DateTime::<Utc>::from_timestamp_millis(day_ms) else {
        return false;
    };
    let month = u8::try_from(dt.month()).unwrap_or(0);
    if !spec.months.contains(&month) {
        return false;
    }
    let dom = u8::try_from(dt.day()).unwrap_or(0);
    let dow = u8::try_from(dt.weekday().num_days_from_sunday()).unwrap_or(0);
    let matches_dom = spec.days_of_month.contains(&dom);
    let matches_dow = spec.days_of_week.contains(&dow);

    if !spec.any_day_of_month && !spec.any_day_of_week {
        matches_dom || matches_dow
    } else if !spec.any_day_of_month {
        matches_dom
    } else if !spec.any_day_of_week {
        matches_dow
    } else {
        true
    }
}

enum ZoneOffset {
    Utc,
    Named(Tz),
}

impl ZoneOffset {
    fn parse(timezone: Option<&str>) -> Option<Self> {
        let Some(tz_name) = timezone.map(str::trim).filter(|s| !s.is_empty()) else {
            return Some(Self::Utc);
        };
        if matches!(
            tz_name.to_ascii_lowercase().as_str(),
            "utc" | "etc/utc" | "gmt" | "etc/gmt" | "z"
        ) {
            return Some(Self::Utc);
        }
        tz_name.parse::<Tz>().ok().map(Self::Named)
    }

    /// Zone offset from UTC at `instant_ms`, in milliseconds (matching Node's `Intl` offset reader).
    fn offset_ms(&self, instant_ms: i64) -> i64 {
        match self {
            Self::Utc => 0,
            Self::Named(tz) => {
                let Some(utc_dt) = DateTime::<Utc>::from_timestamp_millis(instant_ms) else {
                    return 0;
                };
                let secs = tz
                    .offset_from_utc_datetime(&utc_dt.naive_utc())
                    .fix()
                    .local_minus_utc();
                i64::from(secs) * 1000
            }
        }
    }
}

/// Lists scheduled run instants after `now_ms` (`listXcpNgScheduleRuns`).
pub fn list_xcp_ng_schedule_runs(
    cron: &str,
    timezone: Option<&str>,
    now_ms: i64,
    horizon_ms: Option<i64>,
    max: Option<usize>,
) -> Option<(Vec<i64>, bool)> {
    let spec = parse_xcp_ng_cron(cron)?;
    let zone = ZoneOffset::parse(timezone)?;

    let max_runs = max.unwrap_or(MAX_RUNS_PER_SCHEDULE);
    let horizon = horizon_ms.unwrap_or(HORIZON_MS);

    let wall_now = now_ms.saturating_add(zone.offset_ms(now_ms));
    let wall_end = wall_now.saturating_add(horizon);
    let mut runs = Vec::new();

    let to_instant = |wall: i64| -> i64 {
        let guess = wall.saturating_sub(zone.offset_ms(wall));
        wall.saturating_sub(zone.offset_ms(guess))
    };

    let mut day_start = wall_now.div_euclid(DAY_MS).saturating_mul(DAY_MS);
    while day_start <= wall_end {
        if runs_on_day(&spec, day_start) {
            for &hour in &spec.hours {
                for &minute in &spec.minutes {
                    let wall = day_start
                        .saturating_add(i64::from(hour) * HOUR_MS)
                        .saturating_add(i64::from(minute) * MINUTE_MS);
                    if wall <= wall_now {
                        continue;
                    }
                    if wall > wall_end {
                        return Some((runs, true));
                    }
                    runs.push(to_instant(wall));
                    if runs.len() >= max_runs {
                        return Some((runs, false));
                    }
                }
            }
        }
        day_start = day_start.saturating_add(DAY_MS);
    }

    Some((runs, true))
}

/// Computes the longest gap (in seconds) between consecutive runs of a job's enabled schedules
/// (`getXcpNgBackupJobIntervalSeconds`).
pub fn get_backup_job_interval_seconds(
    schedules: &[XcpNgBackupSchedule],
    now: DateTime<Utc>,
) -> Option<i64> {
    let now_ms = now.timestamp_millis();
    let mut runs_by_schedule: Vec<Vec<i64>> = Vec::new();
    let mut window_end = now_ms.saturating_add(HORIZON_MS);

    for schedule in schedules {
        if !schedule.enabled || schedule.cron.trim().is_empty() {
            continue;
        }
        let Some((runs, reached_end)) = list_xcp_ng_schedule_runs(
            &schedule.cron,
            schedule.timezone.as_deref(),
            now_ms,
            None,
            None,
        ) else {
            continue;
        };
        if runs.is_empty() {
            continue;
        }
        if !reached_end {
            if let Some(&last) = runs.last() {
                window_end = window_end.min(last);
            }
        }
        runs_by_schedule.push(runs);
    }

    let mut merged: BTreeSet<i64> = BTreeSet::new();
    for runs in runs_by_schedule {
        for ts in runs {
            if ts <= window_end {
                merged.insert(ts);
            }
        }
    }

    if merged.len() < 2 {
        return None;
    }

    let sorted: Vec<i64> = merged.into_iter().collect();
    let mut longest_ms: i64 = 0;
    for pair in sorted.windows(2) {
        let gap = pair[1].saturating_sub(pair[0]);
        if gap > longest_ms {
            longest_ms = gap;
        }
    }

    if longest_ms > 0 {
        Some(((longest_ms as f64) / 1000.0).round() as i64)
    } else {
        None
    }
}

/// Grace period past a VM's backup interval (`getXcpNgBackupGraceSeconds`).
pub fn get_backup_grace_seconds(interval_seconds: i64) -> i64 {
    let share = ((interval_seconds as f64) * XCP_NG_BACKUP_GRACE_SHARE).round() as i64;
    XCP_NG_BACKUP_MIN_GRACE_SECONDS.max(share)
}

/// Whether a VM's backup is overdue (`isXcpNgVmBackupOverdue`).
pub fn is_vm_backup_overdue(
    interval_seconds: Option<i64>,
    last_successful_backup_at: Option<DateTime<Utc>>,
    watched_since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let Some(interval) = interval_seconds.filter(|&v| v > 0) else {
        return false;
    };
    let Some(reference) = last_successful_backup_at.or(watched_since) else {
        return false;
    };
    let allowed_ms = interval
        .saturating_add(get_backup_grace_seconds(interval))
        .saturating_mul(1000);
    now.timestamp_millis()
        .saturating_sub(reference.timestamp_millis())
        > allowed_ms
}

/// Where an HA tolerance verdict came from (`XcpNgHaVerdictSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XcpNgHaVerdictSource {
    Plan,
    Hosts,
}

/// HA fault-tolerance verdict (`XcpNgHaVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XcpNgHaVerdict {
    pub can_tolerate_host_failure: Option<bool>,
    pub source: Option<XcpNgHaVerdictSource>,
    pub host_failures_to_tolerate: Option<i64>,
    pub plan_exists_for: Option<i64>,
}

/// Evaluates whether an XCP-ng pool's HA can tolerate a host failure (`getXcpNgHaVerdict`).
pub fn get_ha_verdict(
    ha_enabled: Option<bool>,
    host_failures_to_tolerate: Option<i64>,
    plan_exists_for: Option<i64>,
    overcommitted: Option<bool>,
    hosts_up_and_enabled: usize,
) -> XcpNgHaVerdict {
    let ftt = host_failures_to_tolerate.map(|v| v.max(0));
    let plan = plan_exists_for.map(|v| v.max(0));

    if ha_enabled != Some(true) {
        return XcpNgHaVerdict {
            can_tolerate_host_failure: None,
            source: None,
            host_failures_to_tolerate: ftt,
            plan_exists_for: plan,
        };
    }

    if let (Some(ftt_val), Some(plan_val)) = (ftt, plan) {
        return XcpNgHaVerdict {
            can_tolerate_host_failure: Some(overcommitted != Some(true) && plan_val >= ftt_val),
            source: Some(XcpNgHaVerdictSource::Plan),
            host_failures_to_tolerate: Some(ftt_val),
            plan_exists_for: Some(plan_val),
        };
    }

    XcpNgHaVerdict {
        can_tolerate_host_failure: Some(overcommitted != Some(true) && hosts_up_and_enabled >= 2),
        source: Some(XcpNgHaVerdictSource::Hosts),
        host_failures_to_tolerate: ftt,
        plan_exists_for: plan,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn cron_parsing_schedule_runs_intervals_and_overdue_cover_edge_branches() {
        // Bad cron expressions
        for bad in [
            "1 2 3",
            "*/0 * * * *",
            "*/abc * * * *",
            "*/ * * * *",
            "1-2-3 * * * *",
            "60 * * * *",
            "10-5 * * * *",
            "* * * * 9",
            "a * * * *",
        ] {
            assert!(parse_xcp_ng_cron(bad).is_none(), "expected None for {bad}");
        }
        // Valid cron with dom+dow union, dom-only, step, range-with-step
        let from = DateTime::parse_from_rfc3339("2026-04-01T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let to = from + ChronoDuration::days(15);
        for expr in [
            "0 2 15 * 1",
            "0 2 15 * *",
            "*/30 1-3 * * *",
            "5-25/10 0 * * 0",
        ] {
            assert!(
                parse_xcp_ng_cron(expr).is_some(),
                "expected Some for {expr}"
            );
            let runs = list_xcp_ng_schedule_runs(
                expr,
                Some("UTC"),
                from.timestamp_millis(),
                Some((to - from).num_milliseconds()),
                Some(10),
            );
            assert!(
                runs.as_ref().is_some_and(|(r, _)| !r.is_empty()),
                "expected runs for {expr}"
            );
        }
        // Multi-schedule interval calculation with disabled, bad-cron, and multiple active schedules
        let schedules = vec![
            XcpNgBackupSchedule {
                schedule_id: "off".to_string(),
                cron: "0 * * * *".to_string(),
                timezone: Some("UTC".to_string()),
                enabled: false,
            },
            XcpNgBackupSchedule {
                schedule_id: "bad".to_string(),
                cron: "bad cron".to_string(),
                timezone: Some("UTC".to_string()),
                enabled: true,
            },
            XcpNgBackupSchedule {
                schedule_id: "s1".to_string(),
                cron: "0 */6 * * *".to_string(),
                timezone: Some("UTC".to_string()),
                enabled: true,
            },
            XcpNgBackupSchedule {
                schedule_id: "s2".to_string(),
                cron: "0 */12 * * *".to_string(),
                timezone: Some("UTC".to_string()),
                enabled: true,
            },
        ];
        assert!(get_backup_job_interval_seconds(&schedules, from).is_some());
        assert_eq!(get_backup_job_interval_seconds(&schedules[..2], from), None);
        assert!(!is_vm_backup_overdue(Some(0), Some(from), None, from));
        assert!(!is_vm_backup_overdue(Some(3600), None, None, from));
    }
}
