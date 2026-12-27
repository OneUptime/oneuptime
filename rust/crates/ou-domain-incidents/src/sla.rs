//! Incident SLA calculation, status state machine, breach scanner (SQL-prefilter parity),
//! and internal/public note reminder interval engine (`IncidentSlaStartUtil`, `IncidentSlaDue`,
//! `IncidentSlaService`).

use crate::state::{
    is_acknowledged_among, is_resolved_among, IncidentRecord, StateDefinition, StateTimelineRow,
};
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

/// Which kind of SLA note reminder is being checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IncidentSlaNoteKind {
    /// Internal team note reminder.
    Internal,
    /// Public status-page note reminder.
    Public,
}

/// SLA rule definition matched against an incident.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSlaRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Rule name.
    pub name: String,
    /// Evaluation priority order (ascending).
    pub order: i32,
    /// Whether rule is enabled.
    pub is_enabled: bool,
    /// Optional severity IDs filter (empty matches any).
    pub incident_severity_ids: Vec<String>,
    /// Optional monitor IDs filter (empty matches any).
    pub monitor_ids: Vec<String>,
    /// Optional label IDs filter (empty matches any).
    pub label_ids: Vec<String>,
    /// Optional response time budget in minutes.
    pub response_time_in_minutes: Option<i64>,
    /// Optional resolution time budget in minutes.
    pub resolution_time_in_minutes: Option<i64>,
    /// At-risk threshold percentage (default 80 when `None` or `0`).
    pub at_risk_threshold_in_percentage: Option<i32>,
    /// Optional internal note reminder interval in minutes.
    pub internal_note_reminder_interval_in_minutes: Option<i64>,
    /// Optional public note reminder interval in minutes.
    pub public_note_reminder_interval_in_minutes: Option<i64>,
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
    /// Last internal note reminder sent timestamp.
    pub last_internal_note_reminder_sent_at: Option<DateTime<Utc>>,
    /// Last public note reminder sent timestamp.
    pub last_public_note_reminder_sent_at: Option<DateTime<Utc>>,
    /// Soft-delete timestamp (`None` when active).
    pub deleted_at: Option<DateTime<Utc>>,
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

/// `ABS(EXTRACT(EPOCH FROM interval))`: an interval's length in seconds, fractions kept.
fn epoch_seconds(interval: Duration) -> f64 {
    let interval = interval.abs();
    interval.num_seconds() as f64 + f64::from(interval.subsec_nanos()) / 1e9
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

    /// Evaluates priority-ordered SLA rules and returns the first matching enabled rule.
    ///
    /// A rule is matched by its severities, monitors and incident labels only, as the legacy
    /// part of Node's `IncidentSlaRuleService.doesIncidentMatchLegacyRule` matches them. The
    /// rest of Node's rule is not ported, as its record here has no field for it: the labels
    /// of the incident's monitors (`monitorLabels`), the title and description patterns
    /// (`incidentTitlePattern`, `incidentDescriptionPattern`) and the `criteria` that
    /// `RuleCriteriaMatcher.matchesWithLegacy` reads first. A rule using any of them matches
    /// more incidents here than in Node until they are ported.
    pub fn find_matching_rule<'a>(
        rules: &'a [IncidentSlaRuleRecord],
        incident: &IncidentRecord,
    ) -> Option<&'a IncidentSlaRuleRecord> {
        let mut sorted: Vec<&IncidentSlaRuleRecord> =
            rules.iter().filter(|r| r.is_enabled).collect();
        sorted.sort_by_key(|r| (r.order, &r.id));

        sorted.into_iter().find(|rule| {
            if !rule.incident_severity_ids.is_empty() {
                let Some(sev) = incident.incident_severity_id.as_deref() else {
                    return false;
                };
                if !rule
                    .incident_severity_ids
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(sev))
                {
                    return false;
                }
            }
            if !rule.monitor_ids.is_empty()
                && !rule.monitor_ids.iter().any(|rm| {
                    incident
                        .monitor_ids
                        .iter()
                        .any(|im| im.eq_ignore_ascii_case(rm))
                })
            {
                return false;
            }
            if !rule.label_ids.is_empty()
                && !rule.label_ids.iter().any(|rl| {
                    incident
                        .label_ids
                        .iter()
                        .any(|il| il.eq_ignore_ascii_case(rl))
                })
            {
                return false;
            }
            true
        })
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

    /// Recalculates deadlines when an incident's matching SLA rule changes (e.g. severity change).
    pub fn recalculate_deadlines(
        sla: &mut IncidentSlaRecord,
        new_rule: &IncidentSlaRuleRecord,
    ) -> bool {
        if sla.resolved_at.is_some() || sla.incident_sla_rule_id.eq_ignore_ascii_case(&new_rule.id)
        {
            return false;
        }
        sla.incident_sla_rule_id = new_rule.id.to_lowercase();
        sla.response_deadline =
            deadline_after(sla.sla_started_at, new_rule.response_time_in_minutes);
        sla.resolution_deadline =
            deadline_after(sla.sla_started_at, new_rule.resolution_time_in_minutes);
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

    /// SQL-prefilter equivalent of `IncidentSlaDue.getBreachCheckStatement`:
    /// filters open SLAs (`resolved_at.is_none() && deleted_at.is_none() && status in {OnTrack, AtRisk}`),
    /// applies `100 * elapsed_sec >= threshold * (deadline_sec - 60)` prefilter, orders by `_id ASC`
    /// past `after_id` with `limit`, and returns candidate IDs.
    pub fn prefilter_ids_due_for_breach_check<'a>(
        slas: &'a [IncidentSlaRecord],
        rules: &[IncidentSlaRuleRecord],
        now: DateTime<Utc>,
        after_id: Option<&str>,
        limit: usize,
    ) -> Vec<&'a IncidentSlaRecord> {
        let mut candidates: Vec<&IncidentSlaRecord> = slas
            .iter()
            .filter(|sla| {
                if sla.resolved_at.is_some() || sla.deleted_at.is_some() {
                    return false;
                }
                if !matches!(
                    sla.status,
                    IncidentSlaStatus::OnTrack | IncidentSlaStatus::AtRisk
                ) {
                    return false;
                }
                if let Some(after) = after_id {
                    if sla.id.as_str() <= after {
                        return false;
                    }
                }
                let threshold = rules
                    .iter()
                    .find(|r| r.id.eq_ignore_ascii_case(&sla.incident_sla_rule_id))
                    .and_then(|r| r.at_risk_threshold_in_percentage)
                    .filter(|&v| v != 0)
                    .unwrap_or(DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE)
                    as f64;
                let elapsed_sec = epoch_seconds(now - sla.sla_started_at);

                let at_risk_of = |deadline: Option<DateTime<Utc>>| -> bool {
                    let Some(d) = deadline else {
                        return false;
                    };
                    let deadline_sec = epoch_seconds(d - sla.sla_started_at);
                    threshold < 0.0 || 100.0 * elapsed_sec >= threshold * (deadline_sec - 60.0)
                };

                let resp_breached =
                    sla.responded_at.is_none() && sla.response_deadline.is_some_and(|d| d < now);
                let res_breached = sla.resolution_deadline.is_some_and(|d| d < now);
                let on_track_at_risk = sla.status == IncidentSlaStatus::OnTrack
                    && ((sla.responded_at.is_none() && at_risk_of(sla.response_deadline))
                        || at_risk_of(sla.resolution_deadline));

                resp_breached || res_breached || on_track_at_risk
            })
            .collect();

        candidates.sort_by(|a, b| a.id.cmp(&b.id));
        candidates.truncate(limit);
        candidates
    }

    /// Exact parity with `IncidentSlaDue.isNoteReminderDue`:
    /// triggers when `now - COALESCE(last_sent_at, sla_started_at) >= interval_in_minutes`.
    pub fn is_note_reminder_due(
        interval_in_minutes: Option<i64>,
        last_sent_at: Option<DateTime<Utc>>,
        sla_started_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(interval) = interval_in_minutes else {
            return false;
        };
        if interval == 0 {
            return false;
        }
        if interval < 0 {
            return true;
        }
        let anchor = last_sent_at.unwrap_or(sla_started_at);
        diff_minutes_floored(now, anchor) >= interval
    }

    /// Scans open SLAs due for an internal or public note reminder, ordered by `_id ASC`.
    pub fn scan_due_for_note_reminder<'a>(
        slas: &'a [IncidentSlaRecord],
        rules: &[IncidentSlaRuleRecord],
        kind: IncidentSlaNoteKind,
        now: DateTime<Utc>,
        after_id: Option<&str>,
        limit: usize,
    ) -> Vec<&'a IncidentSlaRecord> {
        let mut due: Vec<&IncidentSlaRecord> = slas
            .iter()
            .filter(|sla| {
                if sla.resolved_at.is_some() || sla.deleted_at.is_some() {
                    return false;
                }
                if let Some(after) = after_id {
                    if sla.id.as_str() <= after {
                        return false;
                    }
                }
                let Some(rule) = rules
                    .iter()
                    .find(|r| r.id.eq_ignore_ascii_case(&sla.incident_sla_rule_id))
                else {
                    return false;
                };
                let (interval, last_sent) = match kind {
                    IncidentSlaNoteKind::Internal => (
                        rule.internal_note_reminder_interval_in_minutes,
                        sla.last_internal_note_reminder_sent_at,
                    ),
                    IncidentSlaNoteKind::Public => (
                        rule.public_note_reminder_interval_in_minutes,
                        sla.last_public_note_reminder_sent_at,
                    ),
                };
                Self::is_note_reminder_due(interval, last_sent, sla.sla_started_at, now)
            })
            .collect();

        due.sort_by(|a, b| a.id.cmp(&b.id));
        due.truncate(limit);
        due
    }
}
