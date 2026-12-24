//! Whose turn it is: which of a project's services an hourly look reads closely.
//!
//! A look at a project's traces, logs, profiles or metrics puts its gates to every service and
//! reads closely only a few of those past one. They take turns: first the services no look has
//! read yet - of those, the ones without a finding, then the heaviest of each gate - and then the
//! ones read longest ago. So every service past a gate is read, however many there are, and a
//! new problem comes before those that are known. Where a look reads a service's metrics one by
//! one, each of them takes turns as a service does ([`turn_of`]).
//!
//! What was read when is kept in the scan's cache, for each project and product. It says too
//! which looks came to a service: one that left it waiting says nothing about its problems, so
//! whether a problem is still being found is asked of the looks that did not ([`StillFound`]).
//! Without a cache, or with one that does not answer, a look knows of none before it.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::looks::INSIGHT_SCAN_SCHEDULE_NAMESPACE;
use super::metric_insight::{
    metric_name_pattern, METRIC_NAME_ID_PATTERN, METRIC_NAME_ID_PLACEHOLDER,
};
use super::store::DISMISSED_COOLDOWN_DAYS;
use super::DetectorContext;
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// The products whose looks have the services take turns.
const LANES_WITH_TURNS: [TelemetryAiLane; 4] = [
    TelemetryAiLane::Trace,
    TelemetryAiLane::Log,
    TelemetryAiLane::Profile,
    TelemetryAiLane::Metric,
];

/// How long what the looks remember is kept with no look coming.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long a service is remembered once it is past no gate, in milliseconds: one that is past
/// one every few hours is not a new one each time, before all the others.
const REMEMBERED_FOR_MS: i64 = 24 * 60 * 60 * 1000;

/// What takes a turn: a service, by its lower-cased id, or one metric of a service. Metrics
/// whose names differ only in an ID are recorded in one place, and take one turn together.
pub fn turn_of(service_id: &str, metric_name: Option<&str>) -> String {
    let service_id = service_id.trim().to_lowercase();
    match metric_name {
        Some(name) => format!("{service_id} {}", metric_name_pattern(name)),
        None => service_id,
    }
}

/// The same in SQL, of the finding `i`. One about metrics named with an ID waits for no turn, as
/// every look reads the names of them all: it has none.
pub fn turn_of_finding() -> String {
    format!(
        r#"(CASE WHEN i."metricName" IS NOT NULL
                 THEN i."telemetryServiceId"::text || ' ' || regexp_replace(lower(btrim(i."metricName")),
                        '{METRIC_NAME_ID_PATTERN}', '{METRIC_NAME_ID_PLACEHOLDER}', 'g')
                 WHEN i."insightType"::text <> 'MetricHighCardinality'
                 THEN i."telemetryServiceId"::text END)"#
    )
}

/// The services past one of a look's gates, the heaviest first, and how many of them it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastGate {
    /// Their ids, lower-cased; of a gate for metrics, the metrics ([`turn_of`]).
    pub services: Vec<String>,
    /// The most a look reads.
    pub reads: usize,
}

/// The services past any of the gates, each once.
pub fn services_past(gates: &[PastGate]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    gates
        .iter()
        .flat_map(|gate| &gate.services)
        .filter(|service| seen.insert(service.as_str()))
        .cloned()
        .collect()
}

/// What the looks remember of one service. Times are in milliseconds since 1970.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServiceTurns {
    /// When it was last past a gate.
    past_gate_at: i64,
    /// When a look last read it closely.
    read_at: Option<i64>,
    /// The last two looks that did not leave it waiting, the later first.
    came_at: [i64; 2],
}

impl ServiceTurns {
    fn came(&mut self, at: i64) {
        self.came_at = [at, self.came_at[0]];
    }
}

/// What a project's looks for one product remember.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Remembered {
    /// The last two looks, the later first.
    looks: Option<[i64; 2]>,
    /// The services past a gate now, or a short time ago, that were read or have a finding.
    services: BTreeMap<String, ServiceTurns>,
}

impl Remembered {
    fn key(project_id: Uuid, lane: TelemetryAiLane) -> String {
        format!(
            "{INSIGHT_SCAN_SCHEDULE_NAMESPACE}-turns-{project_id}-{}",
            lane.as_str()
        )
    }

    /// Nothing when nothing is kept, or nothing this version can read.
    fn of(kept: Option<String>) -> Self {
        kept.and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    async fn load(cache: &dyn CacheBackend, project_id: Uuid, lane: TelemetryAiLane) -> Self {
        match cache.get(&Self::key(project_id, lane)).await {
            Ok(kept) => Self::of(kept),
            Err(error) => {
                tracing::warn!(%project_id, lane = lane.as_str(), %error, "AI Insights: could not read which services the looks before this one read; it takes none as read");
                Self::default()
            }
        }
    }

    async fn keep(&self, cache: &dyn CacheBackend, project_id: Uuid, lane: TelemetryAiLane) {
        let kept = match serde_json::to_string(self) {
            Ok(text) => cache
                .set(&Self::key(project_id, lane), text, KEPT_FOR)
                .await
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = kept {
            tracing::warn!(%project_id, lane = lane.as_str(), %error, "AI Insights: could not keep which services this look read; the next one may read them again");
        }
    }
}

/// The turns of a project's services in the looks of one product.
#[derive(Debug, Clone)]
pub struct Turns {
    lane: TelemetryAiLane,
    remembered: Remembered,
    /// The services whose problems are known: they have a finding.
    with_findings: HashSet<String>,
}

impl Turns {
    /// Of a project no look of the product has come to.
    pub fn new(lane: TelemetryAiLane) -> Self {
        Self {
            lane,
            remembered: Remembered::default(),
            with_findings: HashSet::new(),
        }
    }

    /// As the looks before this one left them.
    pub async fn load(ctx: &DetectorContext<'_>, lane: TelemetryAiLane) -> Result<Self, String> {
        let remembered = match ctx.kept {
            Some(cache) => Remembered::load(cache, ctx.project_id, lane).await,
            None => Remembered::default(),
        };
        let with_findings = services_with_findings(ctx.pool, ctx.project_id, lane, ctx.now)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Self {
            remembered,
            with_findings,
            ..Self::new(lane)
        })
    }

    /// Whether a finding of what takes this turn is known.
    pub fn has_finding(&self, turn: &str) -> bool {
        self.with_findings.contains(turn)
    }

    /// Keeps them for the next look.
    pub async fn keep(&self, cache: &dyn CacheBackend, project_id: Uuid) {
        self.remembered.keep(cache, project_id, self.lane).await;
    }

    /// The services this look reads closely, in their order. One it reads is read for every gate
    /// it is past, so it takes a place of each; the first in the order always finds them free.
    pub fn whose_turn(&self, gates: &[PastGate]) -> Vec<String> {
        // Of each service, where it stands in the gates it is past.
        let mut places: BTreeMap<&str, Vec<(usize, usize)>> = BTreeMap::new();
        for (gate, past) in gates.iter().enumerate() {
            for (place, service) in past.services.iter().enumerate() {
                places.entry(service).or_default().push((place, gate));
            }
        }
        let mut waiting: Vec<(&str, Vec<(usize, usize)>)> = places.into_iter().collect();
        waiting.sort_by_key(|(service, places)| {
            let read_at = self
                .remembered
                .services
                .get(*service)
                .and_then(|turns| turns.read_at);
            (
                read_at,
                self.with_findings.contains(*service),
                places.iter().min().copied(),
            )
        });
        let mut free: Vec<usize> = gates.iter().map(|gate| gate.reads).collect();
        let mut turn = Vec::new();
        for (service, places) in waiting {
            if places.iter().all(|(_, gate)| free[*gate] > 0) {
                for (_, gate) in places {
                    free[gate] -= 1;
                }
                turn.push(service.to_string());
            }
        }
        turn
    }

    /// Remembers the look at `now`: the services past its gates, and the ones it read, each with
    /// whether all it asked about it was answered. A look that `missed_a_gate` - what it is put
    /// on could not be read - says of no service that a problem there is gone.
    pub fn note(
        &mut self,
        now: DateTime<Utc>,
        gates: &[PastGate],
        read: &HashMap<String, bool>,
        missed_a_gate: bool,
    ) {
        let now_ms = now.timestamp_millis();
        let every_ms = self.lane.definition().scan_every_minutes * 60 * 1000;
        // The first look to remember anything takes the ones before it to have come in time.
        let looks = self
            .remembered
            .looks
            .unwrap_or([now_ms - every_ms, now_ms - 2 * every_ms]);
        let services = &mut self.remembered.services;
        for service in services_past(gates) {
            // Of one that was never read and has no finding there is nothing to remember.
            let is_known = read.contains_key(&service) || self.with_findings.contains(&service);
            match services.entry(service) {
                Entry::Occupied(mut known) => known.get_mut().past_gate_at = now_ms,
                Entry::Vacant(new) if is_known => {
                    new.insert(ServiceTurns {
                        past_gate_at: now_ms,
                        read_at: None,
                        came_at: looks,
                    });
                }
                Entry::Vacant(_) => {}
            }
        }
        for (service, turns) in services.iter_mut() {
            match read.get(service) {
                Some(is_answered) => {
                    turns.read_at = Some(now_ms);
                    if *is_answered && !missed_a_gate {
                        turns.came(now_ms);
                    }
                }
                // It waits for its turn, or may be past the gate that was missed.
                None if turns.past_gate_at == now_ms || missed_a_gate => {}
                // Past no gate: the look came to it, and there was nothing to read.
                None => turns.came(now_ms),
            }
        }
        services.retain(|_, turns| now_ms - turns.past_gate_at < REMEMBERED_FOR_MS);
        self.remembered.looks = Some(if missed_a_gate {
            looks
        } else {
            [now_ms, looks[0]]
        });
    }
}

/// The project's services, and their metrics, with a finding of the product that is open, or that
/// a person closed no longer ago than a dismissed one stays quiet.
async fn services_with_findings(
    pool: &PgPool,
    project_id: Uuid,
    lane: TelemetryAiLane,
    now: DateTime<Utc>,
) -> Result<HashSet<String>, sqlx::Error> {
    // A finding about metrics named with an ID in them names no metric, but what they share.
    let found: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT "telemetryServiceId",
                  COALESCE("metricName", "evidence"->'metric'->>'namePattern')
             FROM "AIInsight"
            WHERE "projectId" = $1 AND "insightType"::text = ANY($2)
              AND "telemetryServiceId" IS NOT NULL AND "deletedAt" IS NULL
              AND (status::text IN ('Detected', 'ActionRequired', 'FixOpened')
                   OR COALESCE("humanVerdictAt", "lastSeenAt") >= $3)"#,
    )
    .bind(project_id)
    .bind(lane.definition().insight_types)
    .bind(now - ChronoDuration::days(DISMISSED_COOLDOWN_DAYS))
    .fetch_all(pool)
    .await?;
    Ok(found
        .iter()
        .map(|(service, metric)| turn_of(&service.to_string(), metric.as_deref()))
        .collect())
}

/// Has the services of findings past a scan's cap come first on the product's next look, as if
/// no look had read them: `past_cap` are the kind of each and whose turn found it ([`turn_of`]).
pub async fn come_first(
    cache: &dyn CacheBackend,
    project_id: Uuid,
    past_cap: &[(&'static str, String)],
) {
    for lane in LANES_WITH_TURNS {
        let services: HashSet<&String> = past_cap
            .iter()
            .filter(|(insight_type, _)| {
                TelemetryAiLane::of_insight_type(insight_type) == Some(lane)
            })
            .map(|(_, service)| service)
            .collect();
        if services.is_empty() {
            continue;
        }
        let mut remembered = Remembered::load(cache, project_id, lane).await;
        for (service, turns) in &mut remembered.services {
            if services.contains(service) {
                turns.read_at = None;
            }
        }
        remembered.keep(cache, project_id, lane).await;
    }
}

/// Since when a problem must have been found last for it to count as still being found: on one
/// of the last two looks that came to its service.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StillFound {
    /// By product and what takes a turn there ([`turn_of`]), the earlier of the two.
    came_at: HashMap<TelemetryAiLane, HashMap<String, DateTime<Utc>>>,
}

impl StillFound {
    /// As the project's looks left it.
    pub async fn load(cache: &dyn CacheBackend, project_id: Uuid) -> Self {
        let mut came_at = HashMap::new();
        for lane in LANES_WITH_TURNS {
            let remembered = Remembered::load(cache, project_id, lane).await;
            let of_lane = remembered.services.into_iter().filter_map(|(turn, turns)| {
                Some((turn, DateTime::from_timestamp_millis(turns.came_at[1])?))
            });
            came_at.insert(lane, of_lane.collect());
        }
        Self { came_at }
    }

    /// For a problem found in `turn` ([`turn_of`]) at `now`: two of the product's looks ago, or
    /// longer where later looks left it waiting.
    pub fn since(
        &self,
        lane: TelemetryAiLane,
        turn: Option<&str>,
        now: DateTime<Utc>,
    ) -> DateTime<Utc> {
        let two_looks_ago = now - ChronoDuration::minutes(lane.still_found_minutes());
        turn.and_then(|turn| self.came_at.get(&lane)?.get(turn))
            .map_or(two_looks_ago, |came_at| two_looks_ago.min(*came_at))
    }

    /// What takes a turn for which that is longer than two looks ago, and since when.
    pub fn waited(
        &self,
        lane: TelemetryAiLane,
        now: DateTime<Utc>,
    ) -> (Vec<String>, Vec<DateTime<Utc>>) {
        let two_looks_ago = now - ChronoDuration::minutes(lane.still_found_minutes());
        self.came_at
            .get(&lane)
            .into_iter()
            .flatten()
            .filter(|(_, came_at)| **came_at < two_looks_ago)
            .map(|(turn, came_at)| (turn.clone(), *came_at))
            .unzip()
    }
}

#[cfg(test)]
#[path = "turns_tests.rs"]
mod tests;
