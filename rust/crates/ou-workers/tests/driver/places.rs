//! The jobs' places (#17097): only so many jobs use the database at once, those that wait for
//! something else keep no place, and paging never waits for one.

use crate::support::{
    booted, config, drive, eventually, quick, runtime_in_memory, Fallible, Probe, TestResult,
    WITHIN,
};
use async_trait::async_trait;
use ou_jobs::EnqueueJob;
use ou_runtime::job_places::WaitsOutside;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::owner_dispatch::InMemoryOwnerProbeRunner;
use ou_workers::queues::QueueName;
use ou_workers::{InMemoryQueueBackend, WorkerQueueBackend, WorkerRuntime};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// A job that waits for an address that never answers, as a workflow's API step does during an
/// outage.
#[derive(Debug, Default)]
struct Hangs {
    waiting: AtomicUsize,
}

#[async_trait]
impl WorkerJobHandler for Hangs {
    async fn run(&self, _ctx: WorkerJobContext) -> Result<(), HandlerError> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        std::future::pending::<()>().outside().await;
        Ok(())
    }
}

/// A server that works `queues`, with `Test:Page` as a job of WorkerCritical.
async fn server(
    queues: &str,
) -> Fallible<(Arc<WorkerRuntime>, Arc<InMemoryQueueBackend>, Arc<Probe>)> {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config("worker-places", &[("WORKER_QUEUES", queues)]),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let page = Probe::held(0);
    page.let_go();
    runtime
        .dictionary()
        .register_handler("Test:Page", Some(30_000), page.handler());
    Ok((runtime, queue, page))
}

/// Queues `Test:Page`, and says how long it took to start.
async fn page_after(queue: &InMemoryQueueBackend, page: &Probe) -> Fallible<Duration> {
    let queued = Instant::now();
    let job = EnqueueJob::new("WorkerCritical", json!({"jobName": "Test:Page"}));
    queue.enqueue(&job).await?;
    eventually("the page", WITHIN, || async { Ok(page.runs() == 1) }).await?;
    Ok(queued.elapsed())
}

#[tokio::test]
async fn as_many_workflows_as_the_queue_allows_wait_at_once_and_a_page_starts_at_once() -> TestResult
{
    const WORKFLOWS: usize = 100;
    let (runtime, queue, page) = server("Workflow,WorkerCritical").await?;
    runtime.also_work(QueueName::Workflow);
    let hangs = Arc::new(Hangs::default());
    let handler = Arc::clone(&hangs) as Arc<dyn WorkerJobHandler>;
    runtime
        .dictionary()
        .register_handler("Test:Workflow", Some(120_000), handler);
    for _ in 0..WORKFLOWS {
        let job = EnqueueJob::new("Workflow", json!({"jobName": "Test:Workflow"}));
        queue.enqueue(&job).await?;
    }
    let mut settings = quick().with_max_concurrent_jobs(4);
    settings.drain = Duration::from_millis(100);
    let driving = drive(&runtime, settings);
    eventually("every workflow waiting", WITHIN, || async {
        Ok(hangs.waiting.load(Ordering::SeqCst) == WORKFLOWS)
    })
    .await?;

    assert!(page_after(&queue, &page).await? < Duration::from_secs(1));
    let report = driving.stop(WITHIN).await?;
    assert_eq!(report.unfinished.len(), WORKFLOWS);
    Ok(())
}

#[tokio::test]
async fn a_page_starts_at_once_while_other_jobs_have_every_place_they_can_have() -> TestResult {
    let (runtime, queue, page) = server("Worker,WorkerCritical").await?;
    let busy = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Busy", Some(30_000), busy.handler());
    for _ in 0..20 {
        let job = EnqueueJob::new("Worker", json!({"jobName": "Test:Busy"}));
        queue.enqueue(&job).await?;
    }
    // Of ten places each of the three queues that come first has one to itself.
    let driving = drive(&runtime, quick().with_max_concurrent_jobs(10));
    eventually("the other places taken", WITHIN, || async {
        Ok(busy.runs() == 7)
    })
    .await?;
    assert!(page_after(&queue, &page).await? < Duration::from_secs(1));
    assert_eq!(busy.runs(), 7);

    busy.let_go();
    eventually("the other jobs done", WITHIN, || async {
        Ok(busy.runs() == 20)
    })
    .await?;
    assert!(driving.stop(WITHIN).await?.unfinished.is_empty());
    Ok(())
}
