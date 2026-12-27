//! The chat message that follows an on-call run (Node's `OnCallPolicyRunMessage`): what the run
//! came to is read and put into words here, and [`WorkspaceMessaging::draw_on_call_run`] posts it
//! and edits it wherever it belongs. A run is deleted with its record, its message is not: what
//! that says then is read before (`last_words`).

mod last_words;
mod reading;
mod run;
mod words;

use crate::on_their_way;
use crate::pg::pg_err;
use crate::state::DomainError;
use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{
    OnCallRunEnding, OnCallRunMessage, OnCallRunReader, WorkspaceMessaging, WorkspaceRecord,
};
use ou_model_hooks::DashboardUrl;
use parking_lot::Mutex;
use reading::read_run;
use run::OnCallRun;
use sqlx::PgPool;
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

pub(crate) use last_words::{read_last_words, say_last_words, LastWords};

/// What draws the messages of runs.
#[derive(Clone, Default)]
pub struct RunMessageConfig {
    /// The chats of the project; none: nothing is drawn.
    pub messaging: Option<Arc<dyn WorkspaceMessaging>>,
    /// Where the Dashboard is, for the links a message holds.
    pub dashboard_url: DashboardUrl,
}

impl std::fmt::Debug for RunMessageConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunMessageConfig")
            .field("has_messaging", &self.messaging.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .finish()
    }
}

impl OnCallRun {
    /// What its message says, of `record`, or once that is deleted. A run that is over is told as
    /// `told_as` says.
    fn message(
        mut self,
        record: Option<WorkspaceRecord>,
        told_as: Option<&OnCallRunEnding>,
    ) -> OnCallRunMessage {
        let ending = self.keep_ending(told_as);
        OnCallRunMessage {
            record,
            markdown: self.markdown(false),
            text: self.plain_text(false),
            markdown_where_paged: self.markdown(true),
            text_where_paged: self.plain_text(true),
            alarms: self.alarms(),
            ending,
        }
    }
}

/// Reads one run for its message.
struct RunReader<'a> {
    pool: &'a PgPool,
    dashboard_url: &'a DashboardUrl,
    run_id: Uuid,
}

#[async_trait]
impl OnCallRunReader for RunReader<'_> {
    async fn read_run(
        &self,
        told_as: Option<&OnCallRunEnding>,
    ) -> Result<Option<OnCallRunMessage>, String> {
        let reading = read_run(self.pool, self.run_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(reading.and_then(|(rows, record)| {
            let run = rows.to_run(self.run_id, self.dashboard_url)?;
            run.has_started.then(|| run.message(Some(record), told_as))
        }))
    }
}

/// Brings the message of the run `run_id` up to date wherever it is, and posts it where it
/// belongs and is not yet.
pub async fn refresh_on_call_policy_run_message_now(
    pool: &PgPool,
    run_id: Uuid,
    config: &RunMessageConfig,
) -> Result<(), DomainError> {
    let Some(messaging) = &config.messaging else {
        return Ok(());
    };
    let project_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;
    let Some(project_id) = project_id else {
        return Ok(());
    };
    let reader = RunReader {
        pool,
        dashboard_url: &config.dashboard_url,
        run_id,
    };
    messaging
        .draw_on_call_run(&project_id.to_string(), &run_id.to_string(), &reader)
        .await
        .map_err(DomainError::Internal)
}

/// The runs that page about a record: `record_type` is its table's name.
pub async fn runs_of_record(
    pool: &PgPool,
    record_type: &str,
    record_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    let runs = match record_type {
        "Incident" => {
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1 AND "deletedAt" IS NULL"#
        }
        "Alert" => {
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByAlertId" = $1 AND "deletedAt" IS NULL"#
        }
        "IncidentEpisode" => {
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentEpisodeId" = $1 AND "deletedAt" IS NULL"#
        }
        "AlertEpisode" => {
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByAlertEpisodeId" = $1 AND "deletedAt" IS NULL"#
        }
        _ => return Ok(Vec::new()),
    };
    sqlx::query_scalar(runs)
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("on_call_run_message"))
}

/// The runs whose message is being drawn again now, each with how it is to be drawn once more
/// after that, when it was asked for meanwhile.
static BEING_DRAWN: LazyLock<Mutex<HashMap<Uuid, Option<RunMessageRefresher>>>> =
    LazyLock::new(Mutex::default);

/// Draws the messages of runs again behind whoever moved them on (`OnCallPolicyRunMessage.refresh`):
/// it returns at once and never waits on a workspace, and what is asked of one run while it is
/// being drawn joins into one more pass.
#[derive(Debug, Clone)]
pub struct RunMessageRefresher {
    pool: PgPool,
    config: RunMessageConfig,
}

impl RunMessageRefresher {
    /// A refresher that reads runs from `pool` and draws them as `config` says.
    pub fn new(pool: PgPool, config: RunMessageConfig) -> Self {
        Self { pool, config }
    }

    /// Asks for the message of the run `run_id` to be drawn again. Outside a Tokio runtime
    /// nothing is drawn.
    pub fn refresh(&self, run_id: Uuid) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        match BEING_DRAWN.lock().entry(run_id) {
            Entry::Occupied(mut once_more) => {
                once_more.insert(Some(self.clone()));
                return;
            }
            Entry::Vacant(first) => {
                first.insert(None);
            }
        }
        let first = self.clone();
        on_their_way::after_pages(async move {
            let mut next = Some(first);
            while let Some(Self { pool, config }) = next {
                if let Err(error) =
                    refresh_on_call_policy_run_message_now(&pool, run_id, &config).await
                {
                    tracing::warn!(
                        %run_id,
                        %error,
                        "the chat message of an on-call run could not be brought up to date: a job does it"
                    );
                    if let Some(messaging) = &config.messaging {
                        messaging.draw_on_call_run_later(&run_id.to_string()).await;
                    }
                }
                let mut being_drawn = BEING_DRAWN.lock();
                next = being_drawn.get_mut(&run_id).and_then(Option::take);
                if next.is_none() {
                    being_drawn.remove(&run_id);
                }
            }
        });
    }
}

/// Draws the message of a run again behind the job that moved it on.
pub(super) fn refresh_in_background(pool: &PgPool, config: &RunMessageConfig, run_id: Uuid) {
    RunMessageRefresher::new(pool.clone(), config.clone()).refresh(run_id);
}

#[cfg(test)]
mod tests;
