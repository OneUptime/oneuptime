//! The work OneUptime AI does on a Data Security issue when it opens (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityAiEngine.ts` at `9d77202ce4e`): one evaluation per
//! new or reopened issue, queued when the issue opens
//! ([`crate::data_security::integrations::on_issues_opened`]) and deduplicated by the issue.
//!
//! 1. The project's two switches: Enable AI, and "Work on new Data Security issues"
//!    (`Project.enableAutomaticDataSecurityAi`). Off, nothing runs and nothing is written.
//! 2. The issue, still open, and its store; the project's Data Security AI rules, matched
//!    against them ([`super::rule_match`]); and what each kind of work comes to
//!    ([`super::plan`]): the rules', or the defaults.
//! 3. The day's limits: at most [`ISSUES_PER_STORE_PER_DAY`] issues of one store, and
//!    [`ISSUES_PER_PROJECT_PER_DAY`] of the project, worked on in a day.
//! 4. Analyze: OneUptime AI's analysis ([`super::analysis`]), written again only when what it is
//!    written from changed.
//! 5. Contain, Fix, Judge: Node planned each action of the work that can change anything for the
//!    issue's check. Of those, only two act on one issue - the scrub rules of a telemetry issue
//!    (Contain) and the owners of a store with none (Judge) - and neither is ported yet
//!    (`DataSecurity:AiEvaluateIssue` in `ou_workers::not_ported`): each work that is on says it
//!    has nothing OneUptime AI can do for the issue's check yet, and proposes nothing.
//! 6. One record of what each kind of work did, or why it did nothing (`DataSecurityAiDecision`).
//!
//! Read and written as OneUptime, with the project scoped explicitly: the engine is a system
//! actor. It never fails.

use super::analysis::analyze;
use super::decision::{did_act, DecisionEntry, DecisionReason, SkipReason};
use super::input::{DataTypeNamer, CUSTOM_DATA_TYPE_ID_PREFIX};
use super::plan::{
    decide_work, Autonomy, Plan, RuleFacts, RulesRead, Skip, Work, WorkDecision,
    ISSUES_PER_PROJECT_PER_DAY, ISSUES_PER_STORE_PER_DAY, WORKS,
};
use super::rule_match::{rule_matches, RuleIssue};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::reconciler::status;
use chrono::{DateTime, Duration, Utc};
use ou_ai::ProjectLlm;
use ou_db_pg::{find_table, InteractionProps, PgRow};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// The most rows of one kind read for a project (`LIMIT_PER_PROJECT`, and
/// `MAX_RULES_EVALUATED_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The trigger of a Data Security AI rule (`AutoRemediationTriggerEntity.DataSecurityIssue`).
pub const DATA_SECURITY_ISSUE_TRIGGER: &str = "DataSecurityIssue";

/// The kinds of work that propose changes, in the order they are planned (`PROPOSING_WORKS`).
const PROPOSING_WORKS: [Work; 3] = [Work::Contain, Work::Fix, Work::Judge];

/// What one evaluation came to (`DataSecurityAiEvaluation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    /// What each kind of work came to.
    pub plan: Plan,
    /// What each did, or why it did nothing.
    pub entries: Vec<DecisionEntry>,
    /// Whether OneUptime AI did anything.
    pub did_act: bool,
    /// Why nothing was done for the whole issue, when nothing was.
    pub skip_reason: Option<SkipReason>,
}

/// The issue, as the engine reads it.
#[derive(Debug, Clone)]
struct EngineIssue {
    id: Uuid,
    check_id: String,
    check_group: String,
    severity: String,
    status: String,
    data_type_ids: Vec<String>,
    data_store_id: Uuid,
    reopen_count: i32,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for EngineIssue {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        let data_type_ids: Option<Value> = row.try_get("dataTypeIds")?;
        Ok(Self {
            id: row.try_get("_id")?,
            check_id: row.try_get("checkId")?,
            check_group: row
                .try_get::<Option<String>, _>("checkGroup")?
                .unwrap_or_default(),
            severity: row.try_get("severity")?,
            status: row.try_get("status")?,
            data_type_ids: texts(data_type_ids.as_ref()),
            data_store_id: row.try_get("dataStoreId")?,
            reopen_count: row.try_get("reopenCount")?,
        })
    }
}

/// The store, as the engine reads it.
#[derive(Debug, Clone)]
struct EngineStore {
    id: Uuid,
    kind: String,
    provider: String,
    environment: String,
    sensitivity: String,
    service_id: Option<Uuid>,
    is_archived: bool,
    label_ids: Vec<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for EngineStore {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        let label_ids: Vec<Uuid> = row.try_get("labelIds")?;
        Ok(Self {
            id: row.try_get("_id")?,
            kind: row.try_get("kind")?,
            provider: row
                .try_get::<Option<String>, _>("provider")?
                .unwrap_or_default(),
            environment: row.try_get("environment")?,
            sensitivity: row.try_get("sensitivity")?,
            service_id: row.try_get("serviceId")?,
            is_archived: row.try_get("isArchived")?,
            label_ids: label_ids.iter().map(Uuid::to_string).collect(),
        })
    }
}

/// The texts of a JSON list.
fn texts(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The project's switches, as the engine reads them.
#[derive(Debug, Clone, Copy)]
struct Switches {
    is_ai_enabled: bool,
    is_automatic_on: bool,
}

async fn read_switches(pool: &PgPool, project_id: Uuid) -> Result<Option<Switches>, sqlx::Error> {
    let row: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "enableAi", "enableAutomaticDataSecurityAi" FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(enable_ai, automatic)| Switches {
        is_ai_enabled: enable_ai != Some(false),
        is_automatic_on: automatic == Some(true),
    }))
}

async fn read_issue(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
) -> Result<Option<EngineIssue>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "_id", "checkId", "checkGroup", "severity", "status", "dataTypeIds",
                  "dataStoreId", "reopenCount"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
}

async fn read_store(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Option<EngineStore>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT store."_id", store."kind", store."provider", store."environment",
                  store."sensitivity", store."serviceId", store."isArchived",
                  ARRAY(SELECT link."labelId" FROM "DataStoreLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."dataStoreId" = store."_id"
                        ORDER BY link."labelId") AS "labelIds"
           FROM "DataStore" store
           WHERE store."_id" = $1 AND store."projectId" = $2 AND store."deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
}

/// The project's own data types (`readDataTypes`): what the issue's types are called, and what a
/// rule's data categories match.
pub async fn read_data_types(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(DataTypeNamer, HashMap<String, String>), sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name", "category" FROM "DataSecurityCustomDataType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let mut names: HashMap<String, String> = HashMap::new();
    let mut category_of: HashMap<String, String> = HashMap::new();
    for (row_id, name, category) in rows {
        let id = format!("{CUSTOM_DATA_TYPE_ID_PREFIX}{row_id}");
        names.insert(id.clone(), name.unwrap_or_default());
        if let Some(category) = category.filter(|category| !category.is_empty()) {
            category_of.insert(id, category);
        }
    }
    Ok((DataTypeNamer::new(names), category_of))
}

/// `labelIdsOf`.
fn lower_ids(ids: &[String]) -> Vec<String> {
    ids.iter()
        .map(|id| id.to_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
}

/// `readRuleIssue`: the issue as a rule reads it - its check, its store, its data, its service.
async fn read_rule_issue(
    pool: &PgPool,
    project_id: Uuid,
    issue: &EngineIssue,
    store: &EngineStore,
    category_of: &HashMap<String, String>,
) -> Result<RuleIssue, sqlx::Error> {
    let mut categories: Vec<String> = Vec::new();
    for data_type_id in &issue.data_type_ids {
        let category = DATA_TYPE_CATALOG
            .iter()
            .find(|info| info.id == data_type_id.as_str())
            .map(|info| info.category.to_string())
            .or_else(|| category_of.get(data_type_id).cloned());
        if let Some(category) = category.filter(|category| !categories.contains(category)) {
            categories.push(category);
        }
    }
    let mut service: Option<(Uuid, String, Vec<String>)> = None;
    if let Some(service_id) = store.service_id {
        let row: Option<(Uuid, Option<String>, Vec<Uuid>)> = sqlx::query_as(
            r#"SELECT service."_id", service."name",
                      ARRAY(SELECT link."labelId" FROM "ServiceLabel" link
                            JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                            WHERE link."serviceId" = service."_id"
                            ORDER BY link."labelId") AS "labelIds"
               FROM "Service" service
               WHERE service."_id" = $1 AND service."projectId" = $2 AND service."deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        service = row.map(|(id, name, labels)| {
            (
                id,
                name.unwrap_or_default(),
                labels.iter().map(Uuid::to_string).collect(),
            )
        });
    }
    let (service_id, service_name, service_label_ids) = match service {
        Some((id, name, labels)) => (id.to_string(), name, lower_ids(&labels)),
        None => (String::new(), String::new(), Vec::new()),
    };
    Ok(RuleIssue {
        check_id: issue.check_id.clone(),
        check_group: issue.check_group.clone(),
        severity: issue.severity.clone(),
        sensitivity: store.sensitivity.clone(),
        kind: store.kind.clone(),
        provider: store.provider.clone(),
        environment: store.environment.clone(),
        label_ids: lower_ids(&store.label_ids),
        data_categories: categories,
        service_id,
        service_name,
        service_label_ids,
    })
}

/// `readRules`: the project's enabled Data Security AI rules, by name, with the labels and
/// services they pick; `None` when they could not be read - OneUptime AI then does nothing they
/// may have kept out.
pub async fn read_rules(pool: &PgPool, project_id: Uuid) -> Option<Vec<PgRow>> {
    let rows: Result<Vec<Value>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                    '_id', rule."_id", 'name', rule."name", 'criteria', rule."criteria",
                    'llmProviderId', rule."llmProviderId",
                    'dataSecurityAnalyze', rule."dataSecurityAnalyze",
                    'dataSecurityContain', rule."dataSecurityContain",
                    'dataSecurityFix', rule."dataSecurityFix",
                    'dataSecurityJudge', rule."dataSecurityJudge",
                    'dataSecurityChecks', rule."dataSecurityChecks",
                    'dataSecurityCheckGroups', rule."dataSecurityCheckGroups",
                    'dataSecuritySeverities', rule."dataSecuritySeverities",
                    'dataStoreSensitivities', rule."dataStoreSensitivities",
                    'dataStoreKinds', rule."dataStoreKinds",
                    'dataStoreProviders', rule."dataStoreProviders",
                    'dataStoreEnvironments', rule."dataStoreEnvironments",
                    'dataCategories', rule."dataCategories",
                    'serviceNamePattern', rule."serviceNamePattern",
                    'dataStoreLabels', COALESCE((
                        SELECT jsonb_agg(jsonb_build_object('_id', link."labelId") ORDER BY link."labelId")
                        FROM "AutoRemediationRuleDataStoreLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."autoRemediationRuleId" = rule."_id"), '[]'::jsonb),
                    'services', COALESCE((
                        SELECT jsonb_agg(jsonb_build_object('_id', link."serviceId") ORDER BY link."serviceId")
                        FROM "AutoRemediationRuleService" link
                        JOIN "Service" service ON service."_id" = link."serviceId" AND service."deletedAt" IS NULL
                        WHERE link."autoRemediationRuleId" = rule."_id"), '[]'::jsonb),
                    'serviceLabels', COALESCE((
                        SELECT jsonb_agg(jsonb_build_object('_id', link."labelId") ORDER BY link."labelId")
                        FROM "AutoRemediationRuleServiceLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."autoRemediationRuleId" = rule."_id"), '[]'::jsonb))
           FROM "AutoRemediationRule" rule
           WHERE rule."projectId" = $1 AND rule."isEnabled" = true
             AND rule."triggerEntityType" = $2 AND rule."deletedAt" IS NULL
           ORDER BY rule."name" ASC, rule."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(DATA_SECURITY_ISSUE_TRIGGER)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            if i64::try_from(rows.len()).is_ok_and(|read| read >= LIMIT_PER_PROJECT) {
                tracing::warn!("DataSecurity AI: project {project_id} has more enabled Data Security AI rules than are read at once ({LIMIT_PER_PROJECT}); the rest are not applied");
            }
            Some(
                rows.into_iter()
                    .filter_map(|row| match row {
                        Value::Object(row) => Some(row),
                        _ => None,
                    })
                    .collect(),
            )
        }
        Err(error) => {
            tracing::error!("DataSecurity AI: could not read the Data Security AI rules of project {project_id}; OneUptime AI does nothing they may have kept out: {error}");
            None
        }
    }
}

/// A text column of a rule as the decision reads it (`readText`).
fn rule_text(rule: &PgRow, column: &str) -> String {
    rule.get(column)
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// `matchRules`: the rules that match the issue, as the decision reads them.
pub fn match_rules(rules: &[PgRow], issue: &RuleIssue) -> Vec<RuleFacts> {
    rules
        .iter()
        .filter(|rule| rule_matches(rule, issue))
        .map(|rule| RuleFacts {
            id: rule_text(rule, "_id"),
            name: rule_text(rule, "name"),
            llm_provider_id: rule_text(rule, "llmProviderId"),
            works: WORKS.map(|work| {
                rule.get(work.column())
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
        })
        .collect()
}

/// `getDailyLimitReached`: whether OneUptime AI already worked on as many of the store's - or
/// the project's - issues as it may in a day, counted from its own records of the evaluations it
/// acted in, over the last 24 hours.
async fn daily_limit_reached(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<SkipReason>, sqlx::Error> {
    let since = now - Duration::hours(24);
    let of_store: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityAiDecision"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "didAct" = true
             AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(since)
    .fetch_one(pool)
    .await?;
    if of_store >= ISSUES_PER_STORE_PER_DAY {
        return Ok(Some(SkipReason::StoreDailyLimitReached));
    }
    let of_project: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityAiDecision"
           WHERE "projectId" = $1 AND "didAct" = true
             AND "createdAt" >= $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(since)
    .fetch_one(pool)
    .await?;
    Ok((of_project >= ISSUES_PER_PROJECT_PER_DAY).then_some(SkipReason::ProjectDailyLimitReached))
}

/// One kind of work that proposes changes (`propose`): off, or - with no action of this server
/// that can change anything for one issue - nothing OneUptime AI can do for its check yet.
fn propose(work: Work, decision: &WorkDecision) -> DecisionEntry {
    let reason = if decision.autonomy == Autonomy::Off {
        DecisionReason::WorkOff
    } else {
        DecisionReason::NoActionForIssue
    };
    DecisionEntry::new(
        work,
        reason,
        decision.rule_id.clone(),
        decision.rule_name.clone(),
    )
}

/// `record`: the record of this evaluation - what each kind of work did, or why it did nothing,
/// and the day's ledger.
async fn record(
    deps: &ExecutorDeps,
    project_id: Uuid,
    issue: &EngineIssue,
    plan: Option<Plan>,
    entries: Vec<DecisionEntry>,
    skip_reason: Option<SkipReason>,
) -> Result<Evaluation, String> {
    let did_act = did_act(&entries);
    let skip_reason = skip_reason.or((!did_act).then_some(SkipReason::NothingToDo));
    let did_analyze = entries
        .iter()
        .any(|entry| entry.reason == DecisionReason::Analyzed);
    let mut row: Map<String, Value> = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        (
            "dataSecurityIssueId".to_string(),
            json!(issue.id.to_string()),
        ),
        (
            "dataStoreId".to_string(),
            json!(issue.data_store_id.to_string()),
        ),
        ("didAct".to_string(), json!(did_act)),
        ("didAnalyze".to_string(), json!(did_analyze)),
        ("issueReopenCount".to_string(), json!(issue.reopen_count)),
        (
            "entries".to_string(),
            Value::Array(entries.iter().map(DecisionEntry::to_json).collect()),
        ),
    ]);
    if let Some(skip_reason) = skip_reason {
        row.insert("skipReason".to_string(), json!(skip_reason.as_str()));
    }
    let table = find_table("DataSecurityAiDecision")
        .ok_or("the schema has no table DataSecurityAiDecision")?;
    deps.service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|error| error.to_string())?;
    Ok(Evaluation {
        plan: plan.unwrap_or_else(|| decide_work(true, true, None, None)),
        entries,
        did_act,
        skip_reason,
    })
}

/// `DataSecurityAiEngine.evaluateIssue`: OneUptime AI's work on one issue that opened, or opened
/// again. `None` when nothing ran: the project's AI is off, or the issue is no longer open.
pub async fn evaluate_issue(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    issue_id: Uuid,
    now: DateTime<Utc>,
) -> Option<Evaluation> {
    let mut read: Option<EngineIssue> = None;
    match evaluate(deps, llm, project_id, issue_id, now, &mut read).await {
        Ok(evaluation) => evaluation,
        Err(error) => {
            tracing::error!("DataSecurity AI: could not work on issue {issue_id} of project {project_id}: {error}");
            if let Some(issue) = read {
                if let Err(error) = record(
                    deps,
                    project_id,
                    &issue,
                    None,
                    Vec::new(),
                    Some(SkipReason::EvaluationFailed),
                )
                .await
                {
                    tracing::error!("DataSecurity AI: could not record why issue {issue_id} was not worked on: {error}");
                }
            }
            None
        }
    }
}

async fn evaluate(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    issue_id: Uuid,
    now: DateTime<Utc>,
    read: &mut Option<EngineIssue>,
) -> Result<Option<Evaluation>, String> {
    let pool = &deps.pool;
    let failed = |error: sqlx::Error| error.to_string();
    // Off, nothing runs and nothing is written.
    let switches = read_switches(pool, project_id).await.map_err(failed)?;
    if !switches.is_some_and(|switches| switches.is_ai_enabled && switches.is_automatic_on) {
        return Ok(None);
    }
    // Resolved, accepted or set aside before its turn came: nothing to do.
    let Some(issue) = read_issue(pool, project_id, issue_id)
        .await
        .map_err(failed)?
        .filter(|issue| issue.status == status::OPEN)
    else {
        return Ok(None);
    };
    *read = Some(issue.clone());
    let Some(store) = read_store(pool, project_id, issue.data_store_id)
        .await
        .map_err(failed)?
        .filter(|store| !store.is_archived)
    else {
        return Ok(None);
    };
    let (namer, category_of) = read_data_types(pool, project_id).await.map_err(failed)?;
    let facts = read_rule_issue(pool, project_id, &issue, &store, &category_of)
        .await
        .map_err(failed)?;
    let rules = read_rules(pool, project_id).await;
    let plan = decide_work(
        true,
        true,
        rules.map(|rules| RulesRead {
            rules_set_up: !rules.is_empty(),
            matching: match_rules(&rules, &facts),
        }),
        Some(issue.severity.as_str()),
    );
    let skipped = match plan.skip {
        Some(Skip::RulesUnreadable) => Some(SkipReason::RulesUnreadable),
        Some(Skip::NoMatchingRule) => Some(SkipReason::NoRuleMatched),
        _ => None,
    };
    if let Some(skip_reason) = skipped {
        return record(
            deps,
            project_id,
            &issue,
            Some(plan),
            Vec::new(),
            Some(skip_reason),
        )
        .await
        .map(Some);
    }
    if let Some(limit) = daily_limit_reached(pool, project_id, store.id, now)
        .await
        .map_err(failed)?
    {
        return record(
            deps,
            project_id,
            &issue,
            Some(plan),
            Vec::new(),
            Some(limit),
        )
        .await
        .map(Some);
    }
    let mut entries: Vec<DecisionEntry> = Vec::new();
    let analyze_work = plan.work(Work::Analyze).clone();
    let reason = if analyze_work.autonomy == Autonomy::Off {
        DecisionReason::WorkOff
    } else {
        analyze(
            deps,
            llm,
            project_id,
            issue.id,
            &namer,
            &plan.llm_provider_id,
            now,
        )
        .await
        .reason
    };
    entries.push(DecisionEntry::new(
        Work::Analyze,
        reason,
        analyze_work.rule_id.clone(),
        analyze_work.rule_name.clone(),
    ));
    for work in PROPOSING_WORKS {
        entries.push(propose(work, plan.work(work)));
    }
    record(deps, project_id, &issue, Some(plan), entries, None)
        .await
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proposing_work_that_is_on_has_nothing_it_can_do_for_one_issue_yet() {
        let on = WorkDecision {
            autonomy: Autonomy::Suggest,
            from_defaults: false,
            rule_id: Some("rule".to_string()),
            rule_name: Some("Everything".to_string()),
        };
        assert_eq!(
            propose(Work::Judge, &on).to_json(),
            json!({ "work": "Judge", "reason": "NoActionForIssue", "ruleId": "rule", "ruleName": "Everything" })
        );
        let off = WorkDecision {
            autonomy: Autonomy::Off,
            ..on
        };
        assert_eq!(
            propose(Work::Fix, &off).to_json(),
            json!({ "work": "Fix", "reason": "WorkOff", "ruleId": "rule", "ruleName": "Everything" })
        );
    }
}
