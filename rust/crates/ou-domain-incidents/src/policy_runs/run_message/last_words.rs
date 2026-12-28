//! What the chat message of an on-call run says once the record it pages about is deleted. The
//! database deletes the run with its record, so nobody is paged any more, and what the message says
//! of it is read before.

use super::reading::read_run;
use crate::on_their_way;
use crate::pg::pg_err;
use crate::policy_runs::execute_pending::PendingRecordKind;
use crate::state::DomainError;
use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{
    OnCallRunEnding, OnCallRunMessage, OnCallRunReader, WorkspaceMessaging,
};
use ou_model_hooks::DashboardUrl;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The last thing the message of a run says.
#[derive(Debug)]
pub(crate) struct LastWords {
    project_id: Uuid,
    record_id: Uuid,
    run_id: Uuid,
    message: OnCallRunMessage,
}

#[async_trait]
impl OnCallRunReader for LastWords {
    /// A message that told already how its run ended stays as it is.
    async fn read_run(
        &self,
        told_as: Option<&OnCallRunEnding>,
    ) -> Result<Option<OnCallRunMessage>, String> {
        Ok(told_as.is_none().then(|| self.message.clone()))
    }
}

/// What the messages of the runs that go on about the records `record_ids` of `kind` say once these
/// are deleted.
pub(crate) async fn read_last_words(
    pool: &PgPool,
    dashboard_url: &DashboardUrl,
    kind: PendingRecordKind,
    record_ids: &[Uuid],
) -> Result<Vec<LastWords>, DomainError> {
    let runs: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "projectId", "{column}", "_id" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "{column}" = ANY($1) AND "deletedAt" IS NULL
             AND "status" IN ('Waiting', 'Scheduled', 'Started', 'Executing')"#,
        column = kind.run_column()
    )))
    .bind(record_ids)
    .fetch_all(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;
    let mut last_words = Vec::with_capacity(runs.len());
    for (project_id, record_id, run_id) in runs {
        let read = read_run(pool, run_id).await?;
        let run = read.and_then(|(rows, _)| rows.into_run_of_deleted(run_id, dashboard_url));
        last_words.extend(run.map(|run| LastWords {
            project_id,
            record_id,
            run_id,
            message: run.message(None, None),
        }));
    }
    Ok(last_words)
}

/// Has the messages say the `last_words` of those of the records that are among `deleted_ids`,
/// behind whoever deleted them.
pub(crate) fn say_last_words(
    messaging: Arc<dyn WorkspaceMessaging>,
    mut last_words: Vec<LastWords>,
    deleted_ids: &[Uuid],
) {
    last_words.retain(|words| deleted_ids.contains(&words.record_id));
    if last_words.is_empty() {
        return;
    }
    on_their_way::after_pages(async move {
        for words in last_words {
            let (project_id, run_id) = (words.project_id.to_string(), words.run_id.to_string());
            let said = messaging.draw_on_call_run(&project_id, &run_id, &words);
            if let Err(error) = said.await {
                tracing::error!(
                    %project_id,
                    %run_id,
                    %error,
                    "The chat message of an on-call run could not say that its record was deleted"
                );
            }
        }
    });
}
