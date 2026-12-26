//! Proposing telemetry leak code fixes per service & repository + `FixTelemetryLeaksInCode`
//! proposal action (Node's `Server/Utils/AI/DataSecurity/TelemetryLeakFixProposals.ts` and
//! `Actions/TelemetryLeakFixAction.ts` at `9d77202ce4e`).

use super::decision::DecisionReason;
use super::engine::{
    match_rules, read_data_types, read_rule_subject, read_rules, read_switches, RuleSubject,
    Switches,
};
use super::owners::actions::{ChangeMade, Maker};
use super::owners::writes::holds_any_of;
use super::plan::{
    decide_work, without_asking_verdict, AskReason, Autonomy, ChangeFacts, ChangeSafety,
    ProposalKind, RulesRead, WithoutAskingVerdict, Work, WorkDecision, ASKS_A_PERSON,
};
use super::proposals::{
    count_changes_without_asking_this_hour, propose_with_code_tasks, PlannedChange, Proposal,
    ProposalIssue,
};
use crate::data_security::checks::{SECRETS_IN_TELEMETRY, SENSITIVE_DATA_IN_TELEMETRY};
use crate::data_security::telemetry::leak_fix::{
    find_fix_on_its_way, plan_service, start_telemetry_leak_fix, TelemetryLeakFixDeps,
    TelemetryLeakFixPlan,
};
use crate::data_security::telemetry::leak_types::{
    TelemetryLeakFixStrategy, TelemetryLeakHandling, TelemetryLeakPlace, MAX_CALL_SITE_PLACES,
    SERVICE_TELEMETRY_STORE_KINDS,
};
use chrono::{DateTime, Utc};
use ou_ai::closed_loop::held_levels::held_at_manual;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::{AiPipelineStore as _, PgAiPipelinesStore};
use ou_code_host::task_type::CodeFixTaskType;
use ou_database_agent::js::{is_js_uuid, utf16_prefix};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::DashboardUrl;
use ou_runtime::faults::caught;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

/// The most services one run proposes for (`MAX_TELEMETRY_FIX_SERVICES_PER_RUN`).
pub const MAX_TELEMETRY_FIX_SERVICES_PER_RUN: usize = 10;
const MAX_TELEMETRY_ISSUES_READ: i64 = 500;
const MAX_PREVIEW_LEAKS: usize = 12;

/// `TELEMETRY_FIX_APPROVE_REFUSED_MESSAGE`.
pub const TELEMETRY_FIX_APPROVE_REFUSED_MESSAGE: &str =
    "Asking OneUptime AI for this pull request takes the permission to change Data Security issues.";
/// `TELEMETRY_FIX_UNDO_REFUSED_MESSAGE`.
pub const TELEMETRY_FIX_UNDO_REFUSED_MESSAGE: &str =
    "A pull request is closed where it was opened: close it in Code, or on its repository.";
/// `TELEMETRY_FIX_NOTHING_LEFT_MESSAGE`.
pub const TELEMETRY_FIX_NOTHING_LEFT_MESSAGE: &str = "This service no longer writes sensitive data to its telemetry that OneUptime sees, so no pull request was asked for.";

/// `describeTelemetryLeakPlace`.
pub fn describe_telemetry_leak_place(place: &TelemetryLeakPlace) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(file) = place.file_path.as_deref().filter(|s| !s.is_empty()) {
        let loc = match place.line_number {
            Some(line) => format!("{file}:{line}"),
            None => file.to_string(),
        };
        parts.push(FeedMarkdown::code(&loc).as_str().to_string());
    }
    if let Some(fn_name) = place.function_name.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("in {}", FeedMarkdown::code(fn_name).as_str()));
    }
    if let Some(span) = place.span_name.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("span {}", FeedMarkdown::code(span).as_str()));
    }
    if let Some(tmpl) = place.template.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("line {}", FeedMarkdown::code(tmpl).as_str()));
    }
    if let Some(metric) = place.metric_name.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("metric {}", FeedMarkdown::code(metric).as_str()));
    }
    if let Some(scope) = place
        .scope_name
        .as_deref()
        .filter(|s| !s.is_empty() && place.file_path.is_none())
    {
        parts.push(format!("from {}", FeedMarkdown::code(scope).as_str()));
    }
    parts.join(" ")
}

/// `buildTelemetryFixPreview`.
pub fn build_telemetry_fix_preview(plan: &TelemetryLeakFixPlan) -> String {
    let how = match plan.decision.strategy {
        TelemetryLeakFixStrategy::CallSites => format!(
            "One pull request that fixes each leak where it is written: it is written in {} place{}, at most {MAX_CALL_SITE_PLACES}.",
            plan.decision.place_count,
            if plan.decision.place_count == 1 { "" } else { "s" }
        ),
        TelemetryLeakFixStrategy::RedactionStep => format!(
            "One pull request that adds one redaction step where the service sets up its telemetry, with a test, rather than editing each place: the leaks are written in more than {MAX_CALL_SITE_PLACES} places, or your scrub rules hide them at ingest already."
        ),
        TelemetryLeakFixStrategy::CallSitesAndRedactionStep => "One pull request that fixes the few leaks where they are written, and adds one redaction step, with a test, for the keys your scrub rules hide at ingest already.".to_string(),
    };
    let mut leak_lines: Vec<String> = Vec::new();
    for leak in plan.decision.leaks.iter().take(MAX_PREVIEW_LEAKS) {
        let signal_word = leak.signal.preview_word();
        let what = match leak.key.as_deref().filter(|k| !k.is_empty()) {
            Some(key) => {
                let code = FeedMarkdown::code(key);
                FeedMarkdown::template(
                    &["**", "** in ", " of ", ""],
                    &[
                        MarkdownArg::Text(&leak.data_type_name),
                        MarkdownArg::Markdown(&code),
                        MarkdownArg::Text(signal_word),
                    ],
                )
            }
            None => FeedMarkdown::template(
                &["**", "** in the ", " of ", ""],
                &[
                    MarkdownArg::Text(&leak.data_type_name),
                    MarkdownArg::Text(&leak.location),
                    MarkdownArg::Text(signal_word),
                ],
            ),
        };
        let places: Vec<String> = leak
            .places
            .iter()
            .take(2)
            .map(describe_telemetry_leak_place)
            .filter(|s| !s.is_empty())
            .collect();
        let where_text = if places.is_empty() {
            "its key is looked for in the code".to_string()
        } else {
            places.join("; ")
        };
        let fix = match leak.handling {
            TelemetryLeakHandling::CallSite => "fixed where it is written",
            TelemetryLeakHandling::RedactionStep => "covered by the redaction step",
        };
        leak_lines.push(format!("- {}: {where_text} ({fix})", what.as_str()));
    }
    let more = plan.decision.leaks.len().saturating_sub(leak_lines.len());
    let files = if !plan.start_files.is_empty() {
        let list = plan
            .start_files
            .iter()
            .take(5)
            .map(|f| FeedMarkdown::code(f).as_str().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        match plan.folder.as_deref().filter(|f| !f.is_empty()) {
            Some(folder) => format!(
                "OneUptime AI starts from {list}, in {}.",
                FeedMarkdown::code(folder).as_str()
            ),
            None => format!("OneUptime AI starts from {list}."),
        }
    } else if let Some(folder) = plan.folder.as_deref().filter(|f| !f.is_empty()) {
        format!(
            "OneUptime AI starts in {}.",
            FeedMarkdown::code(folder).as_str()
        )
    } else {
        String::new()
    };
    let where_repo = match plan.repository.as_ref() {
        Some(repo) => {
            let repo_name = if repo.name.is_empty() {
                repo.repository_name.as_str()
            } else {
                repo.name.as_str()
            };
            FeedMarkdown::template(&["In **", "**."], &[MarkdownArg::Text(repo_name)])
                .as_str()
                .to_string()
        }
        None => "No repository was found for this service's code: pick the one that holds it when you approve.".to_string(),
    };

    let mut lines = vec![how, String::new()];
    lines.extend(leak_lines);
    if more > 0 {
        lines.push(format!("- …and {more} more"));
    }
    lines.push(String::new());
    lines.push(where_repo);
    if !files.is_empty() {
        lines.push(files);
    }
    if plan.has_secrets {
        lines.push(String::new());
        lines.push(
            "**A secret is among them.** The code fix stops new copies only: rotate the secret too."
                .to_string(),
        );
    }
    lines.join("\n")
}

/// `TelemetryLeakFixProposals.toChange`.
pub fn telemetry_fix_to_change(
    plan: &TelemetryLeakFixPlan,
    llm_provider_id: Option<&str>,
) -> PlannedChange {
    let service_label = if plan.service_name.is_empty() {
        "a service"
    } else {
        plan.service_name.as_str()
    };
    let issue_count = plan.issues.len();
    let title = if issue_count > 1 {
        format!(
            "Stop {service_label} writing sensitive data to its telemetry: one pull request for {issue_count} issues"
        )
    } else {
        format!("Stop {service_label} writing sensitive data to its telemetry")
    };
    let who = if plan.service_name.is_empty() {
        "the service"
    } else {
        plan.service_name.as_str()
    };
    let mut plan_obj = Map::new();
    plan_obj.insert("serviceId".to_string(), json!(plan.service_id));
    if let Some(repo) = plan.repository.as_ref() {
        plan_obj.insert("repositoryId".to_string(), json!(repo.id.to_string()));
    }
    plan_obj.insert(
        "issueIds".to_string(),
        json!(plan
            .issues
            .iter()
            .map(|i| i.issue_id.clone())
            .collect::<Vec<_>>()),
    );
    plan_obj.insert(
        "strategy".to_string(),
        json!(plan.decision.strategy.as_str()),
    );
    plan_obj.insert("placeCount".to_string(), json!(plan.decision.place_count));
    plan_obj.insert("startFiles".to_string(), json!(plan.start_files));
    plan_obj.insert("fingerprint".to_string(), json!(plan.fingerprint));
    if let Some(provider_id) = llm_provider_id.filter(|id| is_js_uuid(id)) {
        plan_obj.insert("llmProviderId".to_string(), json!(provider_id));
    }

    PlannedChange {
        title: utf16_prefix(&title, 500).to_string(),
        change_markdown: build_telemetry_fix_preview(plan),
        reason_markdown: FeedMarkdown::template(
            &[
                "A scrub rule hides a leak in OneUptime only: the code still writes it to every other place the service sends its telemetry. Data Security found where ",
                " writes each one, from the records it was seen in.",
            ],
            &[MarkdownArg::Text(who)],
        )
        .as_str()
        .to_string(),
        proof_markdown: "Once the pull request is merged and deployed, Data Security watches the service's new version, and each issue resolves as Fixed in code when the version writes the data no more.".to_string(),
        undo_markdown: "A pull request merges nothing by itself: close it in Code, or on its repository, to undo this.".to_string(),
        plan: Value::Object(plan_obj),
        plan_key: plan.plan_key.clone(),
        safety: Some(ChangeSafety::OpensPullRequest),
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    }
}

/// Pure `OpenPullRequestCap.evaluate`: `None` means no cap; `<= 0` pauses PRs; otherwise `open < limit`.
pub fn is_under_open_pr_cap(configured_limit: Option<i32>, open_count: i64) -> bool {
    match configured_limit {
        None => true,
        Some(limit) if limit <= 0 => false,
        Some(limit) => open_count < i64::from(limit),
    }
}

/// Whether the project's repository takes one more AI pull request, besides the
/// `opened_this_run` that this run asked for; none when there is no such repository.
async fn open_pr_cap_allows(
    deps: &ExecutorDeps,
    project_id: Uuid,
    repository_id: Uuid,
    opened_this_run: i64,
) -> Result<Option<bool>, DbError> {
    let limit: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "maxOpenFixPullRequests" FROM "CodeRepository"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    let Some(limit) = limit else {
        return Ok(None);
    };
    let open_count = PgAiPipelinesStore::with_service(deps.pool.clone(), Arc::clone(&deps.service))
        .count_open_pull_requests_for_code_repository(&repository_id.to_string())
        .await?;
    let open_count = i64::try_from(open_count).unwrap_or(i64::MAX);
    Ok(Some(is_under_open_pr_cap(
        limit,
        open_count.saturating_add(opened_this_run),
    )))
}

#[derive(Debug, Clone)]
struct ServiceLeakSummary {
    service_id: Uuid,
    issue_check_id: String,
    issue_check_group: String,
    issue_severity: String,
    issue_data_type_ids: Vec<String>,
    store_kind: String,
    store_provider: String,
    store_environment: String,
    store_sensitivity: String,
    store_label_ids: Vec<String>,
}

async fn find_services_with_leaks(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ServiceLeakSummary>, sqlx::Error> {
    let check_ids: Vec<String> = [SENSITIVE_DATA_IN_TELEMETRY, SECRETS_IN_TELEMETRY]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let issue_rows = sqlx::query(
        r#"SELECT "_id", "checkId", "checkGroup", "severity", "status", "resolution",
                  "dataStoreId", "dataTypeIds"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "checkId" = ANY($2)
             AND "status" IN ('Open', 'Resolved')
             AND "deletedAt" IS NULL
           ORDER BY "riskScore" DESC NULLS LAST
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&check_ids)
    .bind(MAX_TELEMETRY_ISSUES_READ)
    .fetch_all(pool)
    .await?;

    struct LeakingIssue {
        check_id: String,
        check_group: String,
        severity: String,
        data_store_id: Uuid,
        data_type_ids: Vec<String>,
    }

    let leaking: Vec<LeakingIssue> = issue_rows
        .into_iter()
        .filter_map(|row| {
            let status: String = row.try_get::<Option<String>, _>("status").ok().flatten()?;
            let resolution: Option<String> = row.try_get("resolution").ok().flatten();
            if status != "Open" && resolution.as_deref() != Some("ContainedAtIngest") {
                return None;
            }
            let data_store_id: Uuid = row.try_get("dataStoreId").ok()?;
            let dt_val: Option<Value> = row.try_get("dataTypeIds").ok().flatten();
            let data_type_ids = dt_val
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(LeakingIssue {
                check_id: row
                    .try_get::<Option<String>, _>("checkId")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                check_group: row
                    .try_get::<Option<String>, _>("checkGroup")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                severity: row
                    .try_get::<Option<String>, _>("severity")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                data_store_id,
                data_type_ids,
            })
        })
        .collect();
    if leaking.is_empty() {
        return Ok(Vec::new());
    }

    let store_ids: Vec<Uuid> = leaking
        .iter()
        .map(|i| i.data_store_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let kind_list: Vec<String> = SERVICE_TELEMETRY_STORE_KINDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let store_rows = sqlx::query(
        r#"SELECT store."_id", store."kind", store."provider", store."environment",
                  store."sensitivity", store."serviceId",
                  ARRAY(SELECT link."labelId" FROM "DataStoreLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."dataStoreId" = store."_id"
                        ORDER BY link."labelId") AS "labelIds"
           FROM "DataStore" store
           WHERE store."projectId" = $1 AND store."_id" = ANY($2)
             AND store."kind" = ANY($3)
             AND COALESCE(store."isArchived", false) = false
             AND store."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&store_ids)
    .bind(&kind_list)
    .fetch_all(pool)
    .await?;

    struct StoreInfo {
        kind: String,
        provider: String,
        environment: String,
        sensitivity: String,
        service_id: Uuid,
        label_ids: Vec<String>,
    }

    let mut store_by_id: HashMap<Uuid, StoreInfo> = HashMap::new();
    for row in store_rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Some(service_id) = row.try_get::<Option<Uuid>, _>("serviceId").ok().flatten() else {
            continue;
        };
        let label_uuids: Vec<Uuid> = row.try_get("labelIds").unwrap_or_default();
        store_by_id.insert(
            id,
            StoreInfo {
                kind: row
                    .try_get::<Option<String>, _>("kind")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                provider: row
                    .try_get::<Option<String>, _>("provider")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                environment: row
                    .try_get::<Option<String>, _>("environment")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                sensitivity: row
                    .try_get::<Option<String>, _>("sensitivity")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                service_id,
                label_ids: label_uuids.iter().map(Uuid::to_string).collect(),
            },
        );
    }

    let mut seen_services: HashSet<Uuid> = HashSet::new();
    let mut out = Vec::new();
    for issue in leaking {
        let Some(store) = store_by_id.get(&issue.data_store_id) else {
            continue;
        };
        if !seen_services.insert(store.service_id) {
            continue;
        }
        out.push(ServiceLeakSummary {
            service_id: store.service_id,
            issue_check_id: issue.check_id,
            issue_check_group: issue.check_group,
            issue_severity: issue.severity,
            issue_data_type_ids: issue.data_type_ids,
            store_kind: store.kind.clone(),
            store_provider: store.provider.clone(),
            store_environment: store.environment.clone(),
            store_sensitivity: store.sensitivity.clone(),
            store_label_ids: store.label_ids.clone(),
        });
    }
    Ok(out)
}

async fn decide_fix_work(
    pool: &PgPool,
    project_id: Uuid,
    service: &ServiceLeakSummary,
    rules: &[PgRow],
    category_of: &HashMap<String, String>,
) -> Result<Option<(WorkDecision, String)>, sqlx::Error> {
    let rules = if rules.is_empty() {
        Some(RulesRead::default())
    } else {
        let facts = read_rule_subject(
            pool,
            project_id,
            RuleSubject {
                check_id: &service.issue_check_id,
                check_group: &service.issue_check_group,
                severity: &service.issue_severity,
                data_type_ids: &service.issue_data_type_ids,
                sensitivity: &service.store_sensitivity,
                kind: &service.store_kind,
                provider: &service.store_provider,
                environment: &service.store_environment,
                label_ids: &service.store_label_ids,
                service_id: Some(service.service_id),
            },
            category_of,
        )
        .await?;
        match_rules(project_id, rules, &facts)
    };
    let plan = decide_work(
        true,
        true,
        rules,
        (!service.issue_severity.is_empty()).then_some(service.issue_severity.as_str()),
    );
    if plan.skip.is_some() {
        return Ok(None);
    }
    Ok(Some((plan.work(Work::Fix).clone(), plan.llm_provider_id)))
}

/// What a run that proposes the telemetry fixes of a project's services works with.
struct ProposingRun<'a> {
    deps: &'a ExecutorDeps,
    fix_deps: TelemetryLeakFixDeps<'a>,
    project_id: Uuid,
    switches: Switches,
    rules: &'a [PgRow],
    category_of: &'a HashMap<String, String>,
    now: DateTime<Utc>,
}

impl ProposingRun<'_> {
    /// How the fix `plan` of a service may be made, with `opened_this_run` pull requests asked
    /// for by this run in each repository; none when that could not be read.
    async fn verdict_on(
        &self,
        plan: &TelemetryLeakFixPlan,
        work: &WorkDecision,
        opened_this_run: &HashMap<Uuid, i64>,
    ) -> Result<WithoutAskingVerdict, DbError> {
        let pool = &self.deps.pool;
        let changes_this_hour = if work.autonomy == Autonomy::WithoutAsking {
            count_changes_without_asking_this_hour(pool, self.project_id, self.now)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?
        } else {
            0
        };
        let verdict = without_asking_verdict(&ChangeFacts {
            work,
            safety: ChangeSafety::OpensPullRequest,
            meets_default_conditions: false,
            can_run_without_asking: true,
            is_named_by_rule: false,
            require_two_approvals_for_riskier_changes: self.switches.require_two_approvals,
            changes_without_asking_this_hour: changes_this_hour,
        });
        if !verdict.run_without_asking {
            return Ok(verdict);
        }
        let Some(repository) = plan.repository.as_ref().map(|repo| repo.id) else {
            return Ok(ASKS_A_PERSON);
        };
        let kind = CodeFixTaskType::FixSensitiveDataInTelemetry;
        if held_at_manual(pool, self.project_id, kind, Some(repository))
            .await?
            .is_some()
        {
            return Ok(ASKS_A_PERSON);
        }
        let opened = opened_this_run.get(&repository).copied().unwrap_or(0);
        let allows = open_pr_cap_allows(self.deps, self.project_id, repository, opened).await?;
        Ok(match allows {
            Some(true) => verdict,
            allows => WithoutAskingVerdict {
                run_without_asking: false,
                ask_reason: allows.map(|_| AskReason::AtPullRequestCap),
            },
        })
    }

    /// Proposes the fixes of one service, one a repository its code is in; how many were
    /// proposed.
    async fn propose_for_service(
        &self,
        service: &ServiceLeakSummary,
        opened_this_run: &mut HashMap<Uuid, i64>,
    ) -> Result<usize, DbError> {
        let (pool, project_id) = (&self.deps.pool, self.project_id);
        let decided = decide_fix_work(pool, project_id, service, self.rules, self.category_of);
        let Some((work, llm_provider_id)) = decided
            .await
            .map_err(|error| DbError::Database(error.to_string()))?
            .filter(|(work, _)| work.autonomy != Autonomy::Off)
        else {
            return Ok(0);
        };
        let mut proposed = 0usize;
        for plan in plan_service(&self.fix_deps, project_id, service.service_id).await? {
            if let Some(repo) = plan.repository.as_ref() {
                let repository_id = repo.id.to_string();
                let on_its_way =
                    find_fix_on_its_way(pool, project_id, &plan.service_id, &repository_id).await;
                match on_its_way {
                    Ok(None) => {}
                    Ok(Some(_)) => continue,
                    Err(error) => {
                        tracing::error!(
                            "DataSecurity AI: could not read whether a telemetry fix of service {} is on its way: {error}",
                            service.service_id
                        );
                        continue;
                    }
                }
            }
            let Ok(riskiest_issue_uuid) = Uuid::parse_str(&plan.riskiest_issue_id) else {
                continue;
            };
            let issue_row: Option<(Uuid, Option<i32>, Option<Uuid>)> = sqlx::query_as(
                r#"SELECT "_id", "riskScore", "dataStoreId" FROM "DataSecurityIssue"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(riskiest_issue_uuid)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            let Some((issue_id, risk_score, data_store_id)) = issue_row else {
                continue;
            };
            let verdict = match self.verdict_on(&plan, &work, opened_this_run).await {
                Ok(verdict) => verdict,
                Err(error) => {
                    tracing::error!(
                        "DataSecurity AI: could not decide on a telemetry fix of service {}: {error}",
                        service.service_id
                    );
                    continue;
                }
            };
            let change = telemetry_fix_to_change(
                &plan,
                (!llm_provider_id.is_empty()).then_some(llm_provider_id.as_str()),
            );
            let proposal = Proposal {
                project_id,
                issue: Some(ProposalIssue {
                    id: issue_id,
                    risk_score: i64::from(risk_score.unwrap_or(0)),
                }),
                data_store_id,
                group_id: None,
                kind: ProposalKind::FixTelemetryLeaksInCode,
                change: &change,
                work: &work,
                verdict,
                risk_score: Some(i64::from(plan.risk_score)),
                now: self.now,
                code_tasks: self.fix_deps.code_tasks,
                clouds: None,
            };
            let entry = match propose_with_code_tasks(
                self.deps,
                self.fix_deps.clickhouse,
                self.fix_deps.code_tasks,
                proposal,
            )
            .await
            {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::error!(
                        "DataSecurity AI: could not propose telemetry fix for service {}: {error}",
                        service.service_id
                    );
                    continue;
                }
            };
            let is_applied = entry.reason == DecisionReason::AppliedWithoutAsking;
            if let Some(repo) = plan.repository.as_ref().filter(|_| is_applied) {
                *opened_this_run.entry(repo.id).or_default() += 1;
            }
            if is_applied || entry.reason == DecisionReason::Proposed {
                proposed += 1;
            }
        }
        Ok(proposed)
    }
}

/// How many fixes `proposing` proposed for one service. When it ends on an error, also one in
/// OneUptime's own code, the log says so, and the services after this one get their proposals.
async fn proposed_of(
    service_id: Uuid,
    proposing: impl Future<Output = Result<usize, DbError>>,
) -> usize {
    let error = match caught(proposing).await {
        Ok(Ok(proposed)) => return proposed,
        Ok(Err(error)) => error.to_string(),
        Err(panicked) => panicked.with_place(),
    };
    tracing::error!(
        "DataSecurity AI: could not propose the telemetry fix of service {service_id}: {error}"
    );
    0
}

/// `TelemetryLeakFixProposals.proposeForProject` (`DataSecurity:ProposeTelemetryFixes`).
pub async fn propose_telemetry_fixes_for_project(
    deps: &ExecutorDeps,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> usize {
    let pool = &deps.pool;
    let switches = match read_switches(pool, project_id).await {
        Ok(Some(switches)) if switches.are_on() => switches,
        _ => return 0,
    };

    let services = match find_services_with_leaks(pool, project_id).await {
        Ok(s) if !s.is_empty() => s,
        _ => return 0,
    };

    let Some(rules) = read_rules(pool, project_id).await else {
        return 0;
    };
    let category_of = if rules.is_empty() {
        HashMap::new()
    } else {
        match read_data_types(pool, project_id).await {
            Ok((_, categories)) => categories,
            Err(error) => {
                tracing::error!(
                    "DataSecurity AI: could not propose the telemetry fixes of project {project_id}: {error}"
                );
                return 0;
            }
        }
    };

    let dashboard = DashboardUrl::from_env(&deps.env);
    let run = ProposingRun {
        deps,
        fix_deps: TelemetryLeakFixDeps {
            service: &deps.service,
            pool,
            clickhouse,
            code_tasks,
            dashboard: &dashboard,
            encryption_secret: deps.service.encryption_secret(),
            now,
        },
        project_id,
        switches,
        rules: &rules,
        category_of: &category_of,
        now,
    };
    let mut opened_this_run: HashMap<Uuid, i64> = HashMap::new();
    let mut proposed = 0usize;
    for service in services
        .into_iter()
        .take(MAX_TELEMETRY_FIX_SERVICES_PER_RUN)
    {
        let proposing = run.propose_for_service(&service, &mut opened_this_run);
        proposed += proposed_of(service.service_id, proposing).await;
    }
    proposed
}

// ---------------------------------------------------------------------------
// Actions/TelemetryLeakFixAction.ts
// ---------------------------------------------------------------------------

/// `TelemetryLeakFixAction.getApproveRefusal`.
pub fn telemetry_fix_approve_refusal(props: &InteractionProps) -> Option<String> {
    let table = find_table("DataSecurityIssue")?;
    (!holds_any_of(props, table.update_permissions()))
        .then(|| TELEMETRY_FIX_APPROVE_REFUSED_MESSAGE.to_string())
}

/// `TelemetryLeakFixAction.getUndoRefusal`.
pub fn telemetry_fix_undo_refusal() -> String {
    TELEMETRY_FIX_UNDO_REFUSED_MESSAGE.to_string()
}

fn read_uuid_field(value: Option<&Value>, key: &str) -> Option<Uuid> {
    let raw = value?.as_object()?.get(key)?.as_str()?.trim();
    if !is_js_uuid(raw) {
        return None;
    }
    Uuid::parse_str(raw).ok()
}

/// `TelemetryLeakFixAction.readChanges`: validates `{ codeRepositoryId }`.
pub fn read_telemetry_fix_changes(changes: &Value) -> Result<Uuid, DbError> {
    if !changes.is_object() {
        return Err(DbError::BadData(
            "Say what you changed before approving.".to_string(),
        ));
    }
    read_uuid_field(Some(changes), "codeRepositoryId").ok_or_else(|| {
        DbError::BadData("Choose the repository the pull request goes to.".to_string())
    })
}

/// `pickProposedPlan`.
pub fn pick_proposed_plan(
    plans: Vec<TelemetryLeakFixPlan>,
    planned_repository_id: Option<Uuid>,
) -> Option<TelemetryLeakFixPlan> {
    if let Some(repo_id) = planned_repository_id {
        return plans
            .into_iter()
            .find(|p| p.repository.as_ref().is_some_and(|r| r.id == repo_id));
    }
    let mut no_repo: Option<TelemetryLeakFixPlan> = None;
    let mut first: Option<TelemetryLeakFixPlan> = None;
    for plan in plans {
        if first.is_none() {
            first = Some(plan.clone());
        }
        if plan.repository.is_none() && no_repo.is_none() {
            no_repo = Some(plan);
        }
    }
    no_repo.or(first)
}

/// `TelemetryLeakFixAction.apply`: replans the service's telemetry fixes and queues the Code task.
pub async fn apply_telemetry_leak_fix(
    maker: &Maker<'_>,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    dashboard: &DashboardUrl,
    plan_value: Option<&Value>,
    picked_repository_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<ChangeMade, DbError> {
    let Some(service_id) = read_uuid_field(plan_value, "serviceId") else {
        return Err(DbError::BadData(
            TELEMETRY_FIX_NOTHING_LEFT_MESSAGE.to_string(),
        ));
    };
    let planned_repo_id = read_uuid_field(plan_value, "repositoryId");
    let fix_deps = TelemetryLeakFixDeps {
        service: maker.service,
        pool: maker.pool,
        clickhouse,
        code_tasks,
        dashboard,
        encryption_secret: maker.service.encryption_secret(),
        now,
    };
    let plans = plan_service(&fix_deps, maker.project_id, service_id).await?;
    let Some(plan) = pick_proposed_plan(plans, planned_repo_id) else {
        return Err(DbError::BadData(
            TELEMETRY_FIX_NOTHING_LEFT_MESSAGE.to_string(),
        ));
    };
    let repo_id = picked_repository_id
        .or(planned_repo_id)
        .or_else(|| plan.repository.as_ref().map(|r| r.id))
        .ok_or_else(|| {
            DbError::BadData("Choose the repository the pull request goes to.".to_string())
        })?;
    if code_tasks.is_none() {
        return Err(DbError::BadData(
            "Code tasks are not enabled on this server, so no pull request was asked for."
                .to_string(),
        ));
    }
    let llm_provider_id = read_uuid_field(plan_value, "llmProviderId");
    let repo_id_str = repo_id.to_string();
    let (started, was_already_asked) = start_telemetry_leak_fix(
        &fix_deps,
        maker.project_id,
        &plan,
        maker.props,
        Some(&repo_id_str),
        llm_provider_id,
        None,
    )
    .await?;
    let Some(ai_run_id) = started.ai_run_id else {
        return Err(DbError::BadData(started.message));
    };

    let summary_markdown = if was_already_asked {
        "The service's pull request was already on its way.".to_string()
    } else {
        let who = if plan.service_name.is_empty() {
            "the service"
        } else {
            plan.service_name.as_str()
        };
        FeedMarkdown::template(
            &[
                "OneUptime AI is writing one pull request that stops ",
                " writing sensitive data to its telemetry. It appears under Code, and on each issue it fixes.",
            ],
            &[MarkdownArg::Text(who)],
        )
        .as_str()
        .to_string()
    };

    Ok(ChangeMade {
        result: json!({ "aiRunId": ai_run_id }),
        summary_markdown,
    })
}

/// `TelemetryLeakFixAction.undo`: always refuses (a pull request is closed where it was opened).
pub fn undo_telemetry_leak_fix() -> Result<String, DbError> {
    Err(DbError::BadData(
        TELEMETRY_FIX_UNDO_REFUSED_MESSAGE.to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_service_whose_fix_ends_on_an_error_leaves_the_others_theirs() {
        let mut proposed = 0;
        for service in 0..4 {
            let proposing = async move {
                match service {
                    1 => Err(DbError::BadData("no plan".to_string())),
                    2 => std::panic::resume_unwind(Box::new("an error in the code")),
                    _ => Ok(2),
                }
            };
            proposed += proposed_of(Uuid::new_v4(), proposing).await;
        }
        assert_eq!(proposed, 4);
    }

    #[test]
    fn open_pr_cap_evaluation_matches_node() {
        assert!(is_under_open_pr_cap(None, 100));
        assert!(!is_under_open_pr_cap(Some(0), 0));
        assert!(!is_under_open_pr_cap(Some(-1), 0));
        assert!(is_under_open_pr_cap(Some(2), 1));
        assert!(!is_under_open_pr_cap(Some(2), 2));
    }

    #[test]
    fn read_telemetry_fix_changes_requires_valid_uuid() {
        assert!(read_telemetry_fix_changes(&json!("not-obj")).is_err());
        assert!(read_telemetry_fix_changes(&json!({})).is_err());
        let id = Uuid::new_v4();
        let parsed = read_telemetry_fix_changes(&json!({ "codeRepositoryId": id.to_string() }));
        assert_eq!(parsed.ok(), Some(id));
    }
}
