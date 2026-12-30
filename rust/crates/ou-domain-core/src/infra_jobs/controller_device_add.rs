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
            .map_err(|err| HandlerError::caused_by(&err))?;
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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;
    use serde_json::json;
    use std::time::Duration;

    impl AddDevices {
        /// The job with every Meraki request sent to `endpoint`: a test's fake Meraki.
        fn with_meraki(deps: ExecutorDeps, endpoint: MerakiEndpoint) -> Self {
            Self {
                deps,
                meraki: Some(endpoint),
            }
        }
    }

    #[tokio::test]
    async fn controller_device_add_executor_covers_missing_skipped_and_ended_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        assert_eq!(
            connection_of(&json!({"data": {"connectionId": id.to_string()}})),
            Some(id)
        );
        assert_eq!(
            connection_of(&json!({"connectionId": id.to_string()})),
            Some(id)
        );
        assert_eq!(connection_of(&json!({})), None);

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);

        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);

        let spec = ou_workers::catalog::find_job_spec(ADD_DEVICES, false)
            .or_else(|| ou_workers::catalog::find_job_spec(ADD_DEVICES, true))
            .ok_or("missing add devices spec")?;
        let exec = AddDevices::with_meraki(deps, MerakiEndpoint::fixed("http://127.0.0.1:1"));

        // 1. Missing connectionId drops cleanly
        let drop_ctx = WorkerJobContext::new(
            ADD_DEVICES,
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let dropped = exec.execute(spec, &drop_ctx).await?;
        assert_eq!(dropped.records_processed, 0);
        assert!(dropped.summary.contains("dropped"));

        // 2. Nonexistent connectionId -> Skipped
        let skip_ctx = WorkerJobContext::new(
            ADD_DEVICES,
            QueueName::Worker,
            json!({"data": {"connectionId": Uuid::new_v4().to_string()}}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let skipped = exec.execute(spec, &skip_ctx).await?;
        assert_eq!(skipped.records_processed, 0);
        assert!(skipped.summary.contains("had no ask"));

        // 3. Queued ask on a connection with missing API key -> Ended with failed status
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'CtrlAdd', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ca-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkControllerConnection" (
                   "_id", "projectId", "name", "provider", "secrets", "isEnabled",
                   "lastDeviceAdd", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Meraki 1', 'meraki', '{}'::jsonb, TRUE, $3, NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(pid)
        .bind(json!({
            "status": "queued",
            "request": {
                "productTypes": ["appliance"],
                "groupBySite": true
            },
            "requestedAt": "2026-12-18T10:00:00.000Z",
            "requestedByUserId": Uuid::new_v4().to_string(),
            "addedCount": 0,
            "failedCount": 0,
            "createdSiteCount": 0
        }))
        .execute(&pool)
        .await?;

        let run_ctx = WorkerJobContext::new(
            ADD_DEVICES,
            QueueName::Worker,
            json!({"data": {"connectionId": cid.to_string()}}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let ended = exec.execute(spec, &run_ctx).await?;
        assert!(ended.summary.contains("added"));
        Ok(())
    }
}
