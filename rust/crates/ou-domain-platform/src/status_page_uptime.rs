//! Status page uptime day-bucket and monitor-group merged downtime calculations
//! over PostgreSQL `MonitorStatusTimeline` rows (#14031).
//!
//! Produces Node's exact plain JSON wire formats:
//! - `UptimeDailyAggregateUtil.toJSON` (`uptimeDailyAggregate`)
//! - `MonitorGroupUptimeDailyAggregateUtil.toJSON` (`monitorGroupUptimeDailyAggregate`)
//! - `MonitorGroupMergedDowntimeUtil.toJSON` (`monitorGroupMergedDowntime`)

use crate::pg_store::failed;
use crate::state::StoreResult;
use chrono::{DateTime, Datelike, Duration, NaiveDate, SecondsFormat, TimeZone, Utc};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Default IANA timezone name when none is given or a requested one is unknown.
pub const DEFAULT_UPTIME_TIMEZONE: &str = "UTC";

#[derive(Debug, Clone)]
struct TimelineSpan {
    status_id: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    is_monitoring_off: bool,
    paused_by: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct DayBucketBounds {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    day_seconds: f64,
}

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

/// Splits `[start, end]` into calendar-day buckets in `tz`, preserving exact
/// wall-clock `daySeconds` across clipped boundary days and DST transitions.
fn build_day_buckets(start: DateTime<Utc>, end: DateTime<Utc>, tz: Tz) -> Vec<DayBucketBounds> {
    if end <= start {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = start;
    // Guard against pathological ranges (> 120 days).
    for _ in 0..120 {
        if cursor >= end {
            break;
        }
        let local = cursor.with_timezone(&tz);
        let next_date = local
            .date_naive()
            .succ_opt()
            .unwrap_or_else(|| NaiveDate::from_ymd_opt(local.year() + 1, 1, 1).unwrap_or_default());
        let next_midnight_utc = next_date
            .and_hms_opt(0, 0, 0)
            .and_then(|naive| tz.from_local_datetime(&naive).earliest())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|| cursor + Duration::days(1));
        let bucket_end = if next_midnight_utc <= cursor {
            (cursor + Duration::days(1)).min(end)
        } else {
            next_midnight_utc.min(end)
        };
        let day_seconds = ((bucket_end - cursor).num_milliseconds() as f64) / 1000.0;
        out.push(DayBucketBounds {
            start: cursor,
            end: bucket_end,
            day_seconds: day_seconds.max(0.0),
        });
        cursor = bucket_end;
    }
    out
}

fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn merge_paused_by(existing: Option<String>, next: Option<&str>) -> Option<String> {
    let Some(incoming) = next.map(str::trim).filter(|s| !s.is_empty()) else {
        return existing;
    };
    match existing.as_deref() {
        None => Some(incoming.to_string()),
        Some(prev) if prev == incoming => existing,
        Some(_) => Some("IncidentAndScheduledMaintenance".to_string()),
    }
}

fn bucket_to_json(
    bounds: DayBucketBounds,
    covered_seconds: f64,
    status_durations: &BTreeMap<String, f64>,
    monitoring_off_seconds: f64,
    paused_seconds: f64,
    paused_by: Option<&str>,
) -> Value {
    let mut durations: Vec<Value> = status_durations
        .iter()
        .filter(|(_, secs)| **secs > 0.0)
        .map(|(status_id, secs)| {
            json!({
                "monitorStatusId": status_id,
                "seconds": round_secs(*secs),
            })
        })
        .collect();
    durations.sort_by(|a, b| {
        a.get("monitorStatusId")
            .and_then(Value::as_str)
            .cmp(&b.get("monitorStatusId").and_then(Value::as_str))
    });
    let mut obj = Map::new();
    obj.insert("bucketStart".to_string(), json!(iso_millis(bounds.start)));
    obj.insert("bucketEnd".to_string(), json!(iso_millis(bounds.end)));
    obj.insert(
        "daySeconds".to_string(),
        json!(round_secs(bounds.day_seconds)),
    );
    obj.insert(
        "coveredSeconds".to_string(),
        json!(round_secs(covered_seconds)),
    );
    obj.insert("statusDurations".to_string(), Value::Array(durations));
    if monitoring_off_seconds > 0.0 {
        obj.insert(
            "monitoringOffSeconds".to_string(),
            json!(round_secs(monitoring_off_seconds)),
        );
    }
    if paused_seconds > 0.0 {
        if let Some(reason) = paused_by {
            obj.insert(
                "pausedSeconds".to_string(),
                json!(round_secs(paused_seconds)),
            );
            obj.insert("pausedBy".to_string(), json!(reason));
        }
    }
    Value::Object(obj)
}

fn round_secs(secs: f64) -> f64 {
    (secs * 1000.0).round() / 1000.0
}

async fn fetch_monitor_timeline_spans(
    pool: &PgPool,
    all_monitors: &[Uuid],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> StoreResult<HashMap<Uuid, Vec<TimelineSpan>>> {
    let mut spans_by_monitor: HashMap<Uuid, Vec<TimelineSpan>> = HashMap::new();
    // Matches Node's `MonitorStatusTimelineService.getTimelineSourceCtes`:
    // 1. Clamps starting operational periods to `Monitor.firstMeasuredAt` once
    //    `BackfillMonitorFirstMeasuredAtForUptimeHistory` has run (leaving Manual monitors
    //    and monitoring-off spans untouched).
    // 2. Ends open `endsAt IS NULL` rows where the next timeline row for the same monitor
    //    begins (`LEAD(...)`), preventing overlapping rows from being double-counted.
    let rows = sqlx::query(
        r#"WITH measured AS (
             SELECT m."_id" AS monitor_id,
                    CASE
                      WHEN m."monitorType" IS NULL
                        OR m."monitorType" = 'Manual'
                        OR NOT EXISTS (
                          SELECT 1
                          FROM "DataMigrations" dm
                          WHERE dm."name" = 'BackfillMonitorFirstMeasuredAtForUptimeHistory'
                            AND dm."executed" = true
                            AND dm."deletedAt" IS NULL
                        )
                        THEN '-infinity'::timestamptz
                      ELSE COALESCE(m."firstMeasuredAt", 'infinity'::timestamptz)
                    END AS measured_from
             FROM "Monitor" m
             WHERE m."_id" = ANY($1)
           ),
           src AS (
             SELECT t."monitorId" AS "monitorId",
                    t."monitorStatusId" AS "monitorStatusId",
                    GREATEST(
                      COALESCE(t."startsAt", t."createdAt"),
                      $3,
                      CASE
                        WHEN COALESCE(t."isMonitoringOff", false)
                          OR COALESCE(t."startsAt", t."createdAt")
                             >= COALESCE(mf.measured_from, '-infinity'::timestamptz)
                          THEN '-infinity'::timestamptz
                        WHEN EXISTS (
                          SELECT 1
                          FROM "MonitorStatus" ms
                          WHERE ms."_id" = t."monitorStatusId"
                            AND ms."isOperationalState" IS TRUE
                            AND ms."isOfflineState" IS NOT TRUE
                        ) THEN mf.measured_from
                        ELSE '-infinity'::timestamptz
                      END
                    ) AS "clampedStart",
                    LEAST(
                      COALESCE(
                        t."endsAt",
                        LEAD(COALESCE(t."startsAt", t."createdAt")) OVER (
                          PARTITION BY t."monitorId"
                          ORDER BY COALESCE(t."startsAt", t."createdAt") ASC,
                                   t."endsAt" ASC NULLS LAST,
                                   t."_id" ASC
                        ),
                        $2
                      ),
                      $2
                    ) AS "clampedEnd",
                    COALESCE(t."isMonitoringOff", false) AS "isMonitoringOff",
                    t."pausedBy" AS "pausedBy"
             FROM "MonitorStatusTimeline" t
             LEFT JOIN measured mf ON mf.monitor_id = t."monitorId"
             WHERE t."deletedAt" IS NULL
               AND t."monitorId" = ANY($1)
               AND COALESCE(t."startsAt", t."createdAt") < $2
               AND (t."endsAt" IS NULL OR t."endsAt" > $3)
           )
           SELECT "monitorId",
                  "monitorStatusId",
                  "clampedStart",
                  "clampedEnd",
                  "isMonitoringOff",
                  "pausedBy"
           FROM src
           WHERE "clampedEnd" > "clampedStart"
           ORDER BY "monitorId" ASC, "clampedStart" ASC"#,
    )
    .bind(all_monitors)
    .bind(end)
    .bind(start)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    for row in rows {
        let monitor_id: Uuid = row.try_get("monitorId").map_err(failed)?;
        let status_id: Uuid = row.try_get("monitorStatusId").map_err(failed)?;
        let clamped_start: DateTime<Utc> = row.try_get("clampedStart").map_err(failed)?;
        let clamped_end: DateTime<Utc> = row.try_get("clampedEnd").map_err(failed)?;
        let is_monitoring_off: bool = row.try_get("isMonitoringOff").map_err(failed)?;
        let paused_by: Option<String> = row.try_get("pausedBy").map_err(failed)?;

        if clamped_end <= clamped_start {
            continue;
        }
        spans_by_monitor
            .entry(monitor_id)
            .or_default()
            .push(TimelineSpan {
                status_id,
                starts_at: clamped_start,
                ends_at: clamped_end,
                is_monitoring_off,
                paused_by,
            });
    }
    Ok(spans_by_monitor)
}

fn build_monitor_daily_buckets(
    monitor_ids: &[Uuid],
    spans_by_monitor: &HashMap<Uuid, Vec<TimelineSpan>>,
    buckets: &[DayBucketBounds],
) -> Vec<Value> {
    let mut monitors_json = Vec::with_capacity(monitor_ids.len());
    for monitor_id in monitor_ids {
        let spans = spans_by_monitor
            .get(monitor_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut monitor_buckets = Vec::with_capacity(buckets.len());
        for bounds in buckets {
            let mut covered = 0.0_f64;
            let mut off_secs = 0.0_f64;
            let mut paused_secs = 0.0_f64;
            let mut paused_by: Option<String> = None;
            let mut durations: BTreeMap<String, f64> = BTreeMap::new();

            for span in spans {
                let seg_start = span.starts_at.max(bounds.start);
                let seg_end = span.ends_at.min(bounds.end);
                if seg_end <= seg_start {
                    continue;
                }
                let secs = ((seg_end - seg_start).num_milliseconds() as f64) / 1000.0;
                if span.is_monitoring_off {
                    off_secs += secs;
                    if let Some(ref pb) = span.paused_by {
                        paused_secs += secs;
                        paused_by = merge_paused_by(paused_by, Some(pb.as_str()));
                    }
                } else {
                    covered += secs;
                    *durations.entry(span.status_id.to_string()).or_insert(0.0) += secs;
                }
            }
            monitor_buckets.push(bucket_to_json(
                *bounds,
                covered,
                &durations,
                off_secs,
                paused_secs,
                paused_by.as_deref(),
            ));
        }
        monitors_json.push(json!({
            "monitorId": monitor_id.to_string(),
            "buckets": monitor_buckets,
        }));
    }
    monitors_json
}

fn build_group_uptime_buckets(
    monitor_groups: &[(Uuid, Vec<Uuid>)],
    merged_downtime_group_ids: &HashSet<Uuid>,
    spans_by_monitor: &HashMap<Uuid, Vec<TimelineSpan>>,
    buckets: &[DayBucketBounds],
    rank_by_status: &HashMap<Uuid, usize>,
    downtime_status_ids: &HashSet<Uuid>,
) -> (Vec<Value>, Map<String, Value>) {
    let mut groups_json = Vec::with_capacity(monitor_groups.len());
    let mut merged_downtime_map = Map::new();

    for (group_id, member_ids) in monitor_groups {
        let mut group_spans: Vec<&TimelineSpan> = Vec::new();
        for mid in member_ids {
            if let Some(list) = spans_by_monitor.get(mid) {
                group_spans.extend(list.iter());
            }
        }

        let mut total_covered = 0.0_f64;
        let mut total_downtime = 0.0_f64;
        let mut group_buckets = Vec::with_capacity(buckets.len());

        for bounds in buckets {
            let mut cuts: Vec<DateTime<Utc>> = vec![bounds.start, bounds.end];
            let mut active_in_bucket: Vec<&TimelineSpan> = Vec::new();
            for span in &group_spans {
                let seg_start = span.starts_at.max(bounds.start);
                let seg_end = span.ends_at.min(bounds.end);
                if seg_end > seg_start {
                    cuts.push(seg_start);
                    cuts.push(seg_end);
                    active_in_bucket.push(*span);
                }
            }
            cuts.sort();
            cuts.dedup();

            let mut covered = 0.0_f64;
            let mut off_secs = 0.0_f64;
            let mut paused_secs = 0.0_f64;
            let mut paused_by: Option<String> = None;
            let mut durations: BTreeMap<String, f64> = BTreeMap::new();

            for window in cuts.windows(2) {
                let t0 = window[0];
                let t1 = window[1];
                if t1 <= t0 {
                    continue;
                }
                let secs = ((t1 - t0).num_milliseconds() as f64) / 1000.0;
                let mut worst_status: Option<(usize, Uuid)> = None;
                let mut any_off = false;
                let mut seg_paused_by: Option<String> = None;

                for span in &active_in_bucket {
                    if span.starts_at <= t0 && span.ends_at >= t1 {
                        if span.is_monitoring_off {
                            any_off = true;
                            if let Some(ref pb) = span.paused_by {
                                seg_paused_by = merge_paused_by(seg_paused_by, Some(pb.as_str()));
                            }
                        } else {
                            let rank = rank_by_status.get(&span.status_id).copied().unwrap_or(0);
                            if worst_status.is_none_or(|(best, _)| rank >= best) {
                                worst_status = Some((rank, span.status_id));
                            }
                        }
                    }
                }

                if let Some((_, status_id)) = worst_status {
                    covered += secs;
                    total_covered += secs;
                    if downtime_status_ids.contains(&status_id) {
                        total_downtime += secs;
                    }
                    *durations.entry(status_id.to_string()).or_insert(0.0) += secs;
                } else if any_off {
                    off_secs += secs;
                    if let Some(ref pb) = seg_paused_by {
                        paused_secs += secs;
                        paused_by = merge_paused_by(paused_by, Some(pb.as_str()));
                    }
                }
            }

            group_buckets.push(bucket_to_json(
                *bounds,
                covered,
                &durations,
                off_secs,
                paused_secs,
                paused_by.as_deref(),
            ));
        }

        groups_json.push(json!({
            "monitorGroupId": group_id.to_string(),
            "buckets": group_buckets,
        }));

        if merged_downtime_group_ids.contains(group_id) {
            merged_downtime_map.insert(
                group_id.to_string(),
                json!({
                    "coveredSeconds": round_secs(total_covered),
                    "downtimeSeconds": round_secs(total_downtime),
                }),
            );
        }
    }

    (groups_json, merged_downtime_map)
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
    /// `UptimeUtil.calculateUptimePercentOfCoveredSeconds`: the uptime in percent, rounded down to
    /// `precision`; none when nothing was recorded.
    pub fn percent(&self, precision: &str) -> Option<f64> {
        (self.covered_seconds > 0.0).then(|| {
            let up = (self.covered_seconds - self.downtime_seconds) / self.covered_seconds * 100.0;
            round_down_to_precision(up.clamp(0.0, 100.0), precision)
        })
    }
}

/// The seconds of `span` after `until`, which moves on to its end.
fn seconds_past(span: &TimelineSpan, until: &mut DateTime<Utc>) -> f64 {
    let from = span.starts_at.max(*until);
    *until = span.ends_at.max(*until);
    seconds_between(from, span.ends_at)
}

/// The seconds from `from` to `to`, none when `to` is no later.
fn seconds_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    (to - from).as_seconds_f64().max(0.0)
}

/// `UptimeUtil.roundToPrecision`: a percentage rounded down to the decimals an `UptimePrecision`
/// names, so 99.96% is never shown as 100%. One that is none is one decimal, as pages show it.
pub fn round_down_to_precision(percent: f64, precision: &str) -> f64 {
    let factor = match precision {
        "99% (No Decimal)" => 1.0,
        "99.99% (Two Decimal)" => 100.0,
        "99.999% (Three Decimal)" => 1000.0,
        _ => 10.0,
    };
    (percent * factor).floor() / factor
}

/// The uptime of monitors and of monitor groups over a range.
#[derive(Debug, Clone, Default)]
pub struct RangeUptime {
    /// Of each monitor asked for (`UptimeDailyAggregateUtil.getTotals` of its days).
    pub monitors: HashMap<Uuid, UptimeTotals>,
    /// Of each group asked for (`getMergedDowntimeSeconds`): down while one of its monitors is.
    pub monitor_groups: HashMap<Uuid, UptimeTotals>,
}

/// Measures `monitor_ids`, and each group of `monitor_groups` as one, from `start` to `end`, or to
/// `now` when `end` lies ahead: time that has not come is neither up nor down.
pub async fn measure_range(
    pool: &PgPool,
    monitor_ids: &[Uuid],
    monitor_groups: &[(Uuid, Vec<Uuid>)],
    downtime_status_ids: &HashSet<Uuid>,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    now: DateTime<Utc>,
) -> StoreResult<RangeUptime> {
    let end = end.min(now);
    let asked: HashSet<Uuid> = monitor_ids
        .iter()
        .chain(monitor_groups.iter().flat_map(|(_, members)| members))
        .copied()
        .collect();
    if asked.is_empty() || end <= start {
        return Ok(RangeUptime::default());
    }
    let asked: Vec<Uuid> = asked.into_iter().collect();
    let spans_by_monitor = fetch_monitor_timeline_spans(pool, &asked, start, end).await?;
    let spans_of = |monitor_id: &Uuid| {
        spans_by_monitor
            .get(monitor_id)
            .into_iter()
            .flatten()
            .filter(|span| !span.is_monitoring_off)
    };
    let monitors = monitor_ids
        .iter()
        .map(|monitor_id| {
            let mut totals = UptimeTotals::default();
            for span in spans_of(monitor_id) {
                let seconds = seconds_between(span.starts_at, span.ends_at);
                totals.covered_seconds += seconds;
                if downtime_status_ids.contains(&span.status_id) {
                    totals.downtime_seconds += seconds;
                }
            }
            (*monitor_id, totals)
        })
        .collect();
    let monitor_groups = monitor_groups
        .iter()
        .map(|(group_id, members)| {
            let members: HashSet<&Uuid> = members.iter().collect();
            let mut spans: Vec<&TimelineSpan> = members.into_iter().flat_map(spans_of).collect();
            spans.sort_by_key(|span| (span.starts_at, span.ends_at));
            let (mut covered_until, mut down_until) = (start, start);
            let mut totals = UptimeTotals::default();
            for span in spans {
                totals.covered_seconds += seconds_past(span, &mut covered_until);
                if downtime_status_ids.contains(&span.status_id) {
                    totals.downtime_seconds += seconds_past(span, &mut down_until);
                }
            }
            (*group_id, totals)
        })
        .collect();
    Ok(RangeUptime {
        monitors,
        monitor_groups,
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
    let buckets = build_day_buckets(start, end, tz);

    let mut all_monitors: Vec<Uuid> = Vec::new();
    let mut seen_monitors: HashSet<Uuid> = HashSet::new();
    for mid in monitor_ids {
        if seen_monitors.insert(*mid) {
            all_monitors.push(*mid);
        }
    }
    for (_, members) in monitor_groups {
        for mid in members {
            if seen_monitors.insert(*mid) {
                all_monitors.push(*mid);
            }
        }
    }

    let spans_by_monitor = if !all_monitors.is_empty() && !buckets.is_empty() {
        fetch_monitor_timeline_spans(pool, &all_monitors, start, end).await?
    } else {
        HashMap::new()
    };

    // 1. Per-monitor daily buckets (`uptimeDailyAggregate`).
    let monitors_json = build_monitor_daily_buckets(monitor_ids, &spans_by_monitor, &buckets);

    let uptime_daily_aggregate = json!({
        "monitors": monitors_json,
        "isComplete": true,
        "completeFrom": Value::Null,
        "timezone": tz_name,
    });

    // Rank map: higher rank = worse status (downtime statuses ranked highest).
    let rank_by_status: HashMap<Uuid, usize> = ranked_status_ids
        .iter()
        .enumerate()
        .map(|(idx, id)| (*id, idx))
        .collect();

    // 2. Per-monitor-group sweep-line daily buckets & merged downtime.
    let (groups_json, merged_downtime_map) = build_group_uptime_buckets(
        monitor_groups,
        merged_downtime_group_ids,
        &spans_by_monitor,
        &buckets,
        &rank_by_status,
        downtime_status_ids,
    );

    let monitor_group_uptime_daily_aggregate = json!({
        "monitorGroups": groups_json,
        "timezone": tz_name,
    });

    Ok(UptimeHistoryJson {
        uptime_daily_aggregate,
        monitor_group_uptime_daily_aggregate,
        monitor_group_merged_downtime: Value::Object(merged_downtime_map),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    /// The days of `[start, end)` a status page read in `zone` shows, as
    /// `(bucketStart, bucketEnd, daySeconds)`.
    fn days(
        start: &str,
        end: &str,
        zone: &str,
    ) -> Result<Vec<(String, String, f64)>, chrono::ParseError> {
        let (tz, name) = resolve_timezone(Some(zone));
        assert_eq!(name, zone);
        Ok(build_day_buckets(at(start)?, at(end)?, tz)
            .into_iter()
            .map(|day| (iso_millis(day.start), iso_millis(day.end), day.day_seconds))
            .collect())
    }

    fn day(start: &str, end: &str, seconds: f64) -> (String, String, f64) {
        (start.to_string(), end.to_string(), seconds)
    }

    /// British Columbia is on UTC-7 all year from 2026-11-01 (tzdata 2026b; #9999, #14528): a
    /// status page read there starts each day at 07:00 UTC, its midnight, and 2026-11-01 is
    /// 24 hours long. With the 2025b data the server had, that day was 25 hours and the days
    /// after it started at 08:00 UTC, as Los Angeles's still do.
    #[test]
    fn a_day_in_british_columbia_starts_at_midnight_utc_minus_7_after_2026_11_01() -> TestResult {
        for zone in ["America/Vancouver", "Canada/Pacific"] {
            assert_eq!(
                days("2026-10-31T07:00:00Z", "2026-11-03T07:00:00Z", zone)?,
                vec![
                    day(
                        "2026-10-31T07:00:00.000Z",
                        "2026-11-01T07:00:00.000Z",
                        86_400.0
                    ),
                    day(
                        "2026-11-01T07:00:00.000Z",
                        "2026-11-02T07:00:00.000Z",
                        86_400.0
                    ),
                    day(
                        "2026-11-02T07:00:00.000Z",
                        "2026-11-03T07:00:00.000Z",
                        86_400.0
                    ),
                ],
                "{zone}"
            );
            assert_eq!(
                days("2027-01-15T07:00:00Z", "2027-01-16T07:00:00Z", zone)?,
                vec![day(
                    "2027-01-15T07:00:00.000Z",
                    "2027-01-16T07:00:00.000Z",
                    86_400.0
                )],
                "{zone}"
            );
        }
        assert_eq!(
            days(
                "2026-10-31T07:00:00Z",
                "2026-11-03T08:00:00Z",
                "America/Los_Angeles"
            )?,
            vec![
                day(
                    "2026-10-31T07:00:00.000Z",
                    "2026-11-01T07:00:00.000Z",
                    86_400.0
                ),
                day(
                    "2026-11-01T07:00:00.000Z",
                    "2026-11-02T08:00:00.000Z",
                    90_000.0
                ),
                day(
                    "2026-11-02T08:00:00.000Z",
                    "2026-11-03T08:00:00.000Z",
                    86_400.0
                ),
            ]
        );
        Ok(())
    }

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
