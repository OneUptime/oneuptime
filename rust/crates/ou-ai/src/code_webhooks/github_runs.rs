//! The runs a GitHub command starts (Node's `GitHubAgentTaskTrigger`): a command that has
//! already been verified - a signed webhook, a repository of the project, someone who can
//! write to it - becomes a queued code fix a Runner takes by its recipe.
//!
//! At most one live run per piece of work: the repository, the issue or pull request, and the
//! recipe. That is the granularity a person expects - asking for a review while a revision
//! runs is two requests, asking for the same review twice is one - and it is decided with the
//! row's insert, under a lock of the conversation's, so two commands at once start one run.
//!
//! Node also asked the project's daily limit of fix tasks here; that limit is set for
//! incidents' and alerts' fixes only, so a command, which is of neither, has none
//! (`FixRunBudget`'s lane "other").

use chrono::Utc;
use ou_code_host::github::app::replies::GitHubCommentKind;
use ou_code_host::github::command::{GitHubCommandSurface, GitHubCommandType};
use ou_code_host::task_type::CodeFixTaskType;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_fix::rule_notes::{name_rules, StartedByRules};
use crate::code_fix::task_number::next_task_number;

/// What a command on a conversation OneUptime still works on is answered.
pub const ALREADY_WORKING_MESSAGE: &str =
    "I am already working on this \u{2014} I will comment here when I am done.";

/// What a revision of a pull request whose branch cannot be pushed to is answered.
pub const NO_BRANCH_TO_REVISE_MESSAGE: &str = "I cannot revise this pull request because its branch is not in this repository \u{2014} it may come from a fork.";

/// The statuses a run ends in (`AIRunStatusHelper.terminalStatuses`), as SQL.
const TERMINAL_STATUSES_SQL: &str = "'Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale'";

/// The recipes a GitHub command starts (`getGitHubTaskTypes`), as SQL.
const GITHUB_TASK_TYPES_SQL: &str =
    "'GitHubIssueFix', 'GitHubPullRequestRevision', 'GitHubPullRequestReview'";

/// The recipe that carries out `command` (`getTaskTypeForCommand`): none for a command that
/// only needs a reply, or that the server carries out itself.
pub fn task_type_for_command(command: GitHubCommandType) -> Option<CodeFixTaskType> {
    match command {
        GitHubCommandType::Implement => Some(CodeFixTaskType::GitHubIssueFix),
        GitHubCommandType::Revise => Some(CodeFixTaskType::GitHubPullRequestRevision),
        GitHubCommandType::Review => Some(CodeFixTaskType::GitHubPullRequestReview),
        GitHubCommandType::ProductionReview
        | GitHubCommandType::Help
        | GitHubCommandType::Status
        | GitHubCommandType::Cancel => None,
    }
}

/// What a run started from GitHub is told of its conversation (`GitHubTaskContext`), as the
/// webhook read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewGitHubRun {
    /// The project the repository belongs to.
    pub project_id: Uuid,
    /// The repository's row.
    pub repository_id: Uuid,
    /// The installation of the App the repository is reached through.
    pub installation_id: String,
    /// The account the repository is in, as GitHub names it.
    pub organization_name: String,
    /// The repository's name, as GitHub names it.
    pub repository_name: String,
    /// What was asked.
    pub command_type: GitHubCommandType,
    /// What the person wrote after the mention. Untrusted.
    pub instruction: String,
    /// Where it was asked.
    pub surface: GitHubCommandSurface,
    /// The issue's or pull request's number.
    pub number: i64,
    /// The pull request's branch, captured when it was asked, so a force-push before a Runner
    /// takes the run cannot turn it to another branch. None for a fork's, which is not in
    /// this repository: a review of one works from the base branch and the diff.
    pub pull_request_head_ref_name: Option<String>,
    /// Whether the pull request's branch is in another repository.
    pub is_pull_request_from_fork: bool,
    /// The comment that asked, and its kind, so the App reacts on it.
    pub trigger_comment: Option<(i64, GitHubCommentKind)>,
    /// Who asked. Attribution, never authority.
    pub triggered_by_login: String,
    /// The webhook delivery that started the run.
    pub webhook_delivery_id: Option<String>,
}

impl NewGitHubRun {
    /// The run's `taskContext.github`: what the worker, the answer in the thread and the run's
    /// page read (a wire contract with the worker).
    fn context(&self) -> Value {
        let on_pull_request = self.surface == GitHubCommandSurface::PullRequest;
        let mut github = Map::from_iter([
            (
                "codeRepositoryId".to_string(),
                json!(self.repository_id.to_string()),
            ),
            ("installationId".to_string(), json!(self.installation_id)),
            (
                "organizationName".to_string(),
                json!(self.organization_name),
            ),
            ("repositoryName".to_string(), json!(self.repository_name)),
            ("commandType".to_string(), json!(self.command_type.as_str())),
            ("instruction".to_string(), json!(self.instruction)),
            (
                if on_pull_request {
                    "pullRequestNumber"
                } else {
                    "issueNumber"
                }
                .to_string(),
                json!(self.number),
            ),
            (
                "triggeredByLogin".to_string(),
                json!(self.triggered_by_login),
            ),
        ]);
        if on_pull_request {
            github.insert(
                "isPullRequestFromFork".to_string(),
                json!(self.is_pull_request_from_fork),
            );
        }
        if let Some(branch) = self.pull_request_head_ref_name.as_deref() {
            github.insert("pullRequestHeadRefName".to_string(), json!(branch));
        }
        if let Some((comment_id, kind)) = self.trigger_comment {
            github.insert("triggerCommentId".to_string(), json!(comment_id));
            github.insert("triggerCommentKind".to_string(), json!(kind.as_str()));
        }
        if let Some(delivery_id) = self.webhook_delivery_id.as_deref() {
            github.insert("webhookDeliveryId".to_string(), json!(delivery_id));
        }
        Value::Object(github)
    }

    /// Why the recipe could not carry the run out (`assertTaskTypeMatchesContext`): a run that
    /// was accepted, told the person "on it", and could never have succeeded, caught where
    /// the message can still be honest about it.
    fn refusal(&self, task_type: CodeFixTaskType) -> Option<&'static str> {
        match (task_type, self.surface) {
            (CodeFixTaskType::GitHubIssueFix, GitHubCommandSurface::PullRequest) => {
                Some("A GitHub issue task needs an issue to work on.")
            }
            (CodeFixTaskType::GitHubIssueFix, GitHubCommandSurface::Issue) => None,
            (_, GitHubCommandSurface::Issue) => {
                Some("A GitHub pull request task needs a pull request to work on.")
            }
            (CodeFixTaskType::GitHubPullRequestRevision, GitHubCommandSurface::PullRequest)
                if self.pull_request_head_ref_name.is_none() =>
            {
                Some(NO_BRANCH_TO_REVISE_MESSAGE)
            }
            _ => None,
        }
    }
}

/// What became of a command that asks for a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Enqueued {
    /// The run, queued.
    Run(Uuid),
    /// None was started, for this reason, said in the thread.
    Refused(String),
}

/// Queues the run of `run`'s command (`enqueueGitHubCodeFixRun`): refused while one for the
/// same conversation and recipe is live, and when the recipe could not carry it out. The revision
/// of a pull request that AI rules had opened goes on with their LLM provider and their notes.
pub async fn enqueue(
    pool: &PgPool,
    run: &NewGitHubRun,
    task_type: CodeFixTaskType,
) -> Result<Enqueued, sqlx::Error> {
    if let Some(reason) = run.refusal(task_type) {
        return Ok(Enqueued::Refused(reason.to_string()));
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "github-command:{}:{}",
            run.repository_id, run.number
        ))
        .execute(&mut *transaction)
        .await?;
    let is_live: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (
             SELECT 1 FROM "AIRun"
             WHERE "projectId" = $1
               AND "runType" = 'CodeFix'
               AND "codeFixTaskType" = $2
               AND "status" NOT IN ({TERMINAL_STATUSES_SQL})
               AND "deletedAt" IS NULL
               AND "taskContext" #>> '{{github,codeRepositoryId}}' = $3
               AND COALESCE("taskContext" #>> '{{github,pullRequestNumber}}',
                            "taskContext" #>> '{{github,issueNumber}}') = $4
           )"#
    )))
    .bind(run.project_id)
    .bind(task_type.as_str())
    .bind(run.repository_id.to_string())
    .bind(run.number.to_string())
    .fetch_one(&mut *transaction)
    .await?;
    if is_live {
        return Ok(Enqueued::Refused(ALREADY_WORKING_MESSAGE.to_string()));
    }
    let rules = match task_type {
        CodeFixTaskType::GitHubPullRequestRevision => {
            let (project, repository) = (run.project_id, run.repository_id);
            StartedByRules::of_pull_request(&mut transaction, project, repository, run.number)
                .await?
        }
        _ => StartedByRules::default(),
    };
    let mut context = Map::from_iter([("github".to_string(), run.context())]);
    name_rules(&mut context, &rules.rule_ids);
    // A task of the project's, numbered as every one is.
    let task_number = next_task_number(pool, run.project_id).await;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType",
             "status", "codeRepositoryId", "taskContext", "taskNumber", "llmProviderId",
             "createdAt", "updatedAt", "createdByActorType")
           VALUES ($1, 1, $2, 'CodeFix', $3, 'Queued', $4, $5, $6, $7, now(), now(), 'System')"#,
    )
    .bind(id)
    .bind(run.project_id)
    .bind(task_type.as_str())
    .bind(run.repository_id)
    .bind(Value::Object(context))
    .bind(task_number)
    .bind(rules.llm_provider_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Enqueued::Run(id))
}

/// Keeps the App's acknowledgement on its run (`recordAcknowledgementComment`), so the outcome
/// edits that comment instead of posting another. Merged in one statement, so nothing another
/// writer kept in the context is lost.
pub async fn record_acknowledgement(
    pool: &PgPool,
    run_id: Uuid,
    comment_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AIRun"
           SET "taskContext" = jsonb_set("taskContext", '{github,acknowledgementCommentId}',
                                         to_jsonb($2::bigint)),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND jsonb_typeof("taskContext" -> 'github') = 'object'"#,
    )
    .bind(run_id)
    .bind(comment_id)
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
    /// What was asked (`GitHubCommandType`).
    pub command_type: Option<String>,
}

impl LiveRun {
    /// What it is doing, in a line (`describeLiveRun`): someone reading a pull request wants
    /// "Revising this pull request", not a run's id and a word of ours.
    pub fn describe(&self) -> String {
        let what = match self.command_type.as_deref() {
            Some("Review") => "Reviewing this pull request",
            Some("Revise") => "Revising this pull request",
            Some("Implement") => "Working on this issue",
            _ => "Working",
        };
        if self.status == "Queued" {
            format!("{what} \u{2014} queued, waiting for an agent")
        } else {
            format!("{what} \u{2014} in progress")
        }
    }
}

/// Every run still at work on a conversation, whatever its recipe
/// (`findNonTerminalRunsForConversation`).
pub async fn live_runs(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Uuid,
    number: i64,
) -> Result<Vec<LiveRun>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "status", "taskContext" #>> '{{github,commandType}}' AS "commandType"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'CodeFix'
             AND "codeFixTaskType" IN ({GITHUB_TASK_TYPES_SQL})
             AND "status" NOT IN ({TERMINAL_STATUSES_SQL})
             AND "deletedAt" IS NULL
             AND "taskContext" #>> '{{github,codeRepositoryId}}' = $2
             AND COALESCE("taskContext" #>> '{{github,pullRequestNumber}}',
                          "taskContext" #>> '{{github,issueNumber}}') = $3
           ORDER BY "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .bind(repository_id.to_string())
    .bind(number.to_string())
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
/// "Cancel" means "stop whatever you are doing here", not one recipe. A run a worker holds is
/// cancelled too: the worker cannot be reached while it works, but what it reports later finds
/// the run over, and changes nothing. Each only from the status it was read in, so a run that
/// ended in the meantime is not counted.
pub async fn cancel_runs(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Uuid,
    number: i64,
) -> Result<usize, sqlx::Error> {
    let mut cancelled = 0;
    for run in live_runs(pool, project_id, repository_id, number).await? {
        let ended = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Cancelled',
                   "completedAt" = $3,
                   "errorMessage" = 'Cancelled from GitHub.',
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run.id)
        .bind(&run.status)
        .bind(Utc::now())
        .execute(pool)
        .await?;
        cancelled += usize::try_from(ended.rows_affected()).unwrap_or_default();
    }
    Ok(cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(command_type: GitHubCommandType, surface: GitHubCommandSurface) -> NewGitHubRun {
        NewGitHubRun {
            project_id: Uuid::nil(),
            repository_id: Uuid::nil(),
            installation_id: "4242".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "web".to_string(),
            command_type,
            instruction: "revise this".to_string(),
            surface,
            number: 7,
            pull_request_head_ref_name: Some("fix-race".to_string()),
            is_pull_request_from_fork: false,
            trigger_comment: Some((55, GitHubCommentKind::ReviewComment)),
            triggered_by_login: "octo".to_string(),
            webhook_delivery_id: Some("d-1".to_string()),
        }
    }

    #[test]
    fn a_run_is_told_its_conversation_as_node_stored_it() {
        let on_pull_request = asked(GitHubCommandType::Revise, GitHubCommandSurface::PullRequest);
        assert_eq!(
            on_pull_request.context(),
            json!({
                "codeRepositoryId": Uuid::nil().to_string(),
                "installationId": "4242",
                "organizationName": "acme",
                "repositoryName": "web",
                "commandType": "Revise",
                "instruction": "revise this",
                "pullRequestNumber": 7,
                "pullRequestHeadRefName": "fix-race",
                "isPullRequestFromFork": false,
                "triggerCommentId": 55,
                "triggerCommentKind": "ReviewComment",
                "triggeredByLogin": "octo",
                "webhookDeliveryId": "d-1",
            })
        );
        let mut on_issue = asked(GitHubCommandType::Implement, GitHubCommandSurface::Issue);
        on_issue.pull_request_head_ref_name = None;
        on_issue.trigger_comment = None;
        on_issue.webhook_delivery_id = None;
        let context = on_issue.context();
        assert_eq!(context["issueNumber"], json!(7));
        for absent in [
            "pullRequestNumber",
            "pullRequestHeadRefName",
            "isPullRequestFromFork",
            "triggerCommentId",
            "triggerCommentKind",
            "webhookDeliveryId",
        ] {
            assert!(context.get(absent).is_none(), "{absent}");
        }
        // The reader of every later step takes it.
        assert!(
            crate::code_fix::github_review::GitHubTaskContext::read(Some(
                &json!({ "github": context })
            ))
            .is_some()
        );
    }

    #[test]
    fn a_run_its_recipe_could_not_carry_out_is_refused_where_it_was_asked() {
        use CodeFixTaskType::{GitHubIssueFix, GitHubPullRequestReview, GitHubPullRequestRevision};
        let on_issue = asked(GitHubCommandType::Implement, GitHubCommandSurface::Issue);
        let mut on_pull_request =
            asked(GitHubCommandType::Revise, GitHubCommandSurface::PullRequest);
        assert_eq!(on_issue.refusal(GitHubIssueFix), None);
        assert_eq!(
            on_pull_request.refusal(GitHubIssueFix),
            Some("A GitHub issue task needs an issue to work on.")
        );
        assert_eq!(
            on_issue.refusal(GitHubPullRequestReview),
            Some("A GitHub pull request task needs a pull request to work on.")
        );
        assert_eq!(on_pull_request.refusal(GitHubPullRequestRevision), None);
        on_pull_request.pull_request_head_ref_name = None;
        assert_eq!(
            on_pull_request.refusal(GitHubPullRequestRevision),
            Some(NO_BRANCH_TO_REVISE_MESSAGE)
        );
        // A review of a fork works from the base branch and the diff.
        assert_eq!(on_pull_request.refusal(GitHubPullRequestReview), None);
    }

    #[test]
    fn only_the_commands_an_agent_carries_out_have_a_recipe() {
        assert_eq!(
            task_type_for_command(GitHubCommandType::Implement),
            Some(CodeFixTaskType::GitHubIssueFix)
        );
        assert_eq!(
            task_type_for_command(GitHubCommandType::Revise),
            Some(CodeFixTaskType::GitHubPullRequestRevision)
        );
        assert_eq!(
            task_type_for_command(GitHubCommandType::Review),
            Some(CodeFixTaskType::GitHubPullRequestReview)
        );
        for command in [
            GitHubCommandType::ProductionReview,
            GitHubCommandType::Help,
            GitHubCommandType::Status,
            GitHubCommandType::Cancel,
        ] {
            assert_eq!(task_type_for_command(command), None);
        }
        let recipes: Vec<String> = CodeFixTaskType::github_task_types()
            .iter()
            .map(|task_type| format!("'{}'", task_type.as_str()))
            .collect();
        assert_eq!(GITHUB_TASK_TYPES_SQL, recipes.join(", "));
    }

    #[test]
    fn a_live_run_is_described_in_the_readers_words() {
        let run = |status: &str, command_type: Option<&str>| LiveRun {
            id: Uuid::nil(),
            status: status.to_string(),
            command_type: command_type.map(str::to_string),
        };
        assert_eq!(
            run("Queued", Some("Review")).describe(),
            "Reviewing this pull request \u{2014} queued, waiting for an agent"
        );
        assert_eq!(
            run("Running", Some("Revise")).describe(),
            "Revising this pull request \u{2014} in progress"
        );
        assert_eq!(
            run("Running", Some("Implement")).describe(),
            "Working on this issue \u{2014} in progress"
        );
        assert_eq!(
            run("Running", None).describe(),
            "Working \u{2014} in progress"
        );
    }
}
