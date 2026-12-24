//! Server Impact Priority Enricher & Ranker for AI Insights
//! (Node's `InsightPriorityRanker.ts`).
//!
//! Gathers live business and user impact signals for a batch of insight
//! candidates (or persisted `AIInsight` rows) using bounded, batched,
//! tenant-scoped reads with fail-safe fallbacks:
//!
//!   1. Service tier (`Service.serviceTier`)
//!   2. SLO burn rate & remaining error budget (`ServiceLevelObjective` — both
//!      direct service SLOs and monitor SLOs attached to the service's monitors)
//!   3. Service Map blast radius (`connected_services::read_service_graph`)
//!   4. Unique affected users (`TelemetryException` + ClickHouse `ExceptionItemV3`)
//!   5. RUM frustration & conversion drop (`RumApplication` + ClickHouse `RumProductAnalyticsSessionV1`)
//!   6. FinOps cloud cost anomalies (`CloudAccount.costSummary`)
//!
//! Every signal reader is isolated and skipped when no relevant IDs/names exist
//! or the store is unavailable, so one failing dependency never fails a scan or
//! routing sweep, and projects without a pillar are never penalized.
//!
//! The order counts every signal. The figures a finding is filed with are what everybody who
//! reads it may read: an SLO, a connected service, a RUM application or a cloud account that an
//! owner or a label sets apart is not among them ([`SetApart`]).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, TimeZone, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, ParamOptions, Statement};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::connected_services::{read_service_graph, ServiceBlastRadius, ServiceGraph};
use super::impact_priority::{
    attach_impact_priority_evidence, compare_impact_priority, extract_signals_from_insight,
    normalize_service_tier, score_impact_priority, to_impact_priority_evidence,
    ImpactPriorityBlastRadiusSignal, ImpactPriorityCostSignal, ImpactPriorityEntityKind,
    ImpactPriorityInput, ImpactPriorityResult, ImpactPriorityRumSignal, ImpactPrioritySignals,
    ImpactPrioritySloSignal, ImpactPriorityWeights,
};
use super::rum_ux::interactive_read_settings;
use super::{clickhouse_time, InsightCandidate, SetApart};

pub const MAX_SERVICES_ENRICHED: usize = 200;
pub const MAX_MONITORS_ENRICHED: usize = 200;
pub const MAX_SLOS_ENRICHED: usize = 200;
pub const MAX_RUM_APPS_ENRICHED: usize = 200;
pub const MAX_CLOUD_ACCOUNTS_ENRICHED: usize = 100;
pub const MAX_EXCEPTION_LIST_STATS_IDS: usize = 200;

pub const AFFECTED_USERS_LOOKBACK_HOURS: i64 = 24;
pub const RUM_RECENT_WINDOW_HOURS: i64 = 24;
pub const RUM_MIN_RECENT_SESSIONS_FOR_CONVERSION_DROP: u64 = 10;
pub const RUM_MIN_BASELINE_SESSIONS_FOR_CONVERSION_DROP: u64 = 20;
pub const COST_ANOMALY_LOOKBACK_DAYS: i64 = 14;

/// Unmeasured `SloStatus` values ignored during SLO aggregation.
const SLO_UNMEASURED_STATUSES: [&str; 3] = ["Waiting", "Misconfigured", "Paused"];

/// A ranked insight candidate with its computed priority and signals.
#[derive(Debug, Clone)]
pub struct RankedInsightCandidate {
    pub candidate: InsightCandidate,
    pub priority: ImpactPriorityResult,
    pub signals: ImpactPrioritySignals,
}

/// Minimal persisted `AIInsight` projection needed for priority ranking in
/// routing/triage resweeps.
#[derive(Debug, Clone)]
pub struct RankableInsight {
    pub id: Uuid,
    pub fingerprint: String,
    pub title: String,
    pub severity: String,
    pub occurrence_count: i32,
    pub detected_at: DateTime<Utc>,
    pub service_name: Option<String>,
    pub telemetry_service_id: Option<Uuid>,
    pub telemetry_exception_id: Option<Uuid>,
    pub evidence: Option<Value>,
}

/// Preloaded service metadata supplied by callers that already queried `Service`.
#[derive(Debug, Clone)]
pub struct PreloadedServiceMetadata {
    pub id: Uuid,
    pub name: Option<String>,
    pub service_tier: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct EnrichedProjectImpactSignals {
    service_tier_by_id: HashMap<String, String>,
    service_id_by_name: HashMap<String, String>,
    service_name_by_id: HashMap<String, String>,
    slo_by_service_id: HashMap<String, ImpactPrioritySloSignal>,
    blast_radius_by_service_id: HashMap<String, ServiceBlastRadius>,
    affected_users_by_exception_id: HashMap<String, u64>,
    rum_by_service_name: HashMap<String, ImpactPriorityRumSignal>,
    cost_by_service_name: HashMap<String, ImpactPriorityCostSignal>,
}

impl EnrichedProjectImpactSignals {
    /// Takes the signals of the resources that `counts` says to count.
    fn weigh(&mut self, readings: &ImpactReadings, counts: &impl Fn(&str) -> bool) {
        self.slo_by_service_id = slo_signals(&readings.slos, counts);
        self.blast_radius_by_service_id = readings.service_map.blast_radius(counts);
        self.rum_by_service_name = HashMap::new();
        for rum in readings
            .rum
            .iter()
            .filter(|rum| counts(&rum.application_id))
        {
            for service_name in &rum.service_names {
                let signals = &mut self.rum_by_service_name;
                signals.insert(service_name.clone(), rum.signal.clone());
            }
        }
        self.cost_by_service_name = cost_signals(&readings.costs, counts);
    }
}

/// What was read of the services' SLOs, neighbours, applications and costs, each figure with the
/// resource it is of.
#[derive(Debug, Default)]
struct ImpactReadings {
    slos: Vec<SloReading>,
    service_map: ServiceGraph,
    rum: Vec<RumReading>,
    costs: Vec<CostReading>,
}

/// How an SLO stands that is measured on a service, or on a monitor of it.
#[derive(Debug, Clone)]
struct SloReading {
    slo_id: Uuid,
    service_id: String,
    burn_rate: Option<f64>,
    error_budget_remaining: Option<f64>,
    status: Option<String>,
}

/// What the sessions of a RUM application say, and the services it is named as.
#[derive(Debug, Clone)]
struct RumReading {
    application_id: String,
    service_names: Vec<String>,
    signal: ImpactPriorityRumSignal,
}

/// A day on which a cloud account paid more than usual for what a service is named as.
#[derive(Debug, Clone)]
struct CostReading {
    account_id: String,
    service_name: String,
    daily_increase_usd: Option<f64>,
    increase_percent: Option<f64>,
}

fn normalize_id(raw: Option<&str>) -> String {
    raw.unwrap_or_default().trim().to_ascii_lowercase()
}

fn normalize_name(raw: Option<&str>) -> String {
    raw.unwrap_or_default().trim().to_ascii_lowercase()
}

fn read_json_str<'a>(value: Option<&'a Value>, path: &[&str]) -> Option<&'a str> {
    let mut current = value?;
    for key in path {
        current = current.as_object()?.get(*key)?;
    }
    current.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn read_json_f64(value: Option<&Value>, path: &[&str]) -> Option<f64> {
    let mut current = value?;
    for key in path {
        current = current.as_object()?.get(*key)?;
    }
    json_to_finite_f64(current)
}

fn json_to_finite_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
            }
        }
        _ => None,
    }
}

fn read_non_negative_count(value: Option<&Value>) -> u64 {
    let Some(v) = value.and_then(json_to_finite_f64) else {
        return 0;
    };
    if v > 0.0 {
        v.floor() as u64
    } else {
        0
    }
}

/// Extract the normalized telemetry service ID from a candidate or insight.
pub fn extract_service_id(telemetry_service_id: Option<Uuid>, evidence: Option<&Value>) -> String {
    if let Some(id) = telemetry_service_id {
        return id.to_string().to_ascii_lowercase();
    }
    for path in [
        &["profile", "serviceId"][..],
        &["trace", "serviceId"][..],
        &["exception", "serviceId"][..],
        &["exceptionStackTrace", "serviceId"][..],
        &["log", "serviceId"][..],
        &["metric", "serviceId"][..],
        &["metricDrift", "primaryEntityId"][..],
        &["llmBadAnswer", "serviceId"][..],
        &["llmToolLoop", "serviceId"][..],
        &["llmCostRegression", "serviceId"][..],
    ] {
        if let Some(id) = read_json_str(evidence, path) {
            return id.to_ascii_lowercase();
        }
    }
    String::new()
}

/// The normalized name a finding's service is looked for by: none for a finding about a host, a
/// cluster or another resource that is no service.
fn service_name_of(candidate: &InsightCandidate) -> String {
    if candidate.is_about_no_service() {
        return String::new();
    }
    extract_service_name(candidate.service_name.as_deref(), Some(&candidate.evidence))
}

/// Extract the normalized service name from a candidate or insight.
pub fn extract_service_name(service_name: Option<&str>, evidence: Option<&Value>) -> String {
    let direct = normalize_name(service_name);
    if !direct.is_empty() {
        return direct;
    }
    if let Some(name) = evidence
        .and_then(Value::as_object)
        .and_then(|e| e.get("logSpike"))
        .and_then(Value::as_object)
        .and_then(|s| s.get("topServices"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object)
        .and_then(|first| first.get("serviceName"))
        .and_then(Value::as_str)
        .map(|s| normalize_name(Some(s)))
        .filter(|s| !s.is_empty())
    {
        return name;
    }
    for path in [
        &["llmBadAnswer", "serviceName"][..],
        &["llmToolLoop", "serviceName"][..],
        &["llmCostRegression", "serviceName"][..],
    ] {
        if let Some(name) = read_json_str(evidence, path) {
            return name.to_ascii_lowercase();
        }
    }
    String::new()
}

/// Extract a deterministic tie-break occurrence count from candidate evidence.
pub fn candidate_occurrence_count(candidate: &InsightCandidate) -> u64 {
    let ev = Some(&candidate.evidence);
    for path in [
        &["exception", "recentOccurrenceCount"][..],
        &["exception", "totalOccurrenceCount"][..],
        &["logSpike", "recentErrorCount"][..],
        &["trace", "failedSpanCount"][..],
        &["trace", "spanCount"][..],
        &["log", "errorLogCount"][..],
        &["log", "patternCount"][..],
        &["exceptionStackTrace", "occurrenceCount"][..],
        &["deployRegression", "after", "errorSpanCount"][..],
        &["profile", "functionSampleCount"][..],
        &["llmBadAnswer", "recentBadAnswerCount"][..],
        &["llmToolLoop", "totalLoopToolCalls"][..],
        &["llmToolLoop", "affectedConversationCount"][..],
        &["llmCostRegression", "recentCallCount"][..],
        &["rumFrustration", "recentFrustrationEventCount"][..],
        &["rumWebVitals", "recentSampleCount"][..],
        &["productFunnel", "recentEnteredCount"][..],
    ] {
        if let Some(v) = read_json_f64(ev, path) {
            if v > 0.0 {
                return v.floor() as u64;
            }
        }
    }
    0
}

/// Enrich, score, and rank scan candidates highest-impact first, each with
/// `evidence.impactPriority` (`InsightPriorityRanker.rankCandidates`): the order counts what is
/// `set_apart`, the evidence does not tell of it.
pub async fn rank_candidates(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    now: DateTime<Utc>,
    weights: Option<ImpactPriorityWeights>,
    set_apart: &SetApart,
) -> Vec<RankedInsightCandidate> {
    if candidates.is_empty() {
        return Vec::new();
    }

    let mut service_ids: Vec<String> = Vec::new();
    let mut service_id_seen: HashSet<String> = HashSet::new();
    let mut service_names: Vec<String> = Vec::new();
    let mut service_name_seen: HashSet<String> = HashSet::new();
    let mut exception_ids: Vec<String> = Vec::new();
    let mut exception_id_seen: HashSet<String> = HashSet::new();

    for candidate in candidates {
        let sid = extract_service_id(candidate.telemetry_service_id, Some(&candidate.evidence));
        if !sid.is_empty() && service_id_seen.insert(sid.clone()) {
            service_ids.push(sid);
        }
        let sname = service_name_of(candidate);
        if !sname.is_empty() && service_name_seen.insert(sname.clone()) {
            service_names.push(sname);
        }
        if let Some(exc_id) = candidate.telemetry_exception_id {
            let key = exc_id.to_string().to_ascii_lowercase();
            if exception_id_seen.insert(key.clone()) {
                exception_ids.push(key);
            }
        }
    }

    let (enriched, readings) = read_project_signals(
        pool,
        clickhouse,
        project_id,
        &service_ids,
        &service_names,
        &exception_ids,
        now,
        None,
    )
    .await;
    let told = (!set_apart.is_empty()).then(|| {
        let mut told = enriched.clone();
        told.weigh(&readings, &|id| !set_apart.has(id));
        told
    });
    let score = |candidate: &InsightCandidate, enriched: &EnrichedProjectImpactSignals| {
        let signals = build_signals_for_candidate(candidate, enriched);
        let input = ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: None,
            fingerprint: Some(candidate.fingerprint.clone()),
            title: Some(candidate.title.clone()),
            occurrence_count: Some(candidate_occurrence_count(candidate) as f64),
            detected_at_ms: now.timestamp_millis(),
            signals: signals.clone(),
        };
        (score_impact_priority(&input, weights), signals)
    };

    let mut scored: Vec<RankedInsightCandidate> = candidates
        .iter()
        .map(|candidate| {
            let (priority, signals) = score(candidate, &enriched);
            let evidence = match &told {
                Some(told) => {
                    let (priority, signals) = score(candidate, told);
                    to_impact_priority_evidence(&priority, &signals, now)
                }
                None => to_impact_priority_evidence(&priority, &signals, now),
            };
            let mut enriched_candidate = candidate.clone();
            attach_impact_priority_evidence(&mut enriched_candidate.evidence, &evidence);
            RankedInsightCandidate {
                candidate: enriched_candidate,
                priority,
                signals,
            }
        })
        .collect();

    scored.sort_by(|a, b| compare_impact_priority(&a.priority, &b.priority));
    scored
}

/// Convenience wrapper for `InsightScanner`: returns ranked `Vec<InsightCandidate>`
/// with `evidence.impactPriority` attached (`InsightPriorityRanker.rankCandidatesForScan`).
pub async fn rank_candidates_for_scan(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    candidates: &[InsightCandidate],
    now: DateTime<Utc>,
    set_apart: &SetApart,
) -> Vec<InsightCandidate> {
    rank_candidates(
        pool, clickhouse, project_id, candidates, now, None, set_apart,
    )
    .await
    .into_iter()
    .map(|entry| entry.candidate)
    .collect()
}

/// Rank persisted `AIInsight` rows highest-impact first for routing and triage
/// resweeps (`InsightPriorityRanker.rankInsightsForRouting`).
pub async fn rank_insights_for_routing(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    insights: Vec<RankableInsight>,
    now: DateTime<Utc>,
    preloaded_services: Option<&HashMap<String, PreloadedServiceMetadata>>,
) -> Vec<RankableInsight> {
    if insights.len() <= 1 {
        return insights;
    }

    let mut service_ids: Vec<String> = Vec::new();
    let mut service_id_seen: HashSet<String> = HashSet::new();
    let mut service_names: Vec<String> = Vec::new();
    let mut service_name_seen: HashSet<String> = HashSet::new();
    let mut exception_ids: Vec<String> = Vec::new();
    let mut exception_id_seen: HashSet<String> = HashSet::new();

    for insight in &insights {
        let sid = extract_service_id(insight.telemetry_service_id, insight.evidence.as_ref());
        if !sid.is_empty() && service_id_seen.insert(sid.clone()) {
            service_ids.push(sid);
        }
        let sname =
            extract_service_name(insight.service_name.as_deref(), insight.evidence.as_ref());
        if !sname.is_empty() && service_name_seen.insert(sname.clone()) {
            service_names.push(sname);
        }
        if let Some(exc_id) = insight.telemetry_exception_id {
            let key = exc_id.to_string().to_ascii_lowercase();
            if exception_id_seen.insert(key.clone()) {
                exception_ids.push(key);
            }
        }
    }

    let (enriched, _) = read_project_signals(
        pool,
        clickhouse,
        project_id,
        &service_ids,
        &service_names,
        &exception_ids,
        now,
        preloaded_services,
    )
    .await;

    let mut scored: Vec<(RankableInsight, ImpactPriorityResult)> = insights
        .into_iter()
        .map(|insight| {
            let signals = build_signals_for_insight(&insight, &enriched);
            let input = ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some(insight.id.to_string()),
                fingerprint: Some(insight.fingerprint.clone()),
                title: Some(insight.title.clone()),
                occurrence_count: Some(f64::from(insight.occurrence_count.max(0))),
                detected_at_ms: insight.detected_at.timestamp_millis(),
                signals,
            };
            let priority = score_impact_priority(&input, None);
            (insight, priority)
        })
        .collect();

    scored.sort_by(|(_, a), (_, b)| compare_impact_priority(a, b));
    scored.into_iter().map(|(insight, _)| insight).collect()
}

fn build_signals_for_candidate(
    candidate: &InsightCandidate,
    enriched: &EnrichedProjectImpactSignals,
) -> ImpactPrioritySignals {
    let raw_service_id =
        extract_service_id(candidate.telemetry_service_id, Some(&candidate.evidence));
    let raw_service_name = service_name_of(candidate);
    let service_id = if !raw_service_id.is_empty() {
        raw_service_id
    } else {
        enriched
            .service_id_by_name
            .get(&raw_service_name)
            .cloned()
            .unwrap_or_default()
    };
    let service_name = if !raw_service_name.is_empty() {
        raw_service_name
    } else {
        enriched
            .service_name_by_id
            .get(&service_id)
            .cloned()
            .unwrap_or_default()
    };
    let exception_id = candidate
        .telemetry_exception_id
        .map(|id| id.to_string().to_ascii_lowercase())
        .unwrap_or_default();

    let mut signals = ImpactPrioritySignals {
        severity: Some(candidate.severity.to_string()),
        ..Default::default()
    };

    if !exception_id.is_empty() {
        if let Some(&users) = enriched.affected_users_by_exception_id.get(&exception_id) {
            signals.affected_users = Some(users as f64);
        }
    }

    if !service_id.is_empty() {
        if let Some(tier) = enriched.service_tier_by_id.get(&service_id) {
            signals.service_tier = Some(tier.clone());
        }
        if let Some(slo) = enriched.slo_by_service_id.get(&service_id) {
            signals.slo = Some(slo.clone());
        }
        if let Some(blast) = enriched.blast_radius_by_service_id.get(&service_id) {
            signals.blast_radius = Some(ImpactPriorityBlastRadiusSignal {
                connected_service_count: Some(blast.connected_service_count as f64),
                dependent_service_count: Some(blast.dependent_service_count as f64),
            });
        }
    }

    if !service_name.is_empty() {
        if let Some(rum) = enriched.rum_by_service_name.get(&service_name) {
            signals.rum = Some(rum.clone());
        }
        if let Some(cost) = enriched.cost_by_service_name.get(&service_name) {
            signals.cost_delta = Some(cost.clone());
        }
    }

    if signals.cost_delta.is_none() {
        let llm_daily = read_json_f64(
            Some(&candidate.evidence),
            &["llmCostRegression", "estimatedDailyCostIncreaseUsd"],
        );
        let llm_pct = read_json_f64(
            Some(&candidate.evidence),
            &["llmCostRegression", "costIncreasePercent"],
        );
        if llm_daily.unwrap_or(0.0) > 0.0 || llm_pct.unwrap_or(0.0) > 0.0 {
            signals.cost_delta = Some(ImpactPriorityCostSignal {
                daily_cost_increase_usd: llm_daily,
                monthly_cost_increase_usd: None,
                cost_increase_percent: llm_pct,
            });
        }
    }

    if signals.rum.is_none() {
        signals.rum = extract_direct_rum_signal(Some(&candidate.evidence));
    }

    signals
}

fn extract_direct_rum_signal(evidence: Option<&Value>) -> Option<ImpactPriorityRumSignal> {
    if let Some(recent_sessions) =
        read_json_f64(evidence, &["rumFrustration", "recentSessionCount"])
    {
        if recent_sessions > 0.0 {
            let frustrated = read_json_f64(
                evidence,
                &["rumFrustration", "recentFrustratedSessionCount"],
            )
            .unwrap_or(0.0);
            return Some(ImpactPriorityRumSignal {
                frustrated_session_rate_percent: Some((frustrated / recent_sessions) * 100.0),
                ..Default::default()
            });
        }
    }

    if let Some(drop_pct) = read_json_f64(evidence, &["productFunnel", "percentagePointDrop"]) {
        if drop_pct > 0.0 {
            return Some(ImpactPriorityRumSignal {
                conversion_drop_percent: Some(drop_pct),
                ..Default::default()
            });
        }
    }

    None
}

fn build_signals_for_insight(
    insight: &RankableInsight,
    enriched: &EnrichedProjectImpactSignals,
) -> ImpactPrioritySignals {
    let mut base = extract_signals_from_insight(Some(&insight.severity), insight.evidence.as_ref());

    let raw_service_id =
        extract_service_id(insight.telemetry_service_id, insight.evidence.as_ref());
    let raw_service_name =
        extract_service_name(insight.service_name.as_deref(), insight.evidence.as_ref());
    let service_id = if !raw_service_id.is_empty() {
        raw_service_id
    } else {
        enriched
            .service_id_by_name
            .get(&raw_service_name)
            .cloned()
            .unwrap_or_default()
    };
    let service_name = if !raw_service_name.is_empty() {
        raw_service_name
    } else {
        enriched
            .service_name_by_id
            .get(&service_id)
            .cloned()
            .unwrap_or_default()
    };
    let exception_id = insight
        .telemetry_exception_id
        .map(|id| id.to_string().to_ascii_lowercase())
        .unwrap_or_default();

    if !exception_id.is_empty() {
        if let Some(&users) = enriched.affected_users_by_exception_id.get(&exception_id) {
            base.affected_users = Some(users as f64);
        }
    }

    if !service_id.is_empty() {
        if let Some(tier) = enriched.service_tier_by_id.get(&service_id) {
            base.service_tier = Some(tier.clone());
        }
        if let Some(slo) = enriched.slo_by_service_id.get(&service_id) {
            base.slo = Some(slo.clone());
        }
        if let Some(blast) = enriched.blast_radius_by_service_id.get(&service_id) {
            base.blast_radius = Some(ImpactPriorityBlastRadiusSignal {
                connected_service_count: Some(blast.connected_service_count as f64),
                dependent_service_count: Some(blast.dependent_service_count as f64),
            });
        }
    }

    if !service_name.is_empty() {
        if let Some(rum) = enriched.rum_by_service_name.get(&service_name) {
            base.rum = Some(rum.clone());
        }
        if let Some(cost) = enriched.cost_by_service_name.get(&service_name) {
            base.cost_delta = Some(cost.clone());
        }
    }

    base
}

/// The signals of the services and exceptions, every resource counted, and what they were read from.
#[allow(clippy::too_many_arguments)]
async fn read_project_signals(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    service_ids: &[String],
    service_names: &[String],
    exception_ids: &[String],
    now: DateTime<Utc>,
    preloaded_services: Option<&HashMap<String, PreloadedServiceMetadata>>,
) -> (EnrichedProjectImpactSignals, ImpactReadings) {
    let mut signals = EnrichedProjectImpactSignals::default();

    if let Some(preloaded) = preloaded_services {
        for (raw_id, svc) in preloaded {
            let id = normalize_id(Some(if raw_id.is_empty() {
                ""
            } else {
                raw_id.as_str()
            }));
            let id = if id.is_empty() {
                svc.id.to_string().to_ascii_lowercase()
            } else {
                id
            };
            let name = normalize_name(svc.name.as_deref());
            if !name.is_empty() {
                signals.service_name_by_id.insert(id.clone(), name.clone());
                signals.service_id_by_name.insert(name, id.clone());
            }
            if let Some(tier) = svc
                .service_tier
                .as_deref()
                .and_then(|t| normalize_service_tier(Some(t)))
            {
                signals
                    .service_tier_by_id
                    .insert(id, tier.as_str().to_string());
            }
        }
    }

    let requested_service_ids: Vec<String> = dedupe_bounded(service_ids, MAX_SERVICES_ENRICHED);
    let requested_service_names: Vec<String> = dedupe_bounded(service_names, MAX_SERVICES_ENRICHED);
    let requested_exception_ids: Vec<String> =
        dedupe_bounded(exception_ids, MAX_EXCEPTION_LIST_STATS_IDS);

    if requested_service_ids.is_empty()
        && requested_service_names.is_empty()
        && requested_exception_ids.is_empty()
    {
        return (signals, ImpactReadings::default());
    }

    // Step 1: Resolve service metadata first so name-only findings gain their ID and vice versa.
    read_service_metadata(
        pool,
        project_id,
        &requested_service_ids,
        &requested_service_names,
        preloaded_services,
        &mut signals,
    )
    .await;

    let mut all_service_ids_vec: Vec<String> = requested_service_ids;
    all_service_ids_vec.extend(signals.service_id_by_name.values().cloned());
    let all_service_ids = dedupe_bounded(&all_service_ids_vec, MAX_SERVICES_ENRICHED);

    let mut all_service_names_vec: Vec<String> = requested_service_names;
    all_service_names_vec.extend(signals.service_name_by_id.values().cloned());
    let all_service_names = dedupe_bounded(&all_service_names_vec, MAX_SERVICES_ENRICHED);

    // Step 2: Gather SLO, Service Map, Affected Users, RUM, and FinOps in parallel.
    let (slos, service_map, users_map, rum, costs) = tokio::join!(
        read_slos_by_service(pool, project_id, &all_service_ids),
        read_service_map(pool, project_id, &all_service_ids),
        read_affected_users_by_exception(
            pool,
            clickhouse,
            project_id,
            &requested_exception_ids,
            now
        ),
        read_rum_impact_by_service(pool, clickhouse, project_id, &all_service_names, now),
        read_cost_delta_by_service(pool, project_id, &all_service_names, now),
    );

    signals.affected_users_by_exception_id = users_map;
    let readings = ImpactReadings {
        slos,
        service_map,
        rum,
        costs,
    };
    signals.weigh(&readings, &|_| true);

    (signals, readings)
}

fn dedupe_bounded(items: &[String], limit: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim().to_ascii_lowercase();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            out.push(trimmed);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// Reads the services asked for that are not known yet, by their ids and by their names: no more
/// than are asked for, so that no other service takes the place of one of them.
async fn read_service_metadata(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[String],
    service_names: &[String],
    preloaded_services: Option<&HashMap<String, PreloadedServiceMetadata>>,
    target: &mut EnrichedProjectImpactSignals,
) {
    let missing_ids: Vec<Uuid> = service_ids
        .iter()
        .filter(|id| preloaded_services.is_none_or(|p| !p.contains_key(id.as_str())))
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let missing_names: Vec<&str> = service_names
        .iter()
        .filter(|name| !target.service_id_by_name.contains_key(*name))
        .map(String::as_str)
        .collect();

    if missing_ids.is_empty() && missing_names.is_empty() {
        return;
    }

    let rows_res = sqlx::query(
        r#"SELECT "_id", "name", "serviceTier"
           FROM "Service"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ("_id" = ANY($2)
                  OR lower(btrim("name")) IN (SELECT lower(asked) FROM unnest($3::text[]) AS asked))"#,
    )
    .bind(project_id)
    .bind(&missing_ids)
    .bind(&missing_names)
    .fetch_all(pool)
    .await;

    let rows = match rows_res {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read Service metadata for impact priority"
            );
            return;
        }
    };

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let id_str = id.to_string().to_ascii_lowercase();
        let name: Option<String> = row.try_get("name").ok().flatten();
        let tier: Option<String> = row.try_get("serviceTier").ok().flatten();

        let normalized_name = normalize_name(name.as_deref());
        if !normalized_name.is_empty() {
            target
                .service_name_by_id
                .insert(id_str.clone(), normalized_name.clone());
            target
                .service_id_by_name
                .insert(normalized_name, id_str.clone());
        }
        if let Some(normalized_tier) = tier
            .as_deref()
            .and_then(|t| normalize_service_tier(Some(t)))
        {
            target
                .service_tier_by_id
                .insert(id_str, normalized_tier.as_str().to_string());
        }
    }
}

#[derive(Default)]
struct SloAccumulator {
    seen_slo_ids: HashSet<Uuid>,
    max_burn_rate: Option<f64>,
    min_remaining: Option<f64>,
    affected_count: u64,
    is_budget_exhausted: bool,
    is_at_risk: bool,
}

async fn read_slos_by_service(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[String],
) -> Vec<SloReading> {
    let mut slos = Vec::new();
    let service_uuids: Vec<Uuid> = service_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if service_uuids.is_empty() {
        return slos;
    }

    let slo_limit = i64::try_from(MAX_SLOS_ENRICHED).unwrap_or(200);
    let monitor_limit = i64::try_from(MAX_MONITORS_ENRICHED).unwrap_or(200);

    let (direct_res, monitor_res) = tokio::join!(
        sqlx::query(
            r#"SELECT slo."_id" AS "sloId",
                      slo."currentBurnRate"::float8 AS "currentBurnRate",
                      slo."errorBudgetRemainingPercentage"::float8 AS "errorBudgetRemainingPercentage",
                      slo."sloStatus" AS "sloStatus",
                      link."serviceId" AS "serviceId"
               FROM "ServiceLevelObjective" slo
               INNER JOIN "ServiceLevelObjectiveService" link
                 ON link."serviceLevelObjectiveId" = slo."_id"
               WHERE slo."projectId" = $1
                 AND slo."deletedAt" IS NULL
                 AND slo."isEnabled" = TRUE
                 AND COALESCE(slo."isArchived", FALSE) = FALSE
                 AND link."serviceId" = ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&service_uuids)
        .bind(slo_limit)
        .fetch_all(pool),
        sqlx::query(
            r#"SELECT ms."monitorId" AS "monitorId",
                      ms."serviceId" AS "serviceId"
               FROM "MonitorService" ms
               INNER JOIN "Monitor" m
                 ON m."_id" = ms."monitorId" AND m."deletedAt" IS NULL
               WHERE m."projectId" = $1
                 AND ms."serviceId" = ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&service_uuids)
        .bind(monitor_limit)
        .fetch_all(pool),
    );

    match direct_res {
        Ok(rows) => {
            for row in rows {
                let (Ok(slo_id), Ok(service_id)) = (
                    row.try_get::<Uuid, _>("sloId"),
                    row.try_get::<Uuid, _>("serviceId"),
                ) else {
                    continue;
                };
                slos.push(slo_reading(&row, slo_id, service_id.to_string()));
            }
        }
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read direct SLO signals for impact priority"
            );
        }
    }

    match monitor_res {
        Ok(rows) => {
            let mut service_ids_by_monitor: HashMap<Uuid, Vec<String>> = HashMap::new();
            for row in rows {
                let (Ok(monitor_id), Ok(service_id)) = (
                    row.try_get::<Uuid, _>("monitorId"),
                    row.try_get::<Uuid, _>("serviceId"),
                ) else {
                    continue;
                };
                service_ids_by_monitor
                    .entry(monitor_id)
                    .or_default()
                    .push(service_id.to_string().to_ascii_lowercase());
            }

            if !service_ids_by_monitor.is_empty() {
                let monitor_ids: Vec<Uuid> = service_ids_by_monitor.keys().copied().collect();
                match sqlx::query(
                    r#"SELECT slo."_id" AS "sloId",
                              slo."currentBurnRate"::float8 AS "currentBurnRate",
                              slo."errorBudgetRemainingPercentage"::float8 AS "errorBudgetRemainingPercentage",
                              slo."sloStatus" AS "sloStatus",
                              link."monitorId" AS "monitorId"
                       FROM "ServiceLevelObjective" slo
                       INNER JOIN "ServiceLevelObjectiveMonitor" link
                         ON link."serviceLevelObjectiveId" = slo."_id"
                       WHERE slo."projectId" = $1
                         AND slo."deletedAt" IS NULL
                         AND slo."isEnabled" = TRUE
                         AND COALESCE(slo."isArchived", FALSE) = FALSE
                         AND link."monitorId" = ANY($2)
                       LIMIT $3"#,
                )
                .bind(project_id)
                .bind(&monitor_ids)
                .bind(slo_limit)
                .fetch_all(pool)
                .await
                {
                    Ok(slo_rows) => {
                        for row in slo_rows {
                            let (Ok(slo_id), Ok(monitor_id)) = (
                                row.try_get::<Uuid, _>("sloId"),
                                row.try_get::<Uuid, _>("monitorId"),
                            ) else {
                                continue;
                            };
                            let Some(linked_services) = service_ids_by_monitor.get(&monitor_id)
                            else {
                                continue;
                            };
                            for service_id in linked_services {
                                slos.push(slo_reading(&row, slo_id, service_id.clone()));
                            }
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            project_id = %project_id,
                            error = %error,
                            "AI Insights: could not read monitor SLO signals for impact priority"
                        );
                    }
                }
            }
        }
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read MonitorService links for impact priority"
            );
        }
    }

    slos
}

fn slo_reading(row: &PgRow, slo_id: Uuid, service_id: String) -> SloReading {
    let figure = |column: &str| row.try_get::<Option<f64>, _>(column).ok().flatten();
    SloReading {
        slo_id,
        service_id,
        burn_rate: figure("currentBurnRate"),
        error_budget_remaining: figure("errorBudgetRemainingPercentage"),
        status: row.try_get("sloStatus").ok().flatten(),
    }
}

/// How the SLOs of each service stand, of the SLOs that `counts` says to count.
fn slo_signals(
    slos: &[SloReading],
    counts: &impl Fn(&str) -> bool,
) -> HashMap<String, ImpactPrioritySloSignal> {
    let mut accumulators: HashMap<&str, SloAccumulator> = HashMap::new();
    for slo in slos.iter().filter(|slo| counts(&slo.slo_id.to_string())) {
        let slo_status = slo.status.as_deref();
        if slo_status.is_some_and(|status| SLO_UNMEASURED_STATUSES.contains(&status)) {
            continue;
        }
        let burn_rate = slo.burn_rate.filter(|v| v.is_finite());
        let remaining = slo.error_budget_remaining.filter(|v| v.is_finite());
        let is_exhausted = slo_status == Some("Budget Exhausted");
        let is_at_risk = slo_status == Some("At Risk");
        let is_healthy = slo_status == Some("Healthy");

        if burn_rate.is_none() && remaining.is_none() && !is_exhausted && !is_at_risk && !is_healthy
        {
            continue;
        }

        let acc = accumulators.entry(&slo.service_id).or_default();
        if !acc.seen_slo_ids.insert(slo.slo_id) {
            continue;
        }

        if let Some(burn) = burn_rate {
            let safe_burn = burn.max(0.0);
            acc.max_burn_rate = Some(
                acc.max_burn_rate
                    .map_or(safe_burn, |prev| prev.max(safe_burn)),
            );
        }
        if let Some(rem) = remaining {
            let safe_rem = rem.clamp(0.0, 100.0);
            acc.min_remaining = Some(
                acc.min_remaining
                    .map_or(safe_rem, |prev| prev.min(safe_rem)),
            );
        }
        if is_exhausted {
            acc.is_budget_exhausted = true;
        }
        if is_at_risk {
            acc.is_at_risk = true;
        }
        if is_exhausted || is_at_risk || burn_rate.is_some_and(|b| b > 1.0) {
            acc.affected_count += 1;
        }
    }

    accumulators
        .into_iter()
        .map(|(service_id, acc)| {
            let signal = ImpactPrioritySloSignal {
                max_burn_rate: acc.max_burn_rate,
                min_error_budget_remaining_percent: acc.min_remaining,
                affected_slo_count: Some(acc.affected_count as f64),
                is_budget_exhausted: Some(acc.is_budget_exhausted),
                is_at_risk: Some(acc.is_at_risk),
            };
            (service_id.to_string(), signal)
        })
        .collect()
}

async fn read_service_map(pool: &PgPool, project_id: Uuid, service_ids: &[String]) -> ServiceGraph {
    if service_ids.is_empty() {
        return ServiceGraph::default();
    }
    match read_service_graph(pool, project_id, service_ids).await {
        Ok(graph) => graph,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read Service Map blast radius for impact priority"
            );
            ServiceGraph::default()
        }
    }
}

async fn read_affected_users_by_exception(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    exception_ids: &[String],
    now: DateTime<Utc>,
) -> HashMap<String, u64> {
    let mut result = HashMap::new();
    let Some(ch) = clickhouse else {
        return result;
    };
    let exception_uuids: Vec<Uuid> = exception_ids
        .iter()
        .take(MAX_EXCEPTION_LIST_STATS_IDS)
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if exception_uuids.is_empty() {
        return result;
    }

    // Read requested exceptions plus any exceptions merged into them so merged
    // fingerprints count toward the target exception's distinct affected users.
    let rows = match sqlx::query(
        r#"SELECT "_id", "fingerprint", "mergedIntoTelemetryExceptionId"
           FROM "TelemetryException"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND ("_id" = ANY($2) OR "mergedIntoTelemetryExceptionId" = ANY($2))"#,
    )
    .bind(project_id)
    .bind(&exception_uuids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read TelemetryException fingerprints for affected users"
            );
            return result;
        }
    };

    let requested_set: HashSet<Uuid> = exception_uuids.into_iter().collect();
    let mut fingerprints: Vec<String> = Vec::new();
    let mut group_ids: Vec<String> = Vec::new();
    let mut seen_fp: HashSet<String> = HashSet::new();

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let fp: Option<String> = row.try_get("fingerprint").ok().flatten();
        let merged_into: Option<Uuid> =
            row.try_get("mergedIntoTelemetryExceptionId").ok().flatten();
        let Some(fp) = fp.filter(|f| !f.is_empty()) else {
            continue;
        };
        let group_uuid = merged_into.unwrap_or(id);
        if !requested_set.contains(&group_uuid) {
            continue;
        }
        if seen_fp.insert(fp.clone()) {
            fingerprints.push(fp);
            group_ids.push(group_uuid.to_string().to_ascii_lowercase());
        }
    }

    if fingerprints.is_empty() {
        return result;
    }

    let start_time = now - ChronoDuration::hours(AFFECTED_USERS_LOOKBACK_HOURS);
    let mut stmt = Statement::from_sql("SELECT transform(fingerprint, ");
    stmt.push_text_array_param(&fingerprints, ParamOptions::plain());
    stmt.push_sql(", ");
    stmt.push_text_array_param(&group_ids, ParamOptions::plain());
    stmt.push_sql(
        ", '') AS grp, \
         uniqIf(userId, userId != '' AND NOT ((position(userId, '[REDACTED]') > 0 OR position(userId, '***') > 0) OR match(userId, '\\\\[HASHED:(?:[0-9a-f]{16}|[0-9a-f]{8})\\\\]'))) AS users, \
         uniqIf(userId, userId != '' AND (match(userId, '\\\\[HASHED:(?:[0-9a-f]{16}|[0-9a-f]{8})\\\\]') AND NOT (position(userId, '[REDACTED]') > 0 OR position(userId, '***') > 0))) AS hiddenUsers \
         FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(start_time));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(now));
    stmt.push_sql(" AND fingerprint IN ");
    stmt.push_text_array_param(&fingerprints, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now() AND duplicateOf = '' GROUP BY grp");

    let settings = interactive_read_settings();
    let ch_rows = match ch.query_statement_json_values(&stmt, &settings).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read affected users for impact priority"
            );
            return result;
        }
    };

    let mut has_any_positive_user_count = false;
    let mut counts: HashMap<String, u64> = HashMap::new();
    for id in &requested_set {
        counts.insert(id.to_string().to_ascii_lowercase(), 0);
    }

    for row in ch_rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let key = normalize_id(obj.get("grp").and_then(Value::as_str));
        if key.is_empty() {
            continue;
        }
        let users = read_non_negative_count(obj.get("users"));
        let hidden_users = read_non_negative_count(obj.get("hiddenUsers"));
        let total = users.saturating_add(hidden_users);
        counts.insert(key, total);
        if total > 0 {
            has_any_positive_user_count = true;
        }
    }

    // Missing-signal neutrality: if none of the project's exceptions carry a userId,
    // omit affectedUsers rather than treating every exception as 0 users.
    if !has_any_positive_user_count {
        return result;
    }

    result = counts;
    result
}

async fn read_rum_impact_by_service(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    service_names: &[String],
    now: DateTime<Utc>,
) -> Vec<RumReading> {
    let mut result = Vec::new();
    let Some(ch) = clickhouse else {
        return result;
    };
    if service_names.is_empty() {
        return result;
    }

    let wanted_names: HashSet<&str> = service_names.iter().map(String::as_str).collect();
    let limit = i64::try_from(MAX_RUM_APPS_ENRICHED).unwrap_or(200);

    let apps = match sqlx::query(
        r#"SELECT "_id", "name", "appIdentifier"
           FROM "RumApplication"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read RumApplication rows for impact priority"
            );
            return result;
        }
    };

    let mut service_names_by_app_id: HashMap<String, Vec<String>> = HashMap::new();
    let mut matched_app_ids: Vec<String> = Vec::new();

    for row in apps {
        let Ok(app_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let app_id_str = app_id.to_string().to_ascii_lowercase();
        let name = normalize_name(
            row.try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .as_deref(),
        );
        let ident = normalize_name(
            row.try_get::<Option<String>, _>("appIdentifier")
                .ok()
                .flatten()
                .as_deref(),
        );

        let mut matched: Vec<String> = Vec::new();
        for cand in [ident, name] {
            if !cand.is_empty() && wanted_names.contains(cand.as_str()) && !matched.contains(&cand)
            {
                matched.push(cand);
            }
        }
        if matched.is_empty() {
            continue;
        }
        service_names_by_app_id.insert(app_id_str.clone(), matched);
        matched_app_ids.push(app_id_str);
    }

    if matched_app_ids.is_empty() {
        return result;
    }

    let recent_start = now - ChronoDuration::hours(RUM_RECENT_WINDOW_HOURS);
    let baseline_start = recent_start - ChronoDuration::hours(RUM_RECENT_WINDOW_HOURS);
    let recent_str = clickhouse_time(recent_start);
    let baseline_str = clickhouse_time(baseline_start);
    let now_str = clickhouse_time(now);

    let mut stmt = Statement::from_sql(
        "SELECT rumApplicationId AS rumApplicationId, countIf(sessionStart >= ",
    );
    stmt.push_param(ChParamType::DateTime64, recent_str.clone());
    stmt.push_sql(") AS recentSessions, countIf(sessionStart >= ");
    stmt.push_param(ChParamType::DateTime64, recent_str.clone());
    stmt.push_sql(
        " AND frustrationCount > 0) AS recentFrustratedSessions, countIf(sessionStart >= ",
    );
    stmt.push_param(ChParamType::DateTime64, recent_str.clone());
    stmt.push_sql(" AND errorCount > 0) AS recentErrorSessions, countIf(sessionStart >= ");
    stmt.push_param(ChParamType::DateTime64, recent_str.clone());
    stmt.push_sql(
        " AND pageCount > 1) AS recentEngagedSessions, sumIf(frustrationCount, sessionStart >= ",
    );
    stmt.push_param(ChParamType::DateTime64, recent_str.clone());
    stmt.push_sql(") AS recentFrustrationSum, countIf(sessionStart < ");
    stmt.push_param(ChParamType::DateTime64, recent_str.clone());
    stmt.push_sql(") AS baselineSessions, countIf(sessionStart < ");
    stmt.push_param(ChParamType::DateTime64, recent_str);
    stmt.push_sql(" AND pageCount > 1) AS baselineEngagedSessions FROM (SELECT rumApplicationId, sessionId, startTime AS sessionStart, max(frustrationCount) AS frustrationCount, max(errorCount) AS errorCount, max(pageCount) AS pageCount FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND rumApplicationId IN ");
    stmt.push_text_array_param(&matched_app_ids, ParamOptions::plain());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime64, baseline_str);
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime64, now_str);
    stmt.push_sql(" GROUP BY rumApplicationId, sessionId, startTime) GROUP BY rumApplicationId");

    let settings = interactive_read_settings();
    let ch_rows = match ch.query_statement_json_values(&stmt, &settings).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read RUM impact signals"
            );
            return result;
        }
    };

    for row in ch_rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let app_id = normalize_id(obj.get("rumApplicationId").and_then(Value::as_str));
        let Some(mapped_services) = service_names_by_app_id.get(&app_id) else {
            continue;
        };

        let recent_sessions = read_non_negative_count(obj.get("recentSessions"));
        if recent_sessions == 0 {
            continue;
        }

        let recent_frustrated = read_non_negative_count(obj.get("recentFrustratedSessions"));
        let recent_errors = read_non_negative_count(obj.get("recentErrorSessions"));
        let recent_engaged = read_non_negative_count(obj.get("recentEngagedSessions"));
        let recent_frustration_sum = read_non_negative_count(obj.get("recentFrustrationSum"));
        let baseline_sessions = read_non_negative_count(obj.get("baselineSessions"));
        let baseline_engaged = read_non_negative_count(obj.get("baselineEngagedSessions"));

        let mut conversion_drop_percent = None;
        if baseline_sessions >= RUM_MIN_BASELINE_SESSIONS_FOR_CONVERSION_DROP
            && recent_sessions >= RUM_MIN_RECENT_SESSIONS_FOR_CONVERSION_DROP
            && baseline_engaged > 0
        {
            let baseline_rate = baseline_engaged as f64 / baseline_sessions as f64;
            let recent_rate = recent_engaged as f64 / recent_sessions as f64;
            if baseline_rate > recent_rate {
                conversion_drop_percent =
                    Some(((baseline_rate - recent_rate) / baseline_rate) * 100.0);
            }
        }

        let signal = ImpactPriorityRumSignal {
            frustrated_session_rate_percent: Some(
                (recent_frustrated as f64 / recent_sessions as f64) * 100.0,
            ),
            error_session_rate_percent: Some(
                (recent_errors as f64 / recent_sessions as f64) * 100.0,
            ),
            frustration_count: Some(recent_frustration_sum as f64),
            conversion_drop_percent,
        };

        result.push(RumReading {
            service_names: mapped_services.clone(),
            application_id: app_id,
            signal,
        });
    }

    result
}

async fn read_cost_delta_by_service(
    pool: &PgPool,
    project_id: Uuid,
    service_names: &[String],
    now: DateTime<Utc>,
) -> Vec<CostReading> {
    let mut result = Vec::new();
    if service_names.is_empty() {
        return result;
    }

    let wanted_names: HashSet<&str> = service_names.iter().map(String::as_str).collect();
    let oldest_allowed = now - ChronoDuration::days(COST_ANOMALY_LOOKBACK_DAYS);
    let limit = i64::try_from(MAX_CLOUD_ACCOUNTS_ENRICHED).unwrap_or(100);

    let rows = match sqlx::query(
        r#"SELECT "_id", "costSummary"
           FROM "CloudAccount"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "costSummary" IS NOT NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not read FinOps cost delta signals"
            );
            return result;
        }
    };

    for row in rows {
        let Ok(account_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Some(summary) = row
            .try_get::<Option<Value>, _>("costSummary")
            .ok()
            .flatten()
        else {
            continue;
        };
        let Some(obj) = summary.as_object() else {
            continue;
        };

        let currency = obj
            .get("currency")
            .and_then(Value::as_str)
            .unwrap_or("USD")
            .trim();
        let is_usd = currency.eq_ignore_ascii_case("USD");
        let in_usd_obj = obj.get("inUsd").and_then(Value::as_object);
        let has_usd_figures = is_usd || in_usd_obj.is_some();

        let anomalies = if is_usd {
            obj.get("anomalies").and_then(Value::as_array)
        } else {
            in_usd_obj
                .and_then(|u| u.get("anomalies"))
                .and_then(Value::as_array)
                .or_else(|| obj.get("anomalies").and_then(Value::as_array))
        };

        let Some(anomalies) = anomalies else {
            continue;
        };

        for anomaly in anomalies {
            let Some(anom_obj) = anomaly.as_object() else {
                continue;
            };
            let service_key = normalize_name(anom_obj.get("service").and_then(Value::as_str));
            if service_key.is_empty() || !wanted_names.contains(service_key.as_str()) {
                continue;
            }
            let Some(day_str) = anom_obj.get("day").and_then(Value::as_str) else {
                continue;
            };
            let Ok(naive_day) = NaiveDate::parse_from_str(day_str.trim(), "%Y-%m-%d") else {
                continue;
            };
            let Some(naive_dt) = naive_day.and_hms_opt(0, 0, 0) else {
                continue;
            };
            let anomaly_dt = Utc.from_utc_datetime(&naive_dt);
            if anomaly_dt < oldest_allowed {
                continue;
            }

            let Some(amount) = anom_obj.get("amount").and_then(json_to_finite_f64) else {
                continue;
            };
            let Some(usual) = anom_obj.get("usual").and_then(json_to_finite_f64) else {
                continue;
            };
            let delta = amount - usual;
            if !delta.is_finite() || delta <= 0.0 {
                continue;
            }

            let daily_usd_delta = has_usd_figures.then_some(delta);
            let pct = (usual > 0.0).then_some((delta / usual) * 100.0);
            if daily_usd_delta.is_none() && pct.is_none() {
                continue;
            }

            result.push(CostReading {
                account_id: account_id.to_string(),
                service_name: service_key,
                daily_increase_usd: daily_usd_delta,
                increase_percent: pct,
            });
        }
    }

    result
}

/// The steepest increase of each service, in the accounts that `counts` says to count.
fn cost_signals(
    costs: &[CostReading],
    counts: &impl Fn(&str) -> bool,
) -> HashMap<String, ImpactPriorityCostSignal> {
    let mut result: HashMap<String, ImpactPriorityCostSignal> = HashMap::new();
    for cost in costs.iter().filter(|cost| counts(&cost.account_id)) {
        let entry = result.entry(cost.service_name.clone()).or_default();
        if let Some(d) = cost.daily_increase_usd {
            entry.daily_cost_increase_usd =
                Some(entry.daily_cost_increase_usd.map_or(d, |prev| prev.max(d)));
        }
        if let Some(p) = cost.increase_percent {
            entry.cost_increase_percent =
                Some(entry.cost_increase_percent.map_or(p, |prev| prev.max(p)));
        }
    }
    result
}

#[cfg(test)]
#[path = "priority_ranker_tests.rs"]
mod priority_ranker_tests;
