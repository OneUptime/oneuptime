//! What a step's unit tests run it with: a context whose DNS answers as the
//! test says, whose SSRF policy lets the tests' own host through, and whose
//! stores and backends are in memory.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_config::js_json::JsValue;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError, SandboxRunner};
use serde_json::{Map, Value};

use crate::components::{
    ApprovalStore, ChildWorkflowInvoker, ComponentRunContext, InMemoryBaseModelStore,
    IntegrationBackend, RecordingIntegrationBackend,
};
use crate::principal::{RunAsGrant, RunAsKind, RunPrincipal};
use crate::run_memory::RunMemory;
use crate::step_log::StepLog;
use crate::types::{WorkflowError, WorkflowRunAs};

/// The name the tests' local servers are reached by.
pub(crate) const TEST_HOST: &str = "wf-api.test";

/// Answers every name with the addresses it holds; holding none, it fails.
#[derive(Debug)]
pub(crate) struct StaticDns(pub(crate) Option<Vec<IpAddr>>);

#[async_trait]
impl DnsLookup for StaticDns {
    async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        self.0
            .clone()
            .ok_or_else(|| SandboxError::HttpError(format!("{host} does not resolve")))
    }
}

/// A workflow with no child workflows to run.
#[derive(Debug)]
pub(crate) struct NoChildWorkflows;

#[async_trait]
impl ChildWorkflowInvoker for NoChildWorkflows {
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        _payload: JsValue,
    ) -> Result<(), WorkflowError> {
        Err(WorkflowError::NotFound(format!(
            "No workflow {target_workflow_id} in this test."
        )))
    }
}

/// Everything a step's context borrows, held for one test.
#[derive(Debug)]
pub(crate) struct StepHarness {
    pub(crate) policy: SsrfPolicy,
    pub(crate) dns: Arc<dyn DnsLookup>,
    pub(crate) runner: SandboxRunner,
    pub(crate) backend: Arc<dyn IntegrationBackend>,
    pub(crate) remaining_ms: u64,
    pub(crate) script_timeout_ms: u64,
    /// The step's settings as they are saved, when the step is to be told them.
    pub(crate) configured_arguments: Option<Map<String, Value>>,
    pub(crate) principal: RunPrincipal,
    pub(crate) models: Arc<InMemoryBaseModelStore>,
    pub(crate) logs: StepLog,
    memory: RunMemory,
}

impl StepHarness {
    /// A minute of workflow time left, `TEST_HOST` resolving to 127.0.0.1.
    pub(crate) fn new() -> Self {
        Self {
            policy: SsrfPolicy {
                allowlist: vec![AllowlistEntry::ExactHost(TEST_HOST.to_string())],
                ..SsrfPolicy::default()
            },
            dns: Arc::new(StaticDns(Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]))),
            runner: SandboxRunner::new(),
            backend: Arc::new(RecordingIntegrationBackend::default()),
            remaining_ms: 60_000,
            script_timeout_ms: 5_000,
            configured_arguments: None,
            principal: RunPrincipal {
                project_id: "proj-1".to_string(),
                workflow_id: "wf-1".to_string(),
                ..RunPrincipal::default()
            },
            models: Arc::new(InMemoryBaseModelStore::default()),
            logs: StepLog::default(),
            memory: RunMemory::default(),
        }
    }

    /// The same, where the workflow runs as the custom role `name`, which allows nothing.
    pub(crate) fn as_role(name: &str) -> Self {
        let mut harness = Self::new();
        harness.principal.run_as = WorkflowRunAs::CustomRole {
            role_id: "role-1".to_string(),
            role_name: Some(name.to_string()),
            permissions: Vec::new(),
        };
        harness.principal.grant = Some(RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some("role-1".to_string()),
            custom_role_name: Some(name.to_string()),
            ..RunAsGrant::default()
        });
        harness
    }

    /// The context a step of the workflow runs with.
    pub(crate) fn context(&mut self) -> ComponentRunContext<'_> {
        ComponentRunContext {
            project_id: "proj-1",
            workflow_id: "wf-1",
            workflow_name: None,
            workflow_log_id: "log-1",
            node_id: "step-1",
            is_resume: false,
            started_by_user_id: None,
            remaining_workflow_ms: self.remaining_ms,
            script_timeout_ms: self.script_timeout_ms,
            configured_arguments: self.configured_arguments.as_ref(),
            now: Utc::now(),
            ssrf_policy: &self.policy,
            dns_lookup: Arc::clone(&self.dns),
            sandbox_http_bridge: None,
            sandbox_runner: &self.runner,
            principal: &self.principal,
            model_store: Arc::clone(&self.models) as Arc<dyn crate::components::BaseModelStore>,
            approval_store: Arc::new(ApprovalStore::default()),
            integration_backend: Arc::clone(&self.backend),
            child_invoker: Arc::new(NoChildWorkflows),
            logs: &mut self.logs,
            memory: &self.memory,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_test_workflow_has_no_child_workflows() {
        let mut harness = StepHarness::new();
        let ctx = harness.context();
        let answer = ctx.child_invoker.invoke_child("wf-2", JsValue::Null).await;
        assert_eq!(
            answer.map_err(|err| err.to_string()),
            Err("No workflow wf-2 in this test.".to_string())
        );
    }
}
