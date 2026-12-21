//! Unified Business & User Impact Priority Scorer (0-100)
//! (Node's `ImpactPriorityScorer.ts`).
//!
//! Combines OneUptime's operational impact signals — unique affected users,
//! SLO error-budget burn, service tier, Service Map blast radius, RUM
//! frustration / conversion drop, FinOps cloud cost delta, and severity — into
//! a deterministic, explainable 0-100 priority score with missing-signal
//! renormalization and strict total-order tie-breaking.

use std::cmp::Ordering;
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Entity kind for deterministic tie-breaking (`ImpactPriorityEntityKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImpactPriorityEntityKind {
    Incident,
    Alert,
    Exception,
    Insight,
}

impl ImpactPriorityEntityKind {
    const fn tie_rank(self) -> u8 {
        match self {
            Self::Incident => 0,
            Self::Alert => 1,
            Self::Exception => 2,
            Self::Insight => 3,
        }
    }
}

/// Normalized severity (`ImpactPrioritySeverity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImpactPrioritySeverity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}

impl ImpactPrioritySeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
            Self::Info => "Info",
        }
    }

    const fn tie_rank(self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
            Self::Low => 3,
            Self::Info => 4,
        }
    }
}

/// Priority score band (`ImpactPriorityBand`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImpactPriorityBand {
    Critical,
    High,
    Medium,
    Low,
}

impl ImpactPriorityBand {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }
}

/// Service criticality tier (`ServiceTier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceTier {
    Tier1,
    Tier2,
    Tier3,
    Tier4,
}

impl ServiceTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tier1 => "Tier 1 (Critical)",
            Self::Tier2 => "Tier 2 (High)",
            Self::Tier3 => "Tier 3 (Standard)",
            Self::Tier4 => "Tier 4 (Low)",
        }
    }
}

/// The 7 priority scoring factors (`ImpactPriorityFactorKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImpactPriorityFactorKey {
    AffectedUsers,
    SloBurn,
    ServiceTier,
    BlastRadius,
    RumImpact,
    CostDelta,
    Severity,
}

impl ImpactPriorityFactorKey {
    pub const ALL: [Self; 7] = [
        Self::AffectedUsers,
        Self::SloBurn,
        Self::ServiceTier,
        Self::BlastRadius,
        Self::RumImpact,
        Self::CostDelta,
        Self::Severity,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AffectedUsers => "affectedUsers",
            Self::SloBurn => "sloBurn",
            Self::ServiceTier => "serviceTier",
            Self::BlastRadius => "blastRadius",
            Self::RumImpact => "rumImpact",
            Self::CostDelta => "costDelta",
            Self::Severity => "severity",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::AffectedUsers => "Affected Users",
            Self::SloBurn => "SLO Error-Budget Burn",
            Self::ServiceTier => "Service Tier",
            Self::BlastRadius => "Service Map Blast Radius",
            Self::RumImpact => "RUM User Experience",
            Self::CostDelta => "Cloud Cost Delta",
            Self::Severity => "Severity",
        }
    }

    pub const fn default_weight(self) -> f64 {
        match self {
            Self::AffectedUsers => 22.0,
            Self::SloBurn => 20.0,
            Self::ServiceTier => 14.0,
            Self::BlastRadius => 12.0,
            Self::RumImpact => 12.0,
            Self::CostDelta => 8.0,
            Self::Severity => 12.0,
        }
    }
}

/// Factor weights (`ImpactPriorityWeights`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImpactPriorityWeights {
    pub affected_users: f64,
    pub slo_burn: f64,
    pub service_tier: f64,
    pub blast_radius: f64,
    pub rum_impact: f64,
    pub cost_delta: f64,
    pub severity: f64,
}

impl Default for ImpactPriorityWeights {
    fn default() -> Self {
        Self {
            affected_users: ImpactPriorityFactorKey::AffectedUsers.default_weight(),
            slo_burn: ImpactPriorityFactorKey::SloBurn.default_weight(),
            service_tier: ImpactPriorityFactorKey::ServiceTier.default_weight(),
            blast_radius: ImpactPriorityFactorKey::BlastRadius.default_weight(),
            rum_impact: ImpactPriorityFactorKey::RumImpact.default_weight(),
            cost_delta: ImpactPriorityFactorKey::CostDelta.default_weight(),
            severity: ImpactPriorityFactorKey::Severity.default_weight(),
        }
    }
}

impl ImpactPriorityWeights {
    pub fn get(self, key: ImpactPriorityFactorKey) -> f64 {
        let raw = match key {
            ImpactPriorityFactorKey::AffectedUsers => self.affected_users,
            ImpactPriorityFactorKey::SloBurn => self.slo_burn,
            ImpactPriorityFactorKey::ServiceTier => self.service_tier,
            ImpactPriorityFactorKey::BlastRadius => self.blast_radius,
            ImpactPriorityFactorKey::RumImpact => self.rum_impact,
            ImpactPriorityFactorKey::CostDelta => self.cost_delta,
            ImpactPriorityFactorKey::Severity => self.severity,
        };
        if raw.is_finite() {
            raw.max(0.0)
        } else {
            0.0
        }
    }
}

/// SLO burn signal (`ImpactPrioritySloSignal`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImpactPrioritySloSignal {
    pub max_burn_rate: Option<f64>,
    pub min_error_budget_remaining_percent: Option<f64>,
    pub affected_slo_count: Option<f64>,
    pub is_budget_exhausted: Option<bool>,
    pub is_at_risk: Option<bool>,
}

/// Blast radius signal (`ImpactPriorityBlastRadiusSignal`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImpactPriorityBlastRadiusSignal {
    pub connected_service_count: Option<f64>,
    pub dependent_service_count: Option<f64>,
}

/// RUM user experience signal (`ImpactPriorityRumSignal`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImpactPriorityRumSignal {
    pub frustrated_session_rate_percent: Option<f64>,
    pub frustration_count: Option<f64>,
    pub conversion_drop_percent: Option<f64>,
    pub error_session_rate_percent: Option<f64>,
}

/// Cloud / FinOps cost delta signal (`ImpactPriorityCostSignal`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImpactPriorityCostSignal {
    pub daily_cost_increase_usd: Option<f64>,
    pub monthly_cost_increase_usd: Option<f64>,
    pub cost_increase_percent: Option<f64>,
}

/// All raw signals fed into [`score_impact_priority`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImpactPrioritySignals {
    pub affected_users: Option<f64>,
    pub total_active_users: Option<f64>,
    pub slo: Option<ImpactPrioritySloSignal>,
    pub service_tier: Option<String>,
    pub blast_radius: Option<ImpactPriorityBlastRadiusSignal>,
    pub rum: Option<ImpactPriorityRumSignal>,
    pub cost_delta: Option<ImpactPriorityCostSignal>,
    pub severity: Option<String>,
    pub severity_score: Option<f64>,
}

impl ImpactPrioritySignals {
    fn populated_field_count(&self) -> usize {
        usize::from(self.affected_users.is_some())
            + usize::from(self.total_active_users.is_some())
            + usize::from(self.slo.is_some())
            + usize::from(self.service_tier.is_some())
            + usize::from(self.blast_radius.is_some())
            + usize::from(self.rum.is_some())
            + usize::from(self.cost_delta.is_some())
            + usize::from(self.severity.is_some())
            + usize::from(self.severity_score.is_some())
    }
}

/// Input to [`score_impact_priority`].
#[derive(Debug, Clone)]
pub struct ImpactPriorityInput {
    pub entity_kind: ImpactPriorityEntityKind,
    pub id: Option<String>,
    pub fingerprint: Option<String>,
    pub title: Option<String>,
    pub occurrence_count: Option<f64>,
    pub detected_at_ms: i64,
    pub signals: ImpactPrioritySignals,
}

/// Per-factor breakdown (`ImpactPriorityFactorBreakdown`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImpactPriorityFactorBreakdown {
    pub key: ImpactPriorityFactorKey,
    pub label: &'static str,
    pub available: bool,
    pub raw_score: Option<f64>,
    pub configured_weight: f64,
    pub normalized_weight: f64,
    pub contribution: f64,
    pub summary: Option<String>,
}

/// Deterministic tie-breakers (`ImpactPriorityTieBreakers`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImpactPriorityTieBreakers {
    pub severity_rank: u8,
    pub entity_kind_rank: u8,
    pub affected_users: u64,
    pub slo_burn_rate: f64,
    pub occurrence_count: f64,
    pub detected_at_ms: i64,
    pub stable_key: String,
}

/// Computed priority score and explanation (`ImpactPriorityResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImpactPriorityResult {
    pub score: f64,
    pub exact_score: f64,
    pub band: ImpactPriorityBand,
    pub entity_kind: ImpactPriorityEntityKind,
    pub available_factor_count: usize,
    pub total_factor_count: usize,
    pub missing_factors: Vec<ImpactPriorityFactorKey>,
    pub factors: Vec<ImpactPriorityFactorBreakdown>,
    pub explanation: String,
    pub explanation_sentences: Vec<String>,
    pub tie_breakers: ImpactPriorityTieBreakers,
}

/// Persisted `evidence.impactPriority` shape (`AIInsightImpactPriorityEvidence`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactPriorityEvidence {
    pub score: f64,
    pub band: ImpactPriorityBand,
    pub explanation: String,
    pub explanation_sentences: Vec<String>,
    pub available_factor_count: usize,
    pub total_factor_count: usize,
    pub factors: Vec<ImpactPriorityFactorEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected_users: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slo_burn_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_service_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependent_service_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rum_frustrated_session_rate_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rum_conversion_drop_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_cost_increase_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_increase_percent: Option<f64>,
    pub scored_at: String,
}

/// One factor entry inside `evidence.impactPriority.factors`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactPriorityFactorEvidence {
    pub key: ImpactPriorityFactorKey,
    pub label: String,
    pub raw_score: f64,
    pub normalized_weight: f64,
    pub contribution: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

struct FactorEvaluation {
    key: ImpactPriorityFactorKey,
    available: bool,
    raw_score: Option<f64>,
    summary: Option<String>,
    sentence: Option<String>,
}

fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if !value.is_finite() {
        return min;
    }
    value.clamp(min, max)
}

/// JavaScript-compatible `Math.round(value * 10^decimals) / 10^decimals`.
fn js_round(v: f64) -> f64 {
    // JS Math.round rounds halves toward +infinity: floor(v + 0.5).
    (v + 0.5).floor()
}

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    let rounded = js_round(value * factor) / factor;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

fn read_finite(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

fn read_non_negative(value: Option<f64>) -> Option<f64> {
    read_finite(value).map(|v| v.max(0.0))
}

fn to_u64_floor(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let floored = value.floor();
    if floored >= u64::MAX as f64 {
        u64::MAX
    } else {
        floored as u64
    }
}

fn group_integer_digits(digits: &str) -> String {
    let bytes = digits.as_bytes();
    let len = bytes.len();
    if len <= 3 {
        return digits.to_string();
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, &ch) in bytes.iter().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch as char);
    }
    out
}

fn format_int(value: f64) -> String {
    let whole = to_u64_floor(js_round(value).max(0.0));
    group_integer_digits(&whole.to_string())
}

fn format_compact_number(value: f64) -> String {
    let rounded = round_to(value, 1);
    if rounded.fract() == 0.0 {
        return format_int(rounded);
    }
    let fixed = format!("{rounded:.1}");
    match fixed.find('.') {
        None => format_int(rounded),
        Some(dot) => {
            let int_part = group_integer_digits(&fixed[..dot]);
            let frac_part = &fixed[dot..];
            format!("{int_part}{frac_part}")
        }
    }
}

const fn plural<'a>(count: u64, singular: &'a str, plural_word: &'a str) -> &'a str {
    if count == 1 {
        singular
    } else {
        plural_word
    }
}

fn join_with_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

fn band_for_score(score: f64) -> ImpactPriorityBand {
    if score >= 80.0 {
        ImpactPriorityBand::Critical
    } else if score >= 60.0 {
        ImpactPriorityBand::High
    } else if score >= 35.0 {
        ImpactPriorityBand::Medium
    } else {
        ImpactPriorityBand::Low
    }
}

fn infer_severity_from_score(score: f64) -> ImpactPrioritySeverity {
    if score >= 90.0 {
        ImpactPrioritySeverity::Critical
    } else if score >= 70.0 {
        ImpactPrioritySeverity::High
    } else if score >= 40.0 {
        ImpactPrioritySeverity::Medium
    } else if score >= 15.0 {
        ImpactPrioritySeverity::Low
    } else {
        ImpactPrioritySeverity::Info
    }
}

/// Normalize severity strings across `AIInsightSeverity`, `IncidentSeverity`,
/// `AlertSeverity`, and exception labels.
pub fn normalize_severity(value: Option<&str>) -> Option<ImpactPrioritySeverity> {
    let normalized = value?.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    match normalized.as_str() {
        "critical" | "sev0" | "sev 0" | "sev-0" | "sev1" | "sev 1" | "sev-1" | "p0" | "p1"
        | "emergency" | "fatal" | "blocker" => Some(ImpactPrioritySeverity::Critical),
        "high" | "major" | "sev2" | "sev 2" | "sev-2" | "p2" | "urgent" | "error" => {
            Some(ImpactPrioritySeverity::High)
        }
        "medium" | "moderate" | "warning" | "warn" | "minor" | "sev3" | "sev 3" | "sev-3"
        | "p3" => Some(ImpactPrioritySeverity::Medium),
        "low" | "sev4" | "sev 4" | "sev-4" | "p4" | "trivial" => Some(ImpactPrioritySeverity::Low),
        "info" | "informational" | "sev5" | "sev 5" | "sev-5" | "p5" => {
            Some(ImpactPrioritySeverity::Info)
        }
        _ => None,
    }
}

/// Normalize `Service.serviceTier` values (enum values or shorthand strings).
pub fn normalize_service_tier(value: Option<&str>) -> Option<ServiceTier> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    for tier in [
        ServiceTier::Tier1,
        ServiceTier::Tier2,
        ServiceTier::Tier3,
        ServiceTier::Tier4,
    ] {
        if tier.as_str() == trimmed {
            return Some(tier);
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "tier1" | "tier 1" | "tier-1" | "tier 1 (critical)" | "critical" | "t1" => {
            Some(ServiceTier::Tier1)
        }
        "tier2" | "tier 2" | "tier-2" | "tier 2 (high)" | "high" | "t2" => Some(ServiceTier::Tier2),
        "tier3" | "tier 3" | "tier-3" | "tier 3 (standard)" | "standard" | "t3" => {
            Some(ServiceTier::Tier3)
        }
        "tier4" | "tier 4" | "tier-4" | "tier 4 (low)" | "low" | "t4" => Some(ServiceTier::Tier4),
        _ => None,
    }
}

/// Logarithmic curve (1,000+ unique users -> 100) boosted by share of active users.
pub fn score_affected_users(affected_users: f64, total_active_users: Option<f64>) -> f64 {
    let safe_users = affected_users.max(0.0);
    let log_score = if safe_users == 0.0 {
        0.0
    } else {
        clamp(
            (100.0 * (1.0 + safe_users).log10()) / 1001.0_f64.log10(),
            0.0,
            100.0,
        )
    };

    if let Some(safe_total) = read_non_negative(total_active_users) {
        if safe_total > 0.0 {
            let share = clamp(safe_users / safe_total, 0.0, 1.0);
            let share_score = clamp(share * 400.0, 0.0, 100.0);
            return round_to(log_score.max(share_score), 2);
        }
    }

    round_to(log_score, 2)
}

pub fn score_slo_burn(slo: &ImpactPrioritySloSignal) -> Option<f64> {
    let burn_rate = read_non_negative(slo.max_burn_rate);
    let remaining = read_finite(slo.min_error_budget_remaining_percent);
    let affected_count = read_non_negative(slo.affected_slo_count);
    let is_exhausted = slo.is_budget_exhausted;
    let is_at_risk = slo.is_at_risk;

    if burn_rate.is_none()
        && remaining.is_none()
        && affected_count.is_none()
        && is_exhausted.is_none()
        && is_at_risk.is_none()
    {
        return None;
    }

    let burn_score = match burn_rate {
        None => 0.0,
        Some(0.0) => 0.0,
        Some(rate) => clamp((100.0 * (1.0 + rate).log2()) / 15.4_f64.log2(), 0.0, 100.0),
    };

    let clamped_remaining = remaining.map(|r| clamp(r, 0.0, 100.0));
    let budget_score = match clamped_remaining {
        None => 0.0,
        Some(rem) => clamp(100.0 * ((100.0 - rem) / 100.0).powf(1.5), 0.0, 100.0),
    };

    let status_floor = if is_exhausted == Some(true) {
        95.0
    } else if is_at_risk == Some(true) {
        65.0
    } else {
        0.0
    };

    let mut base_score = burn_score.max(budget_score).max(status_floor);

    if base_score == 0.0
        && burn_rate.is_none()
        && clamped_remaining.is_none()
        && is_exhausted.is_none()
        && is_at_risk.is_none()
    {
        if let Some(count) = affected_count {
            if count > 0.0 {
                base_score = clamp(45.0 + (count.floor() - 1.0) * 15.0, 0.0, 100.0);
                return Some(round_to(base_score, 2));
            }
        }
    }

    let multi_slo_bonus = if base_score > 0.0 {
        match affected_count {
            Some(count) if count > 1.0 => ((count.floor() - 1.0) * 5.0).min(10.0),
            _ => 0.0,
        }
    } else {
        0.0
    };

    Some(round_to(clamp(base_score + multi_slo_bonus, 0.0, 100.0), 2))
}

pub const fn score_service_tier(tier: ServiceTier) -> f64 {
    match tier {
        ServiceTier::Tier1 => 100.0,
        ServiceTier::Tier2 => 75.0,
        ServiceTier::Tier3 => 45.0,
        ServiceTier::Tier4 => 15.0,
    }
}

pub fn score_blast_radius(blast_radius: &ImpactPriorityBlastRadiusSignal) -> Option<f64> {
    let raw_connected = read_non_negative(blast_radius.connected_service_count);
    let raw_dependent = read_non_negative(blast_radius.dependent_service_count);

    if raw_connected.is_none() && raw_dependent.is_none() {
        return None;
    }

    let connected = raw_connected
        .unwrap_or(0.0)
        .floor()
        .max(raw_dependent.unwrap_or(0.0).floor());
    let dependent = raw_dependent.map(f64::floor);

    let connected_score = if connected == 0.0 {
        0.0
    } else {
        clamp(
            (100.0 * (1.0 + connected).log2()) / 16.0_f64.log2(),
            0.0,
            100.0,
        )
    };
    let dependent_score = match dependent {
        None => 0.0,
        Some(0.0) => 0.0,
        Some(dep) => clamp((100.0 * (1.0 + dep).log2()) / 9.0_f64.log2(), 0.0, 100.0),
    };

    Some(round_to(connected_score.max(dependent_score), 2))
}

pub fn score_rum_impact(rum: &ImpactPriorityRumSignal) -> Option<f64> {
    let conversion_drop = read_non_negative(rum.conversion_drop_percent);
    let frustrated_rate = read_non_negative(rum.frustrated_session_rate_percent);
    let error_rate = read_non_negative(rum.error_session_rate_percent);
    let frustration_count = read_non_negative(rum.frustration_count);

    if conversion_drop.is_none()
        && frustrated_rate.is_none()
        && error_rate.is_none()
        && frustration_count.is_none()
    {
        return None;
    }

    let mut max_score = 0.0_f64;

    if let Some(drop_pct) = conversion_drop {
        let clamped = clamp(drop_pct, 0.0, 100.0);
        let score = if clamped == 0.0 {
            0.0
        } else {
            clamp(100.0 * (clamped / 30.0).sqrt(), 0.0, 100.0)
        };
        max_score = max_score.max(score);
    }

    if let Some(rate) = frustrated_rate {
        let clamped = clamp(rate, 0.0, 100.0);
        let score = if clamped == 0.0 {
            0.0
        } else {
            clamp(100.0 * (clamped / 50.0).sqrt(), 0.0, 100.0)
        };
        max_score = max_score.max(score);
    }

    if let Some(rate) = error_rate {
        let clamped = clamp(rate, 0.0, 100.0);
        let score = if clamped == 0.0 {
            0.0
        } else {
            clamp(100.0 * (clamped / 50.0).sqrt(), 0.0, 100.0)
        };
        max_score = max_score.max(score);
    }

    if let Some(count) = frustration_count {
        let score = if count == 0.0 {
            0.0
        } else {
            clamp(
                (100.0 * (1.0 + count).log10()) / 501.0_f64.log10(),
                0.0,
                100.0,
            )
        };
        max_score = max_score.max(score);
    }

    Some(round_to(max_score, 2))
}

pub fn score_cost_delta(cost: &ImpactPriorityCostSignal) -> Option<f64> {
    let raw_daily = read_finite(cost.daily_cost_increase_usd);
    let raw_monthly = read_finite(cost.monthly_cost_increase_usd);
    let raw_percent = read_finite(cost.cost_increase_percent);

    if raw_daily.is_none() && raw_monthly.is_none() && raw_percent.is_none() {
        return None;
    }

    let daily_usd = match (raw_daily, raw_monthly) {
        (Some(daily), _) => Some(daily.max(0.0)),
        (None, Some(monthly)) => Some(monthly.max(0.0) / 30.0),
        (None, None) => None,
    };
    let pct = raw_percent.map(|p| p.max(0.0));

    let dollar_score = daily_usd.map(|daily| {
        if daily == 0.0 {
            0.0
        } else {
            clamp(
                (100.0 * (1.0 + daily / 5.0).log10()) / (1.0 + 1000.0 / 5.0_f64).log10(),
                0.0,
                100.0,
            )
        }
    });

    let percent_score = pct.map(|p| {
        if p == 0.0 {
            0.0
        } else {
            clamp(
                (100.0 * (1.0 + p / 25.0).log10()) / (1.0 + 300.0 / 25.0_f64).log10(),
                0.0,
                100.0,
            )
        }
    });

    match (dollar_score, percent_score) {
        (Some(d), Some(p)) => Some(round_to(0.65 * d + 0.35 * p, 2)),
        (Some(d), None) => Some(round_to(d, 2)),
        (None, Some(p)) => Some(round_to(p, 2)),
        (None, None) => Some(0.0),
    }
}

pub const fn score_severity(severity: ImpactPrioritySeverity) -> f64 {
    match severity {
        ImpactPrioritySeverity::Critical => 100.0,
        ImpactPrioritySeverity::High => 80.0,
        ImpactPrioritySeverity::Medium => 50.0,
        ImpactPrioritySeverity::Low => 20.0,
        ImpactPrioritySeverity::Info => 10.0,
    }
}

/// Compute the unified 0-100 impact priority score (`ImpactPriorityScorer.score`).
pub fn score_impact_priority(
    input: &ImpactPriorityInput,
    weights: Option<ImpactPriorityWeights>,
) -> ImpactPriorityResult {
    let weights = weights.unwrap_or_default();
    let signals = &input.signals;

    let evaluations = [
        evaluate_affected_users(signals),
        evaluate_slo_burn(signals),
        evaluate_service_tier(signals),
        evaluate_blast_radius(signals),
        evaluate_rum_impact(signals),
        evaluate_cost_delta(signals),
        evaluate_severity(signals),
    ];

    let mut total_available_weight = 0.0_f64;
    let mut available_factor_count = 0_usize;
    let mut missing_factors = Vec::new();

    for eval in &evaluations {
        if eval.available {
            available_factor_count += 1;
            total_available_weight += weights.get(eval.key);
        } else {
            missing_factors.push(eval.key);
        }
    }

    let mut raw_total = 0.0_f64;
    let mut factors = Vec::with_capacity(evaluations.len());

    for eval in &evaluations {
        let configured_weight = weights.get(eval.key);
        let normalized_weight = if eval.available && total_available_weight > 0.0 {
            configured_weight / total_available_weight
        } else {
            0.0
        };
        let contribution = match (eval.available, eval.raw_score) {
            (true, Some(raw)) => raw * normalized_weight,
            _ => 0.0,
        };
        raw_total += contribution;

        factors.push(ImpactPriorityFactorBreakdown {
            key: eval.key,
            label: eval.key.label(),
            available: eval.available,
            raw_score: eval.raw_score,
            configured_weight,
            normalized_weight: round_to(normalized_weight, 4),
            contribution: round_to(contribution, 2),
            summary: eval.summary.clone(),
        });
    }

    let clamped_total = clamp(raw_total, 0.0, 100.0);
    let exact_score = round_to(clamped_total, 4);
    let score = round_to(clamped_total, 1);
    let band = band_for_score(score);

    let (explanation, explanation_sentences) =
        build_explanations(score, band, &factors, &evaluations, available_factor_count);

    let normalized_severity = resolve_severity_for_tie_break(signals);
    let affected_users = read_non_negative(signals.affected_users).map_or(0, to_u64_floor);
    let slo_burn_rate = signals
        .slo
        .as_ref()
        .and_then(|s| read_non_negative(s.max_burn_rate))
        .unwrap_or(0.0);
    let occurrence_count = read_non_negative(input.occurrence_count).unwrap_or(0.0);
    let stable_key = input
        .id
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| input.fingerprint.as_deref().filter(|s| !s.is_empty()))
        .or_else(|| input.title.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    ImpactPriorityResult {
        score,
        exact_score,
        band,
        entity_kind: input.entity_kind,
        available_factor_count,
        total_factor_count: ImpactPriorityFactorKey::ALL.len(),
        missing_factors,
        factors,
        explanation,
        explanation_sentences,
        tie_breakers: ImpactPriorityTieBreakers {
            severity_rank: normalized_severity.map_or(5, ImpactPrioritySeverity::tie_rank),
            entity_kind_rank: input.entity_kind.tie_rank(),
            affected_users,
            slo_burn_rate,
            occurrence_count,
            detected_at_ms: input.detected_at_ms,
            stable_key,
        },
    }
}

/// Deterministic total-order comparator (`Ordering::Less` => `a` ranks before `b`).
pub fn compare_impact_priority(a: &ImpactPriorityResult, b: &ImpactPriorityResult) -> Ordering {
    b.exact_score
        .total_cmp(&a.exact_score)
        .then_with(|| {
            a.tie_breakers
                .severity_rank
                .cmp(&b.tie_breakers.severity_rank)
        })
        .then_with(|| {
            a.tie_breakers
                .entity_kind_rank
                .cmp(&b.tie_breakers.entity_kind_rank)
        })
        .then_with(|| {
            b.tie_breakers
                .affected_users
                .cmp(&a.tie_breakers.affected_users)
        })
        .then_with(|| {
            b.tie_breakers
                .slo_burn_rate
                .total_cmp(&a.tie_breakers.slo_burn_rate)
        })
        .then_with(|| {
            b.tie_breakers
                .occurrence_count
                .total_cmp(&a.tie_breakers.occurrence_count)
        })
        .then_with(|| {
            b.tie_breakers
                .detected_at_ms
                .cmp(&a.tie_breakers.detected_at_ms)
        })
        .then_with(|| a.tie_breakers.stable_key.cmp(&b.tie_breakers.stable_key))
}

/// Serialize a priority result + raw signals into `evidence.impactPriority`.
pub fn to_impact_priority_evidence(
    result: &ImpactPriorityResult,
    signals: &ImpactPrioritySignals,
    scored_at: DateTime<Utc>,
) -> ImpactPriorityEvidence {
    let factors = result
        .factors
        .iter()
        .filter(|f| f.available)
        .map(|f| ImpactPriorityFactorEvidence {
            key: f.key,
            label: f.label.to_string(),
            raw_score: f.raw_score.unwrap_or(0.0),
            normalized_weight: f.normalized_weight,
            contribution: f.contribution,
            summary: f.summary.clone(),
        })
        .collect();

    let affected_users = read_non_negative(signals.affected_users).map(to_u64_floor);
    let slo_burn_rate = signals
        .slo
        .as_ref()
        .and_then(|s| read_non_negative(s.max_burn_rate))
        .map(|v| round_to(v, 2));
    let service_tier =
        normalize_service_tier(signals.service_tier.as_deref()).map(|t| t.as_str().to_string());
    let connected_service_count = signals
        .blast_radius
        .as_ref()
        .and_then(|b| read_non_negative(b.connected_service_count))
        .map(to_u64_floor);
    let dependent_service_count = signals
        .blast_radius
        .as_ref()
        .and_then(|b| read_non_negative(b.dependent_service_count))
        .map(to_u64_floor);
    let rum_frustrated_session_rate_percent = signals
        .rum
        .as_ref()
        .and_then(|r| read_non_negative(r.frustrated_session_rate_percent))
        .map(|v| round_to(clamp(v, 0.0, 100.0), 2));
    let rum_conversion_drop_percent = signals
        .rum
        .as_ref()
        .and_then(|r| read_non_negative(r.conversion_drop_percent))
        .map(|v| round_to(clamp(v, 0.0, 100.0), 2));
    let daily_cost_increase_usd = signals.cost_delta.as_ref().and_then(|c| {
        match (
            read_finite(c.daily_cost_increase_usd),
            read_finite(c.monthly_cost_increase_usd),
        ) {
            (Some(daily), _) => Some(round_to(daily.max(0.0), 2)),
            (None, Some(monthly)) => Some(round_to(monthly.max(0.0) / 30.0, 2)),
            (None, None) => None,
        }
    });
    let cost_increase_percent = signals
        .cost_delta
        .as_ref()
        .and_then(|c| read_finite(c.cost_increase_percent))
        .map(|p| round_to(p.max(0.0), 2));

    ImpactPriorityEvidence {
        score: result.score,
        band: result.band,
        explanation: result.explanation.clone(),
        explanation_sentences: result.explanation_sentences.clone(),
        available_factor_count: result.available_factor_count,
        total_factor_count: result.total_factor_count,
        factors,
        affected_users,
        slo_burn_rate,
        service_tier,
        connected_service_count,
        dependent_service_count,
        rum_frustrated_session_rate_percent,
        rum_conversion_drop_percent,
        daily_cost_increase_usd,
        cost_increase_percent,
        scored_at: scored_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    }
}

/// Safely read a persisted `impactPriority` snapshot from `AIInsight.evidence`.
pub fn from_evidence(evidence: Option<&Value>) -> Option<ImpactPriorityEvidence> {
    let raw = evidence?.as_object()?.get("impactPriority")?;
    let parsed: ImpactPriorityEvidence = serde_json::from_value(raw.clone()).ok()?;
    parsed.score.is_finite().then_some(parsed)
}

/// Hydrate scoring signals from an insight's severity and persisted `evidence.impactPriority`.
pub fn extract_signals_from_insight(
    severity: Option<&str>,
    evidence: Option<&Value>,
) -> ImpactPrioritySignals {
    let persisted = from_evidence(evidence);
    let mut signals = ImpactPrioritySignals::default();

    if let Some(sev) = severity.filter(|s| !s.is_empty()) {
        signals.severity = Some(sev.to_string());
    }

    let Some(persisted) = persisted else {
        return signals;
    };

    if let Some(users) = persisted.affected_users {
        signals.affected_users = Some(users as f64);
    }
    if let Some(burn) = persisted.slo_burn_rate {
        signals.slo = Some(ImpactPrioritySloSignal {
            max_burn_rate: Some(burn),
            ..Default::default()
        });
    }
    if let Some(tier) = persisted.service_tier {
        signals.service_tier = Some(tier);
    }
    if persisted.connected_service_count.is_some() || persisted.dependent_service_count.is_some() {
        signals.blast_radius = Some(ImpactPriorityBlastRadiusSignal {
            connected_service_count: persisted.connected_service_count.map(|v| v as f64),
            dependent_service_count: persisted.dependent_service_count.map(|v| v as f64),
        });
    }
    if persisted.rum_frustrated_session_rate_percent.is_some()
        || persisted.rum_conversion_drop_percent.is_some()
    {
        signals.rum = Some(ImpactPriorityRumSignal {
            frustrated_session_rate_percent: persisted.rum_frustrated_session_rate_percent,
            conversion_drop_percent: persisted.rum_conversion_drop_percent,
            ..Default::default()
        });
    }
    if persisted.daily_cost_increase_usd.is_some() || persisted.cost_increase_percent.is_some() {
        signals.cost_delta = Some(ImpactPriorityCostSignal {
            daily_cost_increase_usd: persisted.daily_cost_increase_usd,
            cost_increase_percent: persisted.cost_increase_percent,
            ..Default::default()
        });
    }

    signals
}

/// Compute an `ImpactPriorityResult` for an already-persisted insight row (used
/// by fallback inbox/routing ordering when no live ClickHouse enrichment runs).
pub fn score_persisted_insight(
    id: Option<&str>,
    fingerprint: Option<&str>,
    title: Option<&str>,
    severity: Option<&str>,
    occurrence_count: Option<f64>,
    detected_at_ms: i64,
    evidence: Option<&Value>,
) -> ImpactPriorityResult {
    let persisted = from_evidence(evidence);
    let mut signals = extract_signals_from_insight(severity, evidence);
    if let Some(ref persisted) = persisted {
        if persisted.available_factor_count > 0 && signals.populated_field_count() <= 1 {
            signals.severity_score = Some(clamp(persisted.score, 0.0, 100.0));
        }
    }
    let input = ImpactPriorityInput {
        entity_kind: ImpactPriorityEntityKind::Insight,
        id: id.map(str::to_string),
        fingerprint: fingerprint.map(str::to_string),
        title: title.map(str::to_string),
        occurrence_count,
        detected_at_ms,
        signals,
    };
    score_impact_priority(&input, None)
}

/// Stamp `evidence.impactPriority` into a JSON object (creating one if absent).
pub fn attach_impact_priority_evidence(
    evidence: &mut Value,
    priority_evidence: &ImpactPriorityEvidence,
) {
    let Ok(serialized) = serde_json::to_value(priority_evidence) else {
        return;
    };
    if let Some(obj) = evidence.as_object_mut() {
        obj.insert("impactPriority".to_string(), serialized);
    } else {
        let mut map = Map::new();
        map.insert("impactPriority".to_string(), serialized);
        *evidence = Value::Object(map);
    }
}

fn evaluate_affected_users(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let Some(users) = read_non_negative(signals.affected_users) else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::AffectedUsers,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let whole_users = to_u64_floor(users);
    let total_active = read_non_negative(signals.total_active_users);
    let raw_score = score_affected_users(whole_users as f64, total_active);

    if let Some(total) = total_active.filter(|&t| t > 0.0) {
        let whole_total = to_u64_floor(total);
        let pct = clamp(
            (whole_users as f64 / whole_total as f64) * 100.0,
            0.0,
            100.0,
        );
        let summary = format!(
            "{} of {} active {} ({}%)",
            format_int(whole_users as f64),
            format_int(whole_total as f64),
            plural(whole_total, "user", "users"),
            format_compact_number(pct)
        );
        let sentence = format!("Affects {summary}.");
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::AffectedUsers,
            available: true,
            raw_score: Some(raw_score),
            summary: Some(summary),
            sentence: Some(sentence),
        };
    }

    let summary = format!(
        "{} affected {}",
        format_int(whole_users as f64),
        plural(whole_users, "user", "users")
    );
    let sentence = if whole_users == 0 {
        "No affected users observed.".to_string()
    } else {
        format!(
            "Affects {} unique {}.",
            format_int(whole_users as f64),
            plural(whole_users, "user", "users")
        )
    };

    FactorEvaluation {
        key: ImpactPriorityFactorKey::AffectedUsers,
        available: true,
        raw_score: Some(raw_score),
        summary: Some(summary),
        sentence: Some(sentence),
    }
}

fn evaluate_slo_burn(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let Some(slo) = signals.slo.as_ref() else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::SloBurn,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let Some(raw_score) = score_slo_burn(slo) else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::SloBurn,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let burn_rate = read_non_negative(slo.max_burn_rate);
    let remaining = read_finite(slo.min_error_budget_remaining_percent);
    let affected_count = read_non_negative(slo.affected_slo_count);
    let is_exhausted = slo.is_budget_exhausted == Some(true);
    let is_at_risk = slo.is_at_risk == Some(true);

    let mut parts: Vec<String> = Vec::new();
    if is_exhausted {
        parts.push("SLO error budget exhausted".to_string());
    } else if is_at_risk {
        parts.push("SLO at risk".to_string());
    }
    if let Some(rate) = burn_rate.filter(|&r| r > 0.0) {
        parts.push(format!("{}x SLO burn", format_compact_number(rate)));
    }
    if let Some(rem) = remaining {
        parts.push(format!(
            "{}% error budget remaining",
            format_compact_number(clamp(rem, 0.0, 100.0))
        ));
    }
    if let Some(count) = affected_count.filter(|&c| c > 0.0) {
        if parts.is_empty() {
            let whole = to_u64_floor(count);
            parts.push(format!(
                "{} {} burning",
                format_int(whole as f64),
                plural(whole, "SLO", "SLOs")
            ));
        }
    }

    let summary = if parts.is_empty() {
        "SLOs healthy (0x burn)".to_string()
    } else {
        parts.join(", ")
    };

    let sentence = if raw_score == 0.0 {
        "Attached SLOs are healthy with no active error-budget burn.".to_string()
    } else if is_exhausted {
        match burn_rate.filter(|&r| r > 0.0) {
            Some(rate) => format!(
                "SLO error budget is exhausted while burning at {}x.",
                format_compact_number(rate)
            ),
            None => "SLO error budget is exhausted.".to_string(),
        }
    } else if let (Some(rate), Some(rem)) = (burn_rate.filter(|&r| r > 0.0), remaining) {
        format!(
            "Burning SLO error budget at {}x with {}% remaining.",
            format_compact_number(rate),
            format_compact_number(clamp(rem, 0.0, 100.0))
        )
    } else if let Some(rate) = burn_rate.filter(|&r| r > 0.0) {
        format!(
            "Burning SLO error budget at {}x.",
            format_compact_number(rate)
        )
    } else if let Some(rem) = remaining {
        format!(
            "Only {}% of SLO error budget remains.",
            format_compact_number(clamp(rem, 0.0, 100.0))
        )
    } else {
        format!("Impacting SLO compliance ({summary}).")
    };

    FactorEvaluation {
        key: ImpactPriorityFactorKey::SloBurn,
        available: true,
        raw_score: Some(raw_score),
        summary: Some(summary),
        sentence: Some(sentence),
    }
}

fn evaluate_service_tier(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let Some(tier) = normalize_service_tier(signals.service_tier.as_deref()) else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::ServiceTier,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    FactorEvaluation {
        key: ImpactPriorityFactorKey::ServiceTier,
        available: true,
        raw_score: Some(score_service_tier(tier)),
        summary: Some(format!("{} service", tier.as_str())),
        sentence: Some(format!("Impacts a {} service.", tier.as_str())),
    }
}

fn evaluate_blast_radius(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let Some(blast) = signals.blast_radius.as_ref() else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::BlastRadius,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let Some(raw_score) = score_blast_radius(blast) else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::BlastRadius,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let raw_connected = read_non_negative(blast.connected_service_count);
    let raw_dependent = read_non_negative(blast.dependent_service_count);
    let connected =
        to_u64_floor(raw_connected.unwrap_or(0.0)).max(to_u64_floor(raw_dependent.unwrap_or(0.0)));
    let dependent = raw_dependent.map(to_u64_floor);

    let summary = if connected == 0 && dependent.unwrap_or(0) == 0 {
        "0 connected services".to_string()
    } else if let Some(dep) = dependent.filter(|&d| d > 0) {
        if raw_connected.is_some() {
            format!(
                "{} connected {} ({} upstream {})",
                format_int(connected as f64),
                plural(connected, "service", "services"),
                format_int(dep as f64),
                plural(dep, "caller", "callers")
            )
        } else {
            format!(
                "{} upstream {}",
                format_int(dep as f64),
                plural(dep, "caller", "callers")
            )
        }
    } else {
        format!(
            "{} connected {}",
            format_int(connected as f64),
            plural(connected, "service", "services")
        )
    };

    let sentence = if connected == 0 && dependent.unwrap_or(0) == 0 {
        "Isolated service with no connected Service Map neighbors.".to_string()
    } else {
        format!("Service Map blast radius spans {summary}.")
    };

    FactorEvaluation {
        key: ImpactPriorityFactorKey::BlastRadius,
        available: true,
        raw_score: Some(raw_score),
        summary: Some(summary),
        sentence: Some(sentence),
    }
}

fn evaluate_rum_impact(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let Some(rum) = signals.rum.as_ref() else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::RumImpact,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let Some(raw_score) = score_rum_impact(rum) else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::RumImpact,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let conversion_drop = read_non_negative(rum.conversion_drop_percent);
    let frustrated_rate = read_non_negative(rum.frustrated_session_rate_percent);
    let error_rate = read_non_negative(rum.error_session_rate_percent);
    let frustration_count = read_non_negative(rum.frustration_count);

    let mut parts: Vec<String> = Vec::new();
    if let Some(drop_pct) = conversion_drop.filter(|&v| v > 0.0) {
        parts.push(format!(
            "{}% conversion drop",
            format_compact_number(clamp(drop_pct, 0.0, 100.0))
        ));
    }
    if let Some(rate) = frustrated_rate.filter(|&v| v > 0.0) {
        parts.push(format!(
            "{}% frustrated sessions",
            format_compact_number(clamp(rate, 0.0, 100.0))
        ));
    }
    if let Some(rate) = error_rate.filter(|&v| v > 0.0) {
        parts.push(format!(
            "{}% error sessions",
            format_compact_number(clamp(rate, 0.0, 100.0))
        ));
    }
    if let Some(count) = frustration_count.filter(|&v| v > 0.0) {
        if frustrated_rate.is_none() {
            let whole = to_u64_floor(count);
            parts.push(format!(
                "{} RUM frustration {}",
                format_int(whole as f64),
                plural(whole, "signal", "signals")
            ));
        }
    }

    let summary = if parts.is_empty() {
        "no RUM frustration detected".to_string()
    } else {
        parts.join(", ")
    };
    let sentence = if parts.is_empty() {
        "RUM telemetry shows no elevated frustration or conversion drop.".to_string()
    } else {
        format!("RUM telemetry shows {}.", join_with_and(&parts))
    };

    FactorEvaluation {
        key: ImpactPriorityFactorKey::RumImpact,
        available: true,
        raw_score: Some(raw_score),
        summary: Some(summary),
        sentence: Some(sentence),
    }
}

fn evaluate_cost_delta(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let Some(cost) = signals.cost_delta.as_ref() else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::CostDelta,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let Some(raw_score) = score_cost_delta(cost) else {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::CostDelta,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    };

    let raw_daily = read_finite(cost.daily_cost_increase_usd);
    let raw_monthly = read_finite(cost.monthly_cost_increase_usd);
    let raw_percent = read_finite(cost.cost_increase_percent);

    let daily_usd = match (raw_daily, raw_monthly) {
        (Some(daily), _) => Some(daily.max(0.0)),
        (None, Some(monthly)) => Some(monthly.max(0.0) / 30.0),
        (None, None) => None,
    };
    let pct = raw_percent.map(|p| p.max(0.0));

    if raw_score == 0.0 {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::CostDelta,
            available: true,
            raw_score: Some(0.0),
            summary: Some("no cloud cost increase".to_string()),
            sentence: Some("No cloud spend increase detected.".to_string()),
        };
    }

    let dollar_part = daily_usd
        .filter(|&d| d > 0.0)
        .map(|d| format!("${}/day", format_compact_number(d)));
    let pct_part = pct
        .filter(|&p| p > 0.0)
        .map(|p| format!("+{}%", format_compact_number(p)));

    let (summary, sentence) = match (dollar_part, pct_part) {
        (Some(d), Some(p)) => (
            format!("+{d} cloud spend ({p})"),
            format!("Cloud spend increased by {d} ({p} vs baseline)."),
        ),
        (Some(d), None) => (
            format!("+{d} cloud spend"),
            format!("Cloud spend increased by {d}."),
        ),
        (None, Some(p)) => (
            format!("{p} cloud spend increase"),
            format!("Cloud spend increased by {p} vs baseline."),
        ),
        (None, None) => (
            "no cloud cost increase".to_string(),
            "No cloud spend increase detected.".to_string(),
        ),
    };

    FactorEvaluation {
        key: ImpactPriorityFactorKey::CostDelta,
        available: true,
        raw_score: Some(raw_score),
        summary: Some(summary),
        sentence: Some(sentence),
    }
}

fn evaluate_severity(signals: &ImpactPrioritySignals) -> FactorEvaluation {
    let direct_score = read_finite(signals.severity_score);
    let normalized = normalize_severity(signals.severity.as_deref());

    if direct_score.is_none() && normalized.is_none() {
        return FactorEvaluation {
            key: ImpactPriorityFactorKey::Severity,
            available: false,
            raw_score: None,
            summary: None,
            sentence: None,
        };
    }

    let raw_score = match direct_score {
        Some(score) => round_to(clamp(score, 0.0, 100.0), 2),
        None => normalized.map_or(10.0, score_severity),
    };
    let label = normalized.unwrap_or_else(|| infer_severity_from_score(raw_score));

    FactorEvaluation {
        key: ImpactPriorityFactorKey::Severity,
        available: true,
        raw_score: Some(raw_score),
        summary: Some(format!("{} severity", label.as_str())),
        sentence: Some(format!("Reported with {} severity.", label.as_str())),
    }
}

fn resolve_severity_for_tie_break(
    signals: &ImpactPrioritySignals,
) -> Option<ImpactPrioritySeverity> {
    if let Some(normalized) = normalize_severity(signals.severity.as_deref()) {
        return Some(normalized);
    }
    read_finite(signals.severity_score)
        .map(|score| infer_severity_from_score(clamp(score, 0.0, 100.0)))
}

fn build_explanations(
    score: f64,
    band: ImpactPriorityBand,
    factors: &[ImpactPriorityFactorBreakdown],
    evaluations: &[FactorEvaluation],
    available_factor_count: usize,
) -> (String, Vec<String>) {
    let formatted_score = format_compact_number(score);
    if available_factor_count == 0 {
        let sentence = format!(
            "{} impact priority ({formatted_score}/100): no impact signals were available to score.",
            band.as_str()
        );
        return (sentence.clone(), vec![sentence]);
    }

    let eval_by_key: HashMap<ImpactPriorityFactorKey, &FactorEvaluation> =
        evaluations.iter().map(|e| (e.key, e)).collect();

    let mut contributing: Vec<&ImpactPriorityFactorBreakdown> = factors
        .iter()
        .filter(|f| f.available && f.contribution > 0.0)
        .collect();
    contributing.sort_by(|a, b| {
        b.contribution
            .total_cmp(&a.contribution)
            .then_with(|| {
                b.raw_score
                    .unwrap_or(0.0)
                    .total_cmp(&a.raw_score.unwrap_or(0.0))
            })
            .then_with(|| a.key.as_str().cmp(b.key.as_str()))
    });

    let top_drivers: Vec<String> = contributing
        .iter()
        .take(3)
        .map(|f| f.summary.clone().unwrap_or_else(|| f.label.to_string()))
        .collect();

    let lead_sentence = if !top_drivers.is_empty() {
        format!(
            "{} impact priority ({formatted_score}/100): driven by {}.",
            band.as_str(),
            join_with_and(&top_drivers)
        )
    } else {
        format!(
            "{} impact priority ({formatted_score}/100): evaluated {} {} with minimal active impact.",
            band.as_str(),
            available_factor_count,
            plural(available_factor_count as u64, "signal", "signals")
        )
    };

    let ordered_for_details: Vec<&ImpactPriorityFactorBreakdown> = if !contributing.is_empty() {
        contributing
    } else {
        factors.iter().filter(|f| f.available).collect()
    };

    let mut sentences = Vec::with_capacity(1 + ordered_for_details.len());
    sentences.push(lead_sentence.clone());
    for factor in ordered_for_details {
        if let Some(sentence) = eval_by_key
            .get(&factor.key)
            .and_then(|e| e.sentence.as_deref())
        {
            sentences.push(sentence.to_string());
        }
    }

    (lead_sentence, sentences)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renormalizes_missing_signals_without_penalizing_single_pillar_projects() {
        let result = score_impact_priority(
            &ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("a".to_string()),
                fingerprint: None,
                title: None,
                occurrence_count: Some(1.0),
                detected_at_ms: 1_700_000_000_000,
                signals: ImpactPrioritySignals {
                    severity: Some("Critical".to_string()),
                    ..Default::default()
                },
            },
            None,
        );
        assert_eq!(result.score, 100.0);
        assert_eq!(result.band, ImpactPriorityBand::Critical);
        assert_eq!(result.available_factor_count, 1);
        assert_eq!(result.missing_factors.len(), 6);
        assert!(result
            .explanation
            .starts_with("Critical impact priority (100/100): driven by Critical severity."));
    }

    #[test]
    fn combines_tier1_slo_burn_users_blast_radius_rum_and_cost() {
        let high = score_impact_priority(
            &ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("high".to_string()),
                fingerprint: None,
                title: None,
                occurrence_count: Some(10.0),
                detected_at_ms: 1_700_000_000_000,
                signals: ImpactPrioritySignals {
                    affected_users: Some(500.0),
                    slo: Some(ImpactPrioritySloSignal {
                        max_burn_rate: Some(14.4),
                        min_error_budget_remaining_percent: Some(5.0),
                        affected_slo_count: Some(2.0),
                        is_budget_exhausted: Some(false),
                        is_at_risk: Some(true),
                    }),
                    service_tier: Some("Tier 1 (Critical)".to_string()),
                    blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                        connected_service_count: Some(8.0),
                        dependent_service_count: Some(5.0),
                    }),
                    rum: Some(ImpactPriorityRumSignal {
                        frustrated_session_rate_percent: Some(30.0),
                        conversion_drop_percent: Some(20.0),
                        ..Default::default()
                    }),
                    cost_delta: Some(ImpactPriorityCostSignal {
                        daily_cost_increase_usd: Some(250.0),
                        cost_increase_percent: Some(120.0),
                        ..Default::default()
                    }),
                    severity: Some("High".to_string()),
                    ..Default::default()
                },
            },
            None,
        );
        let low = score_impact_priority(
            &ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("low".to_string()),
                fingerprint: None,
                title: None,
                occurrence_count: Some(10.0),
                detected_at_ms: 1_700_000_000_000,
                signals: ImpactPrioritySignals {
                    service_tier: Some("Tier 4 (Low)".to_string()),
                    severity: Some("Critical".to_string()),
                    ..Default::default()
                },
            },
            None,
        );
        assert_eq!(high.available_factor_count, 7);
        assert!(
            high.score > 80.0,
            "expected critical band, got {}",
            high.score
        );
        assert_eq!(high.band, ImpactPriorityBand::Critical);
        assert_eq!(compare_impact_priority(&high, &low), Ordering::Less);
    }

    #[test]
    fn round_trips_evidence_snapshot() {
        let signals = ImpactPrioritySignals {
            affected_users: Some(42.0),
            service_tier: Some("tier1".to_string()),
            severity: Some("High".to_string()),
            ..Default::default()
        };
        let res = score_impact_priority(
            &ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Insight,
                id: Some("ins-1".to_string()),
                fingerprint: None,
                title: None,
                occurrence_count: Some(3.0),
                detected_at_ms: 1_700_000_000_000,
                signals: signals.clone(),
            },
            None,
        );
        let evidence_struct = to_impact_priority_evidence(&res, &signals, Utc::now());
        let mut raw = serde_json::json!({"someOther": true});
        attach_impact_priority_evidence(&mut raw, &evidence_struct);
        let parsed = from_evidence(Some(&raw));
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(p.score, res.score);
            assert_eq!(p.affected_users, Some(42));
            assert_eq!(p.service_tier.as_deref(), Some("Tier 1 (Critical)"));
        }
    }
}

#[cfg(test)]
#[path = "impact_priority_tests.rs"]
mod impact_priority_tests;
