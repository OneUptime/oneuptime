//! The spans that are open, and what the work inside one says of itself: what it failed with, how
//! it ended, and which trace queues a job.
//!
//! All of it goes to the innermost span that is open where it is said, and nowhere where none is:
//! while no traces are sent, and in a trace that is not kept, it costs a look and nothing else.

use super::*;
use crate::hidden_values::hide_in_field;
use std::borrow::Cow;
use std::future::Future;
use tracing::{Instrument, Span};

/// Something that happened in a span, at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpSpanEvent {
    /// When, in Unix nanoseconds.
    pub time_unix_nano: String,
    /// What (`exception` for what its work failed with).
    pub name: String,
    /// What is known of it.
    pub attributes: Vec<(String, OtlpAttributeValue)>,
}

/// A span that is open.
#[derive(Debug)]
pub(super) struct OpenSpan {
    pub(super) trace_id: String,
    pub(super) span_id: String,
    /// Whether its trace is sent. What it opens, here and in other services, is kept or not as
    /// it is.
    pub(super) is_kept: bool,
    /// What is sent of it once it ends: nothing of a trace that is not kept.
    pub(super) record: Mutex<Option<OtlpSpanRecord>>,
}

/// A span this thread is in.
#[derive(Debug, Clone)]
pub(super) struct EnteredSpan {
    pub(super) our_id: u64,
    pub(super) metadata: &'static Metadata<'static>,
    pub(super) span: Arc<OpenSpan>,
}

thread_local! {
    pub(super) static ACTIVE_SPAN_STACK: RefCell<Vec<EnteredSpan>> = const { RefCell::new(Vec::new()) };
}

/// The innermost span this thread is in.
pub(super) fn innermost() -> Option<Arc<OpenSpan>> {
    ACTIVE_SPAN_STACK
        .try_with(|stack| Some(Arc::clone(&stack.borrow().last()?.span)))
        .ok()
        .flatten()
}

/// Says something in the record of the innermost span this thread is in, where that is sent.
fn in_the_record(say: impl FnOnce(&mut OtlpSpanRecord)) {
    let Some(open) = innermost().filter(|open| open.is_kept) else {
        return;
    };
    let mut record = open.record.lock();
    if let Some(record) = record.as_mut() {
        say(record);
    }
}

impl OtlpSpanRecord {
    /// Says `value` under `key`, in the place of what it said there before.
    pub(super) fn set(&mut self, key: String, value: OtlpAttributeValue) {
        match self.attributes.iter_mut().find(|(name, _)| *name == key) {
            Some((_, said)) => *said = value,
            None => self.attributes.push((key, value)),
        }
    }
}

/// `text` without the values that are kept out of the log.
pub(super) fn said(text: &str) -> String {
    match hide_in_field(text.into()) {
        Value::String(text) => text,
        other => other.to_string(),
    }
}

/// Says `value` under `key` in the span that is open here.
pub fn note_in_span(key: &'static str, value: &str) {
    in_the_record(|record| record.set(key.to_string(), OtlpAttributeValue::String(said(value))));
}

/// Says `attributes` in the span that is open here: numbers and lists as what they are.
pub fn note_all_in_span(attributes: impl IntoIterator<Item = (String, Value)>) {
    in_the_record(|record| {
        for (key, value) in attributes {
            let value = match value {
                Value::String(text) => OtlpAttributeValue::String(said(&text)),
                other => other.into(),
            };
            record.set(key, value);
        }
    });
}

/// Says that the work of the span that is open here failed, and with what: as the exception that
/// the project's Exceptions list. `stack` is what led to it, where that is known.
pub fn note_failure(error_type: &str, message: &str, stack: &str) {
    in_the_record(|record| {
        let message = said(message);
        let mut attributes = vec![
            ("exception.type".to_string(), error_type.into()),
            ("exception.message".to_string(), message.as_str().into()),
        ];
        if !stack.is_empty() {
            let stack = OtlpAttributeValue::String(said(stack));
            attributes.push(("exception.stacktrace".to_string(), stack));
        }
        record.events.push(OtlpSpanEvent {
            time_unix_nano: now_unix_nanos_string(),
            name: "exception".to_string(),
            attributes,
        });
        record.status = OtlpSpanStatus::Error(message);
    });
}

/// Says that the work of the span that is open here succeeded, whatever it logged on the way.
pub fn note_success() {
    in_the_record(|record| record.status = OtlpSpanStatus::Ok);
}

/// Runs `work` in `span`, which ends with it (its field `otel.ended`): what the work leaves
/// running in tasks of its own does not hold it open.
pub async fn in_span<W: Future>(span: Span, work: W) -> W::Output {
    let done = work.instrument(span.clone()).await;
    span.record("otel.ended", true);
    done
}

/// Where a job's data says which trace queued it.
const TRACE_CONTEXT_KEY: &str = "_oneuptimeTraceContext";

/// The `payload` of a job that is queued here, with the trace that queues it: the job's own trace
/// has a link to it, and is sent when it is.
pub fn with_queueing_trace(payload: Cow<'_, Value>) -> Cow<'_, Value> {
    if !payload.is_object() {
        return payload;
    }
    let Some(traceparent) = current_traceparent() else {
        return payload;
    };
    let mut payload = payload.into_owned();
    payload[TRACE_CONTEXT_KEY] = json!({ "traceparent": traceparent });
    Cow::Owned(payload)
}

/// Takes out of a job's `payload` what [`with_queueing_trace`] put there, the `traceparent` of
/// the span that queued it (a new span's `otel.link`): its handler gets the data as it was queued.
pub fn take_queueing_trace(payload: &mut Value) -> Option<String> {
    let context = payload.as_object_mut()?.remove(TRACE_CONTEXT_KEY)?;
    Some(context.get("traceparent")?.as_str()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::info_span;

    /// What a collector captures while the share `ratio` of traces is sent.
    fn capturing(ratio: f64) -> (OwnTelemetryCollector, OwnTelemetryTeeSubscriber) {
        let collector = OwnTelemetryCollector::new();
        collector.configure(true, true, false, ratio);
        let inner = tracing_subscriber::Registry::default();
        let tee = collector.tee_subscriber(inner.into());
        (collector, tee)
    }

    /// The spans that are sent of `work`, and the same as a collector gets them.
    fn sent(ratio: f64, work: impl FnOnce()) -> (Vec<OtlpSpanRecord>, Value) {
        let (collector, tee) = capturing(ratio);
        tracing::subscriber::with_default(tee, work);
        let spans = collector.drain_spans(100);
        let mut request = otlp_spans_request(&[], "scope", None, &spans);
        let sent = request["resourceSpans"][0]["scopeSpans"][0]["spans"].take();
        (spans, sent)
    }

    #[test]
    fn the_attributes_of_a_span_are_sent_as_what_they_are() {
        let (_, sent) = sent(1.0, || {
            let span = info_span!("work", status = 200, share = 0.5, is_slow = true, job = "a");
            span.record("status", 404);
        });
        let attributes = sent[0]["attributes"].as_array().cloned();
        let attributes = attributes.unwrap_or_default();
        assert_eq!(
            attributes[..4],
            [
                json!({ "key": "status", "value": { "intValue": "404" } }),
                json!({ "key": "share", "value": { "doubleValue": 0.5 } }),
                json!({ "key": "is_slow", "value": { "boolValue": true } }),
                json!({ "key": "job", "value": { "stringValue": "a" } }),
            ]
        );
        assert_eq!(sent[0]["links"], Value::Null);
        assert_eq!(sent[0]["events"], Value::Null);
    }

    #[test]
    fn what_a_span_failed_with_is_an_exception() {
        let (spans, sent) = sent(1.0, || {
            let _work = info_span!("work").entered();
            note_in_span("outcome", "failure");
            note_failure("TimeoutException", "took too long", "Caused by: a lock");
        });
        assert_eq!(
            spans[0].status,
            OtlpSpanStatus::Error("took too long".to_string())
        );
        let outcome = json!({ "key": "outcome", "value": { "stringValue": "failure" } });
        let attributes = sent[0]["attributes"].as_array().cloned();
        assert!(attributes.unwrap_or_default().contains(&outcome));
        assert_eq!(sent[0]["events"][0]["name"], "exception");
        assert_eq!(
            sent[0]["events"][0]["attributes"],
            json!([
                { "key": "exception.type", "value": { "stringValue": "TimeoutException" } },
                { "key": "exception.message", "value": { "stringValue": "took too long" } },
                { "key": "exception.stacktrace", "value": { "stringValue": "Caused by: a lock" } },
            ])
        );

        // What succeeded in the end did not fail for a line it logged on the way.
        let (spans, _) = self::sent(1.0, || {
            let _work = info_span!("work").entered();
            tracing::error!("one of a hundred was refused");
            note_success();
        });
        assert_eq!(spans[0].status, OtlpSpanStatus::Ok);
    }

    #[test]
    fn a_trace_that_is_not_kept_makes_no_spans_wherever_it_goes_on() {
        let (collector, tee) = capturing(0.0);
        let mut job = json!({ "jobName": "send" });
        tracing::subscriber::with_default(tee, || {
            let request = info_span!("request").entered();
            let traceparent = current_traceparent().unwrap_or_default();
            assert!(traceparent.ends_with("-00"), "{traceparent}");
            job = with_queueing_trace(Cow::Borrowed(&job)).into_owned();

            // All traces from now on: what belongs to this one stays out.
            collector.configure(true, true, false, 1.0);
            let _query = info_span!("query").entered();
            assert_eq!(current_traceparent(), Some(traceparent));
            note_failure("Panic", "it broke", "");
            tracing::error!("it broke");
            drop(request);
        });
        assert_eq!(collector.pending_spans(), 0);
        let logs = collector.drain_logs(10);
        assert_eq!((logs.len(), logs[0].trace_id.as_ref()), (1, None));

        // Nor does the job it queued.
        let queued_by = take_queueing_trace(&mut job).unwrap_or_default();
        assert_eq!(job, json!({ "jobName": "send" }));
        let (spans, _) = sent(1.0, || {
            drop(info_span!(parent: None, "job", "otel.link" = queued_by));
        });
        assert!(spans.is_empty(), "{spans:?}");
    }

    #[test]
    fn a_job_has_a_trace_of_its_own_that_goes_back_to_what_queued_it() {
        let mut job = json!({ "jobName": "send" });
        let (request, _) = sent(1.0, || {
            let _request = info_span!("request").entered();
            job = with_queueing_trace(Cow::Borrowed(&job)).into_owned();
        });
        let queued_by = take_queueing_trace(&mut job).unwrap_or_default();
        assert_eq!(job, json!({ "jobName": "send" }));
        assert_eq!(take_queueing_trace(&mut job), None);

        // It is sent as the request was, whatever share of traces is.
        let (spans, sent) = sent(0.0, || {
            drop(info_span!(parent: None, "job", "otel.link" = queued_by));
        });
        assert_eq!(spans.len(), 1);
        assert_ne!(spans[0].trace_id, request[0].trace_id);
        assert_eq!(spans[0].parent_span_id, None);
        assert_eq!(
            sent[0]["links"],
            json!([{ "traceId": request[0].trace_id, "spanId": request[0].span_id }])
        );

        // Queued by nobody, or where no traces are sent, a job says nothing of it.
        assert_eq!(*with_queueing_trace(Cow::Borrowed(&job)), job);
    }

    #[tokio::test]
    async fn a_span_ends_with_its_work_and_not_with_what_the_work_left_running(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (collector, tee) = capturing(1.0);
        let _guard = tracing::subscriber::set_default(tee);
        let (go_on, told) = tokio::sync::oneshot::channel::<()>();
        let span = info_span!(parent: None, "job", "otel.ended" = tracing::field::Empty);
        let mut left_running = None;
        in_span(span, async {
            let later = async move {
                let _ = told.await;
                drop(info_span!("later"));
            };
            left_running = Some(tokio::spawn(later.in_current_span()));
        })
        .await;
        let job = collector.drain_spans(10);
        assert_eq!((job.len(), job[0].name.as_str()), (1, "job"));

        // What it left running belongs to its trace.
        let _ = go_on.send(());
        left_running.ok_or("nothing runs")?.await?;
        let later = collector.drain_spans(10);
        assert_eq!((later.len(), later[0].name.as_str()), (1, "later"));
        assert_eq!(later[0].trace_id, job[0].trace_id);
        assert_eq!(later[0].parent_span_id.as_ref(), Some(&job[0].span_id));
        Ok(())
    }
}
