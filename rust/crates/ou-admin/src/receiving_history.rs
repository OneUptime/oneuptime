//! When OneUptime itself was not receiving data, and the telemetry it
//! accepted and lost, as OneUptime Health judges them and its Receiving card
//! shows them (#14399, Node's `ReceivingHistory.ts`): the check `receiving`
//! and `GET /api/admin/health/receiving`.
//!
//! Both come from records the server keeps as it runs. A process that takes
//! in data says so every 30 seconds in `"InstanceReceivingPeriod"` while it
//! can store it (`ou_monitor::receiving_heartbeat`): its gaps are the time no
//! process could. `"InstanceIngestLossPeriod"` holds telemetry OneUptime
//! accepted and then lost, with why. Every time is on the database's clock.
//!
//! Where the checks of monitors and probes stop trusting a gap that has not
//! closed after an hour, the operator is told all of it.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use ou_config::setup::InstallKind;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::health_catalogue::{catalogue, finding, length_of_time, FindingBuilder, HealthFinding};
use crate::health_history::iso;
use crate::status_health::InstallationHealthLevel;

/// The check's `InstallationHealthCheck`.
pub const RECEIVING_CHECK: &str = "receiving";

/// The findings the check can find, by kind.
pub const RECEIVING_FINDINGS: [&str; 3] =
    ["telemetry-lost", "not-receiving", "receiving-unchecked"];

/// The days the Receiving card shows, and at most (`RECEIVING_HISTORY_CARD_DAYS`,
/// `RECEIVING_HISTORY_MAX_DAYS`).
pub const DEFAULT_DAYS: i64 = 7;
pub const MAX_DAYS: i64 = 90;

/// Silence in the receiving record longer than this is time no process was
/// receiving (`RECEIVING_GAP_THRESHOLD_MS`).
const GAP_THRESHOLD_MS: i64 = 90_000;
/// What OneUptime Health tells of: the last day (`RECEIVING_FINDING_WINDOW_MS`).
const FINDING_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// A loss this recent may still be going on (`TELEMETRY_LOST_FIX_WITHIN_MS`).
const LOST_FIX_WITHIN_MS: i64 = 30 * 60 * 1000;
/// After an outage, the time OneUptime's senders take to reach it again
/// (`RECONNECT_GRACE_MS`).
const RECONNECT_GRACE: Duration = Duration::minutes(2);
/// Periods, and stretches of either kind, read and answered at most.
const MAX_PERIODS_READ: i64 = 10_000;
const MAX_STRETCHES: usize = 2000;

/// Why telemetry was lost (`TelemetryIngestLossReason`), and the page of the
/// datastore it is about.
const LOSS_REASONS: [(&str, &str); 4] = [
    ("storage-refused", "clickhouse"),
    ("body-expired", "queues"),
    ("queue-lost", "redis"),
    ("scrub-rules-unreadable", "postgres"),
];

/// A stretch no process was receiving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outage {
    /// When the last process stopped.
    pub starts_at: DateTime<Utc>,
    /// When one received again; when the record was read, while none does.
    pub ends_at: DateTime<Utc>,
    /// No process receives yet.
    pub is_ongoing: bool,
}

/// A stretch of telemetry OneUptime accepted and then lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loss {
    /// When the earliest batch lost in it reached OneUptime.
    pub starts_at: DateTime<Utc>,
    /// When the latest loss of it was recorded.
    pub ends_at: DateTime<Utc>,
    /// The batches lost; `None` when not known.
    pub lost_batches: Option<i64>,
    /// How many times each reason was recorded; `None` when not known.
    pub reasons: Option<BTreeMap<String, i64>>,
    /// The queues jobs were lost from, with how many each held.
    pub lost_queues: Option<BTreeMap<String, i64>>,
}

/// What the two records hold of the last `days`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivingHistory {
    /// The database's clock when it was read.
    pub read_at: DateTime<Utc>,
    /// `days` before it.
    pub starts_at: DateTime<Utc>,
    /// How many days were read.
    pub days: i64,
    /// The earliest time in the window the receiving record covers; `None`
    /// when it holds nothing: then nothing can be said of when OneUptime was
    /// not receiving.
    pub record_starts_at: Option<DateTime<Utc>>,
    /// Oldest first.
    pub outages: Vec<Outage>,
    /// Oldest first.
    pub losses: Vec<Loss>,
}

/// The days a request asks for, from 1 to [`MAX_DAYS`] (`readDays`).
pub fn read_days(days: Option<i64>) -> i64 {
    days.filter(|days| *days >= 1)
        .map_or(DEFAULT_DAYS, |days| days.min(MAX_DAYS))
}

/// Counts by name, of a JSON object: whole ones above zero.
fn counts_of(value: Option<Value>) -> Option<BTreeMap<String, i64>> {
    let Some(Value::Object(object)) = value else {
        return None;
    };
    Some(
        object
            .into_iter()
            .filter_map(|(name, count)| {
                let count = count.as_f64()?.floor();
                (count > 0.0).then_some((name, count as i64))
            })
            .collect(),
    )
}

/// Why telemetry was lost, of the reasons this release knows.
fn reasons_of(value: Option<Value>) -> Option<BTreeMap<String, i64>> {
    counts_of(value).map(|mut reasons| {
        reasons.retain(|reason, _| LOSS_REASONS.iter().any(|(known, _)| known == reason));
        reasons
    })
}

/// Reads the two records over the last `days` (`readReceivingHistory`).
pub async fn read_receiving_history(
    pool: &PgPool,
    days: i64,
) -> Result<ReceivingHistory, sqlx::Error> {
    let summary = sqlx::query(
        r#"SELECT MAX("lastReceivingAt") AS "latest", now() AS "now"
           FROM "InstanceReceivingPeriod" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(pool)
    .await?;
    let latest: Option<DateTime<Utc>> = summary.try_get("latest")?;
    let now: DateTime<Utc> = summary.try_get("now")?;
    let starts_at = now - Duration::days(days);
    // Every period that overlaps the window, and the nearest before it.
    let periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        r#"(SELECT "startedAt", "lastReceivingAt" FROM "InstanceReceivingPeriod"
             WHERE "deletedAt" IS NULL AND "lastReceivingAt" < $1
             ORDER BY "lastReceivingAt" DESC LIMIT 1)
           UNION ALL
           (SELECT "startedAt", "lastReceivingAt" FROM "InstanceReceivingPeriod"
             WHERE "deletedAt" IS NULL AND "lastReceivingAt" >= $1
             ORDER BY "startedAt" DESC LIMIT $2)"#,
    )
    .bind(starts_at)
    .bind(MAX_PERIODS_READ)
    .fetch_all(pool)
    .await?;
    let losses = sqlx::query(
        r#"SELECT "startedAt", "lastLostAt", "lostBatches"::int8 AS "lostBatches", "reasons", "lostQueues"
           FROM "InstanceIngestLossPeriod"
           WHERE "deletedAt" IS NULL AND "lastLostAt" >= $1
           ORDER BY "startedAt" DESC LIMIT $2"#,
    )
    .bind(starts_at)
    .bind(MAX_PERIODS_READ)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| {
        Ok(Loss {
            starts_at: row.try_get("startedAt")?,
            ends_at: row.try_get("lastLostAt")?,
            lost_batches: row
                .try_get::<Option<i64>, _>("lostBatches")?
                .filter(|lost| *lost >= 0),
            reasons: reasons_of(row.try_get("reasons")?),
            lost_queues: counts_of(row.try_get("lostQueues")?).filter(|queues| !queues.is_empty()),
        })
    })
    .collect::<Result<Vec<Loss>, sqlx::Error>>()?;
    Ok(ReceivingHistory {
        read_at: now,
        starts_at,
        days,
        record_starts_at: periods
            .iter()
            .map(|(started_at, _)| *started_at)
            .min()
            .map(|earliest| earliest.max(starts_at).min(now)),
        outages: outages_of(periods, latest, starts_at, now),
        losses: joined_losses(losses, starts_at, now),
    })
}

/// The stretches no process recorded that it was receiving (`getOutages`).
/// One that has not closed runs to now, however long it has lasted.
fn outages_of(
    mut periods: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    latest: Option<DateTime<Utc>>,
    starts_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<Outage> {
    let is_gap =
        |from: DateTime<Utc>, to: DateTime<Utc>| (to - from).num_milliseconds() > GAP_THRESHOLD_MS;
    periods.sort_unstable();
    let mut outages = Vec::new();
    let mut received_until: Option<DateTime<Utc>> = None;
    for (started_at, last_at) in periods {
        let last_at = last_at.max(started_at).min(now);
        let started_at = started_at.min(last_at);
        if let Some(until) = received_until.filter(|until| is_gap(*until, started_at)) {
            outages.push(Outage {
                starts_at: until,
                ends_at: started_at,
                is_ongoing: false,
            });
        }
        received_until = Some(received_until.map_or(last_at, |until| until.max(last_at)));
    }
    if let Some(until) = received_until
        .filter(|until| latest.is_none_or(|latest| latest <= *until) && is_gap(*until, now))
    {
        outages.push(Outage {
            starts_at: until,
            ends_at: now,
            is_ongoing: true,
        });
    }
    outages.retain(|outage| outage.ends_at > starts_at);
    latest_of(outages)
}

fn latest_of<T>(mut stretches: Vec<T>) -> Vec<T> {
    let older = stretches.len().saturating_sub(MAX_STRETCHES);
    stretches.drain(..older);
    stretches
}

/// The losses, those that overlap joined: two workers that both start a
/// stretch leave two that say one loss (`joinLosses`).
fn joined_losses(records: Vec<Loss>, starts_at: DateTime<Utc>, now: DateTime<Utc>) -> Vec<Loss> {
    let mut losses: Vec<Loss> = records
        .into_iter()
        .map(|loss| {
            let ends_at = loss.ends_at.max(loss.starts_at).min(now);
            Loss {
                starts_at: loss.starts_at.min(ends_at),
                ends_at,
                ..loss
            }
        })
        .filter(|loss| loss.ends_at >= starts_at)
        .collect();
    losses.sort_by_key(|loss| loss.starts_at);
    let mut joined: Vec<Loss> = Vec::new();
    for loss in losses {
        let Some(previous) = joined
            .last_mut()
            .filter(|previous| loss.starts_at <= previous.ends_at)
        else {
            joined.push(loss);
            continue;
        };
        previous.ends_at = previous.ends_at.max(loss.ends_at);
        previous.lost_batches = previous
            .lost_batches
            .zip(loss.lost_batches)
            .map(|(one, other)| one + other);
        if let Some(reasons) = loss.reasons {
            let counts = previous.reasons.get_or_insert_default();
            for (reason, count) in reasons {
                *counts.entry(reason).or_default() += count;
            }
        }
        // The most each queue was seen to hold: overlapping stretches say one loss.
        if let Some(queues) = loss.lost_queues {
            let held = previous.lost_queues.get_or_insert_default();
            for (queue, count) in queues {
                let most = held.entry(queue).or_default();
                *most = (*most).max(count);
            }
        }
    }
    latest_of(joined)
}

impl ReceivingHistory {
    /// When a silence of `window` began, counted in the time OneUptime was
    /// receiving (`ReceivingCoverage.getSilenceCutoff`): its own outages, and
    /// the two minutes its senders take to reach it again after each, count
    /// for nothing.
    pub fn silent_before(&self, window: Duration) -> DateTime<Utc> {
        let mut cursor = self.read_at;
        let mut remaining = window;
        for outage in self.outages.iter().rev() {
            let back_at = if outage.is_ongoing {
                outage.ends_at
            } else {
                outage.ends_at + RECONNECT_GRACE
            };
            let received = cursor - back_at.min(cursor);
            if received >= remaining {
                break;
            }
            remaining -= received;
            cursor = cursor.min(outage.starts_at);
        }
        cursor - remaining
    }

    /// The history as the route answers it, and as the support bundle holds it (`toJSON`).
    pub fn to_json(&self) -> Value {
        let lasted = |from: DateTime<Utc>, to: DateTime<Utc>| (to - from).num_milliseconds();
        json!({
            "checked": true,
            "readAt": iso(self.read_at),
            "startsAt": iso(self.starts_at),
            "days": self.days,
            "recordStartsAt": self.record_starts_at.map(iso),
            "outages": self.outages.iter().map(|outage| json!({
                "startsAt": iso(outage.starts_at),
                "endsAt": iso(outage.ends_at),
                "durationMs": lasted(outage.starts_at, outage.ends_at),
                "isOngoing": outage.is_ongoing,
            })).collect::<Vec<Value>>(),
            "losses": self.losses.iter().map(|loss| {
                let mut answer = Map::from_iter([
                    ("startsAt".to_string(), json!(iso(loss.starts_at))),
                    ("endsAt".to_string(), json!(iso(loss.ends_at))),
                    ("durationMs".to_string(), json!(lasted(loss.starts_at, loss.ends_at))),
                    ("lostBatches".to_string(), json!(loss.lost_batches)),
                    ("reasons".to_string(), json!(loss.reasons)),
                ]);
                if let Some(queues) = &loss.lost_queues {
                    answer.insert("lostQueues".to_string(), json!(queues));
                }
                Value::Object(answer)
            }).collect::<Vec<Value>>(),
        })
    }
}

/// What the route answers when the history could not be read (`uncheckedJSON`).
pub fn unchecked_json(days: i64) -> Value {
    json!({ "checked": false, "days": days })
}

/// Telemetry lost in the last day, for one reason (`TelemetryLostVerdict`).
struct Lost {
    /// A [`LOSS_REASONS`], or none where the record says none.
    reason: Option<(&'static str, &'static str)>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    queues: BTreeMap<String, i64>,
}

/// Telemetry lost in the last day, by why, the most recent first
/// (`getTelemetryLost`): a stretch recorded for several reasons counts for each.
fn lost_lately(history: &ReceivingHistory) -> Vec<Lost> {
    let mut lost: Vec<Lost> = Vec::new();
    for loss in history
        .losses
        .iter()
        .filter(|loss| (history.read_at - loss.ends_at).num_milliseconds() <= FINDING_WINDOW_MS)
    {
        let mut reasons: Vec<Option<(&'static str, &'static str)>> = LOSS_REASONS
            .into_iter()
            .filter(|(reason, _)| {
                loss.reasons
                    .as_ref()
                    .is_some_and(|counts| counts.contains_key(*reason))
            })
            .map(Some)
            .collect();
        if reasons.is_empty() {
            reasons.push(None);
        }
        for reason in reasons {
            let queues = loss
                .lost_queues
                .as_ref()
                .filter(|_| reason.is_some_and(|(reason, _)| reason == "queue-lost"));
            let at = lost.iter().position(|kept| kept.reason == reason);
            let kept = match at {
                Some(at) => &mut lost[at],
                None => {
                    lost.push(Lost {
                        reason,
                        starts_at: loss.starts_at,
                        ends_at: loss.ends_at,
                        queues: BTreeMap::new(),
                    });
                    let last = lost.len() - 1;
                    &mut lost[last]
                }
            };
            kept.starts_at = kept.starts_at.min(loss.starts_at);
            kept.ends_at = kept.ends_at.max(loss.ends_at);
            for (queue, count) in queues.into_iter().flatten() {
                *kept.queues.entry(queue.clone()).or_default() += count;
            }
        }
    }
    lost.sort_by_key(|lost| std::cmp::Reverse(lost.ends_at));
    lost
}

/// Queues with how many jobs each held, the most first: `Worker (12), Telemetry (3)`
/// (`describeLostQueueJobs`).
fn describe_queues(queues: &BTreeMap<String, i64>) -> String {
    let mut queues: Vec<(&String, &i64)> = queues.iter().collect();
    queues.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    queues
        .into_iter()
        .map(|(queue, count)| format!("{queue} ({count})"))
        .collect::<Vec<String>>()
        .join(", ")
}

/// What the records say of the last day (`receivingFindings`): telemetry
/// lost, by why, and when OneUptime was not receiving. `datastores` names
/// those that do not answer now.
pub fn receiving_findings(
    history: &ReceivingHistory,
    datastores: &[&str],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let mut findings: Vec<HealthFinding> = lost_lately(history)
        .iter()
        .map(|lost| telemetry_lost_finding(history, lost, install_kind))
        .collect();
    findings.extend(not_receiving_finding(history, datastores, install_kind));
    findings
}

/// The records could not be read while PostgreSQL answers.
pub fn unchecked_receiving_finding(install_kind: InstallKind) -> HealthFinding {
    finding(
        "receiving-unchecked",
        InstallationHealthLevel::Warn,
        install_kind,
    )
    .build()
}

fn telemetry_lost_finding(
    history: &ReceivingHistory,
    lost: &Lost,
    install_kind: InstallKind,
) -> HealthFinding {
    let catalogue = catalogue();
    let id = lost.reason.map_or_else(
        || "telemetry-lost".to_string(),
        |(reason, _)| format!("telemetry-lost-{reason}"),
    );
    let is_recent = (history.read_at - lost.ends_at).num_milliseconds() <= LOST_FIX_WITHIN_MS;
    let mut built: FindingBuilder = finding(
        &id,
        if is_recent {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        },
        install_kind,
    )
    .time("from", lost.starts_at)
    .time("to", lost.ends_at);
    if let Some((reason, page)) = lost.reason {
        built = built
            .words(catalogue.word(&format!("telemetryLost.{reason}")))
            .fix(&catalogue.install_words(&format!("telemetryLost.{reason}"), install_kind))
            .admin_path(catalogue.admin_path(page));
    }
    if !lost.queues.is_empty() {
        built = built
            .words(catalogue.sentence("telemetryLostQueues"))
            .value("queues", describe_queues(&lost.queues));
    }
    built.build()
}

/// The last day's time with no process receiving, or the stretch still open
/// (`getNotReceiving`, `notReceivingFinding`).
fn not_receiving_finding(
    history: &ReceivingHistory,
    datastores: &[&str],
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let catalogue = catalogue();
    let seconds = |ms: i64| length_of_time(ms as f64 / 1000.0);
    if let Some(ongoing) = history.outages.iter().find(|outage| outage.is_ongoing) {
        let built = finding("not-receiving", InstallationHealthLevel::Fix, install_kind)
            .words(catalogue.sentence("notReceivingOngoing"))
            .time("from", ongoing.starts_at)
            .plural(
                "duration",
                seconds((ongoing.ends_at - ongoing.starts_at).num_milliseconds()),
            );
        return Some(if datastores.is_empty() {
            built
                .fix(&catalogue.install_words("notReceivingOngoing", install_kind))
                .build()
        } else {
            built
                .fix(catalogue.sentence("notReceivingOngoingDatastoresFix"))
                .value("datastores", datastores.join(", "))
                .build()
        });
    }
    let recent: Vec<&Outage> = history
        .outages
        .iter()
        .filter(|outage| (history.read_at - outage.ends_at).num_milliseconds() <= FINDING_WINDOW_MS)
        .collect();
    let from = recent.iter().map(|outage| outage.starts_at).min()?;
    let to = recent.iter().map(|outage| outage.ends_at).max()?;
    let total_ms: i64 = recent
        .iter()
        .map(|outage| (outage.ends_at - outage.starts_at).num_milliseconds())
        .sum();
    let mut built = finding("not-receiving", InstallationHealthLevel::Warn, install_kind)
        .time("from", from)
        .time("to", to)
        .plural("duration", seconds(total_ms));
    if recent.len() > 1 {
        built = built
            .words(catalogue.sentence("notReceivingSeveral"))
            .plural(
                "times",
                catalogue.plural("notReceivingTimes", recent.len() as u64),
            );
    }
    Some(built.build())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::DockerCompose;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_797_500_000, 0).unwrap_or_default()
    }

    fn ago(minutes: i64) -> DateTime<Utc> {
        now() - Duration::minutes(minutes)
    }

    fn history(periods: &[(i64, i64)], losses: Vec<Loss>) -> ReceivingHistory {
        let periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = periods
            .iter()
            .map(|(from, to)| (ago(*from), ago(*to)))
            .collect();
        let latest = periods.iter().map(|(_, last)| *last).max();
        let starts_at = now() - Duration::days(1);
        ReceivingHistory {
            read_at: now(),
            starts_at,
            days: 1,
            record_starts_at: None,
            outages: outages_of(periods, latest, starts_at, now()),
            losses: joined_losses(losses, starts_at, now()),
        }
    }

    fn loss(from: i64, to: i64, reason: &str, queues: &[(&str, i64)]) -> Loss {
        Loss {
            starts_at: ago(from),
            ends_at: ago(to),
            lost_batches: Some(2),
            reasons: Some(BTreeMap::from([(reason.to_string(), 1)])),
            lost_queues: (!queues.is_empty()).then(|| {
                queues
                    .iter()
                    .map(|(queue, count)| ((*queue).to_string(), *count))
                    .collect()
            }),
        }
    }

    #[test]
    fn days_are_read_as_the_route_is_asked_them() {
        assert_eq!(read_days(None), 7);
        assert_eq!(read_days(Some(0)), 7);
        assert_eq!(read_days(Some(30)), 30);
        assert_eq!(read_days(Some(900)), 90);
    }

    #[test]
    fn the_time_no_process_received_is_an_outage() {
        // Two processes' records overlap; a minute's gap is a missed heartbeat.
        let quiet = history(&[(600, 300), (310, 100), (99, 0)], Vec::new());
        assert!(quiet.outages.is_empty());
        assert!(receiving_findings(&quiet, &[], KIND).is_empty());

        let restarted = history(&[(600, 300), (290, 0)], Vec::new());
        assert_eq!(
            restarted.outages,
            [Outage {
                starts_at: ago(300),
                ends_at: ago(290),
                is_ongoing: false,
            }]
        );
        let found = receiving_findings(&restarted, &[], KIND);
        assert_eq!(found[0].id, "not-receiving");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert!(found[0].sentence.contains("for 10 minutes"));

        let twice = history(&[(600, 300), (290, 200), (180, 0)], Vec::new());
        let found = receiving_findings(&twice, &[], KIND);
        assert!(
            found[0].sentence.contains("2 times") && found[0].sentence.contains("30 minutes"),
            "{}",
            found[0].sentence
        );
        // An outage that ended more than a day ago is not told.
        assert!(
            receiving_findings(&history(&[(3000, 2000), (1900, 0)], Vec::new()), &[], KIND)
                .is_empty()
        );
    }

    #[test]
    fn an_outage_that_has_not_closed_runs_to_now_however_long() {
        let open = history(&[(900, 300)], Vec::new());
        assert!(open.outages[0].is_ongoing);
        let found = receiving_findings(&open, &[], KIND);
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert!(found[0].sentence.contains("for 5 hours"));
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("read their log")));
        let found = receiving_findings(&open, &["ClickHouse", "Valkey"], KIND);
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("ClickHouse, Valkey")));
        // No record at all says nothing.
        assert!(history(&[], Vec::new()).outages.is_empty());
    }

    #[test]
    fn a_silence_is_counted_in_the_time_oneuptime_was_receiving() {
        let window = Duration::minutes(5);
        assert_eq!(
            history(&[(600, 0)], Vec::new()).silent_before(window),
            ago(5)
        );
        // Back for three minutes, two of them the grace: four more are
        // counted before it went down.
        assert_eq!(
            history(&[(600, 100), (3, 0)], Vec::new()).silent_before(window),
            ago(104)
        );
        // Back for longer than the window and its grace: nothing to skip.
        assert_eq!(
            history(&[(600, 100), (7, 0)], Vec::new()).silent_before(window),
            ago(5)
        );
        // Down now: counted from when it went down.
        assert_eq!(
            history(&[(600, 50)], Vec::new()).silent_before(window),
            ago(55)
        );
    }

    #[test]
    fn telemetry_lost_is_told_by_why_with_the_queues_it_was_lost_from() {
        let history = history(
            &[(2000, 0)],
            vec![
                loss(120, 100, "storage-refused", &[]),
                loss(110, 90, "storage-refused", &[]),
                loss(20, 10, "queue-lost", &[("Worker", 3), ("Telemetry", 12)]),
                loss(3000, 2500, "body-expired", &[]),
            ],
        );
        assert_eq!(history.losses.len(), 2, "the older is outside the window");
        assert_eq!(history.losses[0].lost_batches, Some(4));
        assert_eq!(
            history.losses[0].reasons,
            Some(BTreeMap::from([("storage-refused".to_string(), 2)]))
        );
        let found = receiving_findings(&history, &[], KIND);
        let ids: Vec<&str> = found.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "telemetry-lost-queue-lost",
                "telemetry-lost-storage-refused"
            ]
        );
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert!(found[0].sentence.contains("Telemetry (12), Worker (3)"));
        assert_eq!(found[1].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[1].admin_path.as_deref(),
            Some("/admin/health/clickhouse")
        );
        for finding in &found {
            assert!(!finding.sentence.contains("{{"), "{}", finding.sentence);
            assert!(finding.fix_sentence.is_some());
        }

        // A record from before its reasons were kept says only that it was lost.
        let unknown = Loss {
            reasons: None,
            lost_batches: None,
            ..loss(20, 10, "queue-lost", &[])
        };
        let found = receiving_findings(&super::tests::history(&[], vec![unknown]), &[], KIND);
        assert_eq!(found[0].id, "telemetry-lost");
    }

    #[test]
    fn it_answers_what_the_receiving_card_reads() {
        let answer = history(
            &[(600, 300), (290, 0)],
            vec![loss(20, 10, "queue-lost", &[("Worker", 3)])],
        )
        .to_json();
        assert_eq!(answer["checked"], true);
        assert_eq!(answer["days"], 1);
        assert_eq!(answer["outages"][0]["durationMs"], 600_000);
        assert_eq!(answer["outages"][0]["isOngoing"], false);
        assert_eq!(answer["losses"][0]["reasons"], json!({ "queue-lost": 1 }));
        assert_eq!(answer["losses"][0]["lostQueues"], json!({ "Worker": 3 }));
        assert_eq!(unchecked_json(7), json!({ "checked": false, "days": 7 }));
        assert_eq!(unchecked_receiving_finding(KIND).id, "receiving-unchecked");
    }
}
