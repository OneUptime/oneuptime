//! `Fix the code with AI` playbook step (`SecurityPlaybookResponseSteps.fixWithAi` and
//! `SecurityPlaybookIssueGroupFix.fixIssuesOfCase`):
//!
//! - On a **Data Security** case (`source == "Data Security"`): asks OneUptime AI for one pull
//!   request per open issue group whose stores are declared as code (up to 5 groups), one pull
//!   request per standalone open issue declared as code (up to 5 issues), and one pull request
//!   per service/application for telemetry leak issues — keeping `triggeredBySecurityCaseId` on
//!   each queued `AIRun` and reporting console-made stores as waiting for a person.
//! - On every other case: checks project AI enablement and `CodeFixReadiness` for up to 3
//!   unresolved, unarchived `TelemetryException`s thrown by the case's traced requests, and queues
//!   a `CodeFix` (`FixException`) `AIRun` with `triggeredBySecurityCaseId` for each ready one.

use crate::data_security::ai::group_names::describe_issue_group_cause;
use crate::data_security::checks::is_telemetry_finding_check;
use crate::data_security::grouping::{managed_as_code, GroupFacts, Tags};
use crate::security_data_hooks::common::table;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::on_its_way::{find_turn_on_its_way, RunFacts};
use ou_ai::code_fix::subject_run::is_ai_enabled;
use ou_ai::code_task::readiness::{CodeFixReadiness, ExceptionTrace, Readiness};
use ou_ai::store::pg::PgAiStore;
use ou_code_host::declared_code::{read_declared_code, repository_full_name};
use ou_config::EnvSource;
use ou_db_pg::{InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most Data Security issue groups one playbook step fixes (`MAX_CASE_GROUPS_FIXED`).
pub const MAX_CASE_GROUPS_FIXED: usize = 5;
/// The most standalone Data Security issues one playbook step fixes (`MAX_CASE_ISSUES_FIXED`).
pub const MAX_CASE_ISSUES_FIXED: usize = 5;
/// The most Data Security issues read for a case (`MAX_CASE_ISSUES_READ`).
const MAX_CASE_ISSUES_READ: i64 = 100;
/// The most telemetry exceptions one playbook step asks AI to fix (`MAX_FIXED_EXCEPTIONS`).
pub const MAX_FIXED_EXCEPTIONS: usize = 3;
/// Data Security case source value (`SecurityDetectionSource.DataSecurity`).
const DATA_SECURITY_SOURCE: &str = "Data Security";

/// Outcome of the `Fix the code with AI` step.
#[derive(Debug, Clone)]
pub struct PlaybookAiFixOutcome {
    /// `true` -> `StepStatus::Succeeded`; `false` -> `StepStatus::Skipped`.
    pub is_succeeded: bool,
    /// Summary line for the step result and case timeline.
    pub summary: MarkdownText,
    /// Optional expanded details (`Not asked for:`, `Waiting for a person:`).
    pub details: Option<MarkdownText>,
}

/// One unresolved, unarchived `TelemetryException` ready to evaluate for an AI code fix.
#[derive(Debug, Clone)]
pub struct PlaybookExceptionToFix {
    pub id: Uuid,
    pub label: String,
    pub stack_trace: Option<String>,
    pub service_id: Option<Uuid>,
    pub first_seen_in_release: Option<String>,
    pub last_seen_in_release: Option<String>,
    pub is_fix_declined: bool,
}

/// What a readiness check that failed says is missing, as one sentence (`describeMissingReadiness`).
pub fn describe_missing_readiness(readiness: &Readiness) -> String {
    let missing = readiness.missing_titles();
    if missing.is_empty() {
        "OneUptime AI is not ready to fix it".to_string()
    } else {
        format!("missing {}", missing.join(", "))
    }
}

fn build_readiness(pool: &PgPool, service: &Arc<PgService>, env: &EnvSource) -> CodeFixReadiness {
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(service)));
    let mut warnings = Vec::new();
    let billing_enabled = env.parse_switch("BILLING_ENABLED", false, false, &mut warnings);
    let keeps_off_global = billing_enabled
        || env.parse_switch(
            "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
            false,
            false,
            &mut warnings,
        );
    let billing = AiBilling::new(
        store.clone(),
        RechargeGuard::without_valkey(),
        billing_enabled,
        None,
    );
    CodeFixReadiness::new(
        Arc::clone(service),
        pool.clone(),
        store.clone(),
        store,
        billing,
        keeps_off_global,
    )
}

fn read_tags_map(value: Option<&Value>) -> Tags {
    let mut tags = BTreeMap::new();
    let Some(Value::Object(map)) = value else {
        return tags;
    };
    for (k, v) in map {
        let key = k.trim();
        let val = match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => String::new(),
        };
        if !key.is_empty() && !val.is_empty() {
            tags.insert(key.to_string(), val);
        }
    }
    tags
}

#[derive(Debug, Clone)]
struct ConnectedRepo {
    id: Uuid,
    display_name: String,
    repository_name: String,
    repository_url: String,
}

async fn read_connected_repositories(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ConnectedRepo>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "organizationName", "repositoryName", "repositoryUrl",
                  "repositoryHostedAt", "gitHubAppInstallationId", "codeRepositoryConnectionId"
           FROM "CodeRepository"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 200"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read project code repositories: {error}"))?;

    let mut repos = Vec::new();
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| format!("CodeRepository _id read failed: {e}"))?;
        let hosted_at: Option<String> = row.try_get("repositoryHostedAt").ok().flatten();
        let gh_install: Option<String> = row.try_get("gitHubAppInstallationId").ok().flatten();
        let conn_id: Option<Uuid> = row.try_get("codeRepositoryConnectionId").ok().flatten();
        let is_connected = if hosted_at.as_deref() == Some("GitHub") {
            gh_install.as_deref().is_some_and(|s| !s.trim().is_empty()) || conn_id.is_some()
        } else {
            conn_id.is_some()
        };
        if !is_connected {
            continue;
        }
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let org: String = row
            .try_get::<Option<String>, _>("organizationName")
            .ok()
            .flatten()
            .unwrap_or_default();
        let repo_name: String = row
            .try_get::<Option<String>, _>("repositoryName")
            .ok()
            .flatten()
            .unwrap_or_default();
        let repo_url: String = row
            .try_get::<Option<String>, _>("repositoryUrl")
            .ok()
            .flatten()
            .unwrap_or_default();
        let display_name = repository_full_name(&name, &org, &repo_name);
        repos.push(ConnectedRepo {
            id,
            display_name,
            repository_name: repo_name,
            repository_url: repo_url,
        });
    }
    Ok(repos)
}

fn find_repo_by_service_or_single<'a>(
    repos: &'a [ConnectedRepo],
    service_name: &str,
) -> Option<&'a ConnectedRepo> {
    if repos.is_empty() {
        return None;
    }
    let norm = service_name.trim().to_lowercase();
    if !norm.is_empty() {
        if let Some(matched) = repos.iter().find(|r| {
            r.repository_name.trim().to_lowercase() == norm
                || r.display_name.trim().to_lowercase() == norm
        }) {
            return Some(matched);
        }
    }
    if repos.len() == 1 {
        return repos.first();
    }
    None
}

async fn find_repo_linked_to_service(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    repos: &[ConnectedRepo],
) -> Option<ConnectedRepo> {
    let repo_url: Option<String> = sqlx::query_scalar(
        r#"SELECT "repositoryUrl" FROM "Service"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    let url = repo_url?
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_lowercase();
    if url.is_empty() {
        return None;
    }
    repos
        .iter()
        .find(|r| {
            let candidate_url = r
                .repository_url
                .trim()
                .trim_end_matches('/')
                .trim_end_matches(".git")
                .to_lowercase();
            (!candidate_url.is_empty() && candidate_url == url)
                || (!r.display_name.is_empty()
                    && url.ends_with(&format!("/{}", r.display_name.trim().to_lowercase())))
        })
        .cloned()
}

#[derive(Debug, Clone)]
struct CaseIssueRow {
    id: Uuid,
    check_id: String,
    data_store_id: Option<Uuid>,
    group_id: Option<Uuid>,
    title: String,
}

#[derive(Debug, Clone)]
struct CaseStoreRow {
    id: Uuid,
    name: String,
    kind: String,
    cloud_tags: Option<Value>,
    is_archived: bool,
    service_id: Option<Uuid>,
    store_key: String,
}

/// Attempts `Fix the code with AI` for a Data Security case (`SecurityPlaybookIssueGroupFix`).
/// Returns `Ok(None)` for non-Data-Security cases so the caller falls through to exception fixes.
struct CaseFixContext<'a> {
    pool: &'a PgPool,
    service: &'a Arc<PgService>,
    project_id: Uuid,
    case_id: Uuid,
    stores: &'a HashMap<Uuid, CaseStoreRow>,
    repos: &'a [ConnectedRepo],
    ai_enabled: bool,
    readiness: &'a CodeFixReadiness,
    issues_page_url: String,
}

#[derive(Default)]
struct CaseFixOutcomes {
    started: Vec<MarkdownText>,
    not_started: Vec<MarkdownText>,
    waiting: Vec<MarkdownText>,
}

async fn fix_grouped_case_issues(
    ctx: &CaseFixContext<'_>,
    issues: &[CaseIssueRow],
    out: &mut CaseFixOutcomes,
) -> Result<(), String> {
    let mut group_ids: Vec<Uuid> = Vec::new();
    for issue in issues {
        if let Some(gid) = issue.group_id {
            if !group_ids.contains(&gid) && group_ids.len() < MAX_CASE_GROUPS_FIXED {
                group_ids.push(gid);
            }
        }
    }

    for group_id in group_ids {
        let case_issues: Vec<&CaseIssueRow> = issues
            .iter()
            .filter(|i| i.group_id == Some(group_id))
            .collect();
        let case_store_ids: HashSet<Uuid> =
            case_issues.iter().filter_map(|i| i.data_store_id).collect();

        let group_row = sqlx::query(
            r#"SELECT "_id", "checkId", "cause", "facts", "name", "codeTaskId"
               FROM "DataSecurityIssueGroup"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(group_id)
        .bind(ctx.project_id)
        .fetch_optional(ctx.pool)
        .await
        .map_err(|error| format!("Issue group could not be read: {error}"))?;

        let Some(group_row) = group_row else {
            out.not_started.push(FeedMarkdown::template(
                &["the cause of the case's issue: This group of issues could not be found."],
                &[],
            ));
            continue;
        };

        let facts_val: Option<Value> = group_row.try_get("facts").ok().flatten();
        let existing_task_id: Option<Uuid> = group_row.try_get("codeTaskId").ok().flatten();
        let group_facts = GroupFacts::read(facts_val.as_ref());
        let cause = group_facts
            .as_ref()
            .map(describe_issue_group_cause)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "the cause of the case's issue".to_string());

        // Inspect case stores in this group: console-made wait for a person; declared-as-code need a PR.
        let mut declared_store_ids: Vec<Uuid> = Vec::new();
        for sid in &case_store_ids {
            let Some(store) = ctx.stores.get(sid) else {
                continue;
            };
            if store.is_archived {
                continue;
            }
            let tags = read_tags_map(store.cloud_tags.as_ref());
            if read_declared_code(managed_as_code(&tags).as_deref()).is_some() {
                declared_store_ids.push(*sid);
            } else {
                let store_name = if store.name.is_empty() {
                    "The case's store"
                } else {
                    store.name.as_str()
                };
                out.waiting.push(FeedMarkdown::template(
                    &[
                        "",
                        ": made in the console. A change through its cloud connection always asks a person, so it waits for its group's one approval on the Issues list (Fix the Cause).",
                    ],
                    &[MarkdownArg::Text(store_name)],
                ));
            }
        }

        if declared_store_ids.is_empty() {
            continue;
        }

        // Check declared code repository from group facts (`declaredCode.repositoryId`), else single repo.
        let facts_repo_id = facts_val
            .as_ref()
            .and_then(|v| v.get("declaredCode"))
            .and_then(|dc| dc.get("repositoryId"))
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        let repo = facts_repo_id
            .and_then(|rid| ctx.repos.iter().find(|r| r.id == rid))
            .or_else(|| (ctx.repos.len() == 1).then(|| &ctx.repos[0]));
        let Some(repo) = repo else {
            let link =
                FeedMarkdown::link(MarkdownArg::Text("the Issues list"), &ctx.issues_page_url);
            out.not_started.push(FeedMarkdown::template(
                &[
                    "",
                    ": OneUptime could not find the code that declares the case's store. Fix the cause from ",
                    ", where you pick the repository.",
                ],
                &[MarkdownArg::Text(&cause), MarkdownArg::Markdown(&link)],
            ));
            continue;
        };

        // Check whether a group fix is already queued or running.
        if let Some(task_id) = existing_task_id {
            let is_active: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (
                       SELECT 1 FROM "AIRun"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                         AND "status" IN ('Queued', 'Running')
                   )"#,
            )
            .bind(task_id)
            .bind(ctx.project_id)
            .fetch_one(ctx.pool)
            .await
            .unwrap_or(false);
            if is_active {
                out.started.push(FeedMarkdown::template(
                    &[
                        "one pull request that fixes the cause once, in the code that declares it: ",
                        " (already on its way)",
                    ],
                    &[MarkdownArg::Text(&cause)],
                ));
                continue;
            }
        }

        if !ctx.ai_enabled {
            out.not_started.push(FeedMarkdown::template(
                &[
                    "",
                    ": OneUptime AI is turned off for this project. Turn it on in Project Settings > AI.",
                ],
                &[MarkdownArg::Text(&cause)],
            ));
            continue;
        }

        if let Err(reason) = check_repo_readiness(ctx.readiness, ctx.project_id, repo.id).await {
            out.not_started.push(FeedMarkdown::template(
                &["", ": ", ""],
                &[MarkdownArg::Text(&cause), MarkdownArg::Text(&reason)],
            ));
            continue;
        }

        let issue_ids: Vec<Uuid> = case_issues.iter().map(|i| i.id).collect();
        let task_context = json!({
            "infrastructureFix": {
                "groupId": group_id.to_string(),
                "cause": cause,
                "issueIds": issue_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            }
        });
        match create_data_security_fix_run(
            ctx.pool,
            ctx.service,
            ctx.project_id,
            ctx.case_id,
            repo.id,
            "FixInfrastructureCode",
            None,
            task_context,
        )
        .await
        {
            Ok(run_id) => {
                if let Err(error) = sqlx::query(
                    r#"UPDATE "DataSecurityIssueGroup" SET "codeTaskId" = $1, "updatedAt" = NOW()
                       WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
                )
                .bind(run_id)
                .bind(group_id)
                .bind(ctx.project_id)
                .execute(ctx.pool)
                .await
                {
                    tracing::warn!(
                        %run_id,
                        %group_id,
                        project_id = %ctx.project_id,
                        %error,
                        "SecurityPlaybookAiFix: could not link codeTaskId on DataSecurityIssueGroup"
                    );
                }
                if let Err(error) = sqlx::query(
                    r#"UPDATE "DataSecurityIssue" SET "codeFixTaskId" = $1, "updatedAt" = NOW()
                       WHERE "projectId" = $2 AND "_id" = ANY($3) AND "deletedAt" IS NULL"#,
                )
                .bind(run_id)
                .bind(ctx.project_id)
                .bind(&issue_ids)
                .execute(ctx.pool)
                .await
                {
                    tracing::warn!(
                        %run_id,
                        %group_id,
                        project_id = %ctx.project_id,
                        %error,
                        "SecurityPlaybookAiFix: could not link codeFixTaskId on group DataSecurityIssues"
                    );
                }
                out.started.push(FeedMarkdown::template(
                    &[
                        "one pull request that fixes the cause once, in the code that declares it: ",
                        "",
                    ],
                    &[MarkdownArg::Text(&cause)],
                ));
            }
            Err(error) => {
                out.not_started.push(FeedMarkdown::template(
                    &["", ": ", ""],
                    &[MarkdownArg::Text(&cause), MarkdownArg::Text(&error)],
                ));
            }
        }
    }

    Ok(())
}

async fn fix_standalone_telemetry_issue(
    ctx: &CaseFixContext<'_>,
    issue: &CaseIssueRow,
    store: Option<&CaseStoreRow>,
    store_name: &str,
    services_asked: &mut HashSet<Uuid>,
    out: &mut CaseFixOutcomes,
) {
    let Some(store) = store else {
        out.not_started.push(FeedMarkdown::template(
            &[
                "",
                ": This service writes no sensitive data to its telemetry that OneUptime still sees, so there is nothing to fix in its code.",
            ],
            &[MarkdownArg::Text(store_name)],
        ));
        return;
    };
    let owner_id = store.service_id.unwrap_or(store.id);
    if !services_asked.insert(owner_id) {
        return;
    }
    let service_name: String = if let Some(svc_id) = store.service_id {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(svc_id)
        .bind(ctx.project_id)
        .fetch_optional(ctx.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| store_name.to_string())
    } else {
        store_name.to_string()
    };

    let repo = match store.service_id {
        Some(svc_id) => find_repo_linked_to_service(ctx.pool, ctx.project_id, svc_id, ctx.repos)
            .await
            .or_else(|| find_repo_by_service_or_single(ctx.repos, &service_name).cloned()),
        None => find_repo_by_service_or_single(ctx.repos, &service_name).cloned(),
    };
    let Some(repo) = repo else {
        out.not_started.push(FeedMarkdown::template(
            &[
                "",
                ": OneUptime could not tell which repository holds the code that writes its telemetry. Ask for the fix from its issue, where you pick the repository.",
            ],
            &[MarkdownArg::Text(&service_name)],
        ));
        return;
    };

    // Check if a telemetry leak fix is already active for this service+repo.
    let already_active: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
               WHERE "projectId" = $1 AND "runType" = 'CodeFix'
                 AND "codeFixTaskType" = 'FixSensitiveDataInTelemetry'
                 AND "codeRepositoryId" = $2
                 AND "status" IN ('Queued', 'Running')
                 AND "deletedAt" IS NULL
                 AND LOWER(COALESCE("taskContext"->'telemetryLeakFix'->>'serviceId', '')) = $3
           )"#,
    )
    .bind(ctx.project_id)
    .bind(repo.id)
    .bind(owner_id.to_string().to_lowercase())
    .fetch_one(ctx.pool)
    .await
    .unwrap_or(false);
    if already_active {
        out.started.push(FeedMarkdown::template(
            &[
                "one pull request that stops ",
                " writing sensitive data to its telemetry, in ",
                " (already on its way)",
            ],
            &[
                MarkdownArg::Text(&service_name),
                MarkdownArg::Text(&repo.display_name),
            ],
        ));
        return;
    }

    if !ctx.ai_enabled {
        out.not_started.push(FeedMarkdown::template(
            &[
                "",
                ": OneUptime AI is turned off for this project. Turn it on in Project Settings > AI.",
            ],
            &[MarkdownArg::Text(&service_name)],
        ));
        return;
    }

    if let Err(reason) = check_repo_readiness(ctx.readiness, ctx.project_id, repo.id).await {
        out.not_started.push(FeedMarkdown::template(
            &["", ": ", ""],
            &[MarkdownArg::Text(&service_name), MarkdownArg::Text(&reason)],
        ));
        return;
    }

    let task_context = json!({
        "telemetryLeakFix": {
            "serviceId": owner_id.to_string(),
            "serviceName": service_name,
            "issueIds": [issue.id.to_string()],
        }
    });
    match create_data_security_fix_run(
        ctx.pool,
        ctx.service,
        ctx.project_id,
        ctx.case_id,
        repo.id,
        "FixSensitiveDataInTelemetry",
        Some(issue.id),
        task_context,
    )
    .await
    {
        Ok(run_id) => {
            if let Err(error) = sqlx::query(
                r#"UPDATE "DataSecurityIssue" SET "codeFixTaskId" = $1, "updatedAt" = NOW()
                   WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(issue.id)
            .bind(ctx.project_id)
            .execute(ctx.pool)
            .await
            {
                tracing::warn!(
                    %run_id,
                    issue_id = %issue.id,
                    project_id = %ctx.project_id,
                    %error,
                    "SecurityPlaybookAiFix: could not link codeFixTaskId on DataSecurityIssue"
                );
            }
            out.started.push(FeedMarkdown::template(
                &[
                    "one pull request that stops ",
                    " writing sensitive data to its telemetry, in ",
                    "",
                ],
                &[
                    MarkdownArg::Text(&service_name),
                    MarkdownArg::Text(&repo.display_name),
                ],
            ));
        }
        Err(error) => {
            out.not_started.push(FeedMarkdown::template(
                &["", ": ", ""],
                &[MarkdownArg::Text(&service_name), MarkdownArg::Text(&error)],
            ));
        }
    }
}

async fn fix_standalone_store_issue(
    ctx: &CaseFixContext<'_>,
    issue: &CaseIssueRow,
    store: Option<&CaseStoreRow>,
    store_name: &str,
    out: &mut CaseFixOutcomes,
) {
    let Some(store) = store.filter(|s| !s.is_archived) else {
        out.not_started.push(FeedMarkdown::template(
            &[
                "",
                ": the store is gone from its source, so there is no code to fix.",
            ],
            &[MarkdownArg::Text(store_name)],
        ));
        return;
    };

    let tags = read_tags_map(store.cloud_tags.as_ref());
    let Some(declared) = read_declared_code(managed_as_code(&tags).as_deref()) else {
        out.waiting.push(FeedMarkdown::template(
            &[
                "",
                ": made in the console, so there is no code to fix. Fix it from here on its issue: a change through its cloud connection always asks a person.",
            ],
            &[MarkdownArg::Text(store_name)],
        ));
        return;
    };

    let repo = find_repo_by_service_or_single(
        ctx.repos,
        declared.stack_name.as_deref().unwrap_or(&store.name),
    );
    let Some(repo) = repo else {
        out.not_started.push(FeedMarkdown::template(
            &[
                "",
                ": no repository OneUptime AI can work in holds the code that declares it. Ask for the fix from its issue, where you pick the repository.",
            ],
            &[MarkdownArg::Text(store_name)],
        ));
        return;
    };

    if !ctx.ai_enabled {
        out.not_started.push(FeedMarkdown::template(
            &[
                "",
                ": OneUptime AI is turned off for this project. Turn it on in Project Settings > AI.",
            ],
            &[MarkdownArg::Text(store_name)],
        ));
        return;
    }

    if let Err(reason) = check_repo_readiness(ctx.readiness, ctx.project_id, repo.id).await {
        out.not_started.push(FeedMarkdown::template(
            &["", ": ", ""],
            &[MarkdownArg::Text(store_name), MarkdownArg::Text(&reason)],
        ));
        return;
    }

    let prompt = format!(
        "Fix Data Security issue \"{}\" on {} ({}).",
        issue.title, store_name, store.kind
    );
    let task_context = json!({
        "message": prompt,
        "context": [],
        "infrastructureFix": {
            "issueIds": [issue.id.to_string()],
            "storeName": store_name,
            "storeKey": store.store_key,
            "codeKind": declared.name,
        }
    });
    match create_data_security_fix_run(
        ctx.pool,
        ctx.service,
        ctx.project_id,
        ctx.case_id,
        repo.id,
        "FixInfrastructureCode",
        Some(issue.id),
        task_context,
    )
    .await
    {
        Ok(run_id) => {
            if let Err(error) = sqlx::query(
                r#"UPDATE "DataSecurityIssue" SET "codeFixTaskId" = $1, "updatedAt" = NOW()
                   WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(issue.id)
            .bind(ctx.project_id)
            .execute(ctx.pool)
            .await
            {
                tracing::warn!(
                    %run_id,
                    issue_id = %issue.id,
                    project_id = %ctx.project_id,
                    %error,
                    "SecurityPlaybookAiFix: could not link codeFixTaskId on DataSecurityIssue"
                );
            }
            out.started.push(FeedMarkdown::template(
                &["one pull request that fixes ", ", in the ", " code in ", ""],
                &[
                    MarkdownArg::Text(store_name),
                    MarkdownArg::Text(&declared.name),
                    MarkdownArg::Text(&repo.display_name),
                ],
            ));
        }
        Err(error) => {
            out.not_started.push(FeedMarkdown::template(
                &["", ": ", ""],
                &[MarkdownArg::Text(store_name), MarkdownArg::Text(&error)],
            ));
        }
    }
}

///
/// # Errors
///
/// When Postgres queries for the case's issues or stores fail.
pub async fn fix_data_security_case(
    pool: &PgPool,
    service: &Arc<PgService>,
    env: &EnvSource,
    project_id: Uuid,
    case_id: Uuid,
    case_source: &str,
) -> Result<Option<PlaybookAiFixOutcome>, String> {
    if case_source != DATA_SECURITY_SOURCE {
        return Ok(None);
    }

    let issue_rows = sqlx::query(
        r#"SELECT "_id", "checkId", "dataStoreId", "dataSecurityIssueGroupId", "title"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "securityCaseId" = $2
             AND "status" = 'Open' AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(case_id)
    .bind(MAX_CASE_ISSUES_READ)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The case's Data Security issues could not be read: {error}"))?;

    if issue_rows.is_empty() {
        return Ok(Some(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "The case's Data Security issues are closed, so there is no code to fix.",
            ),
            details: None,
        }));
    }

    let issues: Vec<CaseIssueRow> = issue_rows
        .into_iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            Some(CaseIssueRow {
                id,
                check_id: row
                    .try_get::<Option<String>, _>("checkId")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                data_store_id: row.try_get("dataStoreId").ok().flatten(),
                group_id: row.try_get("dataSecurityIssueGroupId").ok().flatten(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            })
        })
        .collect();

    let store_ids: Vec<Uuid> = issues
        .iter()
        .filter_map(|issue| issue.data_store_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let stores = read_stores_map(pool, project_id, &store_ids).await?;
    let repos = read_connected_repositories(pool, project_id).await?;
    let ai_enabled = is_ai_enabled(pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let readiness = build_readiness(pool, service, env);
    let issues_page_url =
        DashboardUrl::from_env(env).add_route(&format!("/{project_id}/data-security/issues"));

    let ctx = CaseFixContext {
        pool,
        service,
        project_id,
        case_id,
        stores: &stores,
        repos: &repos,
        ai_enabled,
        readiness: &readiness,
        issues_page_url,
    };
    let mut out = CaseFixOutcomes::default();

    // 1. Grouped issues (up to MAX_CASE_GROUPS_FIXED).
    fix_grouped_case_issues(&ctx, &issues, &mut out).await?;

    // 2. Standalone issues (`dataSecurityIssueGroupId IS NULL`, up to MAX_CASE_ISSUES_FIXED).
    let mut services_asked: HashSet<Uuid> = HashSet::new();
    for issue in issues
        .iter()
        .filter(|i| i.group_id.is_none())
        .take(MAX_CASE_ISSUES_FIXED)
    {
        let store = issue.data_store_id.and_then(|sid| stores.get(&sid));
        let store_name = store
            .map(|s| s.name.as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("The case's store");
        if is_telemetry_finding_check(&issue.check_id) {
            fix_standalone_telemetry_issue(
                &ctx,
                issue,
                store,
                store_name,
                &mut services_asked,
                &mut out,
            )
            .await;
        } else {
            fix_standalone_store_issue(&ctx, issue, store, store_name, &mut out).await;
        }
    }

    let mut detail_sections: Vec<MarkdownText> = Vec::new();
    if !out.not_started.is_empty() {
        let args: Vec<MarkdownArg<'_>> =
            out.not_started.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&args, None);
        detail_sections.push(FeedMarkdown::template(
            &["Not asked for:\n", ""],
            &[MarkdownArg::Markdown(&list)],
        ));
    }
    if !out.waiting.is_empty() {
        let args: Vec<MarkdownArg<'_>> = out.waiting.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&args, None);
        detail_sections.push(FeedMarkdown::template(
            &["Waiting for a person:\n", ""],
            &[MarkdownArg::Markdown(&list)],
        ));
    }
    let details = (!detail_sections.is_empty()).then(|| {
        let args: Vec<MarkdownArg<'_>> =
            detail_sections.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&args, "\n\n")
    });

    if out.started.is_empty() {
        return Ok(Some(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "No pull request was asked for the case's Data Security issues.",
            ),
            details,
        }));
    }

    let started_args: Vec<MarkdownArg<'_>> =
        out.started.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&started_args, "; ");
    Ok(Some(PlaybookAiFixOutcome {
        is_succeeded: true,
        summary: FeedMarkdown::template(
            &[
                "Asked OneUptime AI to fix the case's Data Security issues in code: ",
                ". Each pull request shows on its issue's page and in Code.",
            ],
            &[MarkdownArg::Markdown(&joined)],
        ),
        details,
    }))
}

async fn read_stores_map(
    pool: &PgPool,
    project_id: Uuid,
    store_ids: &[Uuid],
) -> Result<HashMap<Uuid, CaseStoreRow>, String> {
    if store_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "kind", "cloudTags", COALESCE("isArchived", FALSE) AS "isArchived",
                  "serviceId", "storeKey"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(store_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read case data stores: {error}"))?;

    let mut map = HashMap::new();
    for row in rows {
        if let Ok(id) = row.try_get::<Uuid, _>("_id") {
            map.insert(
                id,
                CaseStoreRow {
                    id,
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    kind: row
                        .try_get::<Option<String>, _>("kind")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    cloud_tags: row.try_get("cloudTags").ok().flatten(),
                    is_archived: row.try_get("isArchived").unwrap_or(false),
                    service_id: row.try_get("serviceId").ok().flatten(),
                    store_key: row
                        .try_get::<Option<String>, _>("storeKey")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                },
            );
        }
    }
    Ok(map)
}

async fn check_repo_readiness(
    readiness: &CodeFixReadiness,
    project_id: Uuid,
    repository_id: Uuid,
) -> Result<(), String> {
    let (check, resolved) = readiness
        .exception_readiness_in_repository(project_id, repository_id)
        .await
        .map_err(|error| error.to_string())?;
    let missing = check.missing_titles();
    if missing.is_empty() && resolved.is_some() {
        Ok(())
    } else {
        Err(describe_missing_readiness(&check))
    }
}

#[allow(clippy::too_many_arguments)]
async fn create_data_security_fix_run(
    _pool: &PgPool,
    service: &Arc<PgService>,
    project_id: Uuid,
    case_id: Uuid,
    repository_id: Uuid,
    task_type: &str,
    issue_id: Option<Uuid>,
    task_context: Value,
) -> Result<Uuid, String> {
    let mut data = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("runType".to_string(), json!("CodeFix")),
        ("codeFixTaskType".to_string(), json!(task_type)),
        ("status".to_string(), json!("Queued")),
        ("codeRepositoryId".to_string(), json!(repository_id)),
        ("triggeredBySecurityCaseId".to_string(), json!(case_id)),
        ("taskContext".to_string(), task_context),
    ]);
    if let Some(issue_id) = issue_id {
        data.insert(
            "triggeredByDataSecurityIssueId".to_string(),
            json!(issue_id),
        );
    }
    let ai_runs = table("AIRun").map_err(|error| error.to_string())?;
    let created = service
        .create(ai_runs, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|error| error.to_string())?;
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "no fix run was queued".to_string())
}

/// Runs `Fix the code with AI` for unresolved, unarchived telemetry exceptions found on a
/// security case (`SecurityPlaybookResponseSteps.fixWithAi`).
///
/// # Errors
///
/// When project AI status cannot be read from Postgres.
pub async fn fix_telemetry_exceptions(
    pool: &PgPool,
    service: &Arc<PgService>,
    env: &EnvSource,
    project_id: Uuid,
    case_id: Uuid,
    exceptions: &[PlaybookExceptionToFix],
) -> Result<PlaybookAiFixOutcome, String> {
    if !is_ai_enabled(pool, project_id)
        .await
        .map_err(|error| format!("Project AI status could not be read: {error}"))?
    {
        return Ok(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "OneUptime AI is turned off for this project, so no fix was asked for. Turn it on in Project Settings > AI.",
            ),
            details: None,
        });
    }

    let readiness = build_readiness(pool, service, env);
    let dashboard = DashboardUrl::from_env(env);
    let mut started: Vec<MarkdownText> = Vec::new();
    let mut not_fixed: Vec<(String, String)> = Vec::new();

    for exception in exceptions.iter().take(MAX_FIXED_EXCEPTIONS) {
        let trace = ExceptionTrace {
            stack_trace: exception.stack_trace.as_deref(),
            service_id: exception.service_id,
            last_seen_in_release: exception.last_seen_in_release.as_deref(),
            first_seen_in_release: exception.first_seen_in_release.as_deref(),
        };
        let (check, repo_id) = match readiness
            .exception_readiness_and_repository(project_id, trace)
            .await
        {
            Ok(pair) => pair,
            Err(error) => {
                not_fixed.push((exception.label.clone(), error.to_string()));
                continue;
            }
        };
        let missing = check.missing_titles();
        let Some(repository_id) = repo_id.filter(|_| missing.is_empty()) else {
            not_fixed.push((exception.label.clone(), describe_missing_readiness(&check)));
            continue;
        };

        match queue_exception_fix_run(pool, service, project_id, case_id, exception, repository_id)
            .await
        {
            Ok(()) => {
                let url = dashboard.add_route(&format!(
                    "/{project_id}/exceptions/{}/ai-assistance",
                    exception.id
                ));
                started.push(FeedMarkdown::link(
                    MarkdownArg::Text(&exception.label),
                    &url,
                ));
            }
            Err(reason) => {
                not_fixed.push((exception.label.clone(), reason));
            }
        }
    }

    let not_fixed_md = (!not_fixed.is_empty()).then(|| {
        let items: Vec<MarkdownText> = not_fixed
            .iter()
            .map(|(label, reason)| {
                FeedMarkdown::template(
                    &["", ": ", ""],
                    &[MarkdownArg::Text(label), MarkdownArg::Text(reason)],
                )
            })
            .collect();
        let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&args, None);
        FeedMarkdown::template(&["Not asked for:\n", ""], &[MarkdownArg::Markdown(&list)])
    });

    if started.is_empty() {
        return Ok(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "OneUptime AI could not take a fix for the exceptions behind the case.",
            ),
            details: not_fixed_md,
        });
    }

    let started_args: Vec<MarkdownArg<'_>> = started.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&started_args, ", ");
    Ok(PlaybookAiFixOutcome {
        is_succeeded: true,
        summary: FeedMarkdown::template(
            &[
                "Asked OneUptime AI to fix ",
                ". Its pull request shows on each exception's AI page.",
            ],
            &[MarkdownArg::Markdown(&joined)],
        ),
        details: not_fixed_md,
    })
}

async fn queue_exception_fix_run(
    pool: &PgPool,
    service: &Arc<PgService>,
    project_id: Uuid,
    case_id: Uuid,
    exception: &PlaybookExceptionToFix,
    repository_id: Uuid,
) -> Result<(), String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|error| format!("Could not lock project exception fixes: {error}"))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-exception-fix:{project_id}"))
        .execute(&mut *tx)
        .await
        .map_err(|error| format!("Could not lock project exception fixes: {error}"))?;

    let problems = RunFacts {
        code_fix_task_type: Some("FixException"),
        telemetry_exception_id: Some(exception.id),
        ..RunFacts::default()
    }
    .problems();
    for problem in &problems {
        if find_turn_on_its_way(&mut tx, project_id, problem)
            .await
            .map_err(|error| format!("Could not check active exception fixes: {error}"))?
            .is_some()
        {
            return Err("A fix is already on its way for this exception.".to_string());
        }
    }

    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("runType".to_string(), json!("CodeFix")),
        ("codeFixTaskType".to_string(), json!("FixException")),
        ("status".to_string(), json!("Queued")),
        (
            "triggeredByTelemetryExceptionId".to_string(),
            json!(exception.id),
        ),
        ("triggeredBySecurityCaseId".to_string(), json!(case_id)),
        ("codeRepositoryId".to_string(), json!(repository_id)),
    ]);
    let ai_runs = table("AIRun").map_err(|error| error.to_string())?;
    let created = service
        .create(ai_runs, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|error| error.to_string())?;
    tx.commit()
        .await
        .map_err(|error| format!("Could not commit exception fix lock: {error}"))?;

    if created.record.get("_id").and_then(Value::as_str).is_none() {
        return Err("no fix run was queued".to_string());
    }

    if exception.is_fix_declined {
        if let Ok(exceptions_table) = table("TelemetryException") {
            let _ = service
                .update_one_by_id(
                    exceptions_table,
                    exception.id,
                    Map::from_iter([("aiFixDeclinedAt".to_string(), Value::Null)]),
                    None,
                    &InteractionProps::root(),
                )
                .await;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::code_task::readiness::ReadinessCheck;

    #[test]
    fn describe_missing_readiness_lists_failed_check_titles() {
        let missing = Readiness {
            checks: vec![
                ReadinessCheck {
                    id: "llmProvider",
                    ok: false,
                    title: "AI provider configured".to_string(),
                    detail: String::new(),
                    blocker: None,
                },
                ReadinessCheck {
                    id: "repositoryResolved",
                    ok: true,
                    title: "Repository resolved".to_string(),
                    detail: String::new(),
                    blocker: None,
                },
                ReadinessCheck {
                    id: "agentAvailable",
                    ok: false,
                    title: "Runner online".to_string(),
                    detail: String::new(),
                    blocker: None,
                },
            ],
        };
        assert_eq!(
            describe_missing_readiness(&missing),
            "missing AI provider configured, Runner online"
        );
        let ready = Readiness { checks: vec![] };
        assert_eq!(
            describe_missing_readiness(&ready),
            "OneUptime AI is not ready to fix it"
        );
    }
}

#[cfg(test)]
#[path = "security_playbook_ai_fix_tests.rs"]
mod security_playbook_ai_fix_tests;
