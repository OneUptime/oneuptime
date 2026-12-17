//! A TURN'S STEPS REACH THE PAGE AS THEY HAPPEN (Node's `CodeTaskLive`).
//!
//! Every change of a code-fix run is announced as it happens, and the open pages read what is
//! new at once: each event appended to the run - a line its worker reports, its pull request,
//! its end - and a turn someone stops.
//!
//! An announcement is a live update of the run's record, sent in the run's own room - the
//! turn's Log hears it there - and, for a reply, in its task's room too, so the conversation
//! hears every turn of its task in one place. It names the run and nothing else: who hears it
//! is who may read the run, as every live update is decided, and the page reads what changed
//! through the Code API. Pages keep a slower read of their own for the announcements they miss.
//!
//! Never fails: an announcement is a convenience, and the write it follows has happened either
//! way.

use std::collections::HashMap;
use std::sync::Arc;

use ou_db_pg::{DatabaseRequestType, RealtimeEvent, RealtimeEventEmitter};
use parking_lot::Mutex;
use sqlx::PgPool;
use uuid::Uuid;

/// The runs whose task is remembered (`MAX_REMEMBERED_RUN_TASKS`).
const MAX_REMEMBERED_RUN_TASKS: usize = 2000;

/// The table a run is kept in, whose rooms its pages listen in.
const RUN_TABLE: &str = "AIRun";

/// Which task each run is a turn of.
type RunTasks = HashMap<Uuid, Option<Uuid>>;

/// Tells the open pages of a code-fix run that it changed.
#[derive(Clone)]
pub struct CodeTaskLive {
    pool: PgPool,
    realtime: Arc<dyn RealtimeEventEmitter>,
    /// The run itself for a task's first turn (none), its task for a reply. A run's task never
    /// changes, so it is read once per run, not once per line it reports.
    run_tasks: Arc<Mutex<RunTasks>>,
}

impl std::fmt::Debug for CodeTaskLive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeTaskLive").finish_non_exhaustive()
    }
}

impl CodeTaskLive {
    /// Announces on `realtime`, the bus the Dashboard's pages hear; `pool` says which task a
    /// run is a turn of.
    pub fn new(pool: PgPool, realtime: Arc<dyn RealtimeEventEmitter>) -> Self {
        Self {
            pool,
            realtime,
            run_tasks: Arc::default(),
        }
    }

    /// Tells the open pages of the run `run_id`, and of its task, that it changed
    /// (`announce`).
    pub async fn announce(&self, project_id: Uuid, run_id: Uuid) {
        match self.task_of(run_id).await {
            Ok(task_id) => self.announce_turn(project_id, run_id, task_id).await,
            Err(error) => {
                tracing::debug!("Could not announce a change of code-fix run {run_id}: {error}");
            }
        }
    }

    /// As [`Self::announce`], for a run whose task is known: none for a task's first turn.
    pub async fn announce_turn(&self, project_id: Uuid, run_id: Uuid, task_id: Option<Uuid>) {
        let task = task_id.filter(|task_id| *task_id != run_id);
        for id in std::iter::once(run_id).chain(task) {
            self.realtime
                .emit_realtime(RealtimeEvent {
                    table_name: RUN_TABLE.to_string(),
                    event_type: DatabaseRequestType::Update.verb().to_string(),
                    record_id: id.to_string(),
                    tenant_id: Some(project_id.to_string()),
                })
                .await;
        }
    }

    /// The task the run is a turn of (`getTaskIdOf`): none for a task's first turn, or a run
    /// that is gone.
    async fn task_of(&self, run_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        if let Some(known) = self.run_tasks.lock().get(&run_id) {
            return Ok(*known);
        }
        let found: Option<Option<Uuid>> =
            sqlx::query_scalar(r#"SELECT "codeTaskId" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_optional(&self.pool)
                .await?;
        // A run read before it is written is read again next time.
        let Some(task_id) = found else {
            return Ok(None);
        };
        let mut run_tasks = self.run_tasks.lock();
        if run_tasks.len() >= MAX_REMEMBERED_RUN_TASKS {
            run_tasks.clear();
        }
        run_tasks.insert(run_id, task_id);
        Ok(task_id)
    }
}
