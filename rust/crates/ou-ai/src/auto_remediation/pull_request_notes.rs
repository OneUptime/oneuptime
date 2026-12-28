//! A pull request a Code task opened, said on the incident's or alert's feed when the task was
//! asked from a step of OneUptime AI's fix (Node's `DeclaredCodeChanges.onPullRequestOpened`):
//! "OneUptime AI opened a pull request to the Argo CD Application "shop" manifests that declare
//! deployment/checkout, so the next sync keeps the fix: [Scale checkout](https://...)".
//!
//! Called once a run's pull request is recorded for the first time, from every path that records
//! one ([`crate::code_fix::pull_request_record`]). Never fails: what goes wrong is logged.

use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::declared_code::{read_declared_code, DeclaredCodeKind};
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::declared_code_change::{
    lasting_cloud_change, lasting_git_ops_change, read_declared_code_change_task_context,
};
use super::feed::{say, FixNote};
use super::suggestion::{Suggestion, COLUMNS};
use super::{RemediationServices, DEFAULT_PRODUCT_NAME};
use crate::code_webhooks::ProductNameSource;

/// What is told when a run records a pull request it opened for the first time.
#[async_trait]
pub trait PullRequestOpened: Send + Sync {
    /// The run `run_id` of the project `project_id` opened the pull request `pull_request_url`,
    /// titled `title`.
    async fn opened(&self, project_id: &str, run_id: &str, pull_request_url: &str, title: &str);
}

/// Each of several, told in their order.
#[async_trait]
impl PullRequestOpened for Vec<Arc<dyn PullRequestOpened>> {
    async fn opened(&self, project_id: &str, run_id: &str, pull_request_url: &str, title: &str) {
        for told in self {
            told.opened(project_id, run_id, pull_request_url, title)
                .await;
        }
    }
}

/// Says a lasting change's pull request on its fix's record (`onPullRequestOpened`).
#[derive(Clone)]
pub struct FixPullRequestNotes {
    pool: PgPool,
    db: Arc<PgService>,
    messaging: Arc<dyn WorkspaceMessaging>,
    product_name: Option<Arc<dyn ProductNameSource>>,
}

impl std::fmt::Debug for FixPullRequestNotes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixPullRequestNotes")
            .finish_non_exhaustive()
    }
}

impl FixPullRequestNotes {
    /// Notes over `pool` and `db`, posting to the records' channels through `messaging`, in the
    /// name `product_name` gives the installation ("OneUptime" without one).
    pub fn new(
        pool: PgPool,
        db: Arc<PgService>,
        messaging: Arc<dyn WorkspaceMessaging>,
        product_name: Option<Arc<dyn ProductNameSource>>,
    ) -> Self {
        Self {
            pool,
            db,
            messaging,
            product_name,
        }
    }
}

#[async_trait]
impl PullRequestOpened for FixPullRequestNotes {
    async fn opened(&self, project_id: &str, run_id: &str, pull_request_url: &str, title: &str) {
        let (Ok(project_id), Ok(run_id)) = (Uuid::parse_str(project_id), Uuid::parse_str(run_id))
        else {
            return;
        };
        if let Err(error) = self.say(project_id, run_id, pull_request_url, title).await {
            tracing::error!(%run_id, %error, "could not say that a run opened a pull request");
        }
    }
}

impl FixPullRequestNotes {
    async fn say(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        pull_request_url: &str,
        title: &str,
    ) -> Result<(), sqlx::Error> {
        // A reply's pull request is its task's: the first turn holds the link.
        let run = sqlx::query(
            r#"SELECT "codeTaskId", "triggeredByAutoRemediationSuggestionId", "taskContext"
               FROM "AIRun" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(run) = run else {
            return Ok(());
        };
        let task_id: Option<Uuid> = run.try_get("codeTaskId")?;
        let task = match task_id {
            Some(task_id) => {
                sqlx::query(
                    r#"SELECT "triggeredByAutoRemediationSuggestionId", "taskContext"
                       FROM "AIRun" WHERE "_id" = $1 AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(task_id)
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await?
            }
            None => Some(run),
        };
        let Some(task) = task else {
            return Ok(());
        };
        let fix_id: Option<Uuid> = task.try_get("triggeredByAutoRemediationSuggestionId")?;
        let task_context: Option<Value> = task.try_get("taskContext")?;
        let context = read_declared_code_change_task_context(
            task_context
                .as_ref()
                .and_then(|context| context.get("declaredCodeChange")),
        );
        let (Some(fix_id), Some(context)) = (fix_id, context) else {
            return Ok(());
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COLUMNS} FROM "AutoRemediationSuggestion" s
               WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#
        )))
        .bind(fix_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(());
        };
        let fix = Suggestion::of_row(&row)?;
        let product = match &self.product_name {
            Some(source) => source.product_name().await,
            None => None,
        }
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PRODUCT_NAME.to_string());
        let declared = read_declared_code(Some(&context.managed_as_code));
        let is_git_ops = context.resource_type == "KubernetesCluster"
            || declared
                .as_ref()
                .is_some_and(|declared| declared.kind == DeclaredCodeKind::GitOps);
        // A web address only: the Runner reports it, and it is a link where it lands.
        let is_web_address =
            pull_request_url.starts_with("https://") || pull_request_url.starts_with("http://");
        let markdown = if is_git_ops {
            let target = lasting_git_ops_change(&context.command, None, None).map_or_else(
                || "the workload".to_string(),
                |change| format!("{}/{}", change.object_kind, change.object_name),
            );
            let owner = if context.managed_as_code.is_empty() {
                "GitOps".to_string()
            } else {
                context.managed_as_code.clone()
            };
            let values = [
                MarkdownArg::Text(&product),
                MarkdownArg::Text(&owner),
                MarkdownArg::Text(&target),
                MarkdownArg::Text(title),
                MarkdownArg::Text(pull_request_url),
            ];
            if is_web_address {
                FeedMarkdown::template(
                    &[
                        "",
                        " AI opened a pull request to the ",
                        " manifests that declare ",
                        ", so the next sync keeps the fix: [",
                        "](",
                        ")",
                    ],
                    &values,
                )
            } else {
                FeedMarkdown::template(
                    &[
                        "",
                        " AI opened a pull request to the ",
                        " manifests that declare ",
                        ", so the next sync keeps the fix: ",
                        "",
                    ],
                    &values[..4],
                )
            }
        } else {
            let change = lasting_cloud_change(&context.resource_type, &context.command);
            let what = format!(
                "{} code that declares {}",
                declared
                    .as_ref()
                    .map_or("code", |declared| declared.name.as_str()),
                change.map_or_else(
                    || "the resource".to_string(),
                    |change| format!("the {} {}", change.kind_name, change.resource_name)
                )
            );
            let values = [
                MarkdownArg::Text(&product),
                MarkdownArg::Text(&what),
                MarkdownArg::Text(title),
                MarkdownArg::Text(pull_request_url),
            ];
            if is_web_address {
                FeedMarkdown::template(
                    &[
                        "",
                        " AI opened a pull request to the ",
                        ", so the next apply keeps the fix: [",
                        "](",
                        ")",
                    ],
                    &values,
                )
            } else {
                FeedMarkdown::template(
                    &[
                        "",
                        " AI opened a pull request to the ",
                        ", so the next apply keeps the fix: ",
                        "",
                    ],
                    &values[..3],
                )
            }
        }
        .into_string();
        let services = RemediationServices::new(
            self.pool.clone(),
            Arc::clone(&self.db),
            Arc::clone(&self.messaging),
        );
        say(&services, &fix, FixNote::told(markdown)).await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "pull_request_notes_tests.rs"]
mod coverage_tests;
