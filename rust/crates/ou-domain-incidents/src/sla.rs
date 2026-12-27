//! Incident SLA calculation, status state machine, breach scanner (SQL-prefilter parity),
//! and internal/public note reminder interval engine (`IncidentSlaStartUtil`, `IncidentSlaDue`,
//! `IncidentSlaService`).

use crate::state::{is_acknowledged_among, is_resolved_among, StateDefinition, StateTimelineRow};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// Default at-risk threshold percentage when a rule leaves it unset or zero (`80%`).
pub const DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE: i32 = 80;
/// Share of resolution window elapsed before an SLA starts in `AtRisk` (`0.8`).
pub const AT_RISK_SHARE: f64 = 0.8;

/// Incident SLA status matching `IncidentSlaStatus.ts` exact wire strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IncidentSlaStatus {
    /// Within target deadlines and below at-risk threshold.
    #[serde(rename = "On Track")]
    OnTrack,
    /// Elapsed share reached `atRiskThresholdInPercentage` (default 80%).
    #[serde(rename = "At Risk")]
    AtRisk,
    /// Response deadline passed unanswered (or responded late).
    #[serde(rename = "Response Breached")]
    ResponseBreached,
    /// Resolution deadline passed (takes precedence over `ResponseBreached`).
    #[serde(rename = "Resolution Breached")]
    ResolutionBreached,
    /// Incident resolved within both applicable deadlines.
    #[serde(rename = "Met")]
    Met,
}

/// Which deadline was breached during a breach check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IncidentSlaBreachType {
    /// Response deadline missed.
    Response,
    /// Resolution deadline missed.
    Resolution,
}

/// Stored incident SLA record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSlaRecord {
    /// SLA UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent incident UUID.
    pub incident_id: String,
    /// Matched SLA rule UUID.
    pub incident_sla_rule_id: String,
    /// Server-computed start (`incident.declaredAt || incident.createdAt`).
    pub sla_started_at: DateTime<Utc>,
    /// Server-computed response deadline (`slaStartedAt + responseTimeInMinutes`).
    pub response_deadline: Option<DateTime<Utc>>,
    /// Server-computed resolution deadline (`slaStartedAt + resolutionTimeInMinutes`).
    pub resolution_deadline: Option<DateTime<Utc>>,
    /// When the incident was first in a state that counts as acknowledged.
    pub responded_at: Option<DateTime<Utc>>,
    /// Latest resolved-or-higher timeline timestamp.
    pub resolved_at: Option<DateTime<Utc>>,
    /// Current SLA status.
    pub status: IncidentSlaStatus,
}

/// Computed initial SLA columns (`IncidentSlaStart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSlaStart {
    /// SLA start timestamp.
    pub sla_started_at: DateTime<Utc>,
    /// Response deadline if configured.
    pub response_deadline: Option<DateTime<Utc>>,
    /// Resolution deadline if configured.
    pub resolution_deadline: Option<DateTime<Utc>>,
    /// Initial computed status.
    pub status: IncidentSlaStatus,
    /// Earliest response timestamp (if already responded).
    pub responded_at: Option<DateTime<Utc>>,
    /// Latest resolution timestamp (if already resolved).
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Output of `IncidentSlaEngine::evaluate_breach_check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSlaBreachCheck {
    /// Next SLA status to write.
    pub new_status: IncidentSlaStatus,
    /// Which deadline breached (`None` when transitioning to `AtRisk`).
    pub breach_type: Option<IncidentSlaBreachType>,
}

/// Whole-minute difference matching `OneUptimeDate.getDifferenceInMinutes` (floored).
fn diff_minutes_floored(a: DateTime<Utc>, b: DateTime<Utc>) -> i64 {
    let secs = (a - b).num_seconds().abs();
    secs / 60
}

/// How much of the time from `start` to `deadline` has passed at `now`, in percent, as
/// `IncidentSlaDue.getBreachCheck` reckons it: whole minutes over whole minutes, with no
/// guard for a deadline less than a minute from the start, which gives infinity (at risk
/// at any threshold) or, at its very start, NaN (never at risk), as JavaScript's division.
fn percentage_elapsed(start: DateTime<Utc>, deadline: DateTime<Utc>, now: DateTime<Utc>) -> f64 {
    let total = diff_minutes_floored(deadline, start) as f64;
    let elapsed = diff_minutes_floored(now, start) as f64;
    (elapsed / total) * 100.0
}

/// `OneUptimeDate.isBefore`: moment's `isBefore(other, "seconds")`, which compares whole
/// seconds, so half a second past a deadline is still within its second.
fn is_before(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    a.timestamp() < b.timestamp()
}

/// `OneUptimeDate.isAfter`: moment's `isAfter(other, "seconds")`, in whole seconds.
fn is_after(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    a.timestamp() > b.timestamp()
}

/// A deadline `minutes` after `start`, for a budget Node reads as set: any but none or 0,
/// a negative one too, which puts the deadline before the start (`minutes ? addRemoveMinutes(...)
/// : undefined`, IncidentSlaStartUtil.compute and IncidentSlaService.recalculateDeadlines).
fn deadline_after(start: DateTime<Utc>, minutes: Option<i64>) -> Option<DateTime<Utc>> {
    minutes
        .filter(|&m| m != 0)
        .map(|m| start + Duration::minutes(m))
}

/// Pure SLA computation and breach/reminder scanning engine.
#[derive(Debug, Default)]
pub struct IncidentSlaEngine;

impl IncidentSlaEngine {
    /// When the incident was responded to, by its timeline: the start of its first row in a state
    /// that counts as acknowledged by the project's `states` (`is_acknowledged_among`). A state
    /// before the acknowledged one is no response, wherever the SLA comes from. Node took it for
    /// one in an SLA a person adds (`IncidentSlaStartUtil.getRespondedAt`), against its guide.
    pub fn get_responded_at(
        timeline: &[StateTimelineRow],
        states: &[StateDefinition],
    ) -> Option<DateTime<Utc>> {
        timeline
            .iter()
            .filter(|row| is_acknowledged_among(states, &row.state_id))
            .map(|row| row.starts_at)
            .min()
    }

    /// When the incident was last resolved, by its timeline (`IncidentSlaStartUtil.getResolvedAt`):
    /// the start of the latest row it became resolved with (`ResolvedStateUtil.getResolutionRows`),
    /// a row in a resolved state by the project's `states` (`is_resolved_among`) whose row before
    /// it is not. Moving on from one resolved state to another ("Resolved" to "Closed") is no new
    /// resolve.
    pub fn get_resolved_at(
        timeline: &[StateTimelineRow],
        states: &[StateDefinition],
    ) -> Option<DateTime<Utc>> {
        let mut sorted: Vec<&StateTimelineRow> = timeline.iter().collect();
        sorted.sort_by_key(|r| r.starts_at);

        let mut was_resolved = false;
        let mut resolved_at = None;
        for row in sorted {
            let is_resolved = is_resolved_among(states, &row.state_id);
            if is_resolved && !was_resolved {
                resolved_at = Some(row.starts_at);
            }
            was_resolved = is_resolved;
        }
        resolved_at
    }

    /// Computes initial SLA fields from incident timestamps, rule budgets, and existing timeline
    /// (`IncidentSlaStartUtil.compute`).
    pub fn compute_start(
        declared_at: Option<DateTime<Utc>>,
        created_at: DateTime<Utc>,
        response_time_in_minutes: Option<i64>,
        resolution_time_in_minutes: Option<i64>,
        responded_at: Option<DateTime<Utc>>,
        resolved_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> IncidentSlaStart {
        let sla_started_at = declared_at.unwrap_or(created_at);
        let response_deadline = deadline_after(sla_started_at, response_time_in_minutes);
        let resolution_deadline = deadline_after(sla_started_at, resolution_time_in_minutes);

        let mut status = IncidentSlaStatus::OnTrack;

        if let Some(resolved) = resolved_at {
            // Never responded to: the response deadline is not held against it.
            let response_met = match (response_deadline, responded_at) {
                (Some(rd), Some(resp)) => is_before(resp, rd),
                _ => true,
            };
            let resolution_met = match resolution_deadline {
                Some(res_d) => is_before(resolved, res_d),
                None => true,
            };
            if response_met && resolution_met {
                status = IncidentSlaStatus::Met;
            } else if !resolution_met {
                status = IncidentSlaStatus::ResolutionBreached;
            } else {
                status = IncidentSlaStatus::ResponseBreached;
            }
        } else if let Some(responded) = responded_at {
            if resolution_deadline.is_some_and(|deadline| is_after(now, deadline)) {
                status = IncidentSlaStatus::ResolutionBreached;
            } else if response_deadline.is_some_and(|deadline| is_after(responded, deadline)) {
                status = IncidentSlaStatus::ResponseBreached;
            } else if let Some(deadline) = resolution_deadline {
                let total = diff_minutes_floored(deadline, sla_started_at);
                let elapsed = diff_minutes_floored(now, sla_started_at);
                if total > 0 && (elapsed as f64) / (total as f64) >= AT_RISK_SHARE {
                    status = IncidentSlaStatus::AtRisk;
                }
            }
        }

        IncidentSlaStart {
            sla_started_at,
            response_deadline,
            resolution_deadline,
            status,
            responded_at,
            resolved_at,
        }
    }

    /// Marks an open SLA record as responded (idempotent: keeps first `responded_at`).
    pub fn mark_responded(sla: &mut IncidentSlaRecord, responded_at: DateTime<Utc>) -> bool {
        if sla.resolved_at.is_some() || sla.responded_at.is_some() {
            return false;
        }
        sla.responded_at = Some(responded_at);
        true
    }

    /// Marks an open SLA record as resolved and finalizes status (`ResolutionBreached`
    /// takes precedence over `ResponseBreached`; `Met` iff both deadlines met).
    pub fn mark_resolved(
        sla: &mut IncidentSlaRecord,
        resolved_at: DateTime<Utc>,
    ) -> IncidentSlaStatus {
        let mut final_status = IncidentSlaStatus::Met;

        if let Some(resp_deadline) = sla.response_deadline {
            match sla.responded_at {
                None => {
                    if is_after(resolved_at, resp_deadline) {
                        final_status = IncidentSlaStatus::ResponseBreached;
                    }
                }
                Some(resp) => {
                    if is_after(resp, resp_deadline) {
                        final_status = IncidentSlaStatus::ResponseBreached;
                    }
                }
            }
        }

        if let Some(res_deadline) = sla.resolution_deadline {
            if is_after(resolved_at, res_deadline) {
                final_status = IncidentSlaStatus::ResolutionBreached;
            }
        }

        sla.resolved_at = Some(resolved_at);
        sla.status = final_status;
        final_status
    }

    /// Moves an open SLA to the rule `rule_id`, with the deadlines its response and resolution
    /// times give, when the incident falls under another rule (a new severity). Whether it did.
    pub fn recalculate_deadlines(
        sla: &mut IncidentSlaRecord,
        rule_id: &str,
        response_time_in_minutes: Option<i64>,
        resolution_time_in_minutes: Option<i64>,
    ) -> bool {
        if sla.resolved_at.is_some() || sla.incident_sla_rule_id.eq_ignore_ascii_case(rule_id) {
            return false;
        }
        sla.incident_sla_rule_id = rule_id.to_lowercase();
        sla.response_deadline = deadline_after(sla.sla_started_at, response_time_in_minutes);
        sla.resolution_deadline = deadline_after(sla.sla_started_at, resolution_time_in_minutes);
        true
    }

    /// Exact parity with `IncidentSlaDue.getBreachCheck`:
    /// - `OnTrack` or `AtRisk` -> `ResponseBreached` when `now > response_deadline && responded_at.is_none()`.
    /// - `OnTrack` or `AtRisk` -> `ResolutionBreached` when `now > resolution_deadline` (precedence!).
    /// - `OnTrack` -> `AtRisk` when `elapsed_minutes / total_minutes * 100 >= at_risk_threshold` (default 80%).
    pub fn evaluate_breach_check(
        sla: &IncidentSlaRecord,
        at_risk_threshold_in_percentage: Option<i32>,
        now: DateTime<Utc>,
    ) -> Option<IncidentSlaBreachCheck> {
        let threshold = match at_risk_threshold_in_percentage {
            Some(v) if v != 0 => v,
            _ => DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE,
        } as f64;

        let mut new_status: Option<IncidentSlaStatus> = None;
        let mut breach_type: Option<IncidentSlaBreachType> = None;

        // 1. Response deadline
        if let Some(resp_deadline) = sla.response_deadline {
            if sla.responded_at.is_none() && sla.status != IncidentSlaStatus::ResponseBreached {
                if is_after(now, resp_deadline) {
                    new_status = Some(IncidentSlaStatus::ResponseBreached);
                    breach_type = Some(IncidentSlaBreachType::Response);
                } else if sla.status == IncidentSlaStatus::OnTrack
                    && percentage_elapsed(sla.sla_started_at, resp_deadline, now) >= threshold
                {
                    new_status = Some(IncidentSlaStatus::AtRisk);
                }
            }
        }

        // 2. Resolution deadline (takes precedence over ResponseBreached)
        if let Some(res_deadline) = sla.resolution_deadline {
            if sla.status != IncidentSlaStatus::ResolutionBreached {
                if is_after(now, res_deadline) {
                    new_status = Some(IncidentSlaStatus::ResolutionBreached);
                    breach_type = Some(IncidentSlaBreachType::Resolution);
                } else if matches!(
                    sla.status,
                    IncidentSlaStatus::OnTrack | IncidentSlaStatus::AtRisk
                ) && new_status != Some(IncidentSlaStatus::ResponseBreached)
                    && percentage_elapsed(sla.sla_started_at, res_deadline, now) >= threshold
                    && sla.status == IncidentSlaStatus::OnTrack
                {
                    new_status = Some(IncidentSlaStatus::AtRisk);
                }
            }
        }

        new_status
            .filter(|&next| next != sla.status)
            .map(|next| IncidentSlaBreachCheck {
                new_status: next,
                breach_type,
            })
    }

    /// The status of an open SLA by its deadlines alone, whatever it says so far, and the deadline
    /// it has missed: what [`Self::evaluate_breach_check`] finds for one that is on track. One that
    /// was responded to late has missed its response deadline too.
    pub fn status_by_deadlines(
        sla: &IncidentSlaRecord,
        at_risk_threshold_in_percentage: Option<i32>,
        now: DateTime<Utc>,
    ) -> IncidentSlaBreachCheck {
        let on_track = IncidentSlaRecord {
            status: IncidentSlaStatus::OnTrack,
            ..sla.clone()
        };
        let check = Self::evaluate_breach_check(&on_track, at_risk_threshold_in_percentage, now)
            .unwrap_or(IncidentSlaBreachCheck {
                new_status: IncidentSlaStatus::OnTrack,
                breach_type: None,
            });
        let was_late = (sla.responded_at.zip(sla.response_deadline))
            .is_some_and(|(responded_at, deadline)| is_after(responded_at, deadline));
        if was_late && check.breach_type.is_none() {
            return IncidentSlaBreachCheck {
                new_status: IncidentSlaStatus::ResponseBreached,
                breach_type: Some(IncidentSlaBreachType::Response),
            };
        }
        check
    }

    /// Whether the incident's owners were told already that the SLA missed its deadline of this
    /// kind. Its status says which it missed last. Before a missed resolution deadline they were
    /// told of the response deadline if they were first told of one before the other had passed.
    pub fn was_told_of(
        sla: &IncidentSlaRecord,
        missed: IncidentSlaBreachType,
        first_told_at: Option<DateTime<Utc>>,
    ) -> bool {
        match (sla.status, missed) {
            (IncidentSlaStatus::ResponseBreached, IncidentSlaBreachType::Response)
            | (IncidentSlaStatus::ResolutionBreached, IncidentSlaBreachType::Resolution) => true,
            (IncidentSlaStatus::ResolutionBreached, IncidentSlaBreachType::Response) => {
                sla.response_deadline.is_some()
                    && (first_told_at.zip(sla.resolution_deadline))
                        .is_some_and(|(told_at, deadline)| told_at < deadline)
            }
            _ => false,
        }
    }
}
