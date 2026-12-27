//! Whether the project's AI rules let OneUptime start a second round by itself: only where the
//! first one would open by itself now.
//!
//! - The fix of an incident or an alert asks the rules of its kind, and a fix of a service's
//!   exceptions, logs, metrics, traces or profiles those of that product. With none set up, the
//!   project's switch for it is enough.
//! - While a product opens no pull request by itself, AI Insights may, of which no rule speaks.
//! - A Data Security fix goes on where the rules that started it still have it fixed without
//!   asking. Its pull request waits for a person otherwise, and so does the next one.
//!
//! A person may start a second round whatever the rules say.

use ou_code_host::allowance::{is_code_repository_allowed, CodeRepositoryAllowance};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::ai_rules::{
    pull_request_rules, telemetry_rules, telemetry_work, RuleEntity, RuleFix, RuleService,
};
use crate::code_fix::automatic_pull_requests::{decide, describe, AutomaticFixPullRequest};
use crate::code_fix::fix_production::check::FixProductionCheck;
use crate::code_fix::fix_production::follow_up::FollowUpSwitches;
use crate::code_fix::rule_notes::StartedByRules;
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// The AI rules that let a second round start by itself (none where no rule speaks of it), or why
/// it waits for a person.
type Allowed = Result<StartedByRules, String>;

/// What the run that opened a fix is about, by what the run or its task's first turn names.
const SUBJECT_SQL: &str = r#"SELECT
       COALESCE(run."triggeredByIncidentId", task."triggeredByIncidentId") AS "incidentId",
       COALESCE(run."triggeredByAlertId", task."triggeredByAlertId") AS "alertId",
       COALESCE(task."codeFixTaskType", run."codeFixTaskType") AS "taskType",
       insight."insightType",
       service."_id" AS "serviceId", service."name" AS "serviceName",
       ARRAY(SELECT "labelId" FROM "ServiceLabel" WHERE "serviceId" = service."_id") AS "labelIds"
  FROM "AIRun" run
  LEFT JOIN "AIRun" task
    ON task."_id" = run."codeTaskId" AND task."projectId" = run."projectId"
  LEFT JOIN "AIInsight" insight
    ON insight."_id" = COALESCE(run."triggeredByAiInsightId", task."triggeredByAiInsightId")
   AND insight."projectId" = run."projectId"
  LEFT JOIN "TelemetryException" exception
    ON exception."_id" = COALESCE(run."triggeredByTelemetryExceptionId",
                                  task."triggeredByTelemetryExceptionId")
   AND exception."projectId" = run."projectId"
  LEFT JOIN "Service" service
    ON service."projectId" = run."projectId" AND service."deletedAt" IS NULL
   AND service."_id"::text = COALESCE(
           insight."telemetryServiceId"::text, exception."primaryEntityId"::text,
           run."taskContext"->>'telemetryServiceId', task."taskContext"->>'telemetryServiceId')
 WHERE run."_id" = $1 AND run."projectId" = $2"#;

/// Whether those of the rules `$2` that still have a Data Security issue fixed have it done without
/// asking. As for the first round, one of them that asks first has it wait.
const DATA_SECURITY_FIX_SQL: &str = r#"SELECT COALESCE(bool_and("fix" = 'WithoutAsking'), FALSE)
  FROM (SELECT COALESCE("dataSecurityFix", 'Suggest') AS "fix" FROM "AutoRemediationRule"
         WHERE "projectId" = $1 AND "_id" = ANY($2)
           AND "isEnabled" = TRUE AND "deletedAt" IS NULL) AS "rule"
 WHERE "fix" <> 'Off'"#;

/// The merged fix that made things worse.
#[derive(Debug, Clone, Copy)]
pub(super) struct MergedFix<'a> {
    pub(super) project_id: Uuid,
    /// The run that opened it.
    pub(super) ai_run_id: Option<Uuid>,
    /// Its repository, where the second round opens its pull request too.
    pub(super) repository_id: Uuid,
    /// What production judged it by.
    pub(super) check: FixProductionCheck,
    /// The AI rules that started it.
    pub(super) ai_rule_ids: &'a [Uuid],
}

/// What a fix is about, as far as the rules match on it.
#[derive(Debug, Default)]
struct Subject {
    /// The incident or the alert whose cause it fixes.
    record: Option<(RuleEntity, Uuid)>,
    task_type: Option<String>,
    insight_type: Option<String>,
    service: RuleService,
}

impl Subject {
    async fn read(pool: &PgPool, project_id: Uuid, run_id: Uuid) -> Result<Self, sqlx::Error> {
        let row = sqlx::query(SUBJECT_SQL)
            .bind(run_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
        let Some(row) = row else {
            return Ok(Self::default());
        };
        let incident: Option<Uuid> = row.try_get("incidentId")?;
        let alert: Option<Uuid> = row.try_get("alertId")?;
        Ok(Self {
            record: incident
                .map(|id| (RuleEntity::Incident, id))
                .or(alert.map(|id| (RuleEntity::Alert, id))),
            task_type: row.try_get("taskType")?,
            insight_type: row.try_get("insightType")?,
            service: RuleService::of_row(&row)?,
        })
    }

    /// The product whose rules speak of the fix: the one that found the problem or, for a fix that
    /// a person asked for, the one of what it improves.
    fn product(&self, check: FixProductionCheck) -> Option<TelemetryAiLane> {
        if let Some(insight_type) = self.insight_type.as_deref() {
            return TelemetryAiLane::of_insight_type(insight_type);
        }
        match check {
            FixProductionCheck::Exception => Some(TelemetryAiLane::Exception),
            FixProductionCheck::Performance => Some(TelemetryAiLane::Trace),
            FixProductionCheck::Profile => Some(TelemetryAiLane::Profile),
            FixProductionCheck::LogPattern => Some(TelemetryAiLane::Log),
            FixProductionCheck::MetricHealth => Some(TelemetryAiLane::Metric),
            FixProductionCheck::Telemetry => match self.task_type.as_deref() {
                Some("ImproveLogging") => Some(TelemetryAiLane::Log),
                Some("ImproveTracing") => Some(TelemetryAiLane::Trace),
                _ => None,
            },
            FixProductionCheck::Recurrence
            | FixProductionCheck::TelemetryLeak
            | FixProductionCheck::StoreConfiguration
            | FixProductionCheck::RumUx
            | FixProductionCheck::CostOptimization
            | FixProductionCheck::LlmQuality => None,
        }
    }
}

/// Whether OneUptime may start the second round of `fix` by itself, in a project with `switches`.
pub(super) async fn allowed_by_rules(
    pool: &PgPool,
    fix: MergedFix<'_>,
    switches: &FollowUpSwitches,
) -> Result<Allowed, sqlx::Error> {
    if fix.check.is_data_security_check() {
        return allowed_by_data_security_rules(pool, fix).await;
    }
    let subject = match fix.ai_run_id {
        Some(run_id) => Subject::read(pool, fix.project_id, run_id).await?,
        None => Subject::default(),
    };
    if let Some((entity, id)) = subject.record {
        return Ok(allowed_by_rules_of(pool, fix, switches, entity, id).await);
    }
    match subject.product(fix.check) {
        Some(product) => {
            allowed_by_product_rules(pool, fix, switches, product, &subject.service).await
        }
        None => Ok(Ok(StartedByRules::default())),
    }
}

/// What the rules for incidents, or for alerts, say of a second fix of the record `id`.
async fn allowed_by_rules_of(
    pool: &PgPool,
    fix: MergedFix<'_>,
    switches: &FollowUpSwitches,
    entity: RuleEntity,
    id: Uuid,
) -> Allowed {
    let is_fixing_on = match entity {
        RuleEntity::Incident => switches.enable_automatic_incident_remediation,
        RuleEntity::Alert => switches.enable_automatic_alert_remediation,
    };
    let pull_request = if fix.check == FixProductionCheck::Telemetry {
        AutomaticFixPullRequest::MissingTelemetry
    } else {
        AutomaticFixPullRequest::CodeFix
    };
    let rules = pull_request_rules(pool, fix.project_id, entity, id).await;
    let decision = decide(is_fixing_on, rules.as_ref(), pull_request);
    if let Some(blocker) = decision.blocker {
        return Err(describe(blocker, entity, pull_request));
    }
    in_repository(&decision.repositories, fix.repository_id)?;
    Ok(StartedByRules {
        llm_provider_id: decision.llm_provider_id,
        rule_ids: decision.ai_rule_ids,
    })
}

/// What the rules of `product` say of a second fix for `service`.
async fn allowed_by_product_rules(
    pool: &PgPool,
    fix: MergedFix<'_>,
    switches: &FollowUpSwitches,
    product: TelemetryAiLane,
    service: &RuleService,
) -> Result<Allowed, sqlx::Error> {
    let is_fixing_on = match product {
        TelemetryAiLane::Profile => switches.enable_automatic_profile_remediation,
        TelemetryAiLane::Trace => switches.enable_automatic_trace_remediation,
        TelemetryAiLane::Exception => switches.enable_automatic_exception_remediation,
        TelemetryAiLane::Log => switches.enable_automatic_log_remediation,
        TelemetryAiLane::Metric => switches.enable_automatic_metric_remediation,
    };
    if !is_fixing_on && switches.enable_insight_fix_tasks {
        return Ok(Ok(StartedByRules::default()));
    }
    let trigger = product.definition().trigger;
    let rules = telemetry_rules(pool, fix.project_id, trigger).await?;
    let work = telemetry_work(&rules, service, is_fixing_on)
        .filter(|work| work.fix == RuleFix::WithoutAsking);
    let Some(work) = work else {
        return Ok(Err(format!(
            "the project does not have {trigger} problems like this one fixed without asking"
        )));
    };
    Ok(
        in_repository(&work.repositories, fix.repository_id).map(|()| StartedByRules {
            llm_provider_id: work.llm_provider_id,
            rule_ids: work.fixing_rule_ids,
        }),
    )
}

/// What the rules that started the Data Security fix `fix` say of another now.
async fn allowed_by_data_security_rules(
    pool: &PgPool,
    fix: MergedFix<'_>,
) -> Result<Allowed, sqlx::Error> {
    let is_without_asking: bool = sqlx::query_scalar(DATA_SECURITY_FIX_SQL)
        .bind(fix.project_id)
        .bind(fix.ai_rule_ids)
        .fetch_one(pool)
        .await?;
    Ok(if is_without_asking {
        Ok(StartedByRules {
            llm_provider_id: None,
            rule_ids: fix.ai_rule_ids.to_vec(),
        })
    } else {
        Err("no Data Security AI rule has this fix made without asking".to_string())
    })
}

/// Whether the rules that have it fixed allow the fix's repository.
fn in_repository(allowed: &CodeRepositoryAllowance, repository_id: Uuid) -> Result<(), String> {
    if is_code_repository_allowed(Some(allowed), Some(&json!(repository_id))) {
        Ok(())
    } else {
        Err("the AI rules that have it fixed name other code repositories".to_string())
    }
}

#[cfg(test)]
#[path = "allowed_by_rules_tests.rs"]
mod tests;
