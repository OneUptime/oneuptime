//! What a customer's probe reports of the databases it reads, from the queues the server puts it
//! in: a collection of a store's tables and checks
//! ([`crate::data_observability::probe_collections`]), and a scan of a store's content
//! ([`crate::data_security::content_scan::probe_scan`]).
//!
//! Each is recorded as what a worker reads itself is, so a store that only a probe reaches has the
//! same tables, charts, findings and issues.

use crate::data_observability::database_agents::AgentCollectContext;
use crate::data_observability::probe_collections::accept_probe_result;
use crate::data_observability::store_scanner::{metric_rows_writer, NO_TELEMETRY_DATABASE};
use crate::data_observability::watched_tables::{WatchedTableBilling, WatchedTableRoomOf};
use crate::data_security::content_scan::probe_scan::record_probe_scan;
use async_trait::async_trait;
use ou_workers::consumers::probe_ingest_queues::{
    PROBE_DATA_OBSERVABILITY_QUEUE, PROBE_DATA_SECURITY_QUEUE,
};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long recording one report may take: as long as a worker's own collection of a store.
const TIME_LIMIT: Duration = Duration::from_secs(300);

/// Has `runtime` record what probes report of the databases they read. A collection adds new
/// tables as `watched_tables` lets their project add them.
pub fn register_probe_data_queues(
    runtime: &WorkerRuntime,
    deps: &ExecutorDeps,
    watched_tables: WatchedTableBilling,
) {
    let collections = ProbeCollections {
        watched_tables: WatchedTableRoomOf {
            pool: deps.pool.clone(),
            billing: watched_tables,
        },
        deps: deps.clone(),
    };
    let scans = ProbeScans { deps: deps.clone() };
    let handlers: [(&'static str, Arc<dyn WorkerJobHandler>); 2] = [
        (PROBE_DATA_OBSERVABILITY_QUEUE, Arc::new(collections)),
        (PROBE_DATA_SECURITY_QUEUE, Arc::new(scans)),
    ];
    let time_limit = u64::try_from(TIME_LIMIT.as_millis()).ok();
    for (queue, handler) in handlers {
        runtime
            .dictionary()
            .register_handler(queue, time_limit, handler);
        runtime.also_work_raw_queue(queue, QueueName::MonitorIngest, queue);
    }
}

/// The probe that reports, and what it sent.
fn report_of(payload: &Value) -> Option<(Uuid, &Value)> {
    let job = payload.get("data").unwrap_or(payload);
    let probe_id = Uuid::parse_str(job.get("probeId")?.as_str()?).ok()?;
    Some((probe_id, job.get("result")?))
}

#[derive(Debug)]
struct ProbeCollections {
    deps: ExecutorDeps,
    watched_tables: WatchedTableRoomOf,
}

#[async_trait]
impl WorkerJobHandler for ProbeCollections {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some((probe_id, report)) = report_of(&ctx.payload) else {
            return Ok(());
        };
        let Some(writer) = metric_rows_writer(&self.deps) else {
            return Err(HandlerError::Failed(NO_TELEMETRY_DATABASE.to_string()));
        };
        let context = AgentCollectContext {
            pool: &self.deps.pool,
            service: &self.deps.service,
            cache: self.deps.cache.as_ref(),
            writer: &writer,
            watched_tables: &self.watched_tables,
        };
        let answer = accept_probe_result(&context, probe_id, report)
            .await
            .map_err(HandlerError::Failed)?;
        if let Err(refusal) = answer {
            tracing::warn!("Data Observability: a collection that probe {probe_id} reports is not recorded: {refusal}");
        }
        Ok(())
    }
}

#[derive(Debug)]
struct ProbeScans {
    deps: ExecutorDeps,
}

#[async_trait]
impl WorkerJobHandler for ProbeScans {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some((probe_id, report)) = report_of(&ctx.payload) else {
            return Ok(());
        };
        record_probe_scan(&self.deps.pool, &self.deps.service, probe_id, report)
            .await
            .map(|_| ())
            .map_err(HandlerError::Failed)
    }
}
