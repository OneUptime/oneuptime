//! The step `Fix the code with AI` on a case that Data Security opened
//! (`SecurityPlaybookIssueGroupFix.fixIssuesOfCase`).
//!
//! The case's open issues are fixed in the code that declares their stores. Each pull request is
//! asked for as OneUptime, kept on the case, and asked for by what the buttons of the issues ask
//! with, so that OneUptime AI is told as much as when a person asks:
//!
//! - the issues in a group of issues with one cause: the group's one pull request
//!   ([`GroupFixDesk::run`]), in the repository the group names;
//! - an issue in no group: its own ([`request_fix`]), in the repository that declares its store;
//! - a leak in a service's telemetry: the service's one for its leaks
//!   ([`start_telemetry_leak_fix`]), in the repository they are written in.
//!
//! Nothing is changed through a cloud connection, which always asks a person: a store made in the
//! console waits for one.
//!
//! What the step says goes on the case's timeline, whose readers may not read a group's other
//! stores (#10739): it names the case's own stores, and a group's cause as those alone make it.

use super::PlaybookAiFixOutcome;
use crate::data_security::ai::dossier::read_dossier_with_code_tasks;
use crate::data_security::ai::engine::read_data_types;
use crate::data_security::ai::fix_request::data_security_fix_request;
use crate::data_security::ai::group_names::describe_issue_group_cause;
use crate::data_security::checks::is_telemetry_finding_check;
use crate::data_security::code_fix::read_fix_on_its_way;
use crate::data_security::code_task::{request_fix, DataSecurityFixCode};
use crate::data_security::group_fix::{GroupFixDesk, GroupFixPart, RunGroupFixOptions};
use crate::data_security::grouping::{facts_of_stores, GroupFacts, GroupStore};
use crate::data_security::issue_groups::{read_cloud_tags, stores_of};
use crate::data_security::telemetry::leak_fix::{
    plan_for_issue, start_telemetry_leak_fix, TelemetryLeakFixDeps,
    TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE,
};
use chrono::{DateTime, Utc};
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_ai::code_task::CodeTaskApiState;
use ou_code_host::declared_code::{managed_as_code, read_declared_code};
use ou_db_pg::heap_future::boxed;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most groups of issues one step fixes: a case is about one store, so it has few.
const MAX_CASE_GROUPS_FIXED: usize = 5;
/// The most of a case's issues in no group one step asks a pull request for, each its own.
const MAX_CASE_ISSUES_FIXED: usize = 5;
/// The most of a case's issues read.
const MAX_CASE_ISSUES_READ: i64 = 100;
/// Data Security case source value (`SecurityDetectionSource.DataSecurity`).
const DATA_SECURITY_SOURCE: &str = "Data Security";
/// What a store of the case is called that has no name.
const UNNAMED_STORE: &str = "The case's store";

/// An open issue of the case.
struct CaseIssue {
    id: Uuid,
    check_id: String,
    data_store_id: Option<Uuid>,
    group_id: Option<Uuid>,
}

/// The store of one of the case's issues.
struct CaseStore {
    name: String,
    is_declared_as_code: bool,
    is_archived: bool,
}

/// What the step asked for, or found on its way, for the leaks in services' telemetry: each is
/// asked for and told of once.
#[derive(Default)]
struct TelemetryFixes {
    /// The services, each with the repository it was asked in.
    services: HashSet<(String, Option<Uuid>)>,
    /// Code's tasks.
    tasks: HashSet<String>,
}

/// What the step did, as it goes: each part's lines, in the order asked.
#[derive(Default)]
struct CaseFixLines {
    started: Vec<MarkdownText>,
    not_started: Vec<MarkdownText>,
    /// The case's stores made in the console: they wait for a person.
    waiting: Vec<MarkdownText>,
}

/// `what: why`, where no pull request was asked for.
fn reason_line(what: &str, why: &str) -> MarkdownText {
    FeedMarkdown::template(
        &["", ": ", ""],
        &[MarkdownArg::Text(what), MarkdownArg::Text(why)],
    )
}

/// `error` as the case's timeline says it. What the database answered is for the log alone.
fn words_of(error: &DbError) -> String {
    match error {
        DbError::Database(_) => {
            "OneUptime could not ask for it because of an error of its own. The server's log has the details.".to_string()
        }
        refused => refused.to_string(),
    }
}

/// One step's fixes of one case.
struct CaseFix<'a> {
    deps: &'a ExecutorDeps,
    code_tasks: Option<&'a CodeTaskApiState>,
    dashboard: DashboardUrl,
    root: InteractionProps,
    project_id: Uuid,
    case_id: Uuid,
    now: DateTime<Utc>,
}

impl CaseFix<'_> {
    /// The one pull request of the group `group_id`, in which the case has issues on the stores
    /// `store_ids`.
    async fn fix_group(&self, group_id: Uuid, store_ids: &[Uuid], lines: &mut CaseFixLines) {
        let mut cause = "the cause of the case's issue".to_string();
        let asked = boxed(|| self.ask_for_group(group_id, store_ids, &mut cause, lines)).await;
        if let Err(error) = asked {
            tracing::error!(
                %group_id,
                case_id = %self.case_id,
                project_id = %self.project_id,
                %error,
                "A security playbook could not ask for the fix of a group of a case's issues."
            );
            lines
                .not_started
                .push(reason_line(&cause, &words_of(&error)));
        }
    }

    async fn ask_for_group(
        &self,
        group_id: Uuid,
        store_ids: &[Uuid],
        cause: &mut String,
        lines: &mut CaseFixLines,
    ) -> Result<(), DbError> {
        let (pool, project_id) = (&self.deps.pool, self.project_id);
        let desk = GroupFixDesk {
            service: &self.deps.service,
            pool,
            code_tasks: self.code_tasks,
            // The step never changes a store itself.
            clouds: None,
            secrets: (self.deps.service.encryption_secret(), None),
            dashboard: &self.dashboard,
            now: self.now,
        };
        let id = group_id.to_string();
        let group = desk.read_group(project_id, &id).await?;
        if let Some(facts) = GroupFacts::read(group.facts.as_ref()) {
            let stores = stores_of(pool, project_id, store_ids).await?;
            let stores: Vec<&GroupStore> = stores.iter().collect();
            *cause = describe_issue_group_cause(&facts_of_stores(
                &facts,
                Some(&group.group_key),
                &stores,
            ));
        }
        let members = desk.read_members(project_id, group.id).await?;
        let plan = desk
            .plan_of(project_id, &group, &members, &self.root, false)
            .await?;

        let approved_together: HashSet<String> = plan
            .cloud
            .iter()
            .flat_map(|cloud| &cloud.stores)
            .map(|store| store.data_store_id.to_lowercase())
            .collect();
        for member in members.iter().filter(|member| {
            member.declared_code.is_none() && store_ids.contains(&member.data_store_id)
        }) {
            let name = name_or_unnamed(&member.store_name);
            lines
                .waiting
                .push(if approved_together.contains(&member.data_store_id.to_string()) {
                    FeedMarkdown::template(
                        &[
                            "",
                            ": made in the console. A change through its cloud connection always asks a person, so it waits for its group's one approval on the Issues list (Fix the Cause).",
                        ],
                        &[MarkdownArg::Text(name)],
                    )
                } else {
                    made_in_the_console(name)
                });
        }

        let Some(pull_request) = plan
            .pull_request
            .as_ref()
            .filter(|part| !part.stores.is_empty())
        else {
            return Ok(());
        };
        if pull_request.location.is_none() {
            let issues_page = self
                .dashboard
                .add_route(&format!("/{project_id}/data-security/issues"));
            let link = FeedMarkdown::link(MarkdownArg::Text("the Issues list"), &issues_page);
            lines.not_started.push(FeedMarkdown::template(
                &[
                    "",
                    ": OneUptime could not find the code that declares the case's store. Fix the cause from ",
                    ", where you pick the repository.",
                ],
                &[MarkdownArg::Text(cause), MarkdownArg::Markdown(&link)],
            ));
            return Ok(());
        }

        let asked = desk
            .run(
                project_id,
                &id,
                &self.root,
                &RunGroupFixOptions {
                    parts: Some(vec![GroupFixPart::PullRequest]),
                    triggered_by_security_case_id: Some(self.case_id),
                    ..RunGroupFixOptions::default()
                },
            )
            .await?
            .pull_request;
        match asked {
            Some(asked) if asked.ai_run_id.is_some() => lines.started.push(FeedMarkdown::template(
                &[
                    "one pull request that fixes the cause once, in the code that declares it: ",
                    on_its_way(asked.was_already_asked == Some(true)),
                ],
                &[MarkdownArg::Text(cause)],
            )),
            asked => lines.not_started.push(reason_line(
                cause,
                asked
                    .as_ref()
                    .map_or("no pull request was asked for", |asked| {
                        asked.message.as_str()
                    }),
            )),
        }
        Ok(())
    }

    /// The pull request of `issue`, which is in no group.
    async fn fix_issue(
        &self,
        issue: &CaseIssue,
        store: Option<&CaseStore>,
        telemetry: &mut TelemetryFixes,
        lines: &mut CaseFixLines,
    ) {
        let name = store.map_or(UNNAMED_STORE, |store| name_or_unnamed(&store.name));
        let asked = if is_telemetry_finding_check(&issue.check_id) {
            boxed(|| self.ask_for_telemetry(issue.id, name, telemetry, lines)).await
        } else {
            boxed(|| self.ask_for_store(issue.id, store, name, lines)).await
        };
        if let Err(error) = asked {
            tracing::error!(
                issue_id = %issue.id,
                case_id = %self.case_id,
                project_id = %self.project_id,
                %error,
                "A security playbook could not ask for the fix of a case's issue."
            );
            lines.not_started.push(reason_line(name, &words_of(&error)));
        }
    }

    /// The issue's own pull request, in the repository that declares its store, as the button Fix
    /// with AI on the issue asks for it.
    async fn ask_for_store(
        &self,
        issue_id: Uuid,
        store: Option<&CaseStore>,
        name: &str,
        lines: &mut CaseFixLines,
    ) -> Result<(), DbError> {
        let (service, pool): (&PgService, &PgPool) = (&self.deps.service, &self.deps.pool);
        let Some(store) = store.filter(|store| !store.is_archived) else {
            lines.not_started.push(reason_line(
                name,
                "the store is gone from its source, so there is no code to fix.",
            ));
            return Ok(());
        };
        if !store.is_declared_as_code {
            lines.waiting.push(made_in_the_console(name));
            return Ok(());
        }
        if read_fix_on_its_way(
            service,
            pool,
            self.code_tasks,
            self.project_id,
            issue_id,
            &self.root,
        )
        .await?
        .is_some()
        {
            lines.started.push(FeedMarkdown::template(
                &["one pull request that fixes ", on_its_way(true)],
                &[MarkdownArg::Text(name)],
            ));
            return Ok(());
        }

        let dossier = read_dossier_with_code_tasks(
            service,
            pool,
            self.code_tasks,
            self.project_id,
            issue_id,
            self.now,
        )
        .await
        .map_err(DbError::Database)?;
        let (Some(code_tasks), Some(declared)) = (self.code_tasks, &dossier.declared_code) else {
            lines.not_started.push(reason_line(
                name,
                "no repository OneUptime AI can work in holds the code that declares it. Ask for the fix from its issue, where you pick the repository.",
            ));
            return Ok(());
        };
        let asked = request_fix(
            service,
            pool,
            code_tasks,
            &self.root,
            self.project_id,
            &[issue_id],
            DataSecurityFixCode::Infrastructure,
            Some(&declared.repository_id),
            Some(self.case_id),
            || async {
                let (namer, _) = read_data_types(pool, self.project_id)
                    .await
                    .map_err(|error| DbError::Database(error.to_string()))?;
                Ok(data_security_fix_request(
                    &dossier.issue,
                    &dossier.store,
                    &dossier.places,
                    &namer,
                ))
            },
        )
        .await?;
        if asked.ai_run_id.is_none() {
            lines.not_started.push(reason_line(name, &asked.message));
            return Ok(());
        }
        let paths: Vec<MarkdownArg<'_>> = declared
            .paths
            .iter()
            .map(|path| MarkdownArg::Text(path))
            .collect();
        let paths = FeedMarkdown::join(&paths, ", ");
        let (before, after) = if declared.paths.is_empty() {
            ("", "")
        } else {
            (" (", ")")
        };
        lines.started.push(FeedMarkdown::template(
            &[
                "one pull request that fixes ",
                ", in the ",
                " code in ",
                before,
                after,
            ],
            &[
                MarkdownArg::Text(name),
                MarkdownArg::Text(&declared.code_kind),
                MarkdownArg::Text(&declared.repository_name),
                MarkdownArg::Markdown(&paths),
            ],
        ));
        Ok(())
    }

    /// The one pull request for what the issue's service writes to its telemetry, which fixes
    /// every open issue of the service: it is asked for once, whichever of them the case has,
    /// and not again for an issue whose fix is on its way.
    async fn ask_for_telemetry(
        &self,
        issue_id: Uuid,
        store_name: &str,
        telemetry: &mut TelemetryFixes,
        lines: &mut CaseFixLines,
    ) -> Result<(), DbError> {
        let of_the_issue = read_fix_on_its_way(
            &self.deps.service,
            &self.deps.pool,
            self.code_tasks,
            self.project_id,
            issue_id,
            &self.root,
        )
        .await?;
        if let Some(fix) = of_the_issue {
            let told = |name: &str| fix.get(name).and_then(Value::as_str).unwrap_or_default();
            if telemetry.tasks.insert(told("taskId").to_string()) {
                let service_name = match told("serviceName").trim() {
                    "" => store_name,
                    name => name,
                };
                lines.started.push(FeedMarkdown::template(
                    &[
                        "one pull request that stops ",
                        " writing sensitive data to its telemetry (already on its way)",
                    ],
                    &[MarkdownArg::Text(service_name)],
                ));
            }
            return Ok(());
        }

        let desk = TelemetryLeakFixDeps {
            service: &self.deps.service,
            pool: &self.deps.pool,
            clickhouse: self.deps.clickhouse.as_ref(),
            code_tasks: self.code_tasks,
            dashboard: &self.dashboard,
            encryption_secret: self.deps.service.encryption_secret(),
            now: self.now,
        };
        let (answer, plan) = plan_for_issue(&desk, self.project_id, issue_id, &self.root).await?;
        let Some(plan) = plan else {
            let why = answer
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or(TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE);
            lines.not_started.push(reason_line(store_name, why));
            return Ok(());
        };
        let service_name = if plan.service_name.trim().is_empty() {
            store_name
        } else {
            &plan.service_name
        };
        let repository = plan.repository.as_ref();
        let asked_before = (
            plan.service_id.to_lowercase(),
            repository.map(|repository| repository.id),
        );
        if !telemetry.services.insert(asked_before) {
            return Ok(());
        }
        let Some(repository) = repository else {
            lines.not_started.push(reason_line(
                service_name,
                "OneUptime could not tell which repository holds the code that writes its telemetry. Ask for the fix from its issue, where you pick the repository.",
            ));
            return Ok(());
        };
        let (asked, was_already_asked) = start_telemetry_leak_fix(
            &desk,
            self.project_id,
            &plan,
            &self.root,
            Some(&repository.id.to_string()),
            &StartedByRules::default(),
            Some(self.case_id),
        )
        .await?;
        let Some(task) = asked.ai_run_id else {
            lines
                .not_started
                .push(reason_line(service_name, &asked.message));
            return Ok(());
        };
        if !telemetry.tasks.insert(task) {
            return Ok(());
        }
        let repository_name = if repository.name.is_empty() {
            &repository.repository_name
        } else {
            &repository.name
        };
        lines.started.push(FeedMarkdown::template(
            &[
                "one pull request that stops ",
                " writing sensitive data to its telemetry, in ",
                on_its_way(was_already_asked),
            ],
            &[
                MarkdownArg::Text(service_name),
                MarkdownArg::Text(repository_name),
            ],
        ));
        Ok(())
    }
}

fn name_or_unnamed(name: &str) -> &str {
    if name.is_empty() {
        UNNAMED_STORE
    } else {
        name
    }
}

/// What a store made in the console waits for.
fn made_in_the_console(name: &str) -> MarkdownText {
    reason_line(
        name,
        "made in the console, so there is no code to fix. Fix it from here on its issue: a change through its cloud connection always asks a person.",
    )
}

/// The end of a line about a pull request that was asked for before.
fn on_its_way(was_already_asked: bool) -> &'static str {
    if was_already_asked {
        " (already on its way)"
    } else {
        ""
    }
}

/// The groups of the case's issues, each once, in the issues' order (`getCaseGroupIds`).
fn groups_of(issues: &[CaseIssue]) -> Vec<Uuid> {
    let mut groups: Vec<Uuid> = Vec::new();
    for group_id in issues.iter().filter_map(|issue| issue.group_id) {
        if !groups.contains(&group_id) {
            groups.push(group_id);
        }
    }
    groups
}

/// Attempts `Fix the code with AI` for a Data Security case (`SecurityPlaybookIssueGroupFix`).
/// Returns `Ok(None)` for a case that another source opened, so that the caller goes on with the
/// exceptions its requests threw.
///
/// `code_tasks` starts Code's tasks: the server's. Without it nothing can be asked for, and the
/// step says so.
///
/// # Errors
///
/// When the case's issues or stores cannot be read.
pub async fn fix_data_security_case(
    deps: &ExecutorDeps,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    case_id: Uuid,
    case_source: &str,
) -> Result<Option<PlaybookAiFixOutcome>, String> {
    if case_source != DATA_SECURITY_SOURCE {
        return Ok(None);
    }
    let issues = read_case_issues(&deps.pool, project_id, case_id).await?;
    if issues.is_empty() {
        return Ok(Some(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "The case's Data Security issues are closed, so there is no code to fix.",
            ),
            details: None,
        }));
    }

    let fix = CaseFix {
        deps,
        code_tasks,
        dashboard: DashboardUrl::from_env(&deps.env),
        root: InteractionProps::root(),
        project_id,
        case_id,
        now: Utc::now(),
    };
    let mut lines = CaseFixLines::default();

    let groups = groups_of(&issues);
    let (groups, groups_left) = groups.split_at(groups.len().min(MAX_CASE_GROUPS_FIXED));
    for group_id in groups {
        let mut store_ids: Vec<Uuid> = Vec::new();
        for store_id in issues
            .iter()
            .filter(|issue| issue.group_id == Some(*group_id))
            .filter_map(|issue| issue.data_store_id)
        {
            if !store_ids.contains(&store_id) {
                store_ids.push(store_id);
            }
        }
        fix.fix_group(*group_id, &store_ids, &mut lines).await;
    }

    let in_no_group: Vec<&CaseIssue> = issues
        .iter()
        .filter(|issue| issue.group_id.is_none())
        .collect();
    let store_ids: Vec<Uuid> = in_no_group
        .iter()
        .take(MAX_CASE_ISSUES_FIXED)
        .filter_map(|issue| issue.data_store_id)
        .collect();
    let stores = read_case_stores(&deps.pool, project_id, &store_ids).await?;
    let mut telemetry = TelemetryFixes::default();
    for issue in in_no_group.iter().take(MAX_CASE_ISSUES_FIXED) {
        let store = issue.data_store_id.and_then(|id| stores.get(&id));
        fix.fix_issue(issue, store, &mut telemetry, &mut lines)
            .await;
    }

    let left = issues
        .iter()
        .filter(|issue| issue.group_id.is_some_and(|id| groups_left.contains(&id)))
        .count()
        + in_no_group.len().saturating_sub(MAX_CASE_ISSUES_FIXED);
    if left > 0 {
        lines.not_started.push(reason_line(
            &format!("{left} more of the case's issues"),
            "one step asks for a few pull requests at most. Ask for the others from the Issues list.",
        ));
    }
    Ok(Some(outcome_of(&lines)))
}

/// The case's open issues, the oldest first.
async fn read_case_issues(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Vec<CaseIssue>, String> {
    type IssueRow = (Uuid, Option<String>, Option<Uuid>, Option<Uuid>);
    let rows: Vec<IssueRow> = sqlx::query_as(
        r#"SELECT "_id", "checkId", "dataStoreId", "dataSecurityIssueGroupId"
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
    Ok(rows
        .into_iter()
        .map(|(id, check_id, data_store_id, group_id)| CaseIssue {
            id,
            check_id: check_id.unwrap_or_default(),
            data_store_id,
            group_id,
        })
        .collect())
}

/// The stores of `store_ids`, by id.
async fn read_case_stores(
    pool: &PgPool,
    project_id: Uuid,
    store_ids: &[Uuid],
) -> Result<HashMap<Uuid, CaseStore>, String> {
    if store_ids.is_empty() {
        return Ok(HashMap::new());
    }
    type StoreRow = (Uuid, Option<String>, Option<Value>, bool);
    let rows: Vec<StoreRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "cloudTags", COALESCE("isArchived", FALSE)
           FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(store_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The stores of the case's issues could not be read: {error}"))?;
    Ok(rows
        .into_iter()
        .map(|(id, name, tags, is_archived)| {
            let managed_by = managed_as_code(&read_cloud_tags(tags.as_ref()));
            let store = CaseStore {
                name: name.unwrap_or_default(),
                is_declared_as_code: read_declared_code(managed_by.as_deref()).is_some(),
                is_archived,
            };
            (id, store)
        })
        .collect())
}

/// `lines` as a list under `title`, for the step's details; none when there are none.
fn section(title: &'static str, lines: &[MarkdownText]) -> Option<MarkdownText> {
    if lines.is_empty() {
        return None;
    }
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&args, None);
    Some(FeedMarkdown::template(
        &[title, ""],
        &[MarkdownArg::Markdown(&list)],
    ))
}

/// What the step says of `lines`.
fn outcome_of(lines: &CaseFixLines) -> PlaybookAiFixOutcome {
    let sections: Vec<MarkdownText> = [
        section("Not asked for:\n", &lines.not_started),
        section("Waiting for a person:\n", &lines.waiting),
    ]
    .into_iter()
    .flatten()
    .collect();
    let details = (!sections.is_empty()).then(|| {
        let args: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&args, "\n\n")
    });
    if lines.started.is_empty() {
        return PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "No pull request was asked for the case's Data Security issues.",
            ),
            details,
        };
    }
    let started: Vec<MarkdownArg<'_>> = lines.started.iter().map(MarkdownArg::Markdown).collect();
    let started = FeedMarkdown::join(&started, "; ");
    PlaybookAiFixOutcome {
        is_succeeded: true,
        summary: FeedMarkdown::template(
            &[
                "Asked OneUptime AI to fix the case's Data Security issues in code: ",
                ". Each pull request shows on its issue's page and in Code.",
            ],
            &[MarkdownArg::Markdown(&started)],
        ),
        details,
    }
}
