//! The steps that act on other systems - email, chat messages, pages, AI,
//! runbooks, other tools' incidents and alerts - handed to the workflow's
//! `IntegrationBackend`.
//!
//! The steps themselves are not ported: the only backend is
//! `RecordingIntegrationBackend`, which records each call and answers as it
//! is told, so nothing reaches another system. A step the backend did goes
//! on from the port Node's goes on from when it did its work: `out` for
//! Execute Runbook, `success` for the rest. Not as Node:
//!
//! - Where Node's step chooses its port from what happened - Verify
//!   Production Health (healthy or regressed), Incident and Alert From
//!   Another Tool (opened, updated or unchanged), Zabbix: Update Problem
//!   (updated or unchanged) - the step here goes on from `success`.
//! - A step the backend could not do takes the error port with only the
//!   reason, logged as "{component} failed: {reason}", where Node's steps
//!   each log and return their own (Execute Runbook, for one, logs "Failed
//!   to start runbook: {reason}" and returns an empty `runbookExecutionId`
//!   and `status` with the error).

use serde_json::{json, Map, Value};

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::types::WorkflowError;

/// Runs `component_id` on the backend: its answer on success, the reason on
/// the error port when it fails.
pub(crate) async fn run_integration_step(
    component_id: &str,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    match ctx
        .integration_backend
        .execute_integration(component_id, ctx.project_id, args)
        .await
    {
        Ok(answer) => Ok(ComponentRunOutcome::ok(done_port(component_id), answer)),
        Err(err) => {
            let error = err.to_string();
            ctx.logs.push(format!("{component_id} failed: {error}"));
            Ok(ComponentRunOutcome::ok("error", json!({ "error": error })))
        }
    }
}

/// The port Node's step goes on from when it did its work.
fn done_port(component_id: &str) -> &'static str {
    if component_id == "runbook-run" {
        "out"
    } else {
        "success"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{IntegrationBackend, RecordingIntegrationBackend};
    use crate::test_step_context::StepHarness;
    use async_trait::async_trait;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A backend that cannot reach the other system.
    #[derive(Debug)]
    struct Unreachable;

    #[async_trait]
    impl IntegrationBackend for Unreachable {
        async fn execute_integration(
            &self,
            component_id: &str,
            _project_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            Err(WorkflowError::ServiceUnavailable(format!(
                "{component_id} is not reachable."
            )))
        }
    }

    async fn run(
        harness: &mut StepHarness,
        component_id: &str,
    ) -> Result<(String, Value), WorkflowError> {
        let args = json!({ "text": "hello" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let outcome = run_integration_step(component_id, &args, &mut harness.context()).await?;
        Ok((outcome.execute_port, outcome.return_values))
    }

    #[tokio::test]
    async fn what_the_backend_did_goes_on_from_nodes_port() -> TestResult {
        let backend = Arc::new(RecordingIntegrationBackend::default());
        backend.set_response(
            "runbook-run",
            json!({ "runbookExecutionId": "ex-1", "status": "Scheduled" }),
        );
        let mut harness = StepHarness::new();
        harness.backend = backend.clone();
        let ran = (
            run(&mut harness, "runbook-run").await?,
            run(&mut harness, "send-email").await?,
        );
        assert_eq!(
            ran,
            (
                (
                    "out".to_string(),
                    json!({ "runbookExecutionId": "ex-1", "status": "Scheduled" })
                ),
                (
                    "success".to_string(),
                    json!({ "componentId": "send-email", "delivered": true })
                ),
            )
        );
        assert_eq!(
            backend.recorded_calls(),
            vec![
                (
                    "runbook-run".to_string(),
                    "proj-1".to_string(),
                    json!({ "text": "hello" })
                ),
                (
                    "send-email".to_string(),
                    "proj-1".to_string(),
                    json!({ "text": "hello" })
                ),
            ]
        );
        assert!(harness.logs.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn what_the_backend_could_not_do_takes_the_error_port() -> TestResult {
        let mut harness = StepHarness::new();
        harness.backend = Arc::new(Unreachable);
        let ran = run(&mut harness, "runbook-run").await?;
        let error = "runbook-run is not reachable.";
        assert_eq!(ran, ("error".to_string(), json!({ "error": error })));
        assert_eq!(harness.logs, vec![format!("runbook-run failed: {error}")]);
        Ok(())
    }
}
