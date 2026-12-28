//! Starting a workflow run by hand, as `trigger_workflow` starts one (Node's
//! `handleTriggerWorkflow`, which called `WorkflowRunAccess.assertMayRunWorkflow`,
//! `resolveRunRecordValues` and `QueueWorkflow.addWorkflowToQueue` as its caller).
//!
//! The app hands the MCP server the workflow service's own way of starting one
//! (`ou_workflow::start_run_by_hand`), so a run an AI agent starts is held to what Run
//! Workflow is held to: the permission to run workflows, the workflow's project, what it runs
//! as, its labels and owned scope, and the record a record trigger is named by, looked up as
//! the caller. The dashboard's route takes a person signed in; the tool starts one as its
//! caller, an API key too, as Node's did.

use async_trait::async_trait;
use ou_db_pg::InteractionProps;
use serde_json::Value;
use std::fmt;
use uuid::Uuid;

/// What a run is started with (`trigger_workflow`'s arguments).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowRunAsk {
    /// The workflow.
    pub workflow_id: Uuid,
    /// What its trigger runs with.
    pub data: Value,
    /// Whether the steps that change things only say what they would have done.
    pub is_dry_run: bool,
    /// Whether a step fails on a `{{...}}` reference that resolves to nothing.
    pub fail_on_unresolved_references: bool,
}

/// A run the workflow service refused, or could not queue: the status code and words its
/// routes answer with (a caller who may not run the workflow is a 422,
/// `NotAuthorizedException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRunRefusal {
    /// The HTTP status code.
    pub status: u16,
    /// What the caller is told.
    pub message: String,
}

/// Starts workflow runs by hand as a caller may start them.
#[async_trait]
pub trait McpWorkflowRuns: Send + Sync + fmt::Debug {
    /// Queues a run of `ask.workflow_id` in the project `props` is for, as `props`, or says
    /// why not.
    async fn start_run(
        &self,
        props: &InteractionProps,
        ask: WorkflowRunAsk,
    ) -> Result<(), WorkflowRunRefusal>;
}
