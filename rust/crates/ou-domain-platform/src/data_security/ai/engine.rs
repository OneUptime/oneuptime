//! The work OneUptime AI does on a Data Security issue when it opens (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityAiEngine.ts` at `9d77202ce4e`): one evaluation per
//! new or reopened issue, queued when the issue opens
//! ([`crate::data_security::opened_issues`]) and deduplicated by the issue.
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
//! 5. Contain, Fix, Judge: each action of the work that can change anything for the issue's check
//!    plans its change, and each change is proposed ([`super::proposals`]). Two actions act on one
//!    issue: the owners of a store with none (Judge, [`super::owners`]), proposed for its "Nobody
//!    owns this sensitive store" issue; and the scrub rules of a telemetry issue (Contain,
//!    [`super::scrub_action`]). Any other work with no applicable action for the issue's check
//!    records that OneUptime AI has nothing to propose for it.
//! 6. One record of what each kind of work did, or why it did nothing (`DataSecurityAiDecision`).
//!
//! Read and written as OneUptime, with the project scoped explicitly: the engine is a system
//! actor. It never fails.

use super::analysis::analyze;
use super::decision::{did_act, DecisionEntry, DecisionReason, SkipReason};
use super::input::{DataTypeNamer, CUSTOM_DATA_TYPE_ID_PREFIX};
use super::owners::planner::Planner;
use super::owners::reader::{read_directory, read_owner_store, CodeOwnersFileCache};
use super::plan::{
    decide_work, without_asking_verdict, Autonomy, ChangeFacts, Plan, ProposalKind, RuleFacts,
    RulesRead, Skip, Work, WorkDecision, WorkRules, ISSUES_PER_PROJECT_PER_DAY,
    ISSUES_PER_STORE_PER_DAY, WORKS,
};
use super::proposals::{
    count_changes_without_asking_this_hour, propose as propose_change, PlanOutcome, PlannedChange,
    Proposal, ProposalIssue,
};
use super::rule_match::{rule_matches, RuleIssue};
use super::scrub_action::{plan_scrub_telemetry, ScrubIssueContext};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::checks::{is_telemetry_finding_check, NO_OWNER};
use crate::data_security::reconciler::status;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::ProjectLlm;
use ou_db_pg::{find_table, InteractionProps, PgRow};
use ou_model_hooks::rule_evaluation::{answered, RuleEvaluation};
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
    title: Option<String>,
    check_id: String,
    check_group: String,
    severity: String,
    status: String,
    data_type_ids: Vec<String>,
    data_store_id: Uuid,
    reopen_count: i32,
    risk_score: i32,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for EngineIssue {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        let data_type_ids: Option<Value> = row.try_get("dataTypeIds")?;
        Ok(Self {
            id: row.try_get("_id")?,
            title: row.try_get("title")?,
            check_id: row.try_get("checkId")?,
            check_group: row
                .try_get::<Option<String>, _>("checkGroup")?
                .unwrap_or_default(),
            severity: row.try_get("severity")?,
            status: row.try_get("status")?,
            data_type_ids: texts(data_type_ids.as_ref()),
            data_store_id: row.try_get("dataStoreId")?,
            reopen_count: row.try_get("reopenCount")?,
            risk_score: row.try_get("riskScore")?,
        })
    }
}

/// The store, as the engine reads it.
#[derive(Debug, Clone)]
struct EngineStore {
    id: Uuid,
    name: String,
    kind: String,
    provider: String,
    environment: String,
    sensitivity: String,
    service_id: Option<Uuid>,
    store_key: Option<String>,
    is_archived: bool,
    label_ids: Vec<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for EngineStore {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        let label_ids: Vec<Uuid> = row.try_get("labelIds")?;
        Ok(Self {
            id: row.try_get("_id")?,
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            kind: row.try_get("kind")?,
            provider: row
                .try_get::<Option<String>, _>("provider")?
                .unwrap_or_default(),
            environment: row.try_get("environment")?,
            sensitivity: row.try_get("sensitivity")?,
            service_id: row.try_get("serviceId")?,
            store_key: row.try_get("storeKey")?,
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

/// The project's switches, as OneUptime AI's Data Security work reads them.
#[derive(Debug, Clone, Copy)]
pub struct Switches {
    /// Enable AI.
    pub is_ai_enabled: bool,
    /// "Work on new Data Security issues".
    pub is_automatic_on: bool,
    /// `Project.requireTwoApprovalsForRiskierFixes`.
    pub require_two_approvals: bool,
}

impl Switches {
    /// Whether OneUptime AI works on its own: both switches on.
    pub const fn are_on(self) -> bool {
        self.is_ai_enabled && self.is_automatic_on
    }
}

/// The project's switches; `None` for a project that is gone.
pub async fn read_switches(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Switches>, sqlx::Error> {
    let row: Option<(Option<bool>, Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "enableAi", "enableAutomaticDataSecurityAi", "requireTwoApprovalsForRiskierFixes"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(enable_ai, automatic, two_approvals)| Switches {
        is_ai_enabled: enable_ai != Some(false),
        is_automatic_on: automatic == Some(true),
        require_two_approvals: two_approvals == Some(true),
    }))
}

async fn read_issue(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
) -> Result<Option<EngineIssue>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "_id", "title", "checkId", "checkGroup", "severity", "status", "dataTypeIds",
                  "dataStoreId", "reopenCount", "riskScore"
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
        r#"SELECT store."_id", store."name", store."kind", store."provider", store."environment",
                  store."sensitivity", store."serviceId", store."storeKey", store."isArchived",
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

/// What a rule reads of an issue - or of a store with no issue, whose check and severity are
/// none, so a rule that names a check or a severity matches none.
#[derive(Debug, Clone, Copy)]
pub struct RuleSubject<'a> {
    /// The issue's check; empty for a store with no issue.
    pub check_id: &'a str,
    /// Its check's group.
    pub check_group: &'a str,
    /// Its severity.
    pub severity: &'a str,
    /// The data types it found - a store's own, for a store with no issue.
    pub data_type_ids: &'a [String],
    /// The store's sensitivity.
    pub sensitivity: &'a str,
    /// Its kind.
    pub kind: &'a str,
    /// Its provider.
    pub provider: &'a str,
    /// Its environment.
    pub environment: &'a str,
    /// Its labels.
    pub label_ids: &'a [String],
    /// The service whose telemetry it is.
    pub service_id: Option<Uuid>,
}

/// `readRuleIssue`: the issue as a rule reads it - its check, its store, its data, its service.
pub async fn read_rule_subject(
    pool: &PgPool,
    project_id: Uuid,
    subject: RuleSubject<'_>,
    category_of: &HashMap<String, String>,
) -> Result<RuleIssue, sqlx::Error> {
    let mut categories: Vec<String> = Vec::new();
    for data_type_id in subject.data_type_ids {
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
    if let Some(service_id) = subject.service_id {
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
        check_id: subject.check_id.to_string(),
        check_group: subject.check_group.to_string(),
        severity: subject.severity.to_string(),
        sensitivity: subject.sensitivity.to_string(),
        kind: subject.kind.to_string(),
        provider: subject.provider.to_string(),
        environment: subject.environment.to_string(),
        label_ids: lower_ids(subject.label_ids),
        data_categories: categories,
        service_id,
        service_name,
        service_label_ids,
    })
}

/// `readRuleIssue` of an issue and its store.
async fn read_rule_issue(
    pool: &PgPool,
    project_id: Uuid,
    issue: &EngineIssue,
    store: &EngineStore,
    category_of: &HashMap<String, String>,
) -> Result<RuleIssue, sqlx::Error> {
    read_rule_subject(
        pool,
        project_id,
        RuleSubject {
            check_id: &issue.check_id,
            check_group: &issue.check_group,
            severity: &issue.severity,
            data_type_ids: &issue.data_type_ids,
            sensitivity: &store.sensitivity,
            kind: &store.kind,
            provider: &store.provider,
            environment: &store.environment,
            label_ids: &store.label_ids,
            service_id: store.service_id,
        },
        category_of,
    )
    .await
}

/// `readRules`: the project's enabled Data Security AI rules, by name, with the labels and
/// services they pick; `None` when they could not be read - OneUptime AI then does nothing they
/// may have kept out.
pub async fn read_rules(pool: &PgPool, project_id: Uuid) -> Option<Vec<PgRow>> {
    let rows: Result<Vec<Value>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                    '_id', rule."_id", 'name', rule."name", 'criteria', rule."criteria",
                    'llmProviderId', rule."llmProviderId",
                    'aiContext', rule."aiContext",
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

/// `matchRules`: the project's rules, with those that match the issue, as the decision reads them.
/// `None` when one more may match, as its pattern gave no answer: nothing is done that it may keep
/// out, as when they cannot be read.
pub fn match_rules(project_id: Uuid, rules: &[PgRow], issue: &RuleIssue) -> Option<RulesRead> {
    let evaluation = RuleEvaluation::of("AutoRemediationRule", Some(project_id));
    let (matching, left_out) =
        evaluation.part(rules, |rule| answered(|| rule_matches(rule, issue)));
    let facts = |rule: &PgRow| RuleFacts {
        id: rule_text(rule, "_id"),
        name: rule_text(rule, "name"),
        llm_provider_id: rule_text(rule, "llmProviderId"),
        ai_context: rule_text(rule, "aiContext"),
        works: WORKS.map(|work| {
            rule.get(work.column())
                .and_then(Value::as_str)
                .map(str::to_string)
        }),
    };
    left_out.is_empty().then(|| RulesRead {
        rules_set_up: !rules.is_empty(),
        matching: matching.into_iter().map(facts).collect(),
    })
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

/// What an action reads to plan a change for an issue (`DataSecurityAiIssueContext`).
struct IssueContext<'a> {
    deps: &'a ExecutorDeps,
    llm: &'a dyn ProjectLlm,
    code_tasks: Option<&'a CodeTaskApiState>,
    project_id: Uuid,
    issue: &'a EngineIssue,
    store: &'a EngineStore,
    namer: &'a DataTypeNamer,
    /// The AI rules that have the work done.
    rules: WorkRules,
    require_two_approvals: bool,
    now: DateTime<Utc>,
}

/// `DataSecurityAiActions.forWork(work)` filtered by `appliesToCheck`: the kinds of change of a
/// work planned for an issue of `check_id`.
fn actions_for(work: Work, check_id: &str) -> Vec<ProposalKind> {
    match work {
        Work::Contain if is_telemetry_finding_check(check_id) => {
            vec![ProposalKind::ScrubTelemetry]
        }
        Work::Judge if check_id == NO_OWNER => vec![ProposalKind::SetStoreOwners],
        _ => Vec::new(),
    }
}

/// `action.plan`: what the action would change for the issue, read as OneUptime. An error is a
/// read that failed.
async fn plan_action(ctx: &IssueContext<'_>, kind: ProposalKind) -> Result<PlanOutcome, String> {
    match kind {
        ProposalKind::ScrubTelemetry => {
            let scrub_ctx = ScrubIssueContext {
                project_id: ctx.project_id,
                issue_id: ctx.issue.id,
                check_id: &ctx.issue.check_id,
                issue_title: ctx.issue.title.as_deref(),
                data_store_id: ctx.store.id,
                store_name: &ctx.store.name,
                store_kind: &ctx.store.kind,
                store_service_id: ctx.store.service_id,
                store_key: ctx.store.store_key.as_deref(),
                namer: ctx.namer,
                rules: &ctx.rules,
                now: ctx.now,
            };
            Box::pin(plan_scrub_telemetry(ctx.deps, ctx.llm, &scrub_ctx)).await
        }
        ProposalKind::SetStoreOwners => {
            let pool = &ctx.deps.pool;
            let failed = |error: sqlx::Error| error.to_string();
            let Some(store) = read_owner_store(pool, ctx.project_id, ctx.issue.data_store_id)
                .await
                .map_err(failed)?
            else {
                return Ok(PlanOutcome::Nothing("store-gone".to_string()));
            };
            let directory = read_directory(pool, ctx.project_id).await.map_err(failed)?;
            let planner = Planner {
                deps: ctx.deps,
                llm: ctx.llm,
                code_tasks: ctx.code_tasks,
                project_id: ctx.project_id,
                directory: &directory,
                namer: ctx.namer,
                rules: &ctx.rules,
            };
            let mut code_owners_cache = CodeOwnersFileCache::default();
            // "Nobody owns this sensitive store" fails only on a sensitive one.
            Box::pin(planner.plan(&store, true, None, &mut code_owners_cache)).await
        }
        other => Ok(PlanOutcome::Nothing(format!(
            "{}-not-planned-for-an-issue",
            other.as_str().to_lowercase()
        ))),
    }
}

/// `proposeChange`: a change an action planned, proposed - or made, where the verdict lets it run
/// without asking.
async fn propose_planned(
    ctx: &IssueContext<'_>,
    kind: ProposalKind,
    change: &PlannedChange,
    decision: &WorkDecision,
) -> Result<DecisionEntry, String> {
    let changes_without_asking_this_hour = if decision.autonomy == Autonomy::WithoutAsking {
        count_changes_without_asking_this_hour(&ctx.deps.pool, ctx.project_id, ctx.now)
            .await
            .map_err(|error| error.to_string())?
    } else {
        0
    };
    let verdict = without_asking_verdict(&ChangeFacts {
        work: decision,
        safety: change.safety.unwrap_or_else(|| kind.safety()),
        meets_default_conditions: change.meets_default_conditions,
        can_run_without_asking: change.can_run_without_asking != Some(false),
        is_named_by_rule: change.is_named_by_rule,
        require_two_approvals_for_riskier_changes: ctx.require_two_approvals,
        changes_without_asking_this_hour,
    });
    propose_change(
        ctx.deps,
        Proposal {
            project_id: ctx.project_id,
            issue: Some(ProposalIssue {
                id: ctx.issue.id,
                risk_score: i64::from(ctx.issue.risk_score),
            }),
            data_store_id: Some(ctx.issue.data_store_id),
            group_id: None,
            kind,
            change,
            work: decision,
            verdict,
            risk_score: None,
            now: ctx.now,
            code_tasks: ctx.code_tasks,
            clouds: None,
        },
    )
    .await
}

/// `propose`: one kind of work that proposes changes - off; or with no action of this server for
/// the issue's check, nothing OneUptime AI can do for it yet; or each of its actions planned, and
/// each change it plans proposed.
async fn propose_work(
    ctx: &IssueContext<'_>,
    work: Work,
    decision: &WorkDecision,
) -> Result<Vec<DecisionEntry>, String> {
    let entry = |reason: DecisionReason| {
        DecisionEntry::new(
            work,
            reason,
            decision.rule_id.clone(),
            decision.rule_name.clone(),
        )
    };
    if decision.autonomy == Autonomy::Off {
        return Ok(vec![entry(DecisionReason::WorkOff)]);
    }
    let actions = actions_for(work, &ctx.issue.check_id);
    if actions.is_empty() {
        return Ok(vec![entry(DecisionReason::NoActionForIssue)]);
    }
    let mut entries: Vec<DecisionEntry> = Vec::new();
    for kind in actions {
        let nothing = |detail: String| {
            let mut nothing = entry(DecisionReason::NothingToPropose);
            nothing.kind = Some(kind);
            nothing.detail = Some(detail);
            nothing
        };
        match plan_action(ctx, kind).await {
            Err(error) => {
                tracing::error!(
                    "DataSecurity AI: {} could not plan a change for issue {}: {error}",
                    kind.as_str(),
                    ctx.issue.id
                );
                entries.push(nothing("could-not-plan".to_string()));
            }
            Ok(PlanOutcome::Nothing(detail)) => entries.push(nothing(detail)),
            Ok(PlanOutcome::Planned(changes)) => {
                for change in &changes {
                    entries.push(Box::pin(propose_planned(ctx, kind, change, decision)).await?);
                }
            }
        }
    }
    Ok(entries)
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
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    now: DateTime<Utc>,
) -> Option<Evaluation> {
    let mut read: Option<EngineIssue> = None;
    match evaluate(deps, llm, code_tasks, project_id, issue_id, now, &mut read).await {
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
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    now: DateTime<Utc>,
    read: &mut Option<EngineIssue>,
) -> Result<Option<Evaluation>, String> {
    let pool = &deps.pool;
    let failed = |error: sqlx::Error| error.to_string();
    // Off, nothing runs and nothing is written.
    let switches = read_switches(pool, project_id).await.map_err(failed)?;
    let Some(switches) = switches.filter(|switches| switches.are_on()) else {
        return Ok(None);
    };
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
        rules.and_then(|rules| match_rules(project_id, &rules, &facts)),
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
            code_tasks,
            project_id,
            issue.id,
            &namer,
            &plan.rules_of(Work::Analyze),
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
        let ctx = IssueContext {
            deps,
            llm,
            code_tasks,
            project_id,
            issue: &issue,
            store: &store,
            namer: &namer,
            rules: plan.rules_of(work),
            require_two_approvals: switches.require_two_approvals,
            now,
        };
        entries.extend(Box::pin(propose_work(&ctx, work, plan.work(work))).await?);
    }
    record(deps, project_id, &issue, Some(plan), entries, None)
        .await
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While one rule may match, what the others allow is not done: it may keep that out.
    #[test]
    fn a_rule_without_an_answer_counts_as_rules_that_cannot_be_read() {
        let rule = |service_name_pattern: Option<&str>| {
            PgRow::from_iter([(
                "serviceNamePattern".to_string(),
                json!(service_name_pattern),
            )])
        };
        let rules = [rule(None), rule(Some("b(?=a)(?:a?){900}"))];
        let read = |rules: &[PgRow], service_name: &str| {
            let issue = RuleIssue {
                service_name: service_name.to_string(),
                ..RuleIssue::default()
            };
            match_rules(Uuid::nil(), rules, &issue)
        };
        let matching = |service_name: &str| {
            read(&rules, service_name).map(|read| (read.rules_set_up, read.matching.len()))
        };
        assert_eq!(matching("checkout"), Some((true, 1)));
        assert_eq!(matching("ba"), Some((true, 2)));
        // The pattern takes longer on this name than a pattern may.
        let long = format!("b{}", "a".repeat(6_000));
        assert_eq!(matching(&long), None);
        let plan = decide_work(true, true, read(&rules, &long), None);
        assert_eq!(plan.skip, Some(Skip::RulesUnreadable));
        let plan = decide_work(true, true, read(&rules[..1], &long), None);
        assert_eq!(plan.skip, None);
    }

    #[test]
    fn actions_match_owner_and_telemetry_checks() {
        assert_eq!(
            actions_for(Work::Judge, NO_OWNER),
            vec![ProposalKind::SetStoreOwners]
        );
        assert!(actions_for(Work::Judge, "public-access").is_empty());
        assert_eq!(
            actions_for(Work::Contain, "sensitive-data-in-telemetry"),
            vec![ProposalKind::ScrubTelemetry]
        );
        assert_eq!(
            actions_for(Work::Contain, "secrets-in-telemetry"),
            vec![ProposalKind::ScrubTelemetry]
        );
        assert!(actions_for(Work::Contain, NO_OWNER).is_empty());
        assert!(actions_for(Work::Fix, NO_OWNER).is_empty());
    }
}
