//! Live tracing subscriber and bounded in-process queues for OneUptime's own OTLP
//! logs and traces export.

use super::{
    format_traceparent, is_trace_id_under_ratio, is_valid_nonzero_hex, OtlpLogRecord,
    OtlpSpanRecord, OtlpSpanStatus, DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
    OWN_TELEMETRY_INTERNAL_TARGET,
};
use crate::app_metrics;
use parking_lot::Mutex;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Dispatch, Event, Level, Metadata, Subscriber};

const FLAG_EXPORT_LOGS: u8 = 0b001;
const FLAG_EXPORT_TRACES: u8 = 0b010;
const FLAG_LOGS_INFO_ONLY: u8 = 0b100;
const DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS: usize = 16_384;
const NOTIFY_BATCH_THRESHOLD: usize = 64;
const OWN_SPAN_ID_BIT: u64 = 1 << 63;

fn now_unix_nanos_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
        .to_string()
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn next_nonzero_u64(counter: &AtomicU64) -> u64 {
    let seq = counter.fetch_add(1, Ordering::Relaxed);
    let time_part = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let pid_part = u64::from(std::process::id()).rotate_left(32);
    let mixed = splitmix64(seq ^ time_part ^ pid_part);
    if mixed == 0 {
        1
    } else {
        mixed
    }
}

fn next_trace_id_hex(counter: &AtomicU64) -> String {
    let hi = next_nonzero_u64(counter);
    let lo = next_nonzero_u64(counter);
    format!("{hi:016x}{lo:016x}")
}

fn next_span_id_hex(counter: &AtomicU64) -> String {
    let id = next_nonzero_u64(counter);
    format!("{id:016x}")
}

fn level_to_otlp_severity(level: Level) -> (u8, &'static str) {
    match level {
        Level::TRACE => (1, "TRACE"),
        Level::DEBUG => (5, "DEBUG"),
        Level::INFO => (9, "INFO"),
        Level::WARN => (13, "WARN"),
        Level::ERROR => (17, "ERROR"),
    }
}

#[derive(Debug, Default)]
struct TelemetryQueues {
    logs: VecDeque<OtlpLogRecord>,
    spans: VecDeque<OtlpSpanRecord>,
    dropped_logs: u64,
    dropped_spans: u64,
}

/// Shared bounded in-memory collector that captures `tracing` logs and spans whenever OTLP
/// log or trace export (env-configured or dynamic self-monitoring) is active.
///
/// When both signals are inactive, event/span capture short-circuits on a single relaxed atomic
/// load without locking or allocating.
#[derive(Debug, Clone)]
pub struct OwnTelemetryCollector {
    flags: Arc<AtomicU8>,
    trace_sample_ratio_bits: Arc<AtomicU64>,
    ingest_trace_sample_ratio_bits: Arc<AtomicU64>,
    max_log_queue_size: Arc<AtomicUsize>,
    id_counter: Arc<AtomicU64>,
    queues: Arc<Mutex<TelemetryQueues>>,
    notify: Arc<Notify>,
}

impl Default for OwnTelemetryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl OwnTelemetryCollector {
    /// Creates a new inactive collector (exports nothing until [`Self::configure`] enables a signal).
    pub fn new() -> Self {
        Self {
            flags: Arc::new(AtomicU8::new(0)),
            trace_sample_ratio_bits: Arc::new(AtomicU64::new(1.0_f64.to_bits())),
            ingest_trace_sample_ratio_bits: Arc::new(AtomicU64::new(
                DEFAULT_INGEST_TRACES_SAMPLE_RATIO.to_bits(),
            )),
            max_log_queue_size: Arc::new(AtomicUsize::new(DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS)),
            id_counter: Arc::new(AtomicU64::new(1)),
            queues: Arc::new(Mutex::new(TelemetryQueues::default())),
            notify: Arc::new(Notify::new()),
        }
    }

    /// Sets the maximum number of buffered OTLP log records before drops occur
    /// (`OTEL_BLRP_MAX_QUEUE_SIZE`).
    pub fn set_log_queue_capacity(&self, capacity: usize) {
        self.max_log_queue_size
            .store(capacity.max(1), Ordering::Release);
    }

    /// Returns the configured OTLP log export queue capacity.
    pub fn log_queue_capacity(&self) -> usize {
        self.max_log_queue_size.load(Ordering::Acquire)
    }

    /// Updates which signals are actively captured, whether logs are capped to `INFO` and above
    /// (required for dynamic self-monitoring so `DEBUG` ingest chatter never loops), and the
    /// head-based trace sampling ratio (`0.0..=1.0`).
    pub fn configure(
        &self,
        export_logs: bool,
        export_traces: bool,
        logs_info_only: bool,
        trace_sample_ratio: f64,
    ) {
        self.configure_with_ingest_ratio(
            export_logs,
            export_traces,
            logs_info_only,
            trace_sample_ratio,
            DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
        );
    }

    /// Same as [`Self::configure`], also setting the separate telemetry-ingest trace sample ratio
    /// (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`).
    pub fn configure_with_ingest_ratio(
        &self,
        export_logs: bool,
        export_traces: bool,
        logs_info_only: bool,
        trace_sample_ratio: f64,
        ingest_trace_sample_ratio: f64,
    ) {
        let mut bits = 0u8;
        if export_logs {
            bits |= FLAG_EXPORT_LOGS;
        }
        if export_traces {
            bits |= FLAG_EXPORT_TRACES;
        }
        if logs_info_only {
            bits |= FLAG_LOGS_INFO_ONLY;
        }
        let ratio = if trace_sample_ratio.is_finite() {
            trace_sample_ratio.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let ingest_ratio = if ingest_trace_sample_ratio.is_finite() {
            ingest_trace_sample_ratio.clamp(0.0, 1.0)
        } else {
            DEFAULT_INGEST_TRACES_SAMPLE_RATIO
        };
        self.trace_sample_ratio_bits
            .store(ratio.to_bits(), Ordering::Relaxed);
        self.ingest_trace_sample_ratio_bits
            .store(ingest_ratio.to_bits(), Ordering::Relaxed);
        let prev_bits = self.flags.swap(bits, Ordering::AcqRel);
        if !export_logs || !export_traces {
            let mut queues = self.queues.lock();
            if !export_logs {
                queues.logs.clear();
            }
            if !export_traces {
                queues.spans.clear();
            }
        }
        if prev_bits != bits {
            tracing::callsite::rebuild_interest_cache();
        }
    }

    /// Returns `true` when log capture is active.
    pub fn logs_enabled(&self) -> bool {
        (self.flags.load(Ordering::Acquire) & FLAG_EXPORT_LOGS) != 0
    }

    /// Returns `true` when trace capture is active.
    pub fn traces_enabled(&self) -> bool {
        (self.flags.load(Ordering::Acquire) & FLAG_EXPORT_TRACES) != 0
    }

    /// Returns `true` when logs are capped to `INFO`, `WARN`, and `ERROR` (`DEBUG`/`TRACE` dropped).
    pub fn logs_info_only(&self) -> bool {
        (self.flags.load(Ordering::Acquire) & FLAG_LOGS_INFO_ONLY) != 0
    }

    /// Returns `true` if `level` passes the active minimum log severity.
    pub fn accepts_log_level(&self, level: Level) -> bool {
        let flags = self.flags.load(Ordering::Acquire);
        if (flags & FLAG_EXPORT_LOGS) == 0 {
            return false;
        }
        if (flags & FLAG_LOGS_INFO_ONLY) != 0 {
            level <= Level::INFO
        } else {
            true
        }
    }

    /// Returns a wakeup handle notified when queued logs or spans reach the batch threshold.
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    /// Wraps `inner` in an [`OwnTelemetryTeeSubscriber`] forwarding all spans/events while
    /// capturing logs and spans into this collector whenever active.
    pub fn tee_subscriber(&self, inner: Dispatch) -> OwnTelemetryTeeSubscriber {
        OwnTelemetryTeeSubscriber {
            inner,
            collector: self.clone(),
            filter_events_by_inner: false,
            next_span_id: Arc::new(AtomicU64::new(1)),
            active_spans: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Same as [`Self::tee_subscriber`], except log events are only forwarded to OTLP when
    /// `inner` (the process's `LOG_LEVEL` / `RUST_LOG` filter) enables them, and low-level
    /// wire library spans (`h2`, `hyper`, `rustls`, `mio`, etc.) are omitted from OTLP traces.
    pub fn tee_subscriber_filtering_events_by_inner(
        &self,
        inner: Dispatch,
    ) -> OwnTelemetryTeeSubscriber {
        OwnTelemetryTeeSubscriber {
            inner,
            collector: self.clone(),
            filter_events_by_inner: true,
            next_span_id: Arc::new(AtomicU64::new(1)),
            active_spans: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Pushes a captured log record into the bounded buffer, recording `queue_full` in
    /// `otel.sdk.processor.log.processed` whenever the queue is saturated.
    pub fn push_log(&self, record: OtlpLogRecord) {
        let capacity = self.max_log_queue_size.load(Ordering::Acquire).max(1);
        let (should_notify, dropped) = {
            let mut queues = self.queues.lock();
            let dropped = if queues.logs.len() >= capacity {
                queues.logs.pop_front();
                queues.dropped_logs = queues.dropped_logs.saturating_add(1);
                true
            } else {
                false
            };
            queues.logs.push_back(record);
            (queues.logs.len() >= NOTIFY_BATCH_THRESHOLD, dropped)
        };
        if dropped {
            app_metrics::health::record_log_processed(1, Some("queue_full"));
        }
        if should_notify {
            self.notify.notify_one();
        }
    }

    /// Pushes a completed span into the bounded buffer.
    pub fn push_span(&self, span: OtlpSpanRecord) {
        let should_notify = {
            let mut queues = self.queues.lock();
            if queues.spans.len() >= DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS {
                queues.spans.pop_front();
                queues.dropped_spans = queues.dropped_spans.saturating_add(1);
            }
            queues.spans.push_back(span);
            queues.spans.len() >= NOTIFY_BATCH_THRESHOLD
        };
        if should_notify {
            self.notify.notify_one();
        }
    }

    /// Drains up to `max` buffered log records in FIFO order.
    pub fn drain_logs(&self, max: usize) -> Vec<OtlpLogRecord> {
        let mut queues = self.queues.lock();
        let take = queues.logs.len().min(max);
        queues.logs.drain(..take).collect()
    }

    /// Drains up to `max` buffered spans in FIFO order.
    pub fn drain_spans(&self, max: usize) -> Vec<OtlpSpanRecord> {
        let mut queues = self.queues.lock();
        let take = queues.spans.len().min(max);
        queues.spans.drain(..take).collect()
    }

    /// Number of currently buffered log records.
    pub fn pending_logs(&self) -> usize {
        self.queues.lock().logs.len()
    }

    /// Number of currently buffered spans.
    pub fn pending_spans(&self) -> usize {
        self.queues.lock().spans.len()
    }

    /// Counts of dropped `(logs, spans)` due to queue saturation.
    pub fn dropped_counts(&self) -> (u64, u64) {
        let queues = self.queues.lock();
        (queues.dropped_logs, queues.dropped_spans)
    }

    fn trace_sample_ratio(&self, is_ingest: bool) -> f64 {
        let bits = if is_ingest {
            self.ingest_trace_sample_ratio_bits.load(Ordering::Relaxed)
        } else {
            self.trace_sample_ratio_bits.load(Ordering::Relaxed)
        };
        f64::from_bits(bits)
    }
}

fn is_noisy_library_span_target(target: &str) -> bool {
    target.starts_with("h2")
        || target.starts_with("hyper")
        || target.starts_with("rustls")
        || target.starts_with("mio")
        || target.starts_with("want")
        || target.starts_with("tokio_tungstenite")
        || target.starts_with("tungstenite")
        || target.starts_with("fred")
}

#[derive(Debug)]
struct ActiveSpanEntry {
    inner_id: Id,
    ref_count: usize,
    trace_id: String,
    span_id: String,
    parent_span_id: Option<String>,
    name: String,
    kind: u8,
    start_time_unix_nano: String,
    attributes: Vec<(String, String)>,
    status: OtlpSpanStatus,
}

#[derive(Debug, Clone)]
struct EnteredSpanContext {
    our_id: u64,
    trace_id: String,
    span_id: String,
}

thread_local! {
    static ACTIVE_SPAN_STACK: RefCell<Vec<EnteredSpanContext>> = const { RefCell::new(Vec::new()) };
}

/// Returns the W3C `traceparent` header of the currently entered own-telemetry span on this
/// thread, or `None` when trace export is inactive or no sampled span is active.
pub fn current_traceparent() -> Option<String> {
    ACTIVE_SPAN_STACK.with(|stack| {
        stack
            .borrow()
            .last()
            .map(|ctx| format_traceparent(&ctx.trace_id, &ctx.span_id, true))
    })
}

/// `tracing::Subscriber` that tees all events and spans to `inner` while recording OTLP logs
/// and traces into an [`OwnTelemetryCollector`] whenever export is active.
#[derive(Debug, Clone)]
pub struct OwnTelemetryTeeSubscriber {
    inner: Dispatch,
    collector: OwnTelemetryCollector,
    filter_events_by_inner: bool,
    next_span_id: Arc<AtomicU64>,
    active_spans: Arc<Mutex<HashMap<u64, ActiveSpanEntry>>>,
}

impl OwnTelemetryTeeSubscriber {
    fn resolve_inner_id(&self, id: &Id) -> Id {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) == 0 {
            return id.clone();
        }
        self.active_spans
            .lock()
            .get(&raw)
            .map_or_else(|| id.clone(), |entry| entry.inner_id.clone())
    }
}

impl Subscriber for OwnTelemetryTeeSubscriber {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        // Respect `inner`'s own callsite filtering (including per-layer `with_filter`
        // layers such as `LogLevelSwitch` and `sqlx_slow_query_layer`). Whenever the
        // collector's export flags flip, `OwnTelemetryCollector::configure_with_ingest_ratio`
        // rebuilds tracing's interest cache so previously disabled callsites re-evaluate.
        let inner_interest = self.inner.register_callsite(metadata);
        if !inner_interest.is_never() {
            return inner_interest;
        }
        if metadata.is_span() {
            if self.filter_events_by_inner && is_noisy_library_span_target(metadata.target()) {
                return Interest::never();
            }
            if self.collector.traces_enabled() {
                return Interest::always();
            }
        }
        if metadata.is_event()
            && !self.filter_events_by_inner
            && self.collector.accepts_log_level(*metadata.level())
        {
            return Interest::always();
        }
        Interest::never()
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        if self.inner.enabled(metadata) {
            return true;
        }
        if metadata.is_span() {
            if self.filter_events_by_inner && is_noisy_library_span_target(metadata.target()) {
                return false;
            }
            return self.collector.traces_enabled();
        }
        if metadata.is_event() {
            if self.filter_events_by_inner {
                return false;
            }
            return self.collector.accepts_log_level(*metadata.level());
        }
        false
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let inner_id = self.inner.new_span(attrs);
        if !self.collector.traces_enabled() {
            return inner_id;
        }
        let target = attrs.metadata().target();
        if target == OWN_TELEMETRY_INTERNAL_TARGET
            || (self.filter_events_by_inner && is_noisy_library_span_target(target))
        {
            return inner_id;
        }
        let mut visitor = FieldCollectorVisitor::default();
        attrs.record(&mut visitor);

        let mut parent_trace_id: Option<String> = None;
        let mut parent_span_id_override: Option<String> = None;
        let mut parent_sampled: Option<bool> = None;
        let mut is_ingest = false;
        let mut span_kind: u8 = 1;
        let mut custom_name: Option<String> = None;
        let mut attributes = Vec::with_capacity(visitor.attributes.len() + 1);
        for (k, v) in visitor.attributes {
            match k.as_str() {
                "otel.parent_trace_id" if is_valid_nonzero_hex(&v, 32) => {
                    parent_trace_id = Some(v.to_ascii_lowercase());
                }
                "otel.parent_span_id" if is_valid_nonzero_hex(&v, 16) => {
                    parent_span_id_override = Some(v.to_ascii_lowercase());
                }
                "otel.parent_sampled" => {
                    parent_sampled = Some(v == "true");
                }
                "otel.is_ingest" => {
                    is_ingest = v == "true";
                }
                "otel.span_kind" => {
                    span_kind = match v.as_str() {
                        "server" => 2,
                        "client" => 3,
                        "producer" => 4,
                        "consumer" => 5,
                        _ => 1,
                    };
                }
                "otel.name" if !v.is_empty() => {
                    custom_name = Some(v);
                }
                _ => attributes.push((k, v)),
            }
        }

        let local_parent = ACTIVE_SPAN_STACK.with(|stack| stack.borrow().last().cloned());
        let (trace_id, parent_span_id) = if let Some(ctx) = local_parent {
            (ctx.trace_id, Some(ctx.span_id))
        } else {
            let ratio = self.collector.trace_sample_ratio(is_ingest);
            if let Some(remote_trace_id) = parent_trace_id {
                // Honor remote sampled decision AND deterministic ratio (TraceSampling.ts).
                if parent_sampled == Some(false)
                    || !is_trace_id_under_ratio(&remote_trace_id, ratio)
                {
                    return inner_id;
                }
                (remote_trace_id, parent_span_id_override)
            } else {
                let candidate = next_trace_id_hex(&self.collector.id_counter);
                if !is_trace_id_under_ratio(&candidate, ratio) {
                    return inner_id;
                }
                (candidate, None)
            }
        };
        let span_id = next_span_id_hex(&self.collector.id_counter);
        attributes.push(("code.namespace".to_string(), target.to_string()));
        let raw_seq = self
            .next_span_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let tagged = (raw_seq & !OWN_SPAN_ID_BIT).max(1) | OWN_SPAN_ID_BIT;
        let our_id = Id::from_u64(tagged);
        self.active_spans.lock().insert(
            tagged,
            ActiveSpanEntry {
                inner_id,
                ref_count: 1,
                trace_id,
                span_id,
                parent_span_id,
                name: custom_name.unwrap_or_else(|| attrs.metadata().name().to_string()),
                kind: span_kind,
                start_time_unix_nano: now_unix_nanos_string(),
                attributes,
                status: OtlpSpanStatus::Unset,
            },
        );
        our_id
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        let raw = span.into_u64();
        let inner_id = if (raw & OWN_SPAN_ID_BIT) != 0 {
            let mut visitor = FieldCollectorVisitor::default();
            values.record(&mut visitor);
            let mut guard = self.active_spans.lock();
            if let Some(entry) = guard.get_mut(&raw) {
                for (k, v) in visitor.attributes {
                    if k == "otel.name" {
                        if !v.is_empty() {
                            entry.name = v;
                        }
                        continue;
                    }
                    if k == "otel.status_error" {
                        if !v.is_empty() {
                            entry.status = OtlpSpanStatus::Error(v);
                        }
                        continue;
                    }
                    if let Some(existing) = entry.attributes.iter_mut().find(|(ek, _)| *ek == k) {
                        existing.1 = v;
                    } else {
                        entry.attributes.push((k, v));
                    }
                }
                entry.inner_id.clone()
            } else {
                span.clone()
            }
        } else {
            span.clone()
        };
        self.inner.record(&inner_id, values);
    }

    fn record_follows_from(&self, span: &Id, follows: &Id) {
        let inner_span = self.resolve_inner_id(span);
        let inner_follows = self.resolve_inner_id(follows);
        self.inner.record_follows_from(&inner_span, &inner_follows);
    }

    fn event(&self, event: &Event<'_>) {
        let target = event.metadata().target();
        let level = *event.metadata().level();
        let inner_enabled = self.inner.enabled(event.metadata());
        if target != OWN_TELEMETRY_INTERNAL_TARGET
            && (!self.filter_events_by_inner || inner_enabled)
        {
            let current_ctx = ACTIVE_SPAN_STACK.with(|stack| stack.borrow().last().cloned());
            let record_log = self.collector.accepts_log_level(level);
            let mark_span_error = level == Level::ERROR && current_ctx.is_some();
            if record_log || mark_span_error {
                let mut visitor = FieldCollectorVisitor::default();
                event.record(&mut visitor);
                let body = visitor.render_body(target);
                if mark_span_error {
                    if let Some(ref ctx) = current_ctx {
                        if let Some(entry) = self.active_spans.lock().get_mut(&ctx.our_id) {
                            entry.status = OtlpSpanStatus::Error(body.clone());
                        }
                    }
                }
                if record_log && !body.is_empty() {
                    let (severity_number, severity_text) = level_to_otlp_severity(level);
                    let mut attributes = visitor.attributes;
                    attributes.push(("log.target".to_string(), target.to_string()));
                    self.collector.push_log(OtlpLogRecord {
                        time_unix_nano: now_unix_nanos_string(),
                        severity_number,
                        severity_text,
                        body,
                        attributes,
                        trace_id: current_ctx.as_ref().map(|c| c.trace_id.clone()),
                        span_id: current_ctx.as_ref().map(|c| c.span_id.clone()),
                    });
                }
            }
        }
        if inner_enabled {
            self.inner.event(event);
        }
    }

    fn enter(&self, span: &Id) {
        let raw = span.into_u64();
        let inner_id = if (raw & OWN_SPAN_ID_BIT) != 0 {
            let ctx = {
                let guard = self.active_spans.lock();
                guard.get(&raw).map(|entry| {
                    (
                        entry.inner_id.clone(),
                        EnteredSpanContext {
                            our_id: raw,
                            trace_id: entry.trace_id.clone(),
                            span_id: entry.span_id.clone(),
                        },
                    )
                })
            };
            match ctx {
                Some((inner_id, entered)) => {
                    ACTIVE_SPAN_STACK.with(|stack| stack.borrow_mut().push(entered));
                    inner_id
                }
                None => span.clone(),
            }
        } else {
            span.clone()
        };
        self.inner.enter(&inner_id);
    }

    fn exit(&self, span: &Id) {
        let raw = span.into_u64();
        let inner_id = if (raw & OWN_SPAN_ID_BIT) != 0 {
            ACTIVE_SPAN_STACK.with(|stack| {
                let mut stack = stack.borrow_mut();
                if let Some(pos) = stack.iter().rposition(|entry| entry.our_id == raw) {
                    stack.remove(pos);
                }
            });
            self.resolve_inner_id(span)
        } else {
            span.clone()
        };
        self.inner.exit(&inner_id);
    }

    fn clone_span(&self, id: &Id) -> Id {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) != 0 {
            let inner_id = {
                let mut guard = self.active_spans.lock();
                guard.get_mut(&raw).map(|entry| {
                    entry.ref_count = entry.ref_count.saturating_add(1);
                    entry.inner_id.clone()
                })
            };
            if let Some(inner_id) = inner_id {
                let _ = self.inner.clone_span(&inner_id);
                return id.clone();
            }
        }
        self.inner.clone_span(id)
    }

    fn try_close(&self, id: Id) -> bool {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) != 0 {
            let maybe_finished = {
                let mut guard = self.active_spans.lock();
                if let Some(entry) = guard.get_mut(&raw) {
                    entry.ref_count = entry.ref_count.saturating_sub(1);
                    if entry.ref_count == 0 {
                        guard
                            .remove(&raw)
                            .map(|done| (done.inner_id.clone(), Some(done)))
                    } else {
                        Some((entry.inner_id.clone(), None))
                    }
                } else {
                    None
                }
            };
            if let Some((inner_id, finished)) = maybe_finished {
                let inner_closed = self.inner.try_close(inner_id);
                if let Some(done) = finished {
                    if self.collector.traces_enabled() {
                        self.collector.push_span(OtlpSpanRecord {
                            trace_id: done.trace_id,
                            span_id: done.span_id,
                            parent_span_id: done.parent_span_id,
                            name: done.name,
                            kind: done.kind,
                            start_time_unix_nano: done.start_time_unix_nano,
                            end_time_unix_nano: now_unix_nanos_string(),
                            attributes: done.attributes,
                            status: done.status,
                        });
                    }
                    return true;
                }
                return inner_closed;
            }
        }
        self.inner.try_close(id)
    }
}

#[derive(Default)]
struct FieldCollectorVisitor {
    message: Option<String>,
    attributes: Vec<(String, String)>,
}

impl FieldCollectorVisitor {
    fn render_body(&self, target: &str) -> String {
        if let Some(ref msg) = self.message {
            if !msg.trim().is_empty() {
                return msg.clone();
            }
        }
        if !self.attributes.is_empty() {
            return self
                .attributes
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ");
        }
        target.to_string()
    }
}

impl Visit for FieldCollectorVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.attributes
                .push((field.name().to_string(), value.to_string()));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            self.message = Some(rendered);
        } else {
            self.attributes.push((field.name().to_string(), rendered));
        }
    }
}
