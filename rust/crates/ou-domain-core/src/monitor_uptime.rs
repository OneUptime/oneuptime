//! How long a monitor, or a monitor group, was in each status, day by day: what the uptime graphs
//! of the Dashboard and the bars of a status page are drawn from (Node's
//! `MonitorStatusTimelineService`, `getDailyUptimeAggregate` and
//! `getMonitorGroupDailyUptimeAggregate`).
//!
//! Only time in which something checked the monitor counts. Left out are the time its monitoring
//! was off or paused, and the time before its first check, in which it is in the status every
//! monitor is made with. A status page with service hours counts what lies in them alone
//! ([`CountedTime`]).

use crate::state::MonitorStatusRecord;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use futures::TryStreamExt;
use ou_admin::health_history::{history_window, start_of_day};
use ou_model_hooks::service_hours::CountedTime;
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The days the page of a monitor, and of a monitor group, shows (Node's
/// `MONITOR_UPTIME_HISTORY_DAYS`).
const HISTORY_DAYS: i64 = 90;

/// The most days a span is cut into, a century (Node's `UptimeDayGrid.MAX_DAYS`).
const MAX_DAYS: usize = 36_525;

/// A stretch of time: a day of somebody's calendar, or the days a page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Its first moment.
    pub starts_at: DateTime<Utc>,
    /// The first moment after it.
    pub ends_at: DateTime<Utc>,
}

impl Span {
    /// The days the page of a monitor or of a monitor group shows: the last 90 of `zone`, today
    /// with them, to now.
    pub(crate) fn history(now_ms: i64, zone: Tz) -> Self {
        let now = DateTime::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
        let (starts_at, ends_at) = history_window(now, HISTORY_DAYS, zone);
        Self { starts_at, ends_at }
    }

    /// The days of `zone` in it, from midnight to midnight: one its clocks change on is 23 or 25
    /// hours long. The first and the last are the parts of a day it holds.
    pub fn days(self, zone: Tz) -> Vec<Self> {
        let mut days = Vec::new();
        let mut starts_at = self.starts_at;
        while starts_at < self.ends_at && days.len() < MAX_DAYS {
            let today = starts_at.with_timezone(&zone).date_naive();
            let midnight = today
                .succ_opt()
                .map(|tomorrow| start_of_day(zone, tomorrow))
                .filter(|midnight| *midnight > starts_at)
                .unwrap_or_else(|| starts_at + Duration::days(1));
            let ends_at = midnight.min(self.ends_at);
            days.push(Self { starts_at, ends_at });
            starts_at = ends_at;
        }
        days
    }

    fn micros(self) -> i64 {
        self.ends_at.timestamp_micros() - self.starts_at.timestamp_micros()
    }

    /// How many of its microseconds count.
    fn counted_micros(self, counted: &CountedTime) -> i64 {
        counted
            .parts_of((self.starts_at, self.ends_at))
            .map(|(starts_at, ends_at)| Self { starts_at, ends_at }.micros())
            .sum()
    }
}

/// A time a monitor was in one status, or was not monitored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPeriod {
    /// The monitor.
    pub monitor_id: Uuid,
    /// Its status; while it was not monitored, the one its last check left it in.
    pub status_id: Uuid,
    /// When it was, as far as the span it was read for holds it.
    pub span: Span,
    /// Whether its monitoring was off or paused.
    pub is_monitoring_off: bool,
    /// What paused it (`Incident`, `ScheduledMaintenance`, or both), `None` for a monitor
    /// somebody turned off.
    pub paused_by: Option<String>,
}

/// The periods of `monitors` in `span`, in the order they began, read as Node's
/// `getTimelineSourceCtes` reads them.
///
/// An event nobody ended runs to the monitor's next one. The status a monitor is made with counts
/// from its first check (`Monitor.firstMeasuredAt`), and not at all while there was none; a
/// status something else gave it, and a manual monitor's, count from their start. Until the
/// upgrade has filled that column in for the monitors made before it, every monitor counts from
/// its start.
pub async fn read_status_periods(
    pool: &PgPool,
    monitors: &[Uuid],
    span: Span,
) -> Result<Vec<StatusPeriod>, sqlx::Error> {
    let mut rows = sqlx::query(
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
           ORDER BY "clampedStart" ASC, "monitorId" ASC"#,
    )
    .bind(monitors)
    .bind(span.ends_at)
    .bind(span.starts_at)
    .fetch(pool);
    let mut periods = Vec::new();
    while let Some(row) = rows.try_next().await? {
        periods.push(StatusPeriod {
            monitor_id: row.try_get("monitorId")?,
            status_id: row.try_get("monitorStatusId")?,
            span: Span {
                starts_at: row.try_get("clampedStart")?,
                ends_at: row.try_get("clampedEnd")?,
            },
            is_monitoring_off: row.try_get("isMonitoringOff")?,
            paused_by: row.try_get("pausedBy")?,
        });
    }
    Ok(periods)
}

/// How long a monitor or a monitor group was in each status over a span, in microseconds.
#[derive(Debug, Clone)]
pub struct Uptime {
    span: Span,
    /// How much of the span lies in the service hours it is measured over, if it is, and if
    /// anything was recorded by its end.
    in_service: Option<i64>,
    by_status: BTreeMap<Uuid, i64>,
    monitoring_off: i64,
    paused: i64,
    paused_by: Option<String>,
}

impl Uptime {
    fn of(span: Span, counted: &CountedTime) -> Self {
        Self {
            span,
            in_service: (!counted.is_around_the_clock()).then(|| span.counted_micros(counted)),
            by_status: BTreeMap::new(),
            monitoring_off: 0,
            paused: 0,
            paused_by: None,
        }
    }

    /// A span that was over before the first record has no hours to tell of: whatever the day,
    /// nothing is known of it.
    fn known_from(mut self, first_record: Option<DateTime<Utc>>) -> Self {
        let known = first_record.is_some_and(|first| first < self.span.ends_at);
        self.in_service = self.in_service.filter(|_| known);
        self
    }

    fn covered(&self) -> i64 {
        self.by_status.values().sum()
    }

    fn note_pause(&mut self, paused_by: &str) {
        self.paused_by = match self.paused_by.take() {
            Some(before) if before != paused_by => {
                Some("IncidentAndScheduledMaintenance".to_string())
            }
            _ => Some(paused_by.to_string()),
        };
    }

    /// It as a day, as the Dashboard and the status page read one (Node's
    /// `UptimeDailyAggregateUtil.bucketsToJSON`).
    pub fn day_json(&self) -> Value {
        let mut day = Map::from_iter([
            ("bucketStart".to_string(), json!(iso(self.span.starts_at))),
            ("bucketEnd".to_string(), json!(iso(self.span.ends_at))),
            ("daySeconds".to_string(), json!(seconds(self.span.micros()))),
            ("coveredSeconds".to_string(), json!(seconds(self.covered()))),
            (
                "statusDurations".to_string(),
                durations_json(&self.by_status),
            ),
        ]);
        if self.monitoring_off > 0 {
            let off = json!(seconds(self.monitoring_off));
            day.insert("monitoringOffSeconds".to_string(), off);
        }
        if let Some(paused_by) = self.paused_by.as_ref().filter(|_| self.paused > 0) {
            let paused = json!(seconds(self.paused));
            day.insert("pausedSeconds".to_string(), paused);
            day.insert("pausedBy".to_string(), json!(paused_by));
        }
        if let Some(in_service) = self.in_service {
            let service = json!(seconds(in_service));
            day.insert("serviceSeconds".to_string(), service);
        }
        Value::Object(day)
    }

    /// It as one of the figures of a monitor's page, the longest status first.
    fn window_json(&self, key: &str) -> Value {
        let mut longest_first: Vec<(&Uuid, &i64)> = self.by_status.iter().collect();
        longest_first.sort_by_key(|(_, spent)| std::cmp::Reverse(**spent));
        json!({
            "key": key,
            "startDate": iso(self.span.starts_at),
            "endDate": iso(self.span.ends_at),
            "windowSeconds": seconds(self.span.micros()),
            "coveredSeconds": seconds(self.covered()),
            "statusDurations": durations_json(longest_first),
        })
    }
}

/// How one monitor did in what counts of each of `spans`, from its own `periods`. The spans
/// follow each other, as days do.
pub fn uptime_of_monitor<'a>(
    periods: impl IntoIterator<Item = &'a StatusPeriod>,
    spans: &[Span],
    counted: &CountedTime,
) -> Vec<Uptime> {
    let mut uptime: Vec<Uptime> = spans
        .iter()
        .map(|span| Uptime::of(*span, counted))
        .collect();
    let mut first_record = None;
    for period in periods {
        first_record = earlier(first_record, period);
        for (number, spent) in by_span(spans, period.span, counted) {
            let of_span = &mut uptime[number];
            if !period.is_monitoring_off {
                *of_span.by_status.entry(period.status_id).or_default() += spent;
                continue;
            }
            of_span.monitoring_off += spent;
            if let Some(paused_by) = &period.paused_by {
                of_span.paused += spent;
                of_span.note_pause(paused_by);
            }
        }
    }
    let known = uptime.into_iter().map(|day| day.known_from(first_record));
    known.collect()
}

/// The start of the first record so far, now that `period` is one.
fn earlier(first: Option<DateTime<Utc>>, period: &StatusPeriod) -> Option<DateTime<Utc>> {
    let starts_at = period.span.starts_at;
    Some(first.map_or(starts_at, |first| first.min(starts_at)))
}

/// How a monitor group did in what counts of each of `spans`, from the `periods` of all its
/// monitors in the order they began: at every moment the group is in the worst status one of its
/// monitors is in.
/// `worst_last` has the project's statuses, the worst last; one that is not in it does not count.
///
/// Each period adds to every level up to its own what reaches past the periods before it, so a
/// level holds the time the group was at least that bad, and the time in exactly one status is
/// its level's less the next one's.
pub fn uptime_of_group<'a>(
    periods: impl IntoIterator<Item = &'a StatusPeriod>,
    spans: &[Span],
    worst_last: &[Uuid],
    counted: &CountedTime,
) -> Vec<Uptime> {
    // Below the statuses: any period at all, then the paused ones.
    const ANY: usize = 0;
    const PAUSED: usize = 1;
    const BEST_STATUS: usize = 2;
    let level_of: HashMap<Uuid, usize> = worst_last
        .iter()
        .enumerate()
        .map(|(rank, id)| (*id, BEST_STATUS + rank))
        .collect();
    // One level more than there are, which stays empty.
    let mut levels = vec![vec![0_i64; spans.len()]; BEST_STATUS + worst_last.len() + 1];
    let mut reached = vec![DateTime::<Utc>::MIN_UTC; levels.len()];
    let mut uptime: Vec<Uptime> = spans
        .iter()
        .map(|span| Uptime::of(*span, counted))
        .collect();

    let mut first_record = None;
    for period in periods {
        first_record = earlier(first_record, period);
        let level = match (period.is_monitoring_off, &period.paused_by) {
            (false, _) => match level_of.get(&period.status_id) {
                Some(level) => *level,
                None => continue,
            },
            (true, Some(paused_by)) => {
                for (number, _) in by_span(spans, period.span, counted) {
                    uptime[number].note_pause(paused_by);
                }
                PAUSED
            }
            (true, None) => ANY,
        };
        for (level, reached) in levels.iter_mut().zip(&mut reached).take(level + 1) {
            let starts_at = period.span.starts_at.max(*reached);
            let ends_at = period.span.ends_at;
            for (number, spent) in by_span(spans, Span { starts_at, ends_at }, counted) {
                level[number] += spent;
            }
            *reached = ends_at.max(*reached);
        }
    }

    for (number, of_span) in uptime.iter_mut().enumerate() {
        let covered = levels[BEST_STATUS][number];
        of_span.monitoring_off = levels[ANY][number] - covered;
        of_span.paused = levels[PAUSED][number] - covered;
        for (rank, id) in worst_last.iter().enumerate() {
            let level = BEST_STATUS + rank;
            let spent = levels[level][number] - levels[level + 1][number];
            if spent > 0 {
                of_span.by_status.insert(*id, spent);
            }
        }
    }
    let known = uptime.into_iter().map(|day| day.known_from(first_record));
    known.collect()
}

/// The seconds `uptime` covers in all, and those in one of the `downtime` statuses.
pub fn totals(uptime: &[Uptime], downtime: &HashSet<Uuid>) -> (f64, f64) {
    let covered = uptime.iter().map(Uptime::covered).sum();
    let statuses = uptime.iter().flat_map(|of_span| &of_span.by_status);
    let down = statuses.filter(|(id, _)| downtime.contains(*id));
    (
        seconds(covered),
        seconds(down.map(|(_, spent)| spent).sum()),
    )
}

/// The answer of `GET /monitor/uptime-summary/{monitorId}` (Node's `MonitorUptimeSummary`), from
/// the monitor's periods over its `history`.
pub(crate) fn monitor_summary(
    monitor_id: &str,
    zone: Tz,
    history: Span,
    periods: &[StatusPeriod],
    statuses: &[MonitorStatusRecord],
) -> Value {
    let Span { starts_at, ends_at } = history;
    let all_time = &CountedTime::AROUND_THE_CLOCK;
    let windows: Vec<Value> = [
        ("24h", ends_at - Duration::hours(24)),
        ("7d", ends_at - Duration::days(7)),
        ("30d", ends_at - Duration::days(30)),
        // As long as the days below, so that both say the same.
        ("90d", starts_at),
    ]
    .into_iter()
    .flat_map(|(key, starts_at)| {
        let window = uptime_of_monitor(periods, &[Span { starts_at, ends_at }], all_time);
        window
            .into_iter()
            .map(move |window| window.window_json(key))
    })
    .collect();
    let statuses: Vec<Value> = statuses
        .iter()
        .map(|status| {
            json!({
                "id": status.id,
                "name": status.name,
                "color": status.color,
                "isOperationalState": status.is_operational_state,
                "isOfflineState": status.is_offline_state,
                "priority": status.priority,
            })
        })
        .collect();
    json!({
        "monitorId": monitor_id,
        "timezone": zone.name(),
        "generatedAt": iso(ends_at),
        "startDate": iso(starts_at),
        "endDate": iso(ends_at),
        "buckets": days_json(&uptime_of_monitor(periods, &history.days(zone), all_time)),
        "windows": windows,
        "isComplete": true,
        "completeFrom": null,
        "statuses": statuses,
    })
}

/// The answer of `GET /monitor-group/uptime-summary/{monitorGroupId}` (Node's
/// `MonitorGroupUptimeSummary`), from the periods of the group's monitors over its `history`.
/// Every status that is not operational is downtime, and worse than one that is.
pub(crate) fn group_summary(
    monitor_group_id: &str,
    zone: Tz,
    history: Span,
    periods: &[StatusPeriod],
    statuses: &[MonitorStatusRecord],
) -> Value {
    let mut ranked: Vec<(bool, i64, Uuid)> = statuses
        .iter()
        .filter_map(|status| {
            let id = Uuid::parse_str(&status.id).ok()?;
            Some((!status.is_operational_state, status.priority, id))
        })
        .collect();
    ranked.sort_unstable();
    let worst_last: Vec<Uuid> = ranked.iter().map(|(_, _, id)| *id).collect();
    let down = ranked.iter().filter(|(is_downtime, _, _)| *is_downtime);
    let downtime: HashSet<Uuid> = down.map(|(_, _, id)| *id).collect();

    let days = uptime_of_group(
        periods,
        &history.days(zone),
        &worst_last,
        &CountedTime::AROUND_THE_CLOCK,
    );
    let (covered, down) = totals(&days, &downtime);
    json!({
        "monitorGroupId": monitor_group_id,
        "timezone": zone.name(),
        "generatedAt": iso(history.ends_at),
        "startDate": iso(history.starts_at),
        "endDate": iso(history.ends_at),
        "buckets": days_json(&days),
        "coveredSeconds": covered,
        "downtimeSeconds": down,
    })
}

/// The days of a graph, as [`Uptime::day_json`] writes each.
pub fn days_json(days: &[Uptime]) -> Value {
    days.iter().map(Uptime::day_json).collect()
}

fn durations_json<'a>(durations: impl IntoIterator<Item = (&'a Uuid, &'a i64)>) -> Value {
    durations
        .into_iter()
        .map(|(id, spent)| json!({ "monitorStatusId": id.to_string(), "seconds": seconds(*spent) }))
        .collect()
}

/// What counts of the part of each of `spans` that lies in `within`: the span's number and the
/// microseconds, spans with none left out.
fn by_span<'a>(
    spans: &'a [Span],
    within: Span,
    counted: &'a CountedTime,
) -> impl Iterator<Item = (usize, i64)> + 'a {
    let first = spans.partition_point(|span| span.ends_at <= within.starts_at);
    spans
        .iter()
        .enumerate()
        .skip(first)
        .take_while(move |(_, span)| span.starts_at < within.ends_at)
        .map(move |(number, span)| {
            let part = Span {
                starts_at: span.starts_at.max(within.starts_at),
                ends_at: span.ends_at.min(within.ends_at),
            };
            (number, part.counted_micros(counted))
        })
        .filter(|(_, spent)| *spent > 0)
}

/// Microseconds in seconds, to the millisecond.
fn seconds(micros: i64) -> f64 {
    (micros as f64 / 1_000.0).round() / 1_000.0
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests;
