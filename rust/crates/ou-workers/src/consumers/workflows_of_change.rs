//! The job that was queued together with a write of a record that workflows wait for
//! (`WorkflowsOfChange`, on the follow-up queue of records): it starts them where the server that
//! made the write stopped before it had, or could not start them just then ([`WorkflowChange`]).

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use ou_db_pg::WorkflowChange;
use serde::Deserialize;
use serde_json::Value;

/// Starts the workflows that wait for a write, each once for it.
#[derive(Debug, Clone)]
pub struct WorkflowsOfChangeConsumer {
    deps: ExecutorDeps,
}

impl WorkflowsOfChangeConsumer {
    /// Creates a consumer that starts them through `deps.service`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl WorkerJobHandler for WorkflowsOfChangeConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&Value::Null);
        let change = WorkflowChange::deserialize(data).map_err(failed)?;
        let service = &self.deps.service;
        let started = service.start_workflows_of_change(&change).await;
        started.map_err(failed)
    }
}
