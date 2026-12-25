//! Jobs that carry much data (#17964): only so many run at the same time. The others wait in the
//! queue, and those with little data go on beside them.

use crate::support::{
    booted, config, drive, eventually, quick, runtime_in_memory, Probe, TestResult, WITHIN,
};
use ou_jobs::EnqueueJob;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::owner_dispatch::InMemoryOwnerProbeRunner;
use ou_workers::queues::QueueName;
use ou_workers::{InMemoryQueueBackend, WorkerQueueBackend};
use serde_json::json;
use std::sync::Arc;

/// So many empty lists take about 20 MB with the room they keep.
const LISTS_OF_A_LARGE_JOB: usize = 110_000;

#[tokio::test]
async fn large_jobs_wait_for_each_other_and_small_ones_go_on() -> TestResult {
    for queue_name in ["Workflow", "probe-monitor-test"] {
        let queue = Arc::new(InMemoryQueueBackend::new());
        let runtime = runtime_in_memory(
            config("worker-a", &[("WORKER_QUEUES", "Workflow,MonitorIngest")]),
            Arc::clone(&queue),
            Arc::new(InMemoryOwnerProbeRunner::new()),
        );
        booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
        runtime.also_work(QueueName::Workflow);
        runtime.also_work_raw_queue("probe-monitor-test", QueueName::MonitorIngest, "Test:Small");
        let (large, small) = (Probe::held(0), Probe::new());
        for (name, job) in [("Test:Large", &large), ("Test:Small", &small)] {
            runtime
                .dictionary()
                .register_handler(name, Some(60_000), job.handler());
        }
        let jobs = [
            ("Test:Large", LISTS_OF_A_LARGE_JOB, 10),
            ("Test:Small", 1, 20),
        ];
        for (name, lists, times) in jobs {
            let payload = json!({ "jobName": name, "data": vec![json!([]); lists] });
            for _ in 0..times {
                let job = EnqueueJob::new(queue_name, payload.clone());
                queue.enqueue(&job).await?;
            }
        }

        // Ten large ones are due first, and seven of them have as much data as may run at a time.
        let driving = drive(&runtime, quick());
        eventually("every small job run", WITHIN, || async {
            Ok(small.runs() == 20)
        })
        .await?;
        assert_eq!(large.runs(), 7, "{queue_name}");

        // The others start as those end.
        large.let_go();
        eventually("every large job run", WITHIN, || async {
            Ok(large.runs() == 10)
        })
        .await?;
        driving.stop(WITHIN).await?;
    }
    Ok(())
}
