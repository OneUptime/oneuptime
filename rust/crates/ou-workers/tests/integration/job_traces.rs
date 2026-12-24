//! The traces of what a server does by itself: each job of a queue and each run of a timer makes one,
//! with how it ended and what it failed with.

use ou_config::EnvSource;
use ou_jobs::EnqueueJob;
use ou_runtime::own_telemetry::{
    own_telemetry_collector, with_queueing_trace, OtlpAttributeValue, OtlpSpanRecord,
    OtlpSpanStatus,
};
use ou_workers::cron::{
    BasicCronOptions, BasicCronRegistry, CronOptions, FnBasicCronTask, FnJobHandler, HandlerError,
};
use ou_workers::execution::NoopBootMigrationHooks;
use ou_workers::queues::QueueName;
use ou_workers::{WorkerConfig, WorkerRuntime};
use serde_json::{json, Value};
use std::borrow::Cow;
use tracing::subscriber::DefaultGuard;
use tracing::{info_span, Dispatch};

type Failure = Box<dyn std::error::Error>;

/// Sends the share `ratio` of the traces that begin here from now on. Nextest runs each test in a
/// process of its own, so the spans are this test's.
fn traces_are_sent(ratio: f64) -> DefaultGuard {
    let collector = own_telemetry_collector();
    collector.configure(false, true, false, ratio);
    tracing::subscriber::set_default(collector.tee_subscriber(Dispatch::none()))
}

/// A worker with a job that works, one that fails and one that a schedule runs.
async fn worker() -> Result<WorkerRuntime, Failure> {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.8.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queues = config.worker_queues.clone();
    let worker = WorkerRuntime::in_memory(config);
    let jobs = worker.dictionary();
    let works = FnJobHandler::new("works", |_| async {
        info_span!("a step").in_scope(|| Ok(()))
    });
    jobs.register_handler("Works", None, works.clone());
    let fails = FnJobHandler::new("fails", |_| async {
        let refused = "the mail server refused it".to_string();
        Err(HandlerError::Failed(refused))
    });
    jobs.register_handler("Fails", None, fails);
    let minutely = CronOptions::new("* * * * *");
    let _ = jobs.register_cron("Minutely", minutely, works, false, &queues, false);
    worker
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    Ok(worker)
}

/// Queues the job of `payload` and runs it: the spans that were sent, those of a job or a step.
async fn spans_of_job(
    worker: &WorkerRuntime,
    payload: Value,
) -> Result<Vec<OtlpSpanRecord>, Failure> {
    let job = EnqueueJob::new(QueueName::Worker.as_str(), payload);
    worker.queue_backend().enqueue(&job).await?;
    let done = worker.process_next_job(QueueName::Worker).await?;
    assert!(done.is_some());
    let mut spans = own_telemetry_collector().drain_spans(100);
    spans.retain(|span| span.name.starts_with("worker.job") || span.name == "a step");
    Ok(spans)
}

/// What `span` says under `key`.
fn says(span: &OtlpSpanRecord, key: &str) -> OtlpAttributeValue {
    let said = span.attributes.iter().find(|(name, _)| name == key);
    said.map_or("nothing".into(), |(_, value)| value.clone())
}

/// The type and the message of each exception of `span`.
fn exceptions(span: &OtlpSpanRecord) -> Vec<Vec<OtlpAttributeValue>> {
    let events = span.events.iter().filter(|event| event.name == "exception");
    let of = |attributes: &[(String, OtlpAttributeValue)]| {
        let values = attributes.iter().take(2).map(|(_, value)| value.clone());
        values.collect()
    };
    events.map(|event| of(&event.attributes)).collect()
}

#[tokio::test]
async fn a_job_makes_a_trace_that_goes_back_to_what_queued_it() -> Result<(), Failure> {
    let worker = worker().await?;
    let _traces = traces_are_sent(1.0);
    let request = info_span!(parent: None, "request");
    let payload = json!({ "jobName": "Works", "data": {} });
    let payload = request.in_scope(|| with_queueing_trace(Cow::Owned(payload)).into_owned());
    drop(request);
    let request = own_telemetry_collector().drain_spans(1);
    let request = request.first().ok_or("the request made no span")?;

    let spans = spans_of_job(&worker, payload).await?;
    let [step, job] = spans.as_slice() else {
        return Err(format!("not a job with a step: {spans:?}").into());
    };
    assert_eq!(job.name, "worker.job Worker/Works");
    assert_eq!(job.parent_span_id, None);
    assert_ne!(job.trace_id, request.trace_id);
    let queued_by: Vec<_> = job.links.iter().map(|link| &link.parent_span_id).collect();
    assert_eq!(queued_by, [&request.span_id]);
    assert_eq!(says(job, "messaging.destination.name"), "Worker".into());
    assert_eq!(says(job, "messaging.operation.name"), "Works".into());
    assert_eq!(says(job, "outcome"), "success".into());
    assert_eq!(job.status, OtlpSpanStatus::Ok);
    assert_eq!(step.trace_id, job.trace_id);
    assert_eq!(step.parent_span_id.as_ref(), Some(&job.span_id));
    Ok(())
}

/// Whatever share of the traces is sent.
#[tokio::test]
async fn a_jobs_trace_is_sent_when_that_of_what_queued_it_was() -> Result<(), Failure> {
    let worker = worker().await?;
    for (ratio, is_sent, spans) in [(0.0, "01", 2), (1.0, "00", 0)] {
        let _traces = traces_are_sent(ratio);
        let queued_by = format!("00-{}-{}-{is_sent}", "a".repeat(32), "b".repeat(16));
        let payload = json!({
            "jobName": "Works",
            "data": {},
            "_oneuptimeTraceContext": { "traceparent": queued_by },
        });
        assert_eq!(spans_of_job(&worker, payload).await?.len(), spans);
    }
    Ok(())
}

#[tokio::test]
async fn what_a_job_failed_with_is_in_its_trace() -> Result<(), Failure> {
    let worker = worker().await?;
    let _traces = traces_are_sent(1.0);
    let spans = spans_of_job(&worker, json!({ "jobName": "Fails", "data": {} })).await?;
    assert_eq!(spans.len(), 1);
    assert_eq!(says(&spans[0], "outcome"), "failure".into());
    let refused = "the mail server refused it";
    assert_eq!(spans[0].status, OtlpSpanStatus::Error(refused.to_string()));
    assert_eq!(
        exceptions(&spans[0]),
        [["WorkerJobError".into(), refused.into()]]
    );
    Ok(())
}

#[tokio::test]
async fn a_scheduled_run_makes_a_trace() -> Result<(), Failure> {
    let worker = worker().await?;
    let _traces = traces_are_sent(1.0);
    let payload = json!({ "jobName": "Minutely", "isScheduledRun": true, "data": {} });
    let spans = spans_of_job(&worker, payload).await?;
    let names: Vec<_> = spans.iter().map(|span| span.name.as_str()).collect();
    assert_eq!(names, ["a step", "worker.job Worker/Minutely"]);
    assert_eq!(says(&spans[1], "outcome"), "success".into());
    assert_eq!(spans[0].trace_id, spans[1].trace_id);
    Ok(())
}

#[tokio::test]
async fn each_run_of_a_timer_makes_a_trace() -> Result<(), Failure> {
    let _traces = traces_are_sent(1.0);
    let timers = BasicCronRegistry::new();
    // Never comes round by itself.
    let never = || BasicCronOptions::new("0 0 30 2 *");
    let works = FnBasicCronTask::new("works", || async { Ok(()) });
    timers.schedule("Works", never(), works)?;
    let fails = FnBasicCronTask::new("fails", || async { Err("no answer".to_string()) });
    timers.schedule("Fails", never(), fails)?;
    for (timer, outcome, failures) in [("Works", "success", 0), ("Fails", "error", 1)] {
        assert!(timers.run_now(timer).await);
        let spans = own_telemetry_collector().drain_spans(100);
        let run = spans.last().ok_or("no span")?;
        assert_eq!(run.name, format!("cron {timer}"));
        assert_eq!(says(run, "cron.job"), timer.into());
        assert_eq!(says(run, "outcome"), outcome.into());
        assert_eq!(exceptions(run).len(), failures);
    }
    Ok(())
}
