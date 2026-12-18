//! `NetworkControllerConnection:AddDevices`: a connection's queued ask to add its Meraki
//! organization's devices, added (`NetworkControllerDeviceAddRunner.run`; see
//! [`crate::network_controller_device_add`]).

use crate::network_controller::meraki::MerakiEndpoint;
use crate::network_controller_device_add::{
    DeviceAddOutcome, DeviceAddRunner, PgPersonProps, NETWORK_CONTROLLER_DEVICE_ADD_JOB,
};
use async_trait::async_trait;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The job (`NETWORK_CONTROLLER_DEVICE_ADD_JOB`).
pub const ADD_DEVICES: &str = NETWORK_CONTROLLER_DEVICE_ADD_JOB;

/// The connection a job is for (its `data.connectionId`).
fn connection_of(payload: &Value) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("connectionId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// Adds the devices a connection's ask asked for.
#[derive(Debug)]
pub struct AddDevices {
    deps: ExecutorDeps,
    meraki: Option<MerakiEndpoint>,
}

impl AddDevices {
    /// The job as the server runs it: each connection's requests go to its region's dashboard.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps, meraki: None }
    }

    /// The job with every Meraki request sent to `endpoint`: a test's fake Meraki.
    pub fn with_meraki(deps: ExecutorDeps, endpoint: MerakiEndpoint) -> Self {
        Self {
            deps,
            meraki: Some(endpoint),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for AddDevices {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(connection_id) = connection_of(&ctx.payload) else {
            tracing::warn!("{ADD_DEVICES}: a job that names no connection was dropped.");
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: "A job to add devices that names no connection was dropped.".to_string(),
            });
        };
        let person = PgPersonProps::new(
            self.deps.pool.clone(),
            &self.deps.env,
            self.deps.billing_enabled,
        );
        let runner = DeviceAddRunner {
            service: &self.deps.service,
            pool: &self.deps.pool,
            env: &self.deps.env,
            person: &person,
            meraki: self.meraki.clone(),
        };
        let outcome = runner
            .run(connection_id)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(match outcome {
            DeviceAddOutcome::Skipped => JobExecutionResult {
                records_processed: 0,
                summary: format!(
                    "Network controller connection {connection_id} had no ask to add devices waiting, or another job is adding them."
                ),
            },
            DeviceAddOutcome::Ended(state) => JobExecutionResult {
                records_processed: state.added_count,
                summary: format!(
                    "Network controller connection {connection_id}: {} added, {} not added, {} sites added ({}){}",
                    state.added_count,
                    state.failed_count,
                    state.created_site_count,
                    state.status.as_str(),
                    state
                        .message
                        .as_deref()
                        .map(|message| format!(": {message}"))
                        .unwrap_or_default()
                ),
            },
        })
    }
}

/// Registers the job.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(ADD_DEVICES, Arc::new(AddDevices::new(deps.clone())));
}
