//! Status page uptime day-bucket and monitor-group merged downtime calculations
//! over PostgreSQL `MonitorStatusTimeline` rows (#14031).
//!
//! Produces Node's exact plain JSON wire formats:
//! - `UptimeDailyAggregateUtil.toJSON` (`uptimeDailyAggregate`)
//! - `MonitorGroupUptimeDailyAggregateUtil.toJSON` (`monitorGroupUptimeDailyAggregate`)
//! - `MonitorGroupMergedDowntimeUtil.toJSON` (`monitorGroupMergedDowntime`)

use crate::pg_store::failed;
use crate::state::StoreResult;
use chrono::{DateTime, Utc};
use ou_domain_core::monitor_uptime::{
    days_json, read_status_periods, totals, uptime_of_group, uptime_of_monitor, Span, StatusPeriod,
    Uptime,
};
use ou_model_hooks::service_hours::{CountedTime, ServiceHours};
use ou_tz::Tz;
use ou_workers::uptime_precision::UptimePrecision;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Default IANA timezone name when none is given or a requested one is unknown.
pub const DEFAULT_UPTIME_TIMEZONE: &str = "UTC";

/// Output of [`compute_uptime_history`]: the three uptime JSON objects added to
/// Node's status-page overview payload.
#[derive(Debug, Clone)]
pub struct UptimeHistoryJson {
    /// `uptimeDailyAggregate` (`UptimeDailyAggregateUtil.toJSON`).
    pub uptime_daily_aggregate: Value,
    /// `monitorGroupUptimeDailyAggregate` (`MonitorGroupUptimeDailyAggregateUtil.toJSON`).
    pub monitor_group_uptime_daily_aggregate: Value,
    /// `monitorGroupMergedDowntime` (`MonitorGroupMergedDowntimeUtil.toJSON`).
    pub monitor_group_merged_downtime: Value,
}

/// Resolves a visitor timezone string into an `ou_tz::Tz` and its canonical name,
/// falling back to `UTC` if empty or unrecognized (matching `StatusPageUptimeTimezone.resolve`).
pub fn resolve_timezone(requested: Option<&str>) -> (Tz, String) {
    let trimmed = requested.map(str::trim).unwrap_or_default();
    if trimmed.is_empty() {
        return (ou_tz::UTC, DEFAULT_UPTIME_TIMEZONE.to_string());
    }
    match trimmed.parse::<Tz>() {
        Ok(tz) => (tz, tz.name().to_string()),
        Err(_) => (ou_tz::UTC, DEFAULT_UPTIME_TIMEZONE.to_string()),
    }
}

/// The periods of each monitor, in the order they began.
fn periods_by_monitor(periods: &[StatusPeriod]) -> HashMap<Uuid, Vec<&StatusPeriod>> {
    let mut by_monitor: HashMap<Uuid, Vec<&StatusPeriod>> = HashMap::new();
    for period in periods {
        by_monitor
            .entry(period.monitor_id)
            .or_default()
            .push(period);
    }
    by_monitor
}

/// The periods of all `members` of a monitor group, in the order they began.
fn periods_of_group<'a>(
    by_monitor: &HashMap<Uuid, Vec<&'a StatusPeriod>>,
    members: &[Uuid],
) -> Vec<&'a StatusPeriod> {
    let members: HashSet<&Uuid> = members.iter().collect();
    let of_members = members.into_iter().filter_map(|id| by_monitor.get(id));
    let mut periods: Vec<&StatusPeriod> = of_members.flatten().copied().collect();
    periods.sort_by_key(|period| period.span.starts_at);
    periods
}

/// How long a monitor, or the monitors of a group together, were recorded in a range, and how much
/// of that they were down.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UptimeTotals {
    /// The seconds something was recorded: not the time before a monitor's first check, nor the time
    /// its monitoring was off.
    pub covered_seconds: f64,
    /// The seconds of those in one of the page's downtime statuses.
    pub downtime_seconds: f64,
}

impl UptimeTotals {
    fn of(uptime: &[Uptime], downtime_status_ids: &HashSet<Uuid>) -> Self {
        let (covered_seconds, downtime_seconds) = totals(uptime, downtime_status_ids);
        Self {
            covered_seconds,
            downtime_seconds,
        }
    }

    /// `UptimeUtil.calculateUptimePercentOfCoveredSeconds`: the uptime in percent, rounded down to
    /// `precision`; none when nothing was recorded.
    pub fn percent(&self, precision: &str) -> Option<f64> {
        (self.covered_seconds > 0.0).then(|| {
            let up = (self.covered_seconds - self.downtime_seconds) / self.covered_seconds * 100.0;
            round_down_to_precision(up.clamp(0.0, 100.0), precision)
        })
    }
}

/// `UptimeUtil.roundToPrecision`: a percentage rounded down to the decimals an `UptimePrecision`
/// names, so 99.96% is never shown as 100%. One that is none is one decimal, as pages show it.
pub fn round_down_to_precision(percent: f64, precision: &str) -> f64 {
    let chosen = UptimePrecision::from_stored(Some(precision));
    chosen
        .unwrap_or(UptimePrecision::OneDecimal)
        .round_down(percent)
}

/// The uptime of monitors and of monitor groups over a range.
#[derive(Debug, Clone, Default)]
pub struct RangeUptime {
    /// Of each monitor asked for (`UptimeDailyAggregateUtil.getTotals` of its days).
    pub monitors: HashMap<Uuid, UptimeTotals>,
    /// Of each group asked for (`getMergedDowntimeSeconds`): down while one of its monitors is.
    pub monitor_groups: HashMap<Uuid, UptimeTotals>,
}

/// Measures `monitor_ids`, and each group of `monitor_groups` as one, over the page's
/// `service_hours` from `start` to `end`, or to `now` when `end` lies ahead: time that has not
/// come is neither up nor down.
pub async fn measure_range(
    pool: &PgPool,
    monitor_ids: &[Uuid],
    monitor_groups: &[(Uuid, Vec<Uuid>)],
    downtime_status_ids: &HashSet<Uuid>,
    service_hours: Option<&ServiceHours>,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    now: DateTime<Utc>,
) -> StoreResult<RangeUptime> {
    let range = Span {
        starts_at: start,
        ends_at: end.min(now),
    };
    let members = monitor_groups.iter().flat_map(|(_, members)| members);
    let monitors: HashSet<Uuid> = monitor_ids.iter().chain(members).copied().collect();
    if monitors.is_empty() || range.ends_at <= range.starts_at {
        return Ok(RangeUptime::default());
    }
    let monitors: Vec<Uuid> = monitors.into_iter().collect();
    let periods = read_status_periods(pool, &monitors, range)
        .await
        .map_err(failed)?;
    let by_monitor = periods_by_monitor(&periods);
    let counted = CountedTime::in_period(service_hours, (range.starts_at, range.ends_at));
    // A group is down while one of its monitors is: what counts as downtime is the worst.
    let statuses: HashSet<Uuid> = periods.iter().map(|period| period.status_id).collect();
    let mut worst_last: Vec<Uuid> = statuses.into_iter().collect();
    worst_last.sort_by_key(|status| downtime_status_ids.contains(status));

    let monitors = monitor_ids.iter().map(|id| {
        let periods = by_monitor.get(id).into_iter().flatten().copied();
        let uptime = uptime_of_monitor(periods, &[range], &counted);
        (*id, UptimeTotals::of(&uptime, downtime_status_ids))
    });
    let monitor_groups = monitor_groups.iter().map(|(group_id, members)| {
        let periods = periods_of_group(&by_monitor, members);
        let uptime = uptime_of_group(periods, &[range], &worst_last, &counted);
        (*group_id, UptimeTotals::of(&uptime, downtime_status_ids))
    });
    Ok(RangeUptime {
        monitors: monitors.collect(),
        monitor_groups: monitor_groups.collect(),
    })
}

/// Parameters for computing status-page daily uptime aggregates from PostgreSQL timelines.
#[derive(Debug, Clone, Copy)]
pub struct UptimeHistoryQuery<'a> {
    /// Monitor UUIDs whose daily uptime histories should be computed.
    pub monitor_ids: &'a [Uuid],
    /// `(group_id, member_monitor_ids)` pairs for monitor group uptime aggregates.
    pub monitor_groups: &'a [(Uuid, Vec<Uuid>)],
    /// Monitor group IDs whose member downtimes should be merged.
    pub merged_downtime_group_ids: &'a HashSet<Uuid>,
    /// Monitor status UUIDs ordered from lowest to highest severity.
    pub ranked_status_ids: &'a [Uuid],
    /// Monitor status UUIDs considered downtime.
    pub downtime_status_ids: &'a HashSet<Uuid>,
    /// The hours the page is measured over; `None` around the clock.
    pub service_hours: Option<&'a ServiceHours>,
    /// Inclusive window start.
    pub start: DateTime<Utc>,
    /// Exclusive window end.
    pub end: DateTime<Utc>,
    /// Optional IANA timezone requested by the viewer.
    pub requested_timezone: Option<&'a str>,
}

/// Computes `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, and
/// `monitorGroupMergedDowntime` directly from PostgreSQL `MonitorStatusTimeline` rows.
pub async fn compute_uptime_history(
    pool: &PgPool,
    query: &UptimeHistoryQuery<'_>,
) -> StoreResult<UptimeHistoryJson> {
    let &UptimeHistoryQuery {
        monitor_ids,
        monitor_groups,
        merged_downtime_group_ids,
        ranked_status_ids,
        downtime_status_ids,
        service_hours,
        start,
        end,
        requested_timezone,
    } = query;
    let (tz, tz_name) = resolve_timezone(requested_timezone);
    let history = Span {
        starts_at: start,
        ends_at: end,
    };
    let days = history.days(tz);
    let counted = CountedTime::in_period(service_hours, (start, end));

    let members = monitor_groups.iter().flat_map(|(_, members)| members);
    let monitors: HashSet<Uuid> = monitor_ids.iter().chain(members).copied().collect();
    let periods = if monitors.is_empty() || days.is_empty() {
        Vec::new()
    } else {
        let monitors: Vec<Uuid> = monitors.into_iter().collect();
        read_status_periods(pool, &monitors, history)
            .await
            .map_err(failed)?
    };
    let by_monitor = periods_by_monitor(&periods);

    // 1. Each monitor's days (`uptimeDailyAggregate`).
    let monitors: Vec<Value> = monitor_ids
        .iter()
        .map(|id| {
            let periods = by_monitor.get(id).into_iter().flatten().copied();
            let uptime = uptime_of_monitor(periods, &days, &counted);
            json!({ "monitorId": id.to_string(), "buckets": days_json(&uptime) })
        })
        .collect();
    let uptime_daily_aggregate = json!({
        "monitors": monitors,
        "isComplete": true,
        "completeFrom": Value::Null,
        "timezone": tz_name,
    });

    // 2. Each group's days, and how long it was down.
    let mut groups = Vec::with_capacity(monitor_groups.len());
    let mut merged_downtime = Map::new();
    for (group_id, members) in monitor_groups {
        let periods = periods_of_group(&by_monitor, members);
        let uptime = uptime_of_group(periods, &days, ranked_status_ids, &counted);
        groups.push(json!({
            "monitorGroupId": group_id.to_string(),
            "buckets": days_json(&uptime),
        }));
        if merged_downtime_group_ids.contains(group_id) {
            let (covered, down) = totals(&uptime, downtime_status_ids);
            merged_downtime.insert(
                group_id.to_string(),
                json!({ "coveredSeconds": covered, "downtimeSeconds": down }),
            );
        }
    }
    let monitor_group_uptime_daily_aggregate = json!({
        "monitorGroups": groups,
        "timezone": tz_name,
    });

    Ok(UptimeHistoryJson {
        uptime_daily_aggregate,
        monitor_group_uptime_daily_aggregate,
        monitor_group_merged_downtime: Value::Object(merged_downtime),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 320 seconds down in ten days are 99.96296 %: never rounded up to 100 %, and as many decimals
    /// as the precision a page is saved with names (#17035).
    #[test]
    fn uptime_is_rounded_down_to_the_precision_a_page_is_saved_with() {
        let ten_days = UptimeTotals {
            covered_seconds: 864_000.0,
            downtime_seconds: 320.0,
        };
        for (precision, percent) in [
            ("99% (No Decimal)", 99.0),
            ("99.9% (One Decimal)", 99.9),
            ("99.99% (Two Decimal)", 99.96),
            ("99.999% (Three Decimal)", 99.962),
            ("", 99.9),
        ] {
            assert_eq!(ten_days.percent(precision), Some(percent), "{precision}");
        }
        assert_eq!(UptimeTotals::default().percent(""), None);
        let more_down_than_covered = UptimeTotals {
            covered_seconds: 10.0,
            downtime_seconds: 12.0,
        };
        assert_eq!(more_down_than_covered.percent(""), Some(0.0));
    }

    #[test]
    fn a_zone_the_database_does_not_know_reads_as_utc() {
        for requested in [None, Some(""), Some("  "), Some("Mars/Olympus_Mons")] {
            let (tz, name) = resolve_timezone(requested);
            assert_eq!((tz, name.as_str()), (ou_tz::UTC, DEFAULT_UPTIME_TIMEZONE));
        }
        let (tz, name) = resolve_timezone(Some(" America/Vancouver "));
        assert_eq!(
            (tz.name(), name.as_str()),
            ("America/Vancouver", "America/Vancouver")
        );
    }
}
