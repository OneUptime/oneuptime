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
};
use ou_tz::Tz;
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
    let mut by_monitor: HashMap<Uuid, Vec<&StatusPeriod>> = HashMap::new();
    for period in &periods {
        by_monitor
            .entry(period.monitor_id)
            .or_default()
            .push(period);
    }

    // 1. Each monitor's days (`uptimeDailyAggregate`).
    let monitors: Vec<Value> = monitor_ids
        .iter()
        .map(|id| {
            let periods = by_monitor.get(id).into_iter().flatten().copied();
            let uptime = uptime_of_monitor(periods, &days);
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
        let members = members.iter().filter_map(|id| by_monitor.get(id));
        let mut periods: Vec<&StatusPeriod> = members.flatten().copied().collect();
        periods.sort_by_key(|period| period.span.starts_at);
        let uptime = uptime_of_group(periods, &days, ranked_status_ids);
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
