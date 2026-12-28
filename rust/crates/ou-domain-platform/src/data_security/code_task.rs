//! A Code change for Data Security issues, asked of OneUptime AI as the person who asked — or as
//! OneUptime for a playbook or an approved proposal made without asking (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityCodeTask.ts` at `9d77202ce4e`).

use super::ai::analysis::PURPLE_500;
use super::ai::fix_request::FixRequest;
use super::feed::{write_issue_line, IssueLine};
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_ai::code_task::{CodeTaskApiState, CodeTaskRepository, CODE_TASK_ASK_REFUSED_MESSAGE};
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::future::Future;
use uuid::Uuid;

/// Which code the change is made in (`DataSecurityFixCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSecurityFixCode {
    /// A cloud store's: Terraform, CloudFormation, Bicep or the like.
    Infrastructure,
    /// The service whose telemetry carries the data: the code that writes it.
    Service,
}

impl DataSecurityFixCode {
    const fn phrase(self) -> &'static str {
        match self {
            Self::Infrastructure => "this store's infrastructure code",
            Self::Service => "this service's code",
        }
    }
}

/// Exact status message when an issue fix Code task starts.
pub const DATA_SECURITY_FIX_STARTED_MESSAGE: &str =
    "OneUptime AI is working on a fix. Its pull request will appear under Code.";
/// Exact feed message when a person asks for an issue fix.
pub const DATA_SECURITY_FIX_FEED_MESSAGE: &str =
    "OneUptime AI was asked to open a fix as a pull request.";
/// Exact feed message on each issue of a group when its cause's fix is asked for.
pub const DATA_SECURITY_GROUP_FIX_FEED_MESSAGE: &str = "OneUptime AI was asked to fix this issue's cause once, in one pull request to the code that declares its store.";
/// Exact status message when a group fix Code task starts.
pub const DATA_SECURITY_GROUP_FIX_STARTED_MESSAGE: &str = "OneUptime AI is working on one pull request for the cause. It will appear under Code, and on each of the group's issues.";
/// Exact message when OneUptime asks for a group's fix with no repository to work in.
pub const DATA_SECURITY_GROUP_FIX_NO_REPOSITORY_MESSAGE: &str = "No repository was found for the code that declares these stores. Ask for the fix from the Issues list, and pick the repository.";
/// Exact message when OneUptime asks for one issue's fix with no repository to work in.
pub const DATA_SECURITY_ISSUE_FIX_NO_REPOSITORY_MESSAGE: &str = "No repository was found for the code that declares this store. Ask for the fix from the issue, and pick the repository.";
/// Exact feed message when a security playbook asked for an issue fix.
pub const DATA_SECURITY_PLAYBOOK_FIX_FEED_MESSAGE: &str = "A security playbook asked OneUptime AI to open a fix for this issue as a pull request, in the code that declares its store.";
/// Exact refusal when neither a signed-in user nor root asks for a fix.
pub const DATA_SECURITY_FIX_SIGN_IN_MESSAGE: &str = "Sign in to ask OneUptime AI for a fix.";
/// Exact status message when a service telemetry leak fix starts.
pub const DATA_SECURITY_TELEMETRY_FIX_STARTED_MESSAGE: &str = "OneUptime AI is working on one pull request for the service's leaks. It will appear under Code, and on each issue it fixes.";
/// Exact status message when a RUM application telemetry leak fix starts.
pub const DATA_SECURITY_APPLICATION_FIX_STARTED_MESSAGE: &str = "OneUptime AI is working on one pull request for the application's leaks. It will appear under Code, and on each issue it fixes.";
/// Exact message when OneUptime asks for a telemetry fix with no repository.
pub const DATA_SECURITY_TELEMETRY_FIX_NO_REPOSITORY_MESSAGE: &str = "No repository was found for this service's code. Ask for the fix with Fix with AI on one of its issues, and pick the repository.";
/// Exact message when multiple repositories are readable, none askable.
pub const DATA_SECURITY_FIX_NO_ASKABLE_REPOSITORY_MESSAGE: &str = "You can read this project's repositories in Code. Asking AI to work in one takes permission to edit it - ask a Project Admin for it.";

/// `getDataSecurityFixNoRepositoryMessage`.
pub fn no_repository_message(code: DataSecurityFixCode) -> String {
    format!(
        "Connect the repository that holds {} under Code, then ask again. If it is connected already, asking OneUptime AI to change it takes permission to edit it in Code - ask a Project Admin for it.",
        code.phrase()
    )
}

/// `getDataSecurityFixPickRepositoryMessage`.
pub fn pick_repository_message(code: DataSecurityFixCode) -> String {
    format!(
        "This project has several repositories: choose the one that holds {}.",
        code.phrase()
    )
}

/// `getTelemetryFixFeedMessage`.
pub fn telemetry_fix_feed_message(
    service_name: &str,
    issue_count: usize,
    has_secrets: bool,
) -> String {
    let name = if service_name.is_empty() {
        "the service"
    } else {
        service_name
    };
    let more = issue_count.saturating_sub(1).to_string();
    let fix = if issue_count > 1 {
        FeedMarkdown::template(
            &[
                "OneUptime AI was asked for one pull request that stops ",
                " writing sensitive data to its telemetry, for this issue and ",
                " more of the service's.",
            ],
            &[MarkdownArg::Text(name), MarkdownArg::Text(&more)],
        )
    } else {
        FeedMarkdown::template(
            &[
                "OneUptime AI was asked for a pull request that stops ",
                " writing this data to its telemetry.",
            ],
            &[MarkdownArg::Text(name)],
        )
    };
    if has_secrets {
        let rotate = FeedMarkdown::template(
            &["**Rotate the secret too:** the code fix stops new copies only. Copies already written stay where they went."],
            &[],
        );
        FeedMarkdown::join(
            &[MarkdownArg::Markdown(&fix), MarkdownArg::Markdown(&rotate)],
            " ",
        )
        .as_str()
        .to_string()
    } else {
        fix.as_str().to_string()
    }
}

/// A repository choice returned when a person must choose which repository to change
/// (`DataSecurityFixRepository`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixRepositoryChoice {
    /// Repository id.
    pub id: String,
    /// Repository display name.
    pub name: String,
}

/// Outcome of asking OneUptime AI for a fix (`DataSecurityFixResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSecurityFixResult {
    /// Message to show the caller.
    pub message: String,
    /// Started `AIRun` id, if a task started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_run_id: Option<String>,
    /// Repositories to choose from when multiple are askable and none was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repositories: Option<Vec<FixRepositoryChoice>>,
}

impl DataSecurityFixResult {
    /// Serializes to JSON matching Node's `DataSecurityFixResult`.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("message".to_string(), json!(self.message));
        if let Some(run_id) = &self.ai_run_id {
            out.insert("aiRunId".to_string(), json!(run_id));
        }
        if let Some(repos) = &self.repositories {
            out.insert("repositories".to_string(), json!(repos));
        }
        Value::Object(out)
    }
}

enum RepositoryChoice {
    Chosen(Uuid),
    Answer(DataSecurityFixResult),
}

async fn read_given_repository_id(
    pool: &PgPool,
    project_id: Uuid,
    requested_repository_id: Option<&str>,
) -> Result<Option<Uuid>, DbError> {
    let Some(requested) = requested_repository_id
        .map(str::trim)
        .filter(|id| is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(None);
    };
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "CodeRepository"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(requested)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))
}

async fn list_readable_repositories(
    code_tasks: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
) -> Result<Vec<CodeTaskRepository>, DbError> {
    match code_tasks
        .list_readable_repositories(props, project_id)
        .await
    {
        Ok(repos) => Ok(repos),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

async fn choose_repository(
    code_tasks: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    code: DataSecurityFixCode,
    requested_repository_id: Option<&str>,
) -> Result<RepositoryChoice, DbError> {
    if let Some(requested) = requested_repository_id
        .map(str::trim)
        .filter(|id| is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        let repo = code_tasks
            .find_readable_repository(props, project_id, requested)
            .await?;
        if repo.is_none() {
            return Err(DbError::NotFound("Code repository not found.".to_string()));
        }
        if !code_tasks
            .can_ask_in_repository(props, project_id, requested)
            .await?
        {
            return Err(DbError::NotAuthorized(
                CODE_TASK_ASK_REFUSED_MESSAGE.to_string(),
            ));
        }
        return Ok(RepositoryChoice::Chosen(requested));
    }

    let readable = list_readable_repositories(code_tasks, props, project_id).await?;
    if readable.is_empty() {
        return Ok(RepositoryChoice::Answer(DataSecurityFixResult {
            message: no_repository_message(code),
            ai_run_id: None,
            repositories: None,
        }));
    }
    let readable_ids: Vec<Uuid> = readable.iter().map(|r| r.id).collect();
    let askable_ids = code_tasks
        .askable_repository_ids(props, project_id, &readable_ids)
        .await?;
    let askable: Vec<&CodeTaskRepository> = readable
        .iter()
        .filter(|r| askable_ids.contains(&r.id))
        .collect();
    if askable.is_empty() {
        return Ok(RepositoryChoice::Answer(DataSecurityFixResult {
            message: if readable.len() == 1 {
                CODE_TASK_ASK_REFUSED_MESSAGE.to_string()
            } else {
                DATA_SECURITY_FIX_NO_ASKABLE_REPOSITORY_MESSAGE.to_string()
            },
            ai_run_id: None,
            repositories: None,
        }));
    }
    if readable.len() == 1 {
        return Ok(RepositoryChoice::Chosen(askable[0].id));
    }
    Ok(RepositoryChoice::Answer(DataSecurityFixResult {
        message: pick_repository_message(code),
        ai_run_id: None,
        repositories: Some(
            askable
                .into_iter()
                .map(|r| FixRepositoryChoice {
                    id: r.id.to_string(),
                    name: r
                        .name
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| r.id.to_string()),
                })
                .collect(),
        ),
    }))
}

/// Stamps `DataSecurityIssue.codeFixTaskId = task_id` for `issue_ids` (`keepFixOnIssues`), and
/// starts the workflows that wait for an issue to change.
/// Best-effort: never fails the fix once started.
pub async fn keep_fix_on_issues(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    issue_ids: &[Uuid],
    task_id: Uuid,
) {
    if issue_ids.is_empty() {
        return;
    }
    let kept: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
        r#"UPDATE "DataSecurityIssue"
           SET "codeFixTaskId" = $3, "updatedAt" = now()
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
             AND "codeFixTaskId" IS DISTINCT FROM $3
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(issue_ids)
    .bind(task_id)
    .fetch_all(pool)
    .await;
    match kept {
        Ok(changed) => {
            service
                .announce_update("DataSecurityIssue", &changed, &["codeFixTaskId"])
                .await;
        }
        Err(error) => tracing::error!(
            "DataSecurity: could not keep task {task_id} on the issues it fixes: {error}"
        ),
    }
}

/// `DataSecurityCodeTask.requestFix`: starts a Code task for one Data Security issue.
#[allow(clippy::too_many_arguments)]
pub async fn request_fix<F, Fut>(
    service: &PgService,
    pool: &PgPool,
    code_tasks: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    issue_ids: &[Uuid],
    code: DataSecurityFixCode,
    requested_repository_id: Option<&str>,
    triggered_by_security_case_id: Option<Uuid>,
    build_message: F,
) -> Result<DataSecurityFixResult, DbError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<FixRequest, DbError>>,
{
    let user_id = props
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());

    if user_id.is_none() && (!props.is_root || issue_ids.len() != 1) {
        return Err(DbError::BadData(
            DATA_SECURITY_FIX_SIGN_IN_MESSAGE.to_string(),
        ));
    }

    if let Some(blocker) = code_tasks.gate_blocker(props, project_id, None, true).await {
        return Ok(DataSecurityFixResult {
            message: blocker.message,
            ai_run_id: None,
            repositories: None,
        });
    }

    let repository_id = if user_id.is_some() {
        match choose_repository(code_tasks, props, project_id, code, requested_repository_id)
            .await?
        {
            RepositoryChoice::Chosen(id) => id,
            RepositoryChoice::Answer(answer) => return Ok(answer),
        }
    } else {
        match read_given_repository_id(pool, project_id, requested_repository_id).await? {
            Some(id) => id,
            None => {
                return Ok(DataSecurityFixResult {
                    message: DATA_SECURITY_ISSUE_FIX_NO_REPOSITORY_MESSAGE.to_string(),
                    ai_run_id: None,
                    repositories: None,
                });
            }
        }
    };

    if let Some(blocker) = code_tasks
        .gate_blocker(props, project_id, Some(repository_id), true)
        .await
    {
        return Ok(DataSecurityFixResult {
            message: blocker.message,
            ai_run_id: None,
            repositories: None,
        });
    }

    let request = build_message().await?;
    let (run_id, _) = if issue_ids.len() == 1 {
        code_tasks
            .start_data_security_issue_fix_with_case(
                props,
                project_id,
                repository_id,
                issue_ids[0],
                &request.text,
                triggered_by_security_case_id,
            )
            .await?
    } else {
        code_tasks
            .start_task(props, project_id, repository_id, &request.text)
            .await?
    };

    let feed_md = if user_id.is_some() {
        DATA_SECURITY_FIX_FEED_MESSAGE
    } else {
        DATA_SECURITY_PLAYBOOK_FIX_FEED_MESSAGE
    };
    for &issue_id in issue_ids {
        write_issue_line(
            service,
            project_id,
            issue_id,
            IssueLine {
                event_type: "AiFixRequested",
                color: PURPLE_500,
                markdown: feed_md,
            },
            user_id,
        )
        .await;
    }

    keep_fix_on_issues(service, pool, project_id, issue_ids, run_id).await;

    Ok(DataSecurityFixResult {
        message: DATA_SECURITY_FIX_STARTED_MESSAGE.to_string(),
        ai_run_id: Some(run_id.to_string()),
        repositories: None,
    })
}

/// `DataSecurityCodeTask.requestGroupFix`: starts a `FixInfrastructureCode` task for a group of
/// issues one mistake made, for the AI `rules` that proposed it.
#[allow(clippy::too_many_arguments)]
pub async fn request_group_fix<F, Fut>(
    service: &PgService,
    pool: &PgPool,
    code_tasks: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    issue_ids: &[Uuid],
    requested_repository_id: Option<&str>,
    mut fix_context: Map<String, Value>,
    rules: &StartedByRules,
    triggered_by_security_case_id: Option<Uuid>,
    build_message: F,
) -> Result<DataSecurityFixResult, DbError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<FixRequest, DbError>>,
{
    let user_id = props
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());

    if user_id.is_none() && !props.is_root {
        return Err(DbError::BadData(
            DATA_SECURITY_FIX_SIGN_IN_MESSAGE.to_string(),
        ));
    }

    if let Some(blocker) = code_tasks.gate_blocker(props, project_id, None, true).await {
        return Ok(DataSecurityFixResult {
            message: blocker.message,
            ai_run_id: None,
            repositories: None,
        });
    }

    let repository_id = if user_id.is_some() {
        match choose_repository(
            code_tasks,
            props,
            project_id,
            DataSecurityFixCode::Infrastructure,
            requested_repository_id,
        )
        .await?
        {
            RepositoryChoice::Chosen(id) => id,
            RepositoryChoice::Answer(answer) => return Ok(answer),
        }
    } else {
        match read_given_repository_id(pool, project_id, requested_repository_id).await? {
            Some(id) => id,
            None => {
                return Ok(DataSecurityFixResult {
                    message: DATA_SECURITY_GROUP_FIX_NO_REPOSITORY_MESSAGE.to_string(),
                    ai_run_id: None,
                    repositories: None,
                });
            }
        }
    };

    if let Some(blocker) = code_tasks
        .gate_blocker(props, project_id, Some(repository_id), true)
        .await
    {
        return Ok(DataSecurityFixResult {
            message: blocker.message,
            ai_run_id: None,
            repositories: None,
        });
    }

    let request = build_message().await?;
    fix_context.insert("request".to_string(), json!(request.text));
    let mut task_context = Map::new();
    task_context.insert("infrastructureFix".to_string(), Value::Object(fix_context));

    let (run_id, _) = code_tasks
        .enqueue_infrastructure_fix(
            props,
            project_id,
            repository_id,
            task_context,
            rules,
            triggered_by_security_case_id,
        )
        .await?;

    for &issue_id in issue_ids {
        write_issue_line(
            service,
            project_id,
            issue_id,
            IssueLine {
                event_type: "AiFixRequested",
                color: PURPLE_500,
                markdown: DATA_SECURITY_GROUP_FIX_FEED_MESSAGE,
            },
            user_id,
        )
        .await;
    }

    Ok(DataSecurityFixResult {
        message: DATA_SECURITY_GROUP_FIX_STARTED_MESSAGE.to_string(),
        ai_run_id: Some(run_id.to_string()),
        repositories: None,
    })
}

/// `DataSecurityCodeTask.requestTelemetryLeakFix`: starts a `FixSensitiveDataInTelemetry` task
/// for all open telemetry leaks of one service or RUM application, for the AI `rules` that
/// proposed it.
#[allow(clippy::too_many_arguments)]
pub async fn request_telemetry_leak_fix<F, Fut>(
    service: &PgService,
    pool: &PgPool,
    code_tasks: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    issue_ids: &[Uuid],
    requested_repository_id: Option<&str>,
    mut fix_context: Map<String, Value>,
    service_name: &str,
    has_secrets: bool,
    is_rum_application: bool,
    rules: &StartedByRules,
    triggered_by_security_case_id: Option<Uuid>,
    build_message: F,
) -> Result<DataSecurityFixResult, DbError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<FixRequest, DbError>>,
{
    let user_id = props
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());

    if user_id.is_none() && !props.is_root {
        return Err(DbError::BadData(
            DATA_SECURITY_FIX_SIGN_IN_MESSAGE.to_string(),
        ));
    }

    if let Some(blocker) = code_tasks.gate_blocker(props, project_id, None, true).await {
        return Ok(DataSecurityFixResult {
            message: blocker.message,
            ai_run_id: None,
            repositories: None,
        });
    }

    let repository_id = if user_id.is_some() {
        match choose_repository(
            code_tasks,
            props,
            project_id,
            DataSecurityFixCode::Service,
            requested_repository_id,
        )
        .await?
        {
            RepositoryChoice::Chosen(id) => id,
            RepositoryChoice::Answer(answer) => return Ok(answer),
        }
    } else {
        match read_given_repository_id(pool, project_id, requested_repository_id).await? {
            Some(id) => id,
            None => {
                return Ok(DataSecurityFixResult {
                    message: DATA_SECURITY_TELEMETRY_FIX_NO_REPOSITORY_MESSAGE.to_string(),
                    ai_run_id: None,
                    repositories: None,
                });
            }
        }
    };

    if let Some(blocker) = code_tasks
        .gate_blocker(props, project_id, Some(repository_id), true)
        .await
    {
        return Ok(DataSecurityFixResult {
            message: blocker.message,
            ai_run_id: None,
            repositories: None,
        });
    }

    let request = build_message().await?;
    fix_context.insert("request".to_string(), json!(request.text));
    let mut task_context = Map::new();
    task_context.insert("telemetryLeakFix".to_string(), Value::Object(fix_context));

    let (run_id, _) = code_tasks
        .enqueue_telemetry_leak_fix_with_options(
            props,
            project_id,
            repository_id,
            task_context,
            rules,
            triggered_by_security_case_id,
        )
        .await?;

    let feed_md = telemetry_fix_feed_message(service_name, issue_ids.len(), has_secrets);
    for &issue_id in issue_ids {
        write_issue_line(
            service,
            project_id,
            issue_id,
            IssueLine {
                event_type: "AiFixRequested",
                color: PURPLE_500,
                markdown: &feed_md,
            },
            user_id,
        )
        .await;
    }

    keep_fix_on_issues(service, pool, project_id, issue_ids, run_id).await;

    Ok(DataSecurityFixResult {
        message: if is_rum_application {
            DATA_SECURITY_APPLICATION_FIX_STARTED_MESSAGE
        } else {
            DATA_SECURITY_TELEMETRY_FIX_STARTED_MESSAGE
        }
        .to_string(),
        ai_run_id: Some(run_id.to_string()),
        repositories: None,
    })
}
