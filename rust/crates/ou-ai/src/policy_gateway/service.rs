//! The policy gateway as the server asks it (Node's `PolicyGatewayService`): the decision
//! weighed with what the project's records say now, and kept.
//!
//! What it reads of the project, as OneUptime (Node read it as root): its "Require two approvals
//! for riskier fixes", the scheduled maintenance events in progress - an event that is over by
//! its state (ended, completed, or a state of the project's own after Ended) freezes nothing,
//! and one with no end freezes a day - and its open incidents of a critical severity (the first
//! by order, or one named critical, sev0/sev1, p0/p1), with their services and monitors. A
//! caller's own context is weighed with it. What cannot be read refuses (fails closed).
//!
//! Every decision is kept in its project's chain: each record carries the SHA-256 digest of
//! its canonical JSON and the digest of the one before it, so a record changed afterwards, or
//! one taken out, shows ([`verify_audit_chain`]). The last 500 records of up to 1,000 projects
//! are kept in memory, as Node kept them, and each is logged.
//!
//! The SLO error budget of the services or the repository a request names is read too, when its
//! caller brings none (Node's default `PolicyErrorBudgetFreezeProvider`, [`crate::slo_budget`]):
//! a frozen SLO, or one burning fast, holds a change that is not a fix.
//!
//! Not here: Node's registries of rules, context loaders and audit sinks, which nothing
//! registered into.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::told_to_others::ToldRecord;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::evaluator::{self, iso};
use super::types::{
    PolicyActiveIncident, PolicyAuditRecord, PolicyChangeFreezeWindow, PolicyDecisionEffect,
    PolicyDecisionReason, PolicyDecisionReasonCode, PolicyEvaluationContext,
    PolicyEvaluationDecision, PolicyEvaluationRequest, PolicyFreezeSource,
    PolicyGatewayEvaluationResult, PolicyRiskTier, PolicySeparationOfDuties, PolicyTarget,
    GENESIS_POLICY_DIGEST,
};
use crate::production_review::scope::ProductionReviewScope;
use crate::slo_budget::{SloBudgetCheckQueryOptions, SloBudgetPolicyCheck};

/// `MAX_RETAINED_AUDIT_RECORDS_PER_PROJECT`.
pub const MAX_RETAINED_AUDIT_RECORDS_PER_PROJECT: usize = 500;
/// `MAX_TRACKED_PROJECTS`.
pub const MAX_TRACKED_PROJECTS: usize = 1000;
/// `MAX_LIVE_MAINTENANCE_WINDOWS`.
pub const MAX_LIVE_MAINTENANCE_WINDOWS: i64 = 50;
/// `MAX_LIVE_ACTIVE_INCIDENTS`.
pub const MAX_LIVE_ACTIVE_INCIDENTS: i64 = 50;
/// `MAX_AUDIT_FILE_PATHS`.
pub const MAX_AUDIT_FILE_PATHS: usize = 25;

/// A project's chain (`ProjectAuditChainState`).
#[derive(Debug, Default)]
struct ProjectAuditChain {
    sequence: u64,
    last_digest: String,
    records: VecDeque<PolicyAuditRecord>,
}

/// The chains, oldest project first (`OldestKeyMap`).
#[derive(Debug, Default)]
struct AuditChains {
    chains: HashMap<String, ProjectAuditChain>,
    order: VecDeque<String>,
}

/// Whether a chain of records is whole (`PolicyAuditChainVerification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyAuditChainVerification {
    /// Every record is as it was written, in sequence, each naming the one before.
    pub valid: bool,
    /// How many records were found whole before the break.
    pub verified_count: usize,
    /// The record the chain breaks at.
    pub broken_at_index: Option<usize>,
    /// How it breaks.
    pub reason: Option<String>,
}

/// The policy gateway: one per server, so its chains are the server's.
#[derive(Debug)]
pub struct PolicyGateway {
    pool: PgPool,
    chains: Mutex<AuditChains>,
    slo_budget: SloBudgetPolicyCheck,
}

impl PolicyGateway {
    /// The gateway, reading the project's records from `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            slo_budget: SloBudgetPolicyCheck::new(pool.clone()),
            pool,
            chains: Mutex::new(AuditChains::default()),
        }
    }

    /// Works out the services a repository a request names serves through `scope`, whose SLOs'
    /// error budget the request is then held to.
    #[must_use]
    pub fn with_production_review_scope(mut self, scope: Arc<ProductionReviewScope>) -> Self {
        self.slo_budget = SloBudgetPolicyCheck::new(self.pool.clone()).with_scope(scope);
        self
    }

    /// `PolicyGatewayService.evaluate`: what `request` may do, weighed with the project's
    /// records now and `context`, and kept. Refused when they cannot be read.
    pub async fn evaluate(
        &self,
        mut request: PolicyEvaluationRequest,
        context: Option<PolicyEvaluationContext>,
    ) -> PolicyGatewayEvaluationResult {
        let evaluated_at = request.evaluated_at.unwrap_or_else(Utc::now);
        request.evaluated_at = Some(evaluated_at);
        let caller = context.unwrap_or_default();
        let decision = match self.assemble_context(&request, caller).await {
            Ok(context) => evaluator::evaluate(&request, &context),
            Err(error) => {
                tracing::error!(
                    project_id = %request.project_id,
                    plane = request.plane.as_str(),
                    action = %request.action,
                    "PolicyGatewayService: policy context or evaluation failed; failing closed: {error}"
                );
                service_fail_closed_decision(
                    format!(
                        "Policy gateway could not verify project policy state and failed closed: {error}."
                    ),
                    &iso(evaluated_at),
                    &request,
                )
            }
        };
        let audit_record = self.record_audit(&request, &decision);
        PolicyGatewayEvaluationResult {
            decision,
            audit_record,
        }
    }

    /// `getRecentAuditRecords`: the records kept of `project_id`, oldest first.
    #[cfg(any(test, feature = "testkit"))]
    pub fn recent_audit_records(&self, project_id: &str) -> Vec<PolicyAuditRecord> {
        let key = project_id.trim().to_lowercase();
        self.chains
            .lock()
            .chains
            .get(&key)
            .map(|chain| chain.records.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// `assembleContext`: the project's records now, with the caller's context.
    async fn assemble_context(
        &self,
        request: &PolicyEvaluationRequest,
        caller: PolicyEvaluationContext,
    ) -> Result<PolicyEvaluationContext, sqlx::Error> {
        if request.project_id.trim().is_empty() {
            return Ok(caller);
        }
        let now = request.evaluated_at.unwrap_or_else(Utc::now);
        let loaded = self
            .live_context(
                &request.project_id,
                now,
                caller.require_two_approvals_for_riskier_fixes.is_some(),
                request.target.as_ref().and_then(evaluator::target_service),
            )
            .await?;
        let rules = [
            loaded.rules.unwrap_or_default(),
            caller.rules.unwrap_or_default(),
        ]
        .concat();
        let windows = [
            loaded.change_freeze_windows.unwrap_or_default(),
            caller.change_freeze_windows.unwrap_or_default(),
        ]
        .concat();
        let incidents = [
            loaded.active_incidents.unwrap_or_default(),
            caller.active_incidents.unwrap_or_default(),
        ]
        .concat();
        let safety = loaded
            .safety
            .unwrap_or_default()
            .overlaid_by(&caller.safety.unwrap_or_default());
        // The SLO error budget of the services or the repository the request names, when its
        // caller brought none: Node's default error budget provider, which never fails.
        let provided_freeze = if caller.error_budget_freeze.is_none()
            && SloBudgetPolicyCheck::has_policy_request_target(Some(request))
        {
            self.slo_budget
                .check_for_policy_request(
                    &request.project_id,
                    request,
                    &SloBudgetCheckQueryOptions::default(),
                )
                .await
        } else {
            None
        };
        Ok(PolicyEvaluationContext {
            rules: Some(rules),
            change_freeze_windows: Some(windows),
            active_incidents: Some(incidents),
            error_budget_freeze: caller
                .error_budget_freeze
                .or(provided_freeze)
                .or(loaded.error_budget_freeze),
            require_two_approvals_for_riskier_fixes: caller
                .require_two_approvals_for_riskier_fixes
                .or(loaded.require_two_approvals_for_riskier_fixes),
            safety: Some(safety),
        })
    }

    /// `loadLiveDatabaseContext`: the project's two-approvals setting, its maintenance events
    /// in progress, and its open critical incidents - on `target_service` or on no service, when
    /// the change names one. Nothing for a project id that is no id.
    async fn live_context(
        &self,
        project_id: &str,
        now: DateTime<Utc>,
        skip_two_approvals_lookup: bool,
        target_service: Option<String>,
    ) -> Result<PolicyEvaluationContext, sqlx::Error> {
        let Ok(project_id) = Uuid::parse_str(project_id.trim()) else {
            return Ok(PolicyEvaluationContext::default());
        };
        let require_two_approvals = if skip_two_approvals_lookup {
            None
        } else {
            sqlx::query_scalar::<_, Option<bool>>(
                r#"SELECT "requireTwoApprovalsForRiskierFixes" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
            .map(|flag| flag == Some(true))
        };
        let change_freeze_windows = self.maintenance_windows(project_id, now).await?;
        let active_incidents = self
            .critical_open_incidents(project_id, target_service)
            .await?;
        Ok(PolicyEvaluationContext {
            change_freeze_windows: Some(change_freeze_windows),
            active_incidents: Some(active_incidents),
            require_two_approvals_for_riskier_fixes: require_two_approvals,
            ..PolicyEvaluationContext::default()
        })
    }

    /// The scheduled maintenance events in progress at `now`, as freeze windows a reliability
    /// fix is exempt from: started, not ended, and not over by their state. The newest 50 of
    /// those: an event that freezes nothing takes no place among them.
    async fn maintenance_windows(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<PolicyChangeFreezeWindow>, sqlx::Error> {
        let over = self.over_maintenance_state_ids(project_id).await?;
        // One with no end freezes a day.
        let a_day = Duration::hours(24);
        let events = sqlx::query(
            r#"SELECT "_id", "title", "startsAt", "endsAt"
                 FROM "ScheduledMaintenance"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND "startsAt" <= $2
                  AND ("endsAt" > $2 OR ("endsAt" IS NULL AND "startsAt" >= $3))
                  AND ("currentScheduledMaintenanceStateId" = ANY($4)) IS NOT TRUE
                ORDER BY "createdAt" DESC, "_id" ASC
                LIMIT $5"#,
        )
        .bind(project_id)
        .bind(now)
        .bind(now - a_day)
        .bind(over)
        .bind(MAX_LIVE_MAINTENANCE_WINDOWS)
        .fetch_all(&self.pool)
        .await?;
        let mut windows = Vec::new();
        for event in events {
            let id: Uuid = event.try_get("_id")?;
            let Some(starts_at) = event.try_get::<Option<DateTime<Utc>>, _>("startsAt")? else {
                continue;
            };
            let ends_at: Option<DateTime<Utc>> = event.try_get("endsAt")?;
            let title: Option<String> = event.try_get("title")?;
            windows.push(PolicyChangeFreezeWindow {
                id: id.to_string(),
                name: title
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "Scheduled Maintenance".to_string()),
                starts_at,
                ends_at: ends_at.unwrap_or(starts_at + a_day),
                source: Some(PolicyFreezeSource::ScheduledMaintenance),
                planes: None,
                environments: None,
                namespaces: None,
                repositories: None,
                exempt_reliability_fixes: Some(true),
                effect: Some(PolicyDecisionEffect::Deny),
            });
        }
        Ok(windows)
    }

    /// `getOverScheduledMaintenanceStateIds`: the project's maintenance states an event is over
    /// in (`ScheduledMaintenanceStartUtil.hasEnded`).
    async fn over_maintenance_state_ids(&self, project_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "order", COALESCE("isScheduledState", FALSE) AS "isScheduled",
                      COALESCE("isOngoingState", FALSE) AS "isOngoing",
                      COALESCE("isEndedState", FALSE) AS "isEnded",
                      COALESCE("isResolvedState", FALSE) AS "isResolved"
                 FROM "ScheduledMaintenanceState"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let states = rows
            .iter()
            .map(|row| {
                Ok(MaintenanceState {
                    id: row.try_get("_id")?,
                    order: row.try_get::<Option<i16>, _>("order")?.map(i32::from),
                    is_scheduled: row.try_get("isScheduled")?,
                    is_ongoing: row.try_get("isOngoing")?,
                    is_ended: row.try_get("isEnded")?,
                    is_resolved: row.try_get("isResolved")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?;
        Ok(states
            .iter()
            .filter(|state| state.has_ended(&states))
            .map(|state| state.id)
            .collect())
    }

    /// The project's incident severities that count as critical
    /// ([`is_critical_incident_severity`]).
    async fn critical_severity_ids(&self, project_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        let severities = sqlx::query(
            r#"SELECT "_id", "name", "slug", "order" FROM "IncidentSeverity"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut critical = Vec::new();
        for severity in &severities {
            let order: Option<i16> = severity.try_get("order")?;
            if is_critical_incident_severity(
                severity.try_get("name")?,
                severity.try_get("slug")?,
                order.map(i32::from),
            ) {
                critical.push(severity.try_get("_id")?);
            }
        }
        Ok(critical)
    }

    /// The project's open incidents of a critical severity - on `target_service`, when a change
    /// names one, or on no service at all. The newest 50 of those: an incident that does not hold
    /// the change takes no place among them.
    async fn critical_open_incidents(
        &self,
        project_id: Uuid,
        target_service: Option<String>,
    ) -> Result<Vec<PolicyActiveIncident>, sqlx::Error> {
        let critical = self.critical_severity_ids(project_id).await?;
        if critical.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT i."_id", i."title", i."incidentNumber", i."incidentNumberWithPrefix",
                      COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                      severity."name" AS "severityName", services."ids" AS "serviceIds",
                      ARRAY(SELECT link."monitorId" FROM "IncidentMonitor" link
                              JOIN "Monitor" monitor ON monitor."_id" = link."monitorId" AND monitor."deletedAt" IS NULL
                             WHERE link."incidentId" = i."_id" ORDER BY link."monitorId") AS "monitorIds"
                 FROM "Incident" i
                 JOIN "IncidentSeverity" severity ON severity."_id" = i."incidentSeverityId"
                CROSS JOIN LATERAL (
                      SELECT ARRAY(SELECT link."serviceId" FROM "IncidentService" link
                                     JOIN "Service" service ON service."_id" = link."serviceId" AND service."deletedAt" IS NULL
                                    WHERE link."incidentId" = i."_id" ORDER BY link."serviceId") AS "ids") services
                WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                  AND i."incidentSeverityId" = ANY($2)
                  AND i."currentIncidentStateId" IN (
                      SELECT state."_id" FROM "IncidentState" state
                       WHERE state."projectId" = $1 AND state."deletedAt" IS NULL
                         AND COALESCE(state."isResolvedState", FALSE) = FALSE
                         AND NOT COALESCE(state."order" >= (
                             SELECT MIN(resolved."order") FROM "IncidentState" resolved
                              WHERE resolved."projectId" = $1 AND resolved."deletedAt" IS NULL
                                AND resolved."isResolvedState" = TRUE), FALSE))
                  AND ($3::text IS NULL OR cardinality(services."ids") = 0
                       OR $3 = ANY(services."ids"::text[]))
                ORDER BY i."createdAt" DESC, i."_id" ASC
                LIMIT $4"#,
        )
        .bind(project_id)
        .bind(critical)
        .bind(target_service)
        .bind(MAX_LIVE_ACTIVE_INCIDENTS)
        .fetch_all(&self.pool)
        .await?;
        let mut incidents = Vec::new();
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let service_ids: Vec<Uuid> = row.try_get("serviceIds")?;
            let monitor_ids: Vec<Uuid> = row.try_get("monitorIds")?;
            let ids = |ids: Vec<Uuid>| {
                (!ids.is_empty()).then(|| ids.iter().map(Uuid::to_string).collect::<Vec<_>>())
            };
            // The title goes into the reason of a change held back, which people read who may not
            // read a private incident.
            let incident = ToldRecord::numbered(
                "Incident",
                row.try_get::<Option<&str>, _>("incidentNumberWithPrefix")?,
                row.try_get::<Option<i32>, _>("incidentNumber")?
                    .map(i64::from),
                row.try_get("isPrivate")?,
            );
            incidents.push(PolicyActiveIncident {
                id: id.to_string(),
                title: incident.instead_of_title().or(row.try_get("title")?),
                severity_name: row.try_get("severityName")?,
                is_critical: Some(true),
                service_ids: ids(service_ids),
                monitor_ids: ids(monitor_ids),
            });
        }
        Ok(incidents)
    }

    /// `recordAudit`: the decision kept as the next record of its project's chain, and logged.
    fn record_audit(
        &self,
        request: &PolicyEvaluationRequest,
        decision: &PolicyEvaluationDecision,
    ) -> PolicyAuditRecord {
        let project_id = Some(request.project_id.trim())
            .filter(|id| !id.is_empty())
            .unwrap_or("unknown")
            .to_string();
        let key = project_id.to_lowercase();
        let record = {
            let mut guard = self.chains.lock();
            let chains = &mut *guard;
            if !chains.chains.contains_key(&key) {
                if chains.chains.len() >= MAX_TRACKED_PROJECTS {
                    if let Some(oldest) = chains.order.pop_front() {
                        chains.chains.remove(&oldest);
                    }
                }
                chains.order.push_back(key.clone());
            }
            let chain = chains
                .chains
                .entry(key)
                .or_insert_with(|| ProjectAuditChain {
                    sequence: 0,
                    last_digest: GENESIS_POLICY_DIGEST.to_string(),
                    records: VecDeque::new(),
                });
            let mut record = PolicyAuditRecord {
                record_id: Uuid::new_v4().to_string(),
                sequence: chain.sequence + 1,
                project_id,
                evaluated_at: decision.evaluated_at.clone(),
                plane: request.plane,
                action: Some(request.action.as_str())
                    .filter(|action| !action.is_empty())
                    .unwrap_or("unknown")
                    .to_string(),
                risk_tier: request.risk_tier,
                effective_risk_tier: decision.effective_risk_tier,
                effect: decision.effect,
                allowed: decision.allowed,
                required_approvals: decision.required_approvals,
                matched_rule_ids: decision.matched_rule_ids.clone(),
                reason_codes: decision.reasons.iter().map(|reason| reason.code).collect(),
                summary: decision.summary.clone(),
                fail_closed: decision.fail_closed,
                actor_user_id: request.actor_user_id.clone().filter(|id| !id.is_empty()),
                approved_by_user_ids: (!decision
                    .separation_of_duties
                    .approved_by_user_ids
                    .is_empty())
                .then(|| decision.separation_of_duties.approved_by_user_ids.clone()),
                target_summary: summarize_target(request.target.as_ref()),
                correlation_id: request.correlation_id.clone().filter(|id| !id.is_empty()),
                previous_digest: chain.last_digest.clone(),
                digest: String::new(),
            };
            record.digest = compute_decision_digest(&record);
            chain.sequence = record.sequence;
            chain.last_digest = record.digest.clone();
            chain.records.push_back(record.clone());
            if chain.records.len() > MAX_RETAINED_AUDIT_RECORDS_PER_PROJECT {
                chain.records.pop_front();
            }
            record
        };
        let digest_start: String = record.digest.chars().take(12).collect();
        let line = format!(
            "PolicyGateway [{}/{}] => {} (allowed={}, seq={}, digest={digest_start}): {}",
            record.plane.as_str(),
            record.action,
            record.effect.as_str(),
            record.allowed,
            record.sequence,
            record.summary
        );
        let reason_codes: Vec<&str> = record
            .reason_codes
            .iter()
            .map(|code| code.as_str())
            .collect();
        if record.allowed {
            tracing::info!(
                policy_gateway_audit = true,
                record_id = %record.record_id,
                project_id = %record.project_id,
                reason_codes = %reason_codes.join(","),
                digest = %record.digest,
                "{line}"
            );
        } else {
            tracing::warn!(
                policy_gateway_audit = true,
                record_id = %record.record_id,
                project_id = %record.project_id,
                reason_codes = %reason_codes.join(","),
                digest = %record.digest,
                "{line}"
            );
        }
        record
    }
}

/// A maintenance state, as `ScheduledMaintenanceStartUtil` places it.
#[derive(Debug, Clone, Copy)]
struct MaintenanceState {
    id: Uuid,
    order: Option<i32>,
    is_scheduled: bool,
    is_ongoing: bool,
    is_ended: bool,
    is_resolved: bool,
}

/// The built-in state a state of the project's own has reached, by its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReachedBuiltIn {
    Scheduled,
    Ongoing,
    Ended,
    Resolved,
}

impl MaintenanceState {
    /// `getStateListReachedBuiltIn`: the last built-in state whose first place is at or above
    /// this state's.
    fn reached(&self, states: &[MaintenanceState]) -> Option<ReachedBuiltIn> {
        let order = self.order?;
        let anchor = |flag: fn(&MaintenanceState) -> bool| {
            states
                .iter()
                .filter(|state| flag(state))
                .filter_map(|state| state.order)
                .min()
        };
        let anchors = [
            (ReachedBuiltIn::Resolved, anchor(|state| state.is_resolved)),
            (ReachedBuiltIn::Ended, anchor(|state| state.is_ended)),
            (ReachedBuiltIn::Ongoing, anchor(|state| state.is_ongoing)),
            (
                ReachedBuiltIn::Scheduled,
                anchor(|state| state.is_scheduled),
            ),
        ];
        anchors
            .into_iter()
            .find(|(_, anchor)| anchor.is_some_and(|anchor| order >= anchor))
            .map(|(reached, _)| reached)
    }

    /// `hasStarted`.
    fn has_started(&self, states: &[MaintenanceState]) -> bool {
        if self.is_ongoing || self.is_ended || self.is_resolved {
            return true;
        }
        if self.is_scheduled {
            return false;
        }
        matches!(
            self.reached(states),
            Some(ReachedBuiltIn::Ongoing | ReachedBuiltIn::Ended | ReachedBuiltIn::Resolved)
        )
    }

    /// `isInProgress`.
    fn is_in_progress(&self, states: &[MaintenanceState]) -> bool {
        if self.is_ongoing {
            return true;
        }
        if self.is_scheduled || self.is_ended || self.is_resolved {
            return false;
        }
        self.reached(states) == Some(ReachedBuiltIn::Ongoing)
    }

    /// `hasEnded`: started, and no longer in progress.
    fn has_ended(&self, states: &[MaintenanceState]) -> bool {
        self.has_started(states) && !self.is_in_progress(states)
    }
}

/// `isCriticalIncidentSeverity`: the first severity by order, or one named critical, sev0,
/// sev1, p0 or p1.
pub fn is_critical_incident_severity(
    name: Option<&str>,
    slug: Option<&str>,
    order: Option<i32>,
) -> bool {
    if order == Some(1) {
        return true;
    }
    let text = format!("{} {}", name.unwrap_or_default(), slug.unwrap_or_default())
        .trim()
        .to_lowercase();
    ["critical", "sev0", "sev-0", "sev1", "sev-1", "p0", "p1"]
        .iter()
        .any(|word| text.contains(word))
}

/// `buildServiceFailClosedDecision`: refused, because the project's state could not be read.
fn service_fail_closed_decision(
    message: String,
    evaluated_at: &str,
    request: &PolicyEvaluationRequest,
) -> PolicyEvaluationDecision {
    let requester_user_id = request
        .actor_user_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_lowercase);
    PolicyEvaluationDecision {
        effect: PolicyDecisionEffect::Deny,
        allowed: false,
        denied: true,
        requires_approval: false,
        required_approvals: 0,
        effective_risk_tier: PolicyRiskTier::Denied,
        matched_rule_ids: Vec::new(),
        reasons: vec![PolicyDecisionReason {
            code: PolicyDecisionReasonCode::PolicyContextUnavailable,
            effect: PolicyDecisionEffect::Deny,
            message: message.clone(),
            rule_id: None,
            details: None,
        }],
        summary: message,
        separation_of_duties: PolicySeparationOfDuties {
            requester_user_id,
            ..PolicySeparationOfDuties::default()
        },
        evaluated_at: evaluated_at.to_string(),
        fail_closed: true,
    }
}

/// `summarizeTarget`: what the record says the action changes - at most 25 files and services.
fn summarize_target(target: Option<&PolicyTarget>) -> Option<Map<String, Value>> {
    let target = target?;
    let mut summary = Map::new();
    let mut text = |key: &str, value: &Option<String>| {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            summary.insert(key.to_string(), json!(value));
        }
    };
    text("repository", &target.repository);
    text("repositoryId", &target.repository_id);
    text("branchName", &target.branch_name);
    text("defaultBranchName", &target.default_branch_name);
    if let Some(protected) = target.is_branch_protected {
        summary.insert("isBranchProtected".to_string(), json!(protected));
    }
    if let Some(paths) = target.file_paths.as_ref().filter(|paths| !paths.is_empty()) {
        let shown: Vec<&String> = paths.iter().take(MAX_AUDIT_FILE_PATHS).collect();
        summary.insert("filePaths".to_string(), json!(shown));
        summary.insert("filePathCount".to_string(), json!(paths.len()));
    }
    let mut text = |key: &str, value: &Option<String>| {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            summary.insert(key.to_string(), json!(value));
        }
    };
    text("namespace", &target.namespace);
    text("environment", &target.environment);
    text("resourceType", &target.resource_type);
    text("resourceId", &target.resource_id);
    text("resourceName", &target.resource_name);
    text("mcpServerId", &target.mcp_server_id);
    text("mcpServerName", &target.mcp_server_name);
    text("mcpToolName", &target.mcp_tool_name);
    text("runbookId", &target.runbook_id);
    text("workflowId", &target.workflow_id);
    text("serviceId", &target.service_id);
    if let Some(ids) = target.service_ids.as_ref().filter(|ids| !ids.is_empty()) {
        let shown: Vec<&String> = ids.iter().take(MAX_AUDIT_FILE_PATHS).collect();
        summary.insert("serviceIds".to_string(), json!(shown));
    }
    if let Some(id) = target
        .code_repository_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        summary.insert("codeRepositoryId".to_string(), json!(id));
    }
    (!summary.is_empty()).then_some(summary)
}

/// A JSON value with every object's keys sorted, as `canonicalizeForHash` makes it.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                if let Some(item) = object.get(key) {
                    sorted.insert(key.clone(), canonical(item));
                }
            }
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

/// `computeDecisionDigest`: the SHA-256, in hex, of `record`'s canonical JSON without its own
/// digest.
pub fn compute_decision_digest(record: &PolicyAuditRecord) -> String {
    let mut payload = match serde_json::to_value(record) {
        Ok(Value::Object(payload)) => payload,
        _ => Map::new(),
    };
    payload.remove("digest");
    let canonical_json = canonical(&Value::Object(payload)).to_string();
    hex::encode(Sha256::digest(canonical_json.as_bytes()))
}

/// `verifyAuditChain`: whether `records` are as they were written - each digest its record's,
/// the first of a chain naming the genesis digest, each naming the one before, in sequence.
pub fn verify_audit_chain(records: &[PolicyAuditRecord]) -> PolicyAuditChainVerification {
    let broken = |index: usize, reason: String| PolicyAuditChainVerification {
        valid: false,
        verified_count: index,
        broken_at_index: Some(index),
        reason: Some(reason),
    };
    let mut expected_previous: Option<&str> = None;
    let mut expected_sequence: Option<u64> = None;
    for (index, record) in records.iter().enumerate() {
        if record.digest != compute_decision_digest(record) {
            return broken(
                index,
                format!(
                    "Digest mismatch at record index {index} ({}).",
                    record.record_id
                ),
            );
        }
        if index == 0 && record.sequence == 1 {
            if record.previous_digest != GENESIS_POLICY_DIGEST {
                return broken(
                    index,
                    "Genesis record at index 0 must reference genesis digest.".to_string(),
                );
            }
        } else if let Some(previous) = expected_previous {
            if record.previous_digest != previous {
                return broken(
                    index,
                    format!(
                        "Previous digest link broken at record index {index} ({}).",
                        record.record_id
                    ),
                );
            }
        }
        if let Some(sequence) = expected_sequence {
            if record.sequence != sequence {
                return broken(
                    index,
                    format!(
                        "Sequence gap at record index {index}: expected {sequence}, got {}.",
                        record.sequence
                    ),
                );
            }
        }
        expected_previous = Some(&record.digest);
        expected_sequence = Some(record.sequence + 1);
    }
    PolicyAuditChainVerification {
        valid: true,
        verified_count: records.len(),
        broken_at_index: None,
        reason: None,
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod coverage_tests;
