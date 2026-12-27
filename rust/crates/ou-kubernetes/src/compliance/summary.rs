//! Every cluster's hardening, kept small (#9876, Node's `KubernetesComplianceSummary`).
//!
//! Scoring every cluster on every visit would read up to 25,000 pods and every role of
//! each, so each cluster keeps a summary of its last scoring on its own record
//! (`KubernetesCluster.complianceSummary`): each framework's score, the controls that
//! fail it and how many objects fail each, and the workloads it read. It is worked out
//! from the very answer the cluster's own Compliance page draws, so the two never
//! disagree. And when a cluster is scored again (#12345): when its inventory or its
//! settings changed, when an accepted finding expires, and by its max age.

use crate::compliance::api_types::{
    ComplianceRequirementStatus, KubernetesComplianceFrameworkResponse,
    KubernetesComplianceResponse,
};
use crate::compliance::scoring::KubernetesComplianceRequirementResult;
use crate::js_builtins::{date_parse, serialize_optional_number};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

/// `KUBERNETES_COMPLIANCE_SUMMARY_VERSION`: raised when the summary changes shape, with a
/// migration that makes every cluster due.
pub const KUBERNETES_COMPLIANCE_SUMMARY_VERSION: i64 = 1;

/// `KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES`: a cluster whose inventory changed is
/// scored again this long after its last scoring at the soonest.
pub const KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES: i64 = 15;

/// `KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES`: the oldest a summary is let get when
/// nothing it reads changed.
pub const KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES: i64 = 360;

/// `KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_SPREAD_MINUTES`: the last part of the max age,
/// over which the clusters scored together are spread.
pub const KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_SPREAD_MINUTES: i64 = 60;

/// `KubernetesComplianceFailingControl`: a control that fails, and how many objects fail
/// it, what is accepted left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceFailingControl {
    /// `requirement`.
    pub requirement: String,
    /// `title`: as English writes it, for the export.
    pub title: String,
    /// `failingCount`.
    pub failing_count: u64,
}

/// `KubernetesComplianceFrameworkSummary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceFrameworkSummary {
    /// `framework`: as a setting stores it, "PSS Baseline", "CIS Kubernetes".
    pub framework: String,
    /// `fullName`.
    pub full_name: String,
    /// `score`: 0 to 100, or `null` when nothing could be evaluated.
    #[serde(serialize_with = "serialize_optional_number")]
    pub score: Option<f64>,
    /// `isTurnedOff`.
    pub is_turned_off: bool,
    /// `controlsEvaluated`.
    pub controls_evaluated: u64,
    /// `controlsPassing`.
    pub controls_passing: u64,
    /// `controlsNotEvaluated`.
    pub controls_not_evaluated: u64,
    /// `workloadsEvaluated`.
    pub workloads_evaluated: u64,
    /// `workloadsPassing`.
    pub workloads_passing: u64,
    /// `workloadsFromTemplates`: of the workloads, those read from their pod template.
    pub workloads_from_templates: u64,
    /// `acceptedCount`: findings accepted for one object (#9874).
    pub accepted_count: u64,
    /// `failingControls`: the controls that fail, in the standard's or the benchmark's
    /// order.
    pub failing_controls: Vec<KubernetesComplianceFailingControl>,
}

/// `KubernetesComplianceSummary`: what a cluster's record keeps of its last scoring.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceSummary {
    /// `version`.
    pub version: i64,
    /// `refreshedAt`: when the cluster was scored.
    pub refreshed_at: String,
    /// `kubernetesVersion`.
    pub kubernetes_version: Option<String>,
    /// `podCount`.
    pub pod_count: u64,
    /// `workloadCount`: workloads read, by the framework that read the most.
    pub workload_count: u64,
    /// `frameworks`.
    pub frameworks: Vec<KubernetesComplianceFrameworkSummary>,
}

/// `isScored`: a control that passes or fails.
fn is_scored(requirement: &KubernetesComplianceRequirementResult) -> bool {
    matches!(
        requirement.status,
        ComplianceRequirementStatus::Passing | ComplianceRequirementStatus::Failing
    )
}

fn count_of(
    requirements: &[KubernetesComplianceRequirementResult],
    keep: impl Fn(&KubernetesComplianceRequirementResult) -> bool,
) -> u64 {
    // A list's length: far below u64's bound.
    requirements
        .iter()
        .filter(|requirement| keep(requirement))
        .count() as u64
}

/// `summarizeKubernetesFramework`.
pub fn summarize_kubernetes_framework(
    framework: &KubernetesComplianceFrameworkResponse,
) -> KubernetesComplianceFrameworkSummary {
    let result = &framework.result;
    let requirements = &result.requirements;
    KubernetesComplianceFrameworkSummary {
        framework: result.framework.as_str().to_string(),
        full_name: result.full_name.clone(),
        score: if result.is_turned_off {
            None
        } else {
            result.score
        },
        is_turned_off: result.is_turned_off,
        controls_evaluated: count_of(requirements, is_scored),
        controls_passing: count_of(requirements, |requirement| {
            requirement.status == ComplianceRequirementStatus::Passing
        }),
        controls_not_evaluated: count_of(requirements, |requirement| {
            requirement.status == ComplianceRequirementStatus::NotEvaluated
        }),
        workloads_evaluated: result.workloads_evaluated,
        workloads_passing: result.workloads_passing,
        workloads_from_templates: result.workloads_from_templates.unwrap_or(0),
        accepted_count: result.accepted_count.unwrap_or(0),
        failing_controls: if result.is_turned_off {
            Vec::new()
        } else {
            requirements
                .iter()
                .filter(|requirement| requirement.status == ComplianceRequirementStatus::Failing)
                .map(|requirement| KubernetesComplianceFailingControl {
                    requirement: requirement.requirement.clone(),
                    title: requirement.title.clone(),
                    failing_count: requirement.failing_count,
                })
                .collect()
        },
    }
}

/// `toISOString`.
fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `summarizeKubernetesCompliance`: a cluster's compliance answer, as its summary keeps it.
pub fn summarize_kubernetes_compliance(
    compliance: &KubernetesComplianceResponse,
    refreshed_at: DateTime<Utc>,
) -> KubernetesComplianceSummary {
    let frameworks: Vec<KubernetesComplianceFrameworkSummary> = compliance
        .frameworks
        .iter()
        .map(summarize_kubernetes_framework)
        .collect();
    KubernetesComplianceSummary {
        version: KUBERNETES_COMPLIANCE_SUMMARY_VERSION,
        refreshed_at: iso(refreshed_at),
        kubernetes_version: compliance.kubernetes_version.clone(),
        pod_count: compliance.pod_count,
        workload_count: frameworks
            .iter()
            .map(|framework| framework.workloads_evaluated)
            .fold(0, u64::max),
        frameworks,
    }
}

/// `spreadOf`: a number in [0, 1) a text always gives the same of (32-bit FNV-1a over its
/// UTF-16 code units), where in the spread a cluster's next scoring lands.
fn spread_of(text: &str) -> f64 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    f64::from(hash) / 4_294_967_296.0
}

/// `new Date(date.getTime() + minutes * 60000)`: the time, its milliseconds cut to a
/// whole one as a Date keeps them.
fn add_minutes(time: DateTime<Utc>, minutes: f64) -> DateTime<Utc> {
    // Exact enough: a time in milliseconds is far below 2^53.
    #[allow(clippy::cast_possible_truncation)]
    let millis = (time.timestamp_millis() as f64 + minutes * 60_000.0).trunc() as i64;
    DateTime::from_timestamp_millis(millis).unwrap_or(time)
}

/// `getKubernetesComplianceSummaryNextDueAt`: when a summary just worked out is due again
/// if nothing it reads changes first - its max age, less a part of the spread its
/// cluster's id and the time it was scored pick - or sooner, when a finding it accepts
/// expires before then.
pub fn get_kubernetes_compliance_summary_next_due_at(
    cluster_id: &str,
    refreshed_at: DateTime<Utc>,
    compliance: &KubernetesComplianceResponse,
) -> DateTime<Utc> {
    let spread = spread_of(&format!("{cluster_id}|{}", iso(refreshed_at)));
    let mut due_at = add_minutes(
        refreshed_at,
        KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES as f64
            - KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_SPREAD_MINUTES as f64 * spread,
    );
    for framework in &compliance.frameworks {
        for acceptance in framework.acceptances.iter().flatten() {
            let Some(expires_at) = acceptance
                .expires_at
                .as_deref()
                .filter(|expires_at| !acceptance.is_expired && !expires_at.is_empty())
            else {
                continue;
            };
            let Some(expires_at) = date_parse(expires_at).and_then(DateTime::from_timestamp_millis)
            else {
                continue;
            };
            if expires_at > refreshed_at && expires_at < due_at {
                due_at = expires_at;
            }
        }
    }
    due_at
}

#[cfg(test)]
mod tests;
