//! The runs a command on GitLab, Forgejo or Gitea starts (Node's `CodeHostWebhookHandler`'s
//! `enqueueCommandRun`): a request in Code, in the repository it was asked in, that says what
//! was asked and links the conversation. Any Runner the repository picks takes it, as one
//! asked in Code, and its turns are read and answered there.
//!
//! At most one live run per command of a conversation, decided with the row's insert under a
//! lock of the conversation's.

use chrono::{DateTime, Utc};
use ou_code_host::github::command::{GitHubCommandSurface, GitHubCommandType};
use ou_code_host::hosts::types::CodeHostPullRequestDetails;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::github_runs::{Enqueued, ALREADY_WORKING_MESSAGE};
use crate::code_fix::rule_notes::{name_rules, StartedByRules};
use crate::code_fix::task_number::next_task_number;
use crate::code_task::{is_valid_branch_name, MAX_MESSAGE_LENGTH, MAX_TITLE_LENGTH};

/// The statuses a run ends in, as SQL.
const TERMINAL_STATUSES_SQL: &str = "'Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale'";

/// What a run started from a conversation is told of it (`CodeHostCommandTaskContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCodeHostRun {
    /// The project the repository belongs to.
    pub project_id: Uuid,
    /// The repository's row.
    pub repository_id: Uuid,
    /// The host: GitLab, or Forgejo (Gitea's is the same).
    pub provider: CodeRepositoryType,
    /// The host's name, as a person knows it: GitLab, Forgejo or Gitea.
    pub host_label: &'static str,
    /// The repository's owner path.
    pub organization_name: String,
    /// The repository's name.
    pub repository_name: String,
    /// What was asked.
    pub command_type: GitHubCommandType,
    /// What the person wrote after the mention. Untrusted.
    pub instruction: String,
    /// Where it was asked.
    pub surface: GitHubCommandSurface,
    /// The issue's or pull request's number.
    pub number: i64,
    /// Its page.
    pub conversation_url: Option<String>,
    /// Its title.
    pub conversation_title: Option<String>,
    /// The pull request it was asked on, as the host answered it.
    pub pull_request: Option<CodeHostPullRequestDetails>,
    /// The comment that asked.
    pub trigger_comment_id: Option<i64>,
    /// Who asked. Attribution, never authority.
    pub triggered_by_login: String,
    /// The webhook delivery that started the run.
    pub webhook_delivery_id: Option<String>,
}

/// How a conversation is written on a host: `!12` for GitLab's merge requests, `#12` for the
/// rest (`getConversationPrefix`).
pub fn conversation_prefix(
    provider: CodeRepositoryType,
    surface: GitHubCommandSurface,
) -> &'static str {
    if provider == CodeRepositoryType::GitLab && surface == GitHubCommandSurface::PullRequest {
        "!"
    } else {
        "#"
    }
}

impl NewCodeHostRun {
    fn is_on_pull_request(&self) -> bool {
        self.surface == GitHubCommandSurface::PullRequest
    }

    /// The pull request's own branch, when one of this repository's: captured when it was
    /// asked, so a force-push cannot turn the run to another.
    fn head_ref_name(&self) -> Option<&str> {
        self.pull_request
            .as_ref()
            .filter(|pull_request| !pull_request.is_from_fork)
            .map(|pull_request| pull_request.head_ref_name.as_str())
            .filter(|branch| !branch.is_empty())
    }

    /// `!12: Fix the race`.
    fn conversation(&self) -> String {
        let title = self
            .conversation_title
            .as_deref()
            .map(|title| format!(": {title}"))
            .unwrap_or_default();
        format!(
            "{}{}{title}",
            conversation_prefix(self.provider, self.surface),
            self.number
        )
    }

    /// The request, as one typed in Code is (`buildCodeTaskRequest`): what to do, the
    /// conversation linked, and for a revision, the branch it starts from.
    fn request(&self) -> Value {
        let term = self.provider.pull_request_term();
        let (host, conversation) = (self.host_label, self.conversation());
        let mut lines = vec![match self.command_type {
            GitHubCommandType::Implement => format!("Implement {host} issue {conversation}."),
            GitHubCommandType::Revise => format!("Revise {host} {term} {conversation}."),
            _ => format!(
                "Review {host} {term} {conversation} without modifying repository branches."
            ),
        }];
        let instruction = self.instruction.trim();
        if !instruction.is_empty() {
            lines.push(format!("Requested changes:\n{instruction}"));
        }
        let message: String = lines
            .join("\n\n")
            .chars()
            .take(MAX_MESSAGE_LENGTH)
            .collect();
        let mut request = Map::from_iter([("message".to_string(), json!(message))]);
        let context = match self.conversation_url.as_deref() {
            Some(url) => json!([{
                "type": "Link",
                "label": format!(
                    "{host} {} {}{}",
                    if self.is_on_pull_request() { term } else { "issue" },
                    conversation_prefix(self.provider, self.surface),
                    self.number
                ),
                "url": url,
            }]),
            None => json!([]),
        };
        request.insert("context".to_string(), context);
        if let Some(branch) = self
            .head_ref_name()
            .filter(|_| self.command_type == GitHubCommandType::Revise)
            .filter(|branch| is_valid_branch_name(branch))
        {
            request.insert("baseBranch".to_string(), json!(branch));
        }
        Value::Object(request)
    }

    /// The run's `taskContext`: the request, the command, and the pull request it was asked
    /// on.
    fn context(&self) -> Map<String, Value> {
        let mut command = Map::from_iter([
            (
                "codeRepositoryId".to_string(),
                json!(self.repository_id.to_string()),
            ),
            ("provider".to_string(), json!(self.provider.as_str())),
            (
                "organizationName".to_string(),
                json!(self.organization_name),
            ),
            ("repositoryName".to_string(), json!(self.repository_name)),
            ("commandType".to_string(), json!(self.command_type.as_str())),
            ("instruction".to_string(), json!(self.instruction)),
            (
                if self.is_on_pull_request() {
                    "pullRequestNumber"
                } else {
                    "issueNumber"
                }
                .to_string(),
                json!(self.number),
            ),
        ]);
        let mut insert = |key: &str, value: Value| {
            command.insert(key.to_string(), value);
        };
        if let Some(pull_request) = self.pull_request.as_ref() {
            insert("isPullRequestFromFork", json!(pull_request.is_from_fork));
        }
        if let Some(branch) = self.head_ref_name() {
            insert("pullRequestHeadRefName", json!(branch));
        }
        if let Some(url) = self.conversation_url.as_deref() {
            insert("conversationUrl", json!(url));
        }
        if let Some(comment_id) = self.trigger_comment_id {
            insert("triggerCommentId", json!(comment_id));
        }
        if !self.triggered_by_login.is_empty() {
            insert("triggeredByLogin", json!(self.triggered_by_login));
        }
        if let Some(delivery_id) = self.webhook_delivery_id.as_deref() {
            insert("webhookDeliveryId", json!(delivery_id));
        }
        let mut context = Map::from_iter([
            ("request".to_string(), self.request()),
            ("codeHostCommand".to_string(), Value::Object(command)),
        ]);
        if let Some(pull_request) = self.pull_request.as_ref() {
            let mut asked_on = Map::from_iter([
                (
                    "codeRepositoryId".to_string(),
                    json!(self.repository_id.to_string()),
                ),
                ("provider".to_string(), json!(self.provider.as_str())),
                ("pullRequestNumber".to_string(), json!(pull_request.number)),
                (
                    "isPullRequestFromFork".to_string(),
                    json!(pull_request.is_from_fork),
                ),
            ]);
            if !pull_request.html_url.is_empty() {
                asked_on.insert("pullRequestUrl".to_string(), json!(pull_request.html_url));
            }
            if !self.triggered_by_login.is_empty() {
                asked_on.insert(
                    "triggeredByLogin".to_string(),
                    json!(self.triggered_by_login),
                );
            }
            context.insert("codeHostPullRequest".to_string(), Value::Object(asked_on));
        }
        context
    }

    /// The task's title: `GitLab !12: Fix the race`, white space run together, held to a
    /// task's title's length.
    fn title(&self) -> String {
        let title = match self.conversation_title.as_deref() {
            Some(_) => format!("{} {}", self.host_label, self.conversation()),
            None => format!(
                "{} {} ({})",
                self.host_label,
                self.conversation(),
                self.command_type.as_str()
            ),
        };
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.chars().count() <= MAX_TITLE_LENGTH {
            return title;
        }
        let kept: String = title.chars().take(MAX_TITLE_LENGTH - 1).collect();
        format!("{}\u{2026}", kept.trim_end())
    }
}

/// The conversation of a run, in its `taskContext`: the command's, or - for a run on a pull
/// request no command started - the pull request's. `$1`: the project; `$2`: the repository;
/// `$3`: the number; `$4`: whether it is a pull request's.
const OF_CONVERSATION_SQL: &str = r#""projectId" = $1
   AND "codeRepositoryId" = $2
   AND "runType" = 'CodeFix'
   AND "deletedAt" IS NULL
   AND (
     ("taskContext" #>> '{codeHostCommand,codeRepositoryId}' = $2::text
       AND CASE WHEN $4 THEN "taskContext" #>> '{codeHostCommand,pullRequestNumber}'
                ELSE "taskContext" #>> '{codeHostCommand,issueNumber}' END = $3)
     OR ($4 AND ("taskContext" -> 'codeHostCommand') IS NULL
       AND "taskContext" #>> '{codeHostPullRequest,codeRepositoryId}' = $2::text
       AND "taskContext" #>> '{codeHostPullRequest,pullRequestNumber}' = $3)
   )"#;

/// Queues the run of a command (`enqueueCommandRun`): refused while one for the same command
/// of the same conversation is live. The revision of a pull request that AI rules had opened goes
/// on with their LLM provider and their notes.
pub async fn enqueue(pool: &PgPool, run: &NewCodeHostRun) -> Result<Enqueued, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "code-host-command:{}:{}{}",
            run.repository_id,
            if run.is_on_pull_request() { "!" } else { "#" },
            run.number
        ))
        .execute(&mut *transaction)
        .await?;
    let is_live: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (
             SELECT 1 FROM "AIRun"
             WHERE {OF_CONVERSATION_SQL}
               AND "status" NOT IN ({TERMINAL_STATUSES_SQL})
               AND "taskContext" #>> '{{codeHostCommand,commandType}}' = $5
           )"#
    )))
    .bind(run.project_id)
    .bind(run.repository_id)
    .bind(run.number.to_string())
    .bind(run.is_on_pull_request())
    .bind(run.command_type.as_str())
    .fetch_one(&mut *transaction)
    .await?;
    if is_live {
        return Ok(Enqueued::Refused(ALREADY_WORKING_MESSAGE.to_string()));
    }
    let rules = if run.is_on_pull_request() && run.command_type == GitHubCommandType::Revise {
        let (project, repository) = (run.project_id, run.repository_id);
        StartedByRules::of_pull_request(&mut transaction, project, repository, run.number).await?
    } else {
        StartedByRules::default()
    };
    let mut context = run.context();
    name_rules(&mut context, &rules.rule_ids);
    let task_number = next_task_number(pool, run.project_id).await;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType",
             "status", "codeRepositoryId", "title", "taskContext", "taskNumber", "llmProviderId",
             "createdAt", "updatedAt", "createdByActorType")
           VALUES ($1, 1, $2, 'CodeFix', 'CodeRequest', 'Queued', $3, $4, $5, $6, $7, now(), now(),
                   'System')"#,
    )
    .bind(id)
    .bind(run.project_id)
    .bind(run.repository_id)
    .bind(run.title())
    .bind(Value::Object(context))
    .bind(task_number)
    .bind(rules.llm_provider_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Enqueued::Run(id))
}

/// Keeps OneUptime's acknowledgement on its run (`recordAcknowledgementComment`), so the
/// outcome edits that comment instead of writing another.
pub async fn record_acknowledgement(
    pool: &PgPool,
    run_id: Uuid,
    comment_id: i64,
) -> Result<(), sqlx::Error> {
    merge_into_command(
        pool,
        run_id,
        json!({ "acknowledgementCommentId": comment_id }),
    )
    .await
}

/// Writes `fields` into the run's `taskContext.codeHostCommand`, keeping everything else in it
/// and beside it.
pub(crate) async fn merge_into_command(
    pool: &PgPool,
    run_id: Uuid,
    fields: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AIRun"
           SET "taskContext" = jsonb_set("taskContext", '{codeHostCommand}',
                                         ("taskContext" -> 'codeHostCommand') || $2::jsonb),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND jsonb_typeof("taskContext" -> 'codeHostCommand') = 'object'"#,
    )
    .bind(run_id)
    .bind(fields)
    .execute(pool)
    .await?;
    Ok(())
}

/// A run still at work on a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRun {
    /// The run.
    pub id: Uuid,
    /// Its status: `Queued` or `Running`.
    pub status: String,
    /// What was asked, when a command started it.
    pub command_type: Option<String>,
}

impl LiveRun {
    /// What it is doing, in a line (`describeLiveRun`); `term` is the host's word for a pull
    /// request.
    pub fn describe(&self, term: &str) -> String {
        let action = match self.command_type.as_deref() {
            Some("Review") => format!("Reviewing this {term}"),
            Some("Revise") => format!("Revising this {term}"),
            Some("Implement") => "Working on this issue".to_string(),
            _ => "Working on this thread".to_string(),
        };
        let status = match self.status.as_str() {
            "Queued" => "queued".to_string(),
            "Running" => "in progress".to_string(),
            other => other.to_lowercase(),
        };
        format!("{action} ({status})")
    }
}

/// Every run still at work on a conversation (`findNonTerminalRunsForConversation`).
pub async fn live_runs(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Uuid,
    surface: GitHubCommandSurface,
    number: i64,
) -> Result<Vec<LiveRun>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "status",
                  "taskContext" #>> '{{codeHostCommand,commandType}}' AS "commandType"
           FROM "AIRun"
           WHERE {OF_CONVERSATION_SQL} AND "status" NOT IN ({TERMINAL_STATUSES_SQL})
           ORDER BY "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .bind(repository_id)
    .bind(number.to_string())
    .bind(surface == GitHubCommandSurface::PullRequest)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(LiveRun {
                id: row.try_get("_id")?,
                status: row.try_get("status")?,
                command_type: row.try_get("commandType")?,
            })
        })
        .collect()
}

/// Cancels every live run of a conversation (`cancelRunsForConversation`): how many it did.
/// Each only from the status it was read in, so one that ended in the meantime is not counted.
pub async fn cancel_runs(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Uuid,
    surface: GitHubCommandSurface,
    number: i64,
    host_label: &str,
) -> Result<usize, sqlx::Error> {
    let now: DateTime<Utc> = Utc::now();
    let mut cancelled = 0;
    for run in live_runs(pool, project_id, repository_id, surface, number).await? {
        let ended = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Cancelled', "completedAt" = $3, "errorMessage" = $4,
                   "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run.id)
        .bind(&run.status)
        .bind(now)
        .bind(format!("Cancelled from {host_label}."))
        .execute(pool)
        .await?;
        cancelled += usize::try_from(ended.rows_affected()).unwrap_or_default();
    }
    Ok(cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull_request(is_from_fork: bool, head: &str) -> CodeHostPullRequestDetails {
        CodeHostPullRequestDetails {
            number: 12,
            title: "Fix the race".to_string(),
            is_open: true,
            is_merged: false,
            is_draft: false,
            html_url: "https://gitlab.test/acme/web/-/merge_requests/12".to_string(),
            author_login: "octo".to_string(),
            author_id: "4".to_string(),
            head_sha: "0a1b2c3d".to_string(),
            head_ref_name: head.to_string(),
            base_ref_name: "main".to_string(),
            is_from_fork,
            ..CodeHostPullRequestDetails::default()
        }
    }

    fn revision() -> NewCodeHostRun {
        NewCodeHostRun {
            project_id: Uuid::nil(),
            repository_id: Uuid::nil(),
            provider: CodeRepositoryType::GitLab,
            host_label: "GitLab",
            organization_name: "acme".to_string(),
            repository_name: "web".to_string(),
            command_type: GitHubCommandType::Revise,
            instruction: "revise this: back off".to_string(),
            surface: GitHubCommandSurface::PullRequest,
            number: 12,
            conversation_url: Some("https://gitlab.test/acme/web/-/merge_requests/12".to_string()),
            conversation_title: Some("Fix the race".to_string()),
            pull_request: Some(pull_request(false, "fix-race")),
            trigger_comment_id: Some(77),
            triggered_by_login: "octo".to_string(),
            webhook_delivery_id: None,
        }
    }

    #[test]
    fn a_command_is_a_request_in_code_with_its_conversation_linked() {
        let run = revision();
        assert_eq!(
            run.request(),
            json!({
                "message": "Revise GitLab merge request !12: Fix the race.\n\nRequested changes:\nrevise this: back off",
                "context": [{
                    "type": "Link",
                    "label": "GitLab merge request !12",
                    "url": "https://gitlab.test/acme/web/-/merge_requests/12",
                }],
                "baseBranch": "fix-race",
            })
        );
        assert_eq!(run.title(), "GitLab !12: Fix the race");
        let context = run.context();
        assert_eq!(context["codeHostCommand"]["pullRequestNumber"], json!(12));
        assert_eq!(
            context["codeHostCommand"]["pullRequestHeadRefName"],
            json!("fix-race")
        );
        assert_eq!(
            context["codeHostPullRequest"]["pullRequestNumber"],
            json!(12)
        );

        let mut review = revision();
        review.command_type = GitHubCommandType::Review;
        review.instruction = String::new();
        review.pull_request = Some(pull_request(true, "fix-race"));
        assert_eq!(
            review.request()["message"],
            json!("Review GitLab merge request !12: Fix the race without modifying repository branches.")
        );
        assert!(review.request().get("baseBranch").is_none());
        assert!(review.context()["codeHostCommand"]
            .get("pullRequestHeadRefName")
            .is_none());

        let issue = NewCodeHostRun {
            provider: CodeRepositoryType::Forgejo,
            host_label: "Gitea",
            command_type: GitHubCommandType::Implement,
            surface: GitHubCommandSurface::Issue,
            number: 3,
            conversation_url: None,
            conversation_title: None,
            pull_request: None,
            ..revision()
        };
        assert_eq!(
            issue.request()["message"],
            json!("Implement Gitea issue #3.\n\nRequested changes:\nrevise this: back off")
        );
        assert_eq!(issue.request()["context"], json!([]));
        assert_eq!(issue.title(), "Gitea #3 (Implement)");
        assert!(issue.context().get("codeHostPullRequest").is_none());
        // Every later step reads it as a request typed in Code.
        let context = Value::Object(issue.context());
        assert!(crate::code_task::reads_as_request(&context));
    }

    #[test]
    fn a_title_is_held_to_a_tasks_length() {
        let mut run = revision();
        run.conversation_title = Some("x ".repeat(200));
        let title = run.title();
        assert_eq!(title.chars().count(), MAX_TITLE_LENGTH);
        assert!(title.ends_with('\u{2026}'));
    }

    #[test]
    fn a_live_run_is_described_with_the_hosts_word_for_a_pull_request() {
        let run = |status: &str, command_type: Option<&str>| LiveRun {
            id: Uuid::nil(),
            status: status.to_string(),
            command_type: command_type.map(str::to_string),
        };
        assert_eq!(
            run("Queued", Some("Review")).describe("merge request"),
            "Reviewing this merge request (queued)"
        );
        assert_eq!(
            run("Running", None).describe("merge request"),
            "Working on this thread (in progress)"
        );
    }
}
