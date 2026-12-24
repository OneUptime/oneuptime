//! Whether OneUptime AI may respond first to a new incident or alert, and how long an on-call
//! rule's page waits for it (Node's `AiFirstResponderEligibility` and `OnCallPolicyAiHold`).
//!
//! An on-call rule set to After OneUptime AI holds a page only where OneUptime AI can fix
//! something: a page held for AI that cannot act is only a later page. What this cannot tell
//! before the investigation runs - a rule that asks before it fixes, an investigation that finds
//! no fix - hands the page to people as soon as it is known (`ou-domain-incidents`' review of
//! the held pages).

use chrono::{DateTime, Duration, Utc};
use ou_billing::SubscriptionPlans;
use ou_db_pg::{DatabaseRequestType, PlanType, SCHEMA_TABLE_BILLING_GATES};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

use crate::ai_rules::RuleEntity;
use crate::auto_remediation::suggestion::Subject;
use crate::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, get_project_gates, get_resource_statuses_for_subject,
    ProjectAiGates,
};
use crate::investigation_start::InvestigationStarter;
use crate::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use crate::service::{ProjectLlm, ProjectLlmRelay};

/// How long a page waits for OneUptime AI when its rule does not say, in minutes.
const DEFAULT_AI_HOLD_MINUTES: i64 = 10;
/// The shortest and the longest a page waits for OneUptime AI, in minutes.
const AI_HOLD_MINUTES: std::ops::RangeInclusive<i64> = 1..=30;

/// What looks like an outage: this many other alerts and incidents opened in the project within
/// [`AI_HOLD_OUTAGE_WINDOW_MINUTES`]. People take those, not OneUptime AI.
pub const AI_HOLD_OUTAGE_RECORD_COUNT: i64 = 3;
/// See [`AI_HOLD_OUTAGE_RECORD_COUNT`].
pub const AI_HOLD_OUTAGE_WINDOW_MINUTES: i64 = 5;

/// A monitor's record that OneUptime AI resolved this lately, and that is back: its fix did not
/// hold.
const RECURRENCE_WINDOW_HOURS: i64 = 24;

/// Why a page is not held when a check could not be made (`AI_HOLD_CHECK_FAILED_REASON`).
const CHECK_FAILED: &str = "OneUptime AI could not check whether it may respond first.";

/// How long a page waits for OneUptime AI (`getAiHoldTimeInMinutes`): as long as its rule says,
/// within the bounds.
pub fn ai_hold_time(rule_minutes: Option<i32>) -> Duration {
    let minutes = rule_minutes.map_or(DEFAULT_AI_HOLD_MINUTES, i64::from);
    Duration::minutes(minutes.clamp(*AI_HOLD_MINUTES.start(), *AI_HOLD_MINUTES.end()))
}

/// The alerts and incidents `project_id` opened within the outage window, but `except` itself
/// (`countOtherRecordsOpenedRecently`).
pub async fn records_opened_lately(
    pool: &PgPool,
    project_id: Uuid,
    except: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "Incident"
                    WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL
                      AND "_id" IS DISTINCT FROM $3)
                + (SELECT COUNT(*) FROM "Alert"
                    WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL
                      AND "_id" IS DISTINCT FROM $3)"#,
    )
    .bind(project_id)
    .bind(now - Duration::minutes(AI_HOLD_OUTAGE_WINDOW_MINUTES))
    .bind(except)
    .fetch_one(pool)
    .await
}

/// Says whether OneUptime AI may respond first to a new incident or alert.
#[derive(Debug, Clone, Default)]
pub struct FirstResponder {
    project_llm: ProjectLlmRelay,
    plans: Option<Arc<SubscriptionPlans>>,
}

impl FirstResponder {
    /// One that asks the projects' AI service `project_llm` holds, and holds each project to its
    /// plan: `plans` are those of a server that bills its projects, `None` on any other.
    pub fn new(project_llm: ProjectLlmRelay, plans: Option<SubscriptionPlans>) -> Self {
        Self {
            project_llm,
            plans: plans.map(Arc::new),
        }
    }

    /// Why OneUptime AI may not respond first to the record, in the words its feed says it, or
    /// `None` when it may. The first of (`decideAiHold`):
    /// - a person created it, so somebody is on it already;
    /// - it has the project's highest severity, which people take at once;
    /// - enough others opened just before it to look like an outage;
    /// - the project's plan cannot show a held page;
    /// - OneUptime AI would not investigate it;
    /// - fixing new records of its kind automatically is off;
    /// - nothing linked to it can tell whether a fix worked;
    /// - no linked cluster or resource has an AI agent that fixes on its own and is ready;
    /// - OneUptime AI resolved another of the same monitor lately, and it is back.
    ///
    /// A check that cannot be made is a reason too: no page waits on a guess.
    pub async fn refusal(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        entity: RuleEntity,
        record_id: Uuid,
        now: DateTime<Utc>,
    ) -> Option<String> {
        let project_llm = self.project_llm.get();
        let check = FirstResponderCheck {
            pool,
            project_llm: project_llm.as_deref(),
            plans: self.plans.as_deref(),
        };
        match check.refusal(project_id, entity, record_id, now).await {
            Ok(refusal) => refusal,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    "OneUptime AI could not check whether it may respond first to {} {record_id}; paging right away: {error}",
                    noun_of(entity)
                );
                Some(CHECK_FAILED.to_string())
            }
        }
    }
}

/// The checks of one record.
struct FirstResponderCheck<'a> {
    pool: &'a PgPool,
    project_llm: Option<&'a dyn ProjectLlm>,
    plans: Option<&'a SubscriptionPlans>,
}

/// A new incident or alert, as the checks read it.
struct NewRecord {
    is_created_by_person: bool,
    is_highest_severity: bool,
    monitor_ids: Vec<Uuid>,
    service_ids: Vec<Uuid>,
    slo_ids: Vec<Uuid>,
}

impl NewRecord {
    /// Whether anything linked to it can tell that a fix worked.
    fn can_check_a_fix(&self) -> bool {
        !self.monitor_ids.is_empty() || !self.service_ids.is_empty() || !self.slo_ids.is_empty()
    }
}

/// How the reasons name a record.
const fn noun_of(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => "incident",
        RuleEntity::Alert => "alert",
    }
}

/// The column that names the record in a table that links it to others.
const fn link_column_of(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => "incidentId",
        RuleEntity::Alert => "alertId",
    }
}

/// The plan a project's on-call runs are read on; `None` when every plan reads them.
fn plan_of_on_call_runs() -> Option<&'static str> {
    SCHEMA_TABLE_BILLING_GATES
        .iter()
        .find(|(table, ..)| *table == "OnCallDutyPolicyExecutionLog")
        .and_then(|(_, gate, _)| gate.required_for(DatabaseRequestType::Read))
        .map(PlanType::as_str)
}

/// Why the investigation would not start, as the feed says it
/// (`getInvestigationNotStartedWords`).
fn not_investigated(code: &str, noun: &str) -> String {
    match code {
        "ai_disabled" => "OneUptime AI is off for this project.".to_string(),
        "automatic_investigation_disabled" => {
            format!("OneUptime AI does not investigate new {noun}s in this project.")
        }
        PROVIDER_MISSING => "There is no LLM provider OneUptime AI can use.".to_string(),
        INSUFFICIENT_AI_BALANCE => "The project has no AI credits left.".to_string(),
        PROJECT_DAILY_LIMIT_REACHED => "The project reached its daily AI limit.".to_string(),
        _ => "OneUptime AI may not investigate it now.".to_string(),
    }
}

impl FirstResponderCheck<'_> {
    /// The first reason of [`FirstResponder::refusal`]; `Err` when one could not be checked.
    async fn refusal(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        record_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let noun = noun_of(entity);
        let record = self
            .record(project_id, entity, record_id)
            .await
            .map_err(unread("the record"))?
            .ok_or_else(|| format!("{} {record_id} not found", entity.name()))?;
        if record.is_created_by_person {
            return Ok(Some(match entity {
                RuleEntity::Incident => "A person declared this incident.".to_string(),
                RuleEntity::Alert => "A person created this alert.".to_string(),
            }));
        }
        if record.is_highest_severity {
            return Ok(Some(format!(
                "This {noun} has the project's highest severity."
            )));
        }
        let others = records_opened_lately(self.pool, project_id, Some(record_id), now)
            .await
            .map_err(unread("what else opened"))?;
        if others >= AI_HOLD_OUTAGE_RECORD_COUNT {
            return Ok(Some(format!(
                "{others} other alerts and incidents opened within {AI_HOLD_OUTAGE_WINDOW_MINUTES} minutes, which looks like an outage."
            )));
        }
        if let Some(plan) = self.missing_plan(project_id).await? {
            return Ok(Some(format!(
                "OneUptime AI responds first on the {plan} plan and above."
            )));
        }
        if let Some(code) = self
            .investigation_blocker(project_id, entity, record_id)
            .await?
        {
            return Ok(Some(not_investigated(code, noun)));
        }
        let gates = get_project_gates(self.pool, project_id)
            .await
            .map_err(unread("the project's AI settings"))?;
        let fixes_automatically = gates.is_ai_enabled
            && match entity {
                RuleEntity::Incident => gates.automatic_incident_remediation,
                RuleEntity::Alert => gates.automatic_alert_remediation,
            };
        if !fixes_automatically {
            return Ok(Some(format!("Fixing new {noun}s automatically is off.")));
        }
        if !record.can_check_a_fix() {
            return Ok(Some(
                "No monitor is linked to check a fix against.".to_string(),
            ));
        }
        let has_target = self
            .has_unattended_fix_target(project_id, entity, record_id, &gates)
            .await
            .map_err(unread("the linked AI agents"))?;
        if !has_target {
            return Ok(Some("No linked cluster or resource has an AI agent that fixes on its own (Automatic or Bypass approval).".to_string()));
        }
        let is_back = self
            .is_back(project_id, entity, record_id, &record, now)
            .await
            .map_err(unread("what OneUptime AI resolved lately"))?;
        Ok(is_back.then(|| {
            if record.monitor_ids.is_empty() {
                format!("OneUptime AI resolved a recent {noun} for this service or SLO within {RECURRENCE_WINDOW_HOURS} hours, and it is back.")
            } else {
                format!("OneUptime AI resolved this monitor's last {noun} within {RECURRENCE_WINDOW_HOURS} hours, and it is back.")
            }
        }))
    }

    async fn record(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        record_id: Uuid,
    ) -> Result<Option<NewRecord>, sqlx::Error> {
        let kind = entity.name();
        let link_column = link_column_of(entity);
        let (severity_column, monitors) = match entity {
            RuleEntity::Incident => (
                "incidentSeverityId",
                r#"ARRAY(SELECT monitor."_id" FROM "IncidentMonitor" link
                           JOIN "Monitor" monitor
                             ON monitor."_id" = link."monitorId" AND monitor."deletedAt" IS NULL
                          WHERE link."incidentId" = r."_id")"#,
            ),
            RuleEntity::Alert => (
                "alertSeverityId",
                r#"array_remove(ARRAY[r."monitorId"], NULL)"#,
            ),
        };
        let sql = format!(
            r#"SELECT r."createdByUserId" IS NOT NULL AS "isCreatedByPerson",
                      COALESCE(severity."order" = (
                          SELECT MIN("order") FROM "{kind}Severity"
                           WHERE "projectId" = $2 AND "deletedAt" IS NULL), FALSE)
                          AS "isHighestSeverity",
                      {monitors} AS "monitorIds",
                      ARRAY(SELECT service."_id" FROM "{kind}Service" link
                              JOIN "Service" service
                                ON service."_id" = link."serviceId" AND service."deletedAt" IS NULL
                             WHERE link."{link_column}" = r."_id") AS "serviceIds",
                      ARRAY(SELECT slo."_id" FROM "{kind}ServiceLevelObjective" link
                              JOIN "ServiceLevelObjective" slo
                                ON slo."_id" = link."serviceLevelObjectiveId"
                               AND slo."deletedAt" IS NULL
                             WHERE link."{link_column}" = r."_id") AS "sloIds"
                 FROM "{kind}" r
                 LEFT JOIN "{kind}Severity" severity
                   ON severity."_id" = r."{severity_column}" AND severity."deletedAt" IS NULL
                WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
        );
        sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(self.pool)
            .await?
            .map(|row| {
                Ok(NewRecord {
                    is_created_by_person: row.try_get("isCreatedByPerson")?,
                    is_highest_severity: row.try_get("isHighestSeverity")?,
                    monitor_ids: row.try_get("monitorIds")?,
                    service_ids: row.try_get("serviceIds")?,
                    slo_ids: row.try_get("sloIds")?,
                })
            })
            .transpose()
    }

    /// The plan the project would need, while its own is too low to see its on-call runs
    /// (`getAiHoldPlanShortfall`): a held page is one of them, and only there can somebody end
    /// its wait ("Page now"). A project that has no plan yet cannot be told.
    async fn missing_plan(&self, project_id: Uuid) -> Result<Option<&'static str>, String> {
        let (Some(plans), Some(needed)) = (self.plans, plan_of_on_call_runs()) else {
            return Ok(None);
        };
        let plan_id: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "paymentProviderPlanId" FROM "Project"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(unread("the project's plan"))?;
        let plan_id = plan_id
            .flatten()
            .filter(|plan_id| !plan_id.is_empty())
            .ok_or("the project has no plan yet")?;
        let has_runs = plans
            .plan_type(&plan_id)
            .and_then(|plan| plans.is_feature_accessible_on_current_plan(needed, plan))
            .map_err(|error| format!("the project's plan is not one of this server's: {error}"))?;
        Ok((!has_runs).then_some(needed))
    }

    /// Why OneUptime AI would not investigate the record, if it would not: what the
    /// investigation itself asks as it starts.
    async fn investigation_blocker(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        record_id: Uuid,
    ) -> Result<Option<&'static str>, String> {
        let code = InvestigationStarter {
            pool: self.pool,
            project_llm: self.project_llm,
            server_products: None,
        }
        .disabled_code(project_id, entity, record_id)
        .await?;
        // A server with no AI service to ask has nobody a page could wait for.
        Ok(code.or_else(|| self.project_llm.is_none().then_some(PROVIDER_MISSING)))
    }

    /// Whether a fix could run on its own on a cluster or a resource linked to the record
    /// (`countUnattendedFixTargets`).
    async fn has_unattended_fix_target(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        record_id: Uuid,
        gates: &ProjectAiGates,
    ) -> Result<bool, sqlx::Error> {
        let subject = match entity {
            RuleEntity::Incident => Subject::Incident(record_id),
            RuleEntity::Alert => Subject::Alert(record_id),
        };
        let clusters =
            get_cluster_statuses_for_subject(self.pool, project_id, subject, Some(gates)).await?;
        if clusters.iter().any(|cluster| {
            cluster.is_remediation_ready && cluster.remediation_mode.runs_round_unattended()
        }) {
            return Ok(true);
        }
        let resources =
            get_resource_statuses_for_subject(self.pool, project_id, subject, Some(gates)).await?;
        Ok(resources.iter().any(|resource| {
            resource.is_remediation_ready && resource.ai_remediation_mode.runs_round_unattended()
        }))
    }

    /// Whether OneUptime AI ended a hold lately by resolving another record of the same kind and
    /// the same monitor - for a record without a monitor, the same service or SLO
    /// (`hasRecentAiResolvedIncidentOfMonitors` and the three beside it).
    async fn is_back(
        &self,
        project_id: Uuid,
        entity: RuleEntity,
        record_id: Uuid,
        record: &NewRecord,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let kind = entity.name();
        let link_column = link_column_of(entity);
        let is_of_same_monitor = match entity {
            RuleEntity::Incident => {
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" link
                            WHERE link."incidentId" = other."_id" AND link."monitorId" = ANY($4))"#
            }
            RuleEntity::Alert => r#"other."monitorId" = ANY($4)"#,
        };
        let sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "OnCallDutyPolicyExecutionLog" run
                     JOIN "{kind}" other ON other."_id" = run."triggeredBy{kind}Id"
                      AND other."projectId" = $1 AND other."deletedAt" IS NULL
                    WHERE run."projectId" = $1 AND run."aiHoldOutcome" = 'Resolved by AI'
                      AND run."createdAt" >= $2 AND run."deletedAt" IS NULL
                      AND other."_id" <> $3
                      AND CASE WHEN cardinality($4::uuid[]) > 0 THEN {is_of_same_monitor}
                          ELSE EXISTS (SELECT 1 FROM "{kind}Service" link
                                        WHERE link."{link_column}" = other."_id"
                                          AND link."serviceId" = ANY($5))
                            OR EXISTS (SELECT 1 FROM "{kind}ServiceLevelObjective" link
                                        WHERE link."{link_column}" = other."_id"
                                          AND link."serviceLevelObjectiveId" = ANY($6)) END)"#
        );
        sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(now - Duration::hours(RECURRENCE_WINDOW_HOURS))
            .bind(record_id)
            .bind(&record.monitor_ids)
            .bind(&record.service_ids)
            .bind(&record.slo_ids)
            .fetch_one(self.pool)
            .await
    }
}

/// `what` could not be read, as the log says it.
fn unread(what: &'static str) -> impl Fn(sqlx::Error) -> String {
    move |error| format!("could not read {what}: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_waits_as_long_as_its_rule_says_within_bounds() {
        for (rule, minutes) in [
            (None, 10),
            (Some(25), 25),
            (Some(0), 1),
            (Some(-5), 1),
            (Some(45), 30),
        ] {
            assert_eq!(ai_hold_time(rule), Duration::minutes(minutes), "{rule:?}");
        }
    }
}
