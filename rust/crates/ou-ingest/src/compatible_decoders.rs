//! Full wire-format decoders & OTLP translators for compatible observability protocols:
//! - Prometheus Remote Write 1.0 (`prometheus.WriteRequest`) and 2.0 (`io.prometheus.write.v2.Request`)
//!   including native histograms (exponential & custom-bucket), exemplars, and metric metadata
//! - Datadog Series v1/v2 (JSON + protobuf `MetricPayload`) and Sketches (protobuf `SketchPayload` + JSON)
//! - Datadog Traces (protobuf `AgentPayload` + `IdxTracerPayload`, MessagePack v0.3/v0.4/v0.5, JSON)
//! - Sentry Envelopes & Store (error events with stacktraces, transactions + child spans, logs,
//!   check-ins, user feedback, standalone spans)

use crate::msgpack::{
    decode_msgpack, MsgpackValue, MSGPACK_DEFAULT_MAX_ELEMENTS, MSGPACK_MAX_DEPTH,
};
use crate::otlp_bridge::{datetime_to_unix_nano, kv_double, kv_str};
use crate::wire::{ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    ExponentialBuckets, ExponentialHistogramDataPoint, HistogramDataPoint, InstrumentationScope,
    KeyValue, NumberDataPoint, NumberValue, OtlpExemplar, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpResource, OtlpSpan, OtlpSpanEvent,
    OtlpTracesRequest, QuantileValue, ResourceLogs, ResourceMetrics, ResourceSpans, ScopeLogs,
    ScopeMetrics, ScopeSpans, SummaryDataPoint,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ============================================================================
// 1. Prometheus Remote Write 1.0 & 2.0 + Native Histograms
// ============================================================================

/// Why Prometheus Remote Write refuses samples or native histograms (`PrometheusRefusalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrometheusRefusal {
    /// Series has no `__name__` label.
    MissingName,
    /// Series has a label without a name or an out-of-range v2 symbol reference.
    InvalidLabels,
    /// Sample or histogram carries a negative timestamp.
    InvalidTimestamp,
    /// Native histogram spans/buckets are malformed.
    UnreadableHistogram,
}

impl PrometheusRefusal {
    fn words(self) -> &'static str {
        match self {
            Self::MissingName => "of series with no metric name (__name__)",
            Self::InvalidLabels => {
                "of series with a label that has no name, or a label reference outside the symbols"
            }
            Self::InvalidTimestamp => "with a negative timestamp",
            Self::UnreadableHistogram => "whose buckets cannot be read",
        }
    }
}

/// Decoded Prometheus Remote Write 1.0 or 2.0 request as a typed `OtlpMetricsRequest`
/// plus exact accepted/refused counters matching Prometheus Remote Write 2.0 headers.
#[derive(Debug, Default)]
pub struct DecodedPrometheusWrite {
    /// Translated OTLP metrics request ready for `ingest_otlp_metrics`.
    pub request: OtlpMetricsRequest,
    /// Accepted scalar samples (including NaN staleness markers & `_created`).
    pub samples_written: usize,
    /// Accepted native histograms.
    pub histograms_written: usize,
    /// Accepted exemplars linked to samples.
    pub exemplars_written: usize,
    /// Refused items by `(reason, is_histogram)` in first-seen order.
    refused: Vec<(PrometheusRefusal, bool, usize)>,
}

impl DecodedPrometheusWrite {
    fn refuse(&mut self, reason: PrometheusRefusal, is_histogram: bool, count: usize) {
        if count == 0 {
            return;
        }
        match self
            .refused
            .iter_mut()
            .find(|(r, h, _)| *r == reason && *h == is_histogram)
        {
            Some((_, _, existing)) => *existing += count,
            None => self.refused.push((reason, is_histogram, count)),
        }
    }

    /// Plain-text description of partial-write refusals (HTTP 400), or `None` when none refused.
    pub fn refusal_text(&self) -> Option<String> {
        if self.refused.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .refused
            .iter()
            .map(|(reason, is_hist, count)| {
                let noun = match (*is_hist, *count == 1) {
                    (false, true) => "sample",
                    (false, false) => "samples",
                    (true, true) => "native histogram",
                    (true, false) => "native histograms",
                };
                format!("{count} {noun} {}", reason.words())
            })
            .collect();
        Some(format!(
            "Refused {}. The rest of the request ({} samples and {} native histograms) was accepted.",
            parts.join("; "),
            self.samples_written,
            self.histograms_written
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromMetricKind {
    Unspecified,
    Counter,
    Gauge,
    Histogram,
    Summary,
}

#[derive(Debug, Default, Clone)]
struct PromMetadata {
    kind: Option<PromMetricKind>,
    help: String,
    unit: String,
}

#[derive(Debug, Default)]
struct RawPromBucketSpan {
    offset: i32,
    length: u32,
}

#[derive(Debug, Default)]
struct RawPromHistogram {
    count: u64,
    sum: f64,
    schema: i32,
    zero_threshold: f64,
    zero_count: u64,
    negative_spans: Vec<RawPromBucketSpan>,
    negative_deltas: Vec<i64>,
    negative_counts: Vec<f64>,
    positive_spans: Vec<RawPromBucketSpan>,
    positive_deltas: Vec<i64>,
    positive_counts: Vec<f64>,
    custom_values: Vec<f64>,
    timestamp_ms: i64,
    start_timestamp_ms: i64,
}

#[derive(Debug, Default)]
struct RawPromExemplar {
    labels: Vec<(String, String)>,
    value: f64,
    timestamp_ms: i64,
}

#[derive(Debug, Default)]
struct RawPromSeries {
    metric_name: Option<String>,
    labels: Vec<(String, String)>,
    unnamed_or_invalid_label: bool,
    samples: Vec<(f64, i64, i64)>, // (value, ts_ms, start_ts_ms)
    histograms: Vec<RawPromHistogram>,
    exemplars: Vec<RawPromExemplar>,
    metadata: Option<PromMetadata>,
}

/// Returns true when the HTTP `Content-Type` requests Prometheus Remote Write 2.0.
pub fn is_prometheus_v2_content_type(content_type: &str) -> bool {
    content_type.contains("io.prometheus.write.v2.Request")
}

/// Decodes Prometheus Remote Write 1.0 or 2.0 protobuf bytes into a typed [`DecodedPrometheusWrite`].
pub fn decode_prometheus_remote_write(
    proto_bytes: &[u8],
    is_v2: bool,
) -> Result<DecodedPrometheusWrite, WireCodecError> {
    let (series_list, family_meta) = if is_v2 {
        read_prometheus_v2_wire(proto_bytes)?
    } else {
        read_prometheus_v1_wire(proto_bytes)?
    };
    Ok(translate_prometheus_series(series_list, &family_meta))
}

fn read_prometheus_v1_wire(
    proto_bytes: &[u8],
) -> Result<(Vec<RawPromSeries>, HashMap<String, PromMetadata>), WireCodecError> {
    let mut reader = ProtoReader::new(proto_bytes);
    let mut series_list = Vec::new();
    let mut family_meta: HashMap<String, PromMetadata> = HashMap::new();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        match (field, wt) {
            (1, 2) => {
                let mut ts = reader.read_submessage()?;
                let mut s = RawPromSeries::default();
                while ts.has_remaining() {
                    let (tf, twt) = ts.read_tag()?;
                    match (tf, twt) {
                        (1, 2) => {
                            let mut lbl = ts.read_submessage()?;
                            let mut k = String::new();
                            let mut v = String::new();
                            while lbl.has_remaining() {
                                let (lf, lwt) = lbl.read_tag()?;
                                match (lf, lwt) {
                                    (1, 2) => k = lbl.read_string()?,
                                    (2, 2) => v = lbl.read_string()?,
                                    _ => lbl.skip_field(lwt)?,
                                }
                            }
                            if k == "__name__" {
                                s.metric_name.get_or_insert(v);
                            } else if k.is_empty() {
                                s.unnamed_or_invalid_label |= !v.is_empty();
                            } else if !v.is_empty() {
                                s.labels.push((k, v));
                            }
                        }
                        (2, 2) => {
                            let mut samp = ts.read_submessage()?;
                            let mut val = 0.0f64;
                            let mut ts_ms = 0i64;
                            while samp.has_remaining() {
                                let (sf, swt) = samp.read_tag()?;
                                match (sf, swt) {
                                    (1, 1) => val = samp.read_f64()?,
                                    (2, 0) => ts_ms = samp.read_varint()? as i64,
                                    _ => samp.skip_field(swt)?,
                                }
                            }
                            s.samples.push((val, ts_ms, 0));
                        }
                        (3, 2) => {
                            let mut exr = ts.read_submessage()?;
                            let mut ex = RawPromExemplar::default();
                            while exr.has_remaining() {
                                let (ef, ewt) = exr.read_tag()?;
                                match (ef, ewt) {
                                    (1, 2) => {
                                        let mut lbl = exr.read_submessage()?;
                                        let mut k = String::new();
                                        let mut v = String::new();
                                        while lbl.has_remaining() {
                                            let (lf, lwt) = lbl.read_tag()?;
                                            match (lf, lwt) {
                                                (1, 2) => k = lbl.read_string()?,
                                                (2, 2) => v = lbl.read_string()?,
                                                _ => lbl.skip_field(lwt)?,
                                            }
                                        }
                                        if !k.is_empty() && !v.is_empty() {
                                            ex.labels.push((k, v));
                                        }
                                    }
                                    (2, 1) => ex.value = exr.read_f64()?,
                                    (3, 0) => ex.timestamp_ms = exr.read_varint()? as i64,
                                    _ => exr.skip_field(ewt)?,
                                }
                            }
                            s.exemplars.push(ex);
                        }
                        (4, 2) => {
                            let sub = ts.read_submessage()?;
                            s.histograms.push(read_prometheus_histogram(sub)?);
                        }
                        _ => ts.skip_field(twt)?,
                    }
                }
                series_list.push(s);
            }
            (3, 2) => {
                // MetricMetadata: type = 1, metric_family_name = 2, help = 4, unit = 5
                let mut mr = reader.read_submessage()?;
                let mut kind = PromMetricKind::Unspecified;
                let mut family = String::new();
                let mut help = String::new();
                let mut unit = String::new();
                while mr.has_remaining() {
                    let (mf, mwt) = mr.read_tag()?;
                    match (mf, mwt) {
                        (1, 0) => kind = prom_metric_kind_from_wire(mr.read_varint()?),
                        (2, 2) => family = mr.read_string()?,
                        (4, 2) => help = mr.read_string()?,
                        (5, 2) => unit = mr.read_string()?,
                        _ => mr.skip_field(mwt)?,
                    }
                }
                if !family.is_empty() {
                    family_meta.insert(
                        family,
                        PromMetadata {
                            kind: (kind != PromMetricKind::Unspecified).then_some(kind),
                            help,
                            unit,
                        },
                    );
                }
            }
            _ => reader.skip_field(wt)?,
        }
    }

    Ok((series_list, family_meta))
}

fn read_prometheus_v2_wire(
    proto_bytes: &[u8],
) -> Result<(Vec<RawPromSeries>, HashMap<String, PromMetadata>), WireCodecError> {
    let mut reader = ProtoReader::new(proto_bytes);
    let mut symbols: Vec<String> = Vec::new();
    let mut raw_ts_blobs: Vec<&[u8]> = Vec::new();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        match (field, wt) {
            (4, 2) => symbols.push(reader.read_string()?),
            (5, 2) => raw_ts_blobs.push(reader.read_bytes()?),
            _ => reader.skip_field(wt)?,
        }
    }

    let mut series_list = Vec::with_capacity(raw_ts_blobs.len());
    for blob in raw_ts_blobs {
        let mut ts = ProtoReader::new(blob);
        let mut s = RawPromSeries::default();
        let mut label_refs: Vec<u32> = Vec::new();
        let mut created_ts_ms: i64 = 0;

        while ts.has_remaining() {
            let (tf, twt) = ts.read_tag()?;
            match (tf, twt) {
                (1, 0) => label_refs.push(ts.read_varint()? as u32),
                (1, 2) => {
                    for v in ts.read_packed_varints()? {
                        label_refs.push(v as u32);
                    }
                }
                (2, 2) => {
                    let mut samp = ts.read_submessage()?;
                    let mut val = 0.0f64;
                    let mut ts_ms = 0i64;
                    let mut start_ms = 0i64;
                    while samp.has_remaining() {
                        let (sf, swt) = samp.read_tag()?;
                        match (sf, swt) {
                            (1, 1) => val = samp.read_f64()?,
                            (2, 0) => ts_ms = samp.read_varint()? as i64,
                            (3, 0) => start_ms = samp.read_varint()? as i64,
                            _ => samp.skip_field(swt)?,
                        }
                    }
                    s.samples.push((val, ts_ms, start_ms));
                }
                (3, 2) => {
                    let sub = ts.read_submessage()?;
                    s.histograms.push(read_prometheus_histogram(sub)?);
                }
                (4, 2) => {
                    let mut exr = ts.read_submessage()?;
                    let mut ex = RawPromExemplar::default();
                    let mut ex_refs: Vec<u32> = Vec::new();
                    while exr.has_remaining() {
                        let (ef, ewt) = exr.read_tag()?;
                        match (ef, ewt) {
                            (1, 0) => ex_refs.push(exr.read_varint()? as u32),
                            (1, 2) => {
                                for v in exr.read_packed_varints()? {
                                    ex_refs.push(v as u32);
                                }
                            }
                            (2, 1) => ex.value = exr.read_f64()?,
                            (3, 0) => ex.timestamp_ms = exr.read_varint()? as i64,
                            _ => exr.skip_field(ewt)?,
                        }
                    }
                    for pair in ex_refs.as_chunks::<2>().0 {
                        if let (Some(k), Some(v)) =
                            (symbols.get(pair[0] as usize), symbols.get(pair[1] as usize))
                        {
                            if !k.is_empty() && !v.is_empty() {
                                ex.labels.push((k.clone(), v.clone()));
                            }
                        }
                    }
                    s.exemplars.push(ex);
                }
                (5, 2) => {
                    let mut mr = ts.read_submessage()?;
                    let mut kind = PromMetricKind::Unspecified;
                    let mut help_ref = 0usize;
                    let mut unit_ref = 0usize;
                    while mr.has_remaining() {
                        let (mf, mwt) = mr.read_tag()?;
                        match (mf, mwt) {
                            (1, 0) => kind = prom_metric_kind_from_wire(mr.read_varint()?),
                            (3, 0) => help_ref = mr.read_varint()? as usize,
                            (4, 0) => unit_ref = mr.read_varint()? as usize,
                            _ => mr.skip_field(mwt)?,
                        }
                    }
                    s.metadata = Some(PromMetadata {
                        kind: (kind != PromMetricKind::Unspecified).then_some(kind),
                        help: symbols.get(help_ref).cloned().unwrap_or_default(),
                        unit: symbols.get(unit_ref).cloned().unwrap_or_default(),
                    });
                }
                (6, 0) => created_ts_ms = ts.read_varint()? as i64,
                _ => ts.skip_field(twt)?,
            }
        }

        if !label_refs.len().is_multiple_of(2) {
            s.unnamed_or_invalid_label = true;
        } else {
            for pair in label_refs.as_chunks::<2>().0 {
                let Some(k) = symbols.get(pair[0] as usize) else {
                    s.unnamed_or_invalid_label = true;
                    continue;
                };
                let Some(v) = symbols.get(pair[1] as usize) else {
                    s.unnamed_or_invalid_label = true;
                    continue;
                };
                if k == "__name__" {
                    s.metric_name.get_or_insert_with(|| v.clone());
                } else if k.is_empty() {
                    s.unnamed_or_invalid_label |= !v.is_empty();
                } else if !v.is_empty() {
                    s.labels.push((k.clone(), v.clone()));
                }
            }
        }

        if created_ts_ms > 0 {
            for (_, _, start_ms) in &mut s.samples {
                if *start_ms == 0 {
                    *start_ms = created_ts_ms;
                }
            }
        }
        series_list.push(s);
    }

    Ok((series_list, HashMap::new()))
}

fn read_prometheus_histogram(mut r: ProtoReader<'_>) -> Result<RawPromHistogram, WireCodecError> {
    let mut h = RawPromHistogram::default();
    while r.has_remaining() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 0) => h.count = r.read_varint()?,
            (2, 1) => h.count = r.read_f64()?.max(0.0).round() as u64,
            (3, 1) => h.sum = r.read_f64()?,
            (4, 0) => h.schema = r.read_sint32()?,
            (5, 1) => h.zero_threshold = r.read_f64()?,
            (6, 0) => h.zero_count = r.read_varint()?,
            (7, 1) => h.zero_count = r.read_f64()?.max(0.0).round() as u64,
            (8, 2) => h
                .negative_spans
                .push(read_prom_bucket_span(r.read_submessage()?)?),
            (9, 0) => h.negative_deltas.push(r.read_sint64()?),
            (9, 2) => h.negative_deltas.extend(r.read_packed_sint64()?),
            (10, 1) => h.negative_counts.push(r.read_f64()?),
            (10, 2) => h.negative_counts.extend(r.read_packed_f64()?),
            (11, 2) => h
                .positive_spans
                .push(read_prom_bucket_span(r.read_submessage()?)?),
            (12, 0) => h.positive_deltas.push(r.read_sint64()?),
            (12, 2) => h.positive_deltas.extend(r.read_packed_sint64()?),
            (13, 1) => h.positive_counts.push(r.read_f64()?),
            (13, 2) => h.positive_counts.extend(r.read_packed_f64()?),
            (15, 0) => h.timestamp_ms = r.read_varint()? as i64,
            (16, 1) => h.custom_values.push(r.read_f64()?),
            (16, 2) => h.custom_values.extend(r.read_packed_f64()?),
            (17, 0) => h.start_timestamp_ms = r.read_varint()? as i64,
            _ => r.skip_field(wt)?,
        }
    }
    Ok(h)
}

fn read_prom_bucket_span(mut r: ProtoReader<'_>) -> Result<RawPromBucketSpan, WireCodecError> {
    let mut span = RawPromBucketSpan::default();
    while r.has_remaining() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 0) => span.offset = r.read_sint32()?,
            (2, 0) => span.length = r.read_varint()? as u32,
            _ => r.skip_field(wt)?,
        }
    }
    Ok(span)
}

fn prom_metric_kind_from_wire(code: u64) -> PromMetricKind {
    match code {
        1 => PromMetricKind::Counter,
        2 => PromMetricKind::Gauge,
        3 | 4 => PromMetricKind::Histogram,
        5 => PromMetricKind::Summary,
        _ => PromMetricKind::Unspecified,
    }
}

fn decode_prom_buckets(
    spans: &[RawPromBucketSpan],
    deltas: &[i64],
    counts: &[f64],
) -> Result<ExponentialBuckets, ()> {
    if spans.is_empty() {
        return Ok(ExponentialBuckets::default());
    }
    let total_buckets: usize = spans
        .iter()
        .try_fold(0usize, |acc, s| acc.checked_add(s.length as usize))
        .ok_or(())?;
    if total_buckets > 65_536 {
        return Err(());
    }
    let use_float = !counts.is_empty();
    let bucket_values: Vec<u64> = if use_float {
        if counts.len() < total_buckets {
            return Err(());
        }
        counts[..total_buckets]
            .iter()
            .map(|v| {
                if v.is_finite() && *v > 0.0 {
                    v.round() as u64
                } else {
                    0
                }
            })
            .collect()
    } else {
        if deltas.len() < total_buckets {
            return Err(());
        }
        let mut running: i64 = 0;
        let mut out = Vec::with_capacity(total_buckets);
        for &d in &deltas[..total_buckets] {
            running = running.saturating_add(d);
            out.push(u64::try_from(running.max(0)).unwrap_or(0));
        }
        out
    };

    // Prometheus bucket index i corresponds to OTel bucket index i - 1.
    let mut out_counts: Vec<u64> = Vec::new();
    let mut first_offset: Option<i32> = None;
    let mut cur_idx: i32 = 0;
    let mut val_pos = 0usize;
    for span in spans {
        let gap = span.offset;
        if let Some(first) = first_offset {
            cur_idx = cur_idx.saturating_add(gap);
            let target_len = usize::try_from(cur_idx.saturating_sub(first)).unwrap_or(0);
            if target_len > 65_536 {
                return Err(());
            }
            while out_counts.len() < target_len {
                out_counts.push(0);
            }
        } else {
            // First span offset is Prometheus bucket index (shifted by -1 for OTel).
            cur_idx = gap.saturating_sub(1);
            first_offset = Some(cur_idx);
        }
        for _ in 0..span.length {
            out_counts.push(bucket_values[val_pos]);
            val_pos += 1;
            cur_idx = cur_idx.saturating_add(1);
        }
    }

    Ok(ExponentialBuckets {
        offset: first_offset.unwrap_or(0),
        bucket_counts: out_counts,
    })
}

fn translate_prometheus_series(
    series_list: Vec<RawPromSeries>,
    family_meta: &HashMap<String, PromMetadata>,
) -> DecodedPrometheusWrite {
    let mut out = DecodedPrometheusWrite::default();
    // Group translated metrics by (job, instance) resource so OTel Prometheus compatibility applies.
    let mut grouped: BTreeMap<(String, String), Vec<OtlpMetric>> = BTreeMap::new();

    for series in series_list {
        if series.unnamed_or_invalid_label {
            out.refuse(
                PrometheusRefusal::InvalidLabels,
                false,
                series.samples.len(),
            );
            out.refuse(
                PrometheusRefusal::InvalidLabels,
                true,
                series.histograms.len(),
            );
            continue;
        }
        let Some(metric_name) = series.metric_name.filter(|n| !n.is_empty()) else {
            out.refuse(PrometheusRefusal::MissingName, false, series.samples.len());
            out.refuse(
                PrometheusRefusal::MissingName,
                true,
                series.histograms.len(),
            );
            continue;
        };

        let meta = series.metadata.as_ref().or_else(|| {
            family_meta.get(&metric_name).or_else(|| {
                metric_name
                    .strip_suffix("_total")
                    .or_else(|| metric_name.strip_suffix("_bucket"))
                    .or_else(|| metric_name.strip_suffix("_count"))
                    .or_else(|| metric_name.strip_suffix("_sum"))
                    .and_then(|base| family_meta.get(base))
            })
        });

        let mut job = String::new();
        let mut instance = String::new();
        let mut has_le = false;
        let mut attrs: Vec<KeyValue> = Vec::with_capacity(series.labels.len());
        for (k, v) in &series.labels {
            if k == "job" {
                job = v.clone();
            } else if k == "instance" {
                instance = v.clone();
            } else if k == "le" {
                has_le = true;
            }
            attrs.push(kv_str(k, v));
        }

        // Convert exemplars linked to trace_id
        let exemplars: Vec<OtlpExemplar> = series
            .exemplars
            .iter()
            .filter_map(|ex| {
                let trace_id = ex
                    .labels
                    .iter()
                    .find(|(k, _)| k == "trace_id" || k == "traceID")
                    .map(|(_, v)| v.clone())?;
                let span_id = ex
                    .labels
                    .iter()
                    .find(|(k, _)| k == "span_id" || k == "spanID")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                let ts_ns = u64::try_from(ex.timestamp_ms.max(0))
                    .ok()
                    .and_then(|ms| ms.checked_mul(1_000_000))
                    .unwrap_or(0);
                out.exemplars_written += 1;
                Some(OtlpExemplar {
                    filtered_attributes: ex.labels.iter().map(|(k, v)| kv_str(k, v)).collect(),
                    time_unix_nano: ts_ns,
                    value: ex
                        .value
                        .is_finite()
                        .then_some(NumberValue::Double(ex.value)),
                    span_id,
                    trace_id,
                })
            })
            .collect();

        // Scalar samples
        let mut invalid_ts = 0usize;
        let mut points: Vec<NumberDataPoint> = Vec::new();
        for (val, ts_ms, start_ms) in series.samples {
            if ts_ms < 0 {
                invalid_ts += 1;
                continue;
            }
            out.samples_written += 1;
            if !val.is_finite() || metric_name.ends_with("_created") {
                continue;
            }
            let time_unix_nano = (ts_ms as u64).saturating_mul(1_000_000);
            let start_time_unix_nano = u64::try_from(start_ms.max(0))
                .unwrap_or(0)
                .saturating_mul(1_000_000);
            points.push(NumberDataPoint {
                attributes: attrs.clone(),
                start_time_unix_nano,
                time_unix_nano,
                value: Some(NumberValue::Double(val)),
                exemplars: exemplars.clone(),
                flags: 0,
            });
        }
        out.refuse(PrometheusRefusal::InvalidTimestamp, false, invalid_ts);

        let is_counter = matches!(meta.and_then(|m| m.kind), Some(PromMetricKind::Counter))
            || metric_name.ends_with("_total")
            || (metric_name.ends_with("_bucket") && has_le);
        let is_sum_non_monotonic = metric_name.ends_with("_sum");

        let entry = grouped.entry((job, instance)).or_default();
        if !points.is_empty() {
            let data = if is_counter {
                OtlpMetricData::Sum {
                    data_points: points,
                    aggregation_temporality: 2, // Cumulative
                    is_monotonic: true,
                }
            } else if is_sum_non_monotonic {
                OtlpMetricData::Sum {
                    data_points: points,
                    aggregation_temporality: 2,
                    is_monotonic: false,
                }
            } else {
                OtlpMetricData::Gauge(points)
            };
            entry.push(OtlpMetric {
                name: metric_name.clone(),
                description: meta.map(|m| m.help.clone()).unwrap_or_default(),
                unit: meta.map(|m| m.unit.clone()).unwrap_or_default(),
                data,
            });
        }

        // Native histograms
        let mut invalid_hist_ts = 0usize;
        let mut unreadable_hist = 0usize;
        let mut exp_points: Vec<ExponentialHistogramDataPoint> = Vec::new();
        let mut explicit_points: Vec<HistogramDataPoint> = Vec::new();
        for hist in series.histograms {
            if hist.timestamp_ms < 0 {
                invalid_hist_ts += 1;
                continue;
            }
            let time_unix_nano = (hist.timestamp_ms as u64).saturating_mul(1_000_000);
            let start_time_unix_nano = u64::try_from(hist.start_timestamp_ms.max(0))
                .unwrap_or(0)
                .saturating_mul(1_000_000);
            if hist.schema == -53 {
                // Custom-bucket histogram -> explicit bucket OTLP Histogram
                let Ok(pos) = decode_prom_buckets(
                    &hist.positive_spans,
                    &hist.positive_deltas,
                    &hist.positive_counts,
                ) else {
                    unreadable_hist += 1;
                    continue;
                };
                out.histograms_written += 1;
                explicit_points.push(HistogramDataPoint {
                    attributes: attrs.clone(),
                    start_time_unix_nano,
                    time_unix_nano,
                    count: hist.count,
                    sum: hist.sum.is_finite().then_some(hist.sum),
                    bucket_counts: pos.bucket_counts,
                    explicit_bounds: hist.custom_values,
                    exemplars: exemplars.clone(),
                    flags: 0,
                    min: None,
                    max: None,
                });
            } else {
                let (Ok(positive), Ok(negative)) = (
                    decode_prom_buckets(
                        &hist.positive_spans,
                        &hist.positive_deltas,
                        &hist.positive_counts,
                    ),
                    decode_prom_buckets(
                        &hist.negative_spans,
                        &hist.negative_deltas,
                        &hist.negative_counts,
                    ),
                ) else {
                    unreadable_hist += 1;
                    continue;
                };
                out.histograms_written += 1;
                exp_points.push(ExponentialHistogramDataPoint {
                    attributes: attrs.clone(),
                    start_time_unix_nano,
                    time_unix_nano,
                    count: hist.count,
                    sum: hist.sum.is_finite().then_some(hist.sum),
                    scale: hist.schema,
                    zero_count: hist.zero_count,
                    positive,
                    negative,
                    flags: 0,
                    exemplars: exemplars.clone(),
                    min: None,
                    max: None,
                    zero_threshold: hist.zero_threshold,
                });
            }
        }
        out.refuse(PrometheusRefusal::InvalidTimestamp, true, invalid_hist_ts);
        out.refuse(
            PrometheusRefusal::UnreadableHistogram,
            true,
            unreadable_hist,
        );

        if !exp_points.is_empty() {
            entry.push(OtlpMetric {
                name: metric_name.clone(),
                description: meta.map(|m| m.help.clone()).unwrap_or_default(),
                unit: meta.map(|m| m.unit.clone()).unwrap_or_default(),
                data: OtlpMetricData::ExponentialHistogram {
                    data_points: exp_points,
                    aggregation_temporality: 2,
                },
            });
        }
        if !explicit_points.is_empty() {
            entry.push(OtlpMetric {
                name: metric_name,
                description: meta.map(|m| m.help.clone()).unwrap_or_default(),
                unit: meta.map(|m| m.unit.clone()).unwrap_or_default(),
                data: OtlpMetricData::Histogram {
                    data_points: explicit_points,
                    aggregation_temporality: 2,
                },
            });
        }
    }

    let resource_metrics = grouped
        .into_iter()
        .filter(|(_, metrics)| !metrics.is_empty())
        .map(|((job, instance), metrics)| {
            let mut res_attrs = Vec::new();
            if !job.is_empty() {
                res_attrs.push(kv_str("service.name", job));
            }
            if !instance.is_empty() {
                res_attrs.push(kv_str("service.instance.id", instance));
            }
            ResourceMetrics {
                resource: (!res_attrs.is_empty()).then_some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-prometheus-remote-write".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();

    out.request = OtlpMetricsRequest { resource_metrics };
    out
}

// ============================================================================
// 2. Datadog Protobuf Series & Sketches (`agent_payload.proto`)
// ============================================================================

/// Parses Datadog tag strings (`"key:value"` or bare tags) into OTLP `KeyValue` attributes.
pub fn datadog_tags_to_key_values(tags: &[String], host: Option<&str>) -> Vec<KeyValue> {
    let mut keyed: Vec<(String, Vec<String>)> = Vec::new();
    let mut bare: Vec<String> = Vec::new();
    for tag in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let pair = tag
            .split_once(':')
            .map(|(k, v)| (k.trim(), v.trim()))
            .filter(|(k, _)| !k.is_empty());
        let Some((k, v)) = pair else {
            if !bare.iter().any(|seen| seen == tag) {
                bare.push(tag.to_string());
            }
            continue;
        };
        match keyed.iter_mut().find(|(seen, _)| seen == k) {
            Some((_, vals)) if vals.iter().any(|seen| seen == v) => {}
            Some((_, vals)) => vals.push(v.to_string()),
            None => keyed.push((k.to_string(), vec![v.to_string()])),
        }
    }
    let mut out = Vec::new();
    if let Some(h) = host.filter(|h| !h.is_empty()) {
        out.push(kv_str("host.name", h));
    }
    let mut has_datadog_tags = false;
    for (k, vals) in keyed {
        if k == "datadog.tags" {
            has_datadog_tags = true;
        }
        out.push(kv_str(k, vals.join(",")));
    }
    if !bare.is_empty() && !has_datadog_tags {
        out.push(kv_str("datadog.tags", bare.join(",")));
    }
    out
}

/// Decodes Datadog's protobuf `MetricPayload` (`/datadog/api/v2/series`) into an `OtlpMetricsRequest`.
pub fn decode_datadog_series_proto(
    bytes: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut metrics: Vec<OtlpMetric> = Vec::new();
    let now_ns = datetime_to_unix_nano(now);

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut sr = reader.read_submessage()?;
            let mut host = String::new();
            let mut device = String::new();
            let mut metric_name = String::new();
            let mut tags: Vec<String> = Vec::new();
            let mut points: Vec<(f64, i64)> = Vec::new();
            let mut metric_type: u64 = 0;
            let mut unit = String::new();
            while sr.has_remaining() {
                let (sf, swt) = sr.read_tag()?;
                match (sf, swt) {
                    (1, 2) => {
                        let mut rr = sr.read_submessage()?;
                        let mut rtype = String::new();
                        let mut rname = String::new();
                        while rr.has_remaining() {
                            let (rf, rwt) = rr.read_tag()?;
                            match (rf, rwt) {
                                (1, 2) => rtype = rr.read_string()?,
                                (2, 2) => rname = rr.read_string()?,
                                _ => rr.skip_field(rwt)?,
                            }
                        }
                        if rtype.eq_ignore_ascii_case("host") && host.is_empty() {
                            host = rname;
                        } else if rtype.eq_ignore_ascii_case("device") && device.is_empty() {
                            device = rname;
                        }
                    }
                    (2, 2) => metric_name = sr.read_string()?,
                    (3, 2) => tags.push(sr.read_string()?),
                    (4, 2) => {
                        let mut pr = sr.read_submessage()?;
                        let mut val = 0.0f64;
                        let mut ts_sec = 0i64;
                        while pr.has_remaining() {
                            let (pf, pwt) = pr.read_tag()?;
                            match (pf, pwt) {
                                (1, 1) => val = pr.read_f64()?,
                                (2, 0) => ts_sec = pr.read_varint()? as i64,
                                _ => pr.skip_field(pwt)?,
                            }
                        }
                        points.push((val, ts_sec));
                    }
                    (5, 0) => metric_type = sr.read_varint()?,
                    (6, 2) => unit = sr.read_string()?,
                    _ => sr.skip_field(swt)?,
                }
            }
            let metric_name = metric_name.trim().to_string();
            if metric_name.is_empty() || points.is_empty() {
                continue;
            }
            let mut attrs =
                datadog_tags_to_key_values(&tags, (!host.is_empty()).then_some(host.as_str()));
            if !device.is_empty() {
                attrs.push(kv_str("device.name", device));
            }
            let dps: Vec<NumberDataPoint> = points
                .into_iter()
                .filter(|(val, _)| val.is_finite())
                .map(|(val, ts_sec)| {
                    let time_unix_nano = if ts_sec > 0 {
                        (ts_sec as u64).saturating_mul(1_000_000_000)
                    } else {
                        now_ns
                    };
                    NumberDataPoint {
                        attributes: attrs.clone(),
                        start_time_unix_nano: 0,
                        time_unix_nano,
                        value: Some(NumberValue::Double(val)),
                        exemplars: Vec::new(),
                        flags: 0,
                    }
                })
                .collect();
            if dps.is_empty() {
                continue;
            }
            let data = if metric_type == 1 {
                OtlpMetricData::Sum {
                    data_points: dps,
                    aggregation_temporality: 1, // Delta
                    is_monotonic: true,
                }
            } else {
                OtlpMetricData::Gauge(dps)
            };
            metrics.push(OtlpMetric {
                name: metric_name,
                description: String::new(),
                unit,
                data,
            });
        } else {
            reader.skip_field(wt)?;
        }
    }

    Ok(wrap_single_resource_metrics(
        metrics,
        "oneuptime-datadog-series",
        None,
    ))
}

/// Decodes Datadog's protobuf `SketchPayload` (`/datadog/api/beta/sketches`) into
/// OTLP `Summary` points (preserving count, sum, min, avg/p50, max, host, and tags).
pub fn decode_datadog_sketches_proto(
    bytes: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut metrics: Vec<OtlpMetric> = Vec::new();
    let now_ns = datetime_to_unix_nano(now);

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut sr = reader.read_submessage()?;
            let mut metric_name = String::new();
            let mut host = String::new();
            let mut tags: Vec<String> = Vec::new();
            let mut summary_points: Vec<SummaryDataPoint> = Vec::new();

            while sr.has_remaining() {
                let (sf, swt) = sr.read_tag()?;
                match (sf, swt) {
                    (1, 2) => metric_name = sr.read_string()?,
                    (2, 2) => host = sr.read_string()?,
                    (4, 2) => tags.push(sr.read_string()?),
                    (3, 2) | (7, 2) => {
                        // Both Distribution (3) and Dogsketch (7) share fields 1..=6:
                        // ts=1, cnt=2, min=3, max=4, avg=5, sum=6
                        let mut dr = sr.read_submessage()?;
                        let mut ts = 0i64;
                        let mut cnt = 0i64;
                        let mut min = f64::NAN;
                        let mut max = f64::NAN;
                        let mut avg = f64::NAN;
                        let mut sum = 0.0f64;
                        while dr.has_remaining() {
                            let (df, dwt) = dr.read_tag()?;
                            match (df, dwt) {
                                (1, 0) => ts = dr.read_varint()? as i64,
                                (2, 0) => cnt = dr.read_varint()? as i64,
                                (3, 1) => min = dr.read_f64()?,
                                (4, 1) => max = dr.read_f64()?,
                                (5, 1) => avg = dr.read_f64()?,
                                (6, 1) => sum = dr.read_f64()?,
                                _ => dr.skip_field(dwt)?,
                            }
                        }
                        if cnt > 0 {
                            let time_unix_nano = if ts > 0 {
                                (ts as u64).saturating_mul(1_000_000_000)
                            } else {
                                now_ns
                            };
                            let mut quantiles = Vec::new();
                            if min.is_finite() {
                                quantiles.push(QuantileValue {
                                    quantile: 0.0,
                                    value: min,
                                });
                            }
                            if avg.is_finite() {
                                quantiles.push(QuantileValue {
                                    quantile: 0.5,
                                    value: avg,
                                });
                            }
                            if max.is_finite() {
                                quantiles.push(QuantileValue {
                                    quantile: 1.0,
                                    value: max,
                                });
                            }
                            summary_points.push(SummaryDataPoint {
                                attributes: Vec::new(),
                                start_time_unix_nano: 0,
                                time_unix_nano,
                                count: cnt as u64,
                                sum: if sum.is_finite() { sum } else { 0.0 },
                                quantile_values: quantiles,
                                flags: 0,
                            });
                        }
                    }
                    _ => sr.skip_field(swt)?,
                }
            }
            let metric_name = metric_name.trim().to_string();
            if metric_name.is_empty() || summary_points.is_empty() {
                continue;
            }
            let attrs =
                datadog_tags_to_key_values(&tags, (!host.is_empty()).then_some(host.as_str()));
            for sp in &mut summary_points {
                sp.attributes = attrs.clone();
            }
            metrics.push(OtlpMetric {
                name: metric_name,
                description: String::new(),
                unit: String::new(),
                data: OtlpMetricData::Summary(summary_points),
            });
        } else {
            reader.skip_field(wt)?;
        }
    }

    Ok(wrap_single_resource_metrics(
        metrics,
        "oneuptime-datadog-sketches",
        None,
    ))
}

fn wrap_single_resource_metrics(
    metrics: Vec<OtlpMetric>,
    scope_name: &str,
    service_name: Option<String>,
) -> OtlpMetricsRequest {
    if metrics.is_empty() {
        return OtlpMetricsRequest::default();
    }
    let resource = service_name
        .filter(|s| !s.trim().is_empty())
        .map(|s| OtlpResource {
            attributes: vec![kv_str("service.name", s)],
            dropped_attributes_count: 0,
        });
    OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource,
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: scope_name.to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

// ============================================================================
// 3. Datadog Traces (Protobuf `AgentPayload`, MessagePack v0.3/v0.4/v0.5, JSON)
// ============================================================================

#[derive(Debug, Default)]
struct RawDatadogSpan {
    service: String,
    name: String,
    resource: String,
    trace_id_low: u64,
    trace_id_hex: Option<String>,
    span_id: u64,
    parent_id: u64,
    start_ns: u64,
    duration_ns: u64,
    error: i32,
    span_type: String,
    meta: Vec<(String, String)>,
    metrics: Vec<(String, f64)>,
    env: String,
    host: String,
}

fn dd_trace_id_hex(low: u64, explicit_hex: Option<&str>, meta: &[(String, String)]) -> String {
    if let Some(hex) = explicit_hex.filter(|h| !h.is_empty()) {
        return normalize_hex_id(hex, 32).unwrap_or_else(|| format!("{low:032x}"));
    }
    // Datadog 128-bit trace ID stores the upper 64 bits in meta["_dd.p.tid"].
    let high_hex = meta
        .iter()
        .find(|(k, _)| k == "_dd.p.tid")
        .and_then(|(_, v)| normalize_hex_id(v, 16));
    if let Some(hi) = high_hex {
        format!("{hi}{low:016x}")
    } else if low != 0 {
        format!("{low:032x}")
    } else {
        Uuid::new_v4().simple().to_string()
    }
}

fn dd_span_id_hex(id: u64) -> String {
    if id != 0 {
        format!("{id:016x}")
    } else {
        Uuid::new_v4().simple().to_string()[..16].to_string()
    }
}

fn dd_span_kind(span_type: &str, meta: &[(String, String)]) -> i32 {
    if let Some((_, kind)) = meta.iter().find(|(k, _)| k == "span.kind") {
        return match kind.trim().to_ascii_lowercase().as_str() {
            "server" => 2,
            "client" => 3,
            "producer" => 4,
            "consumer" => 5,
            "internal" => 1,
            _ => 1,
        };
    }
    match span_type.trim().to_ascii_lowercase().as_str() {
        "web" => 2,
        "http" | "sql" | "db" | "cache" | "redis" | "grpc" => 3,
        "queue" | "worker" => 5,
        _ => 1,
    }
}

fn raw_datadog_spans_to_otlp(spans: Vec<RawDatadogSpan>, now: DateTime<Utc>) -> OtlpTracesRequest {
    let now_ns = datetime_to_unix_nano(now);
    let mut grouped: BTreeMap<(String, String, String), Vec<OtlpSpan>> = BTreeMap::new();

    for sp in spans {
        let trace_id = dd_trace_id_hex(sp.trace_id_low, sp.trace_id_hex.as_deref(), &sp.meta);
        let span_id = dd_span_id_hex(sp.span_id);
        let parent_span_id = if sp.parent_id != 0 {
            format!("{:016x}", sp.parent_id)
        } else {
            String::new()
        };
        let start = if sp.start_ns > 0 { sp.start_ns } else { now_ns };
        let end = start.saturating_add(sp.duration_ns);
        let display_name = if !sp.resource.trim().is_empty() {
            sp.resource.clone()
        } else if !sp.name.trim().is_empty() {
            sp.name.clone()
        } else {
            "dd.span".to_string()
        };
        let kind = dd_span_kind(&sp.span_type, &sp.meta);
        let mut attrs = Vec::new();
        if !sp.name.is_empty() {
            attrs.push(kv_str("datadog.operation", sp.name));
        }
        if !sp.resource.is_empty() {
            attrs.push(kv_str("datadog.resource", sp.resource));
        }
        if !sp.span_type.is_empty() {
            attrs.push(kv_str("datadog.type", sp.span_type));
        }
        let mut env = sp.env;
        let mut status_msg = String::new();
        let mut exc_type = String::new();
        let mut exc_msg = String::new();
        let mut exc_stack = String::new();
        for (k, v) in sp.meta {
            if k == "env" && env.is_empty() {
                env = v.clone();
            } else if k == "error.type" {
                exc_type = v.clone();
            } else if k == "error.message" || k == "error.msg" {
                exc_msg = v.clone();
                if status_msg.is_empty() {
                    status_msg = v.clone();
                }
            } else if k == "error.stack" {
                exc_stack = v.clone();
            }
            attrs.push(kv_str(k, v));
        }
        for (k, v) in sp.metrics {
            if v.is_finite() {
                attrs.push(kv_double(k, v));
            }
        }
        let mut events = Vec::new();
        if sp.error != 0 && (!exc_type.is_empty() || !exc_msg.is_empty() || !exc_stack.is_empty()) {
            let mut ev_attrs = Vec::new();
            if !exc_type.is_empty() {
                ev_attrs.push(kv_str("exception.type", exc_type));
            }
            if !exc_msg.is_empty() {
                ev_attrs.push(kv_str("exception.message", exc_msg));
            }
            if !exc_stack.is_empty() {
                ev_attrs.push(kv_str("exception.stacktrace", exc_stack));
            }
            events.push(OtlpSpanEvent {
                time_unix_nano: start,
                name: "exception".to_string(),
                attributes: ev_attrs,
                dropped_attributes_count: 0,
            });
        }

        let otlp_span = OtlpSpan {
            trace_id,
            span_id,
            trace_state: String::new(),
            parent_span_id,
            flags: 0,
            name: display_name,
            kind,
            start_time_unix_nano: start,
            end_time_unix_nano: end,
            attributes: attrs,
            dropped_attributes_count: 0,
            events,
            links: Vec::new(),
            status_code: if sp.error != 0 { 2 } else { 0 },
            status_message: status_msg,
        };

        let svc = if sp.service.trim().is_empty() {
            "unknown".to_string()
        } else {
            sp.service
        };
        grouped
            .entry((svc, env, sp.host))
            .or_default()
            .push(otlp_span);
    }

    let resource_spans = grouped
        .into_iter()
        .map(|((svc, env, host), spans)| {
            let mut res_attrs = vec![kv_str("service.name", svc)];
            if !env.is_empty() {
                res_attrs.push(kv_str("deployment.environment.name", env));
            }
            if !host.is_empty() {
                res_attrs.push(kv_str("host.name", host));
            }
            ResourceSpans {
                resource: Some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_spans: vec![ScopeSpans {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-datadog-traces".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    spans,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();

    OtlpTracesRequest { resource_spans }
}

/// Decodes Datadog trace payloads in JSON, MessagePack (v0.3/v0.4/v0.5), or
/// Protobuf (`datadog.trace.AgentPayload` on `/api/v0.2/traces`).
pub fn decode_datadog_traces_payload(
    content_type: &str,
    body: &[u8],
    is_agent_proto_route: bool,
    is_v05: bool,
    now: DateTime<Utc>,
) -> OtlpTracesRequest {
    if body.is_empty() {
        return OtlpTracesRequest::default();
    }
    let ct = content_type.to_ascii_lowercase();

    // 1. Explicit or fallback JSON
    if ct.contains("json")
        || (!ct.contains("protobuf")
            && !ct.contains("msgpack")
            && matches!(body.first(), Some(b'{' | b'[')))
    {
        if let Ok(val) = serde_json::from_slice::<Value>(body) {
            return decode_datadog_traces_json(&val, now);
        }
    }

    // 2. Protobuf AgentPayload (Datadog Agent `/api/v0.2/traces`)
    if ct.contains("protobuf") || is_agent_proto_route {
        if let Ok(spans) = decode_datadog_traces_proto(body) {
            if !spans.is_empty() {
                return raw_datadog_spans_to_otlp(spans, now);
            }
        }
    }

    // 3. MessagePack (Datadog tracers `/v0.3`, `/v0.4`, `/v0.5`)
    if let Ok(mp) = decode_msgpack(body, MSGPACK_DEFAULT_MAX_ELEMENTS, MSGPACK_MAX_DEPTH) {
        let spans = decode_datadog_traces_msgpack(&mp, is_v05);
        if !spans.is_empty() {
            return raw_datadog_spans_to_otlp(spans, now);
        }
    }

    // Fallback JSON try
    if let Ok(val) = serde_json::from_slice::<Value>(body) {
        return decode_datadog_traces_json(&val, now);
    }

    OtlpTracesRequest::default()
}

fn decode_datadog_traces_json(val: &Value, now: DateTime<Utc>) -> OtlpTracesRequest {
    let mut raw_spans = Vec::new();
    let traces: Vec<&Value> = if let Some(arr) = val.as_array() {
        arr.iter().collect()
    } else if let Some(payloads) = val.get("tracerPayloads").and_then(Value::as_array) {
        payloads.iter().collect()
    } else {
        vec![val]
    };

    for trace in traces {
        let spans: Vec<&Value> = if let Some(arr) = trace.as_array() {
            arr.iter().collect()
        } else if let Some(chunks) = trace.get("chunks").and_then(Value::as_array) {
            chunks
                .iter()
                .flat_map(|c| {
                    c.get("spans")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                })
                .collect()
        } else if let Some(arr) = trace.get("spans").and_then(Value::as_array) {
            arr.iter().collect()
        } else {
            vec![trace]
        };

        for sp in spans {
            let Some(obj) = sp.as_object() else { continue };
            let mut raw = RawDatadogSpan {
                service: obj
                    .get("service")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                name: obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("dd.span")
                    .to_string(),
                resource: obj
                    .get("resource")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                span_type: obj
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                start_ns: obj.get("start").and_then(Value::as_u64).unwrap_or(0),
                duration_ns: obj.get("duration").and_then(Value::as_u64).unwrap_or(0),
                error: obj.get("error").and_then(Value::as_i64).unwrap_or(0) as i32,
                ..RawDatadogSpan::default()
            };
            if let Some(tid) = obj.get("trace_id").or_else(|| obj.get("traceId")) {
                if let Some(n) = tid.as_u64() {
                    raw.trace_id_low = n;
                } else if let Some(s) = tid.as_str() {
                    if let Ok(n) = s.parse::<u64>() {
                        raw.trace_id_low = n;
                    } else {
                        raw.trace_id_hex = Some(s.to_string());
                    }
                }
            }
            if let Some(sid) = obj.get("span_id").or_else(|| obj.get("spanId")) {
                if let Some(n) = sid.as_u64() {
                    raw.span_id = n;
                } else if let Some(s) = sid.as_str() {
                    raw.span_id = s
                        .parse::<u64>()
                        .or_else(|_| u64::from_str_radix(s, 16))
                        .unwrap_or(0);
                }
            }
            if let Some(pid) = obj.get("parent_id").or_else(|| obj.get("parentId")) {
                if let Some(n) = pid.as_u64() {
                    raw.parent_id = n;
                } else if let Some(s) = pid.as_str() {
                    raw.parent_id = s
                        .parse::<u64>()
                        .or_else(|_| u64::from_str_radix(s, 16))
                        .unwrap_or(0);
                }
            }
            if let Some(meta) = obj.get("meta").and_then(Value::as_object) {
                for (k, v) in meta {
                    if let Some(s) = v.as_str() {
                        raw.meta.push((k.clone(), s.to_string()));
                    } else if !v.is_null() {
                        raw.meta.push((k.clone(), v.to_string()));
                    }
                }
            }
            if let Some(metrics) = obj.get("metrics").and_then(Value::as_object) {
                for (k, v) in metrics {
                    if let Some(n) = v.as_f64() {
                        raw.metrics.push((k.clone(), n));
                    }
                }
            }
            raw_spans.push(raw);
        }
    }

    raw_datadog_spans_to_otlp(raw_spans, now)
}

fn decode_datadog_traces_msgpack(val: &MsgpackValue, is_v05: bool) -> Vec<RawDatadogSpan> {
    let mut out = Vec::new();
    let Some(root) = val.as_array() else {
        return out;
    };

    // v0.5 wire shape: [ dictionary: [str, ...], traces: [ [ [12 fields], ... ], ... ] ]
    if is_v05
        || (root.len() == 2
            && root[0].as_array().is_some_and(|dict| {
                !dict.is_empty() && dict.iter().all(|item| item.as_str().is_some())
            })
            && root[1].as_array().is_some())
    {
        if let (Some(dict_arr), Some(traces_arr)) = (
            root.first().and_then(MsgpackValue::as_array),
            root.get(1).and_then(MsgpackValue::as_array),
        ) {
            let str_at = |v: Option<&MsgpackValue>| -> String {
                v.and_then(MsgpackValue::as_u64)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| dict_arr.get(i))
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            for trace in traces_arr {
                let Some(spans) = trace.as_array() else {
                    continue;
                };
                for sp in spans {
                    let Some(fields) = sp.as_array() else {
                        continue;
                    };
                    if fields.len() < 8 {
                        continue;
                    }
                    let mut raw = RawDatadogSpan {
                        service: str_at(fields.first()),
                        name: str_at(fields.get(1)),
                        resource: str_at(fields.get(2)),
                        trace_id_low: fields.get(3).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        span_id: fields.get(4).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        parent_id: fields.get(5).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        start_ns: fields.get(6).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        duration_ns: fields.get(7).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        error: fields.get(8).and_then(MsgpackValue::as_i64).unwrap_or(0) as i32,
                        span_type: str_at(fields.get(11)),
                        ..RawDatadogSpan::default()
                    };
                    if let Some(meta_entries) = fields.get(9).and_then(MsgpackValue::as_map) {
                        for (k, v) in meta_entries {
                            let ks = str_at(Some(k));
                            let vs = str_at(Some(v));
                            if !ks.is_empty() {
                                raw.meta.push((ks, vs));
                            }
                        }
                    }
                    if let Some(metric_entries) = fields.get(10).and_then(MsgpackValue::as_map) {
                        for (k, v) in metric_entries {
                            let ks = str_at(Some(k));
                            if !ks.is_empty() {
                                if let Some(n) = v.as_f64() {
                                    raw.metrics.push((ks, n));
                                }
                            }
                        }
                    }
                    out.push(raw);
                }
            }
            return out;
        }
    }

    // v0.3 / v0.4 wire shape: [ [ span_map, ... ], ... ]
    for trace in root {
        let spans = if let Some(arr) = trace.as_array() {
            arr
        } else if trace.as_map().is_some() {
            std::slice::from_ref(trace)
        } else {
            continue;
        };
        for sp in spans {
            if sp.as_map().is_none() {
                continue;
            }
            let mut raw = RawDatadogSpan {
                service: sp
                    .get_str_key("service")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                name: sp
                    .get_str_key("name")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("dd.span")
                    .to_string(),
                resource: sp
                    .get_str_key("resource")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("")
                    .to_string(),
                trace_id_low: sp
                    .get_str_key("trace_id")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                span_id: sp
                    .get_str_key("span_id")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                parent_id: sp
                    .get_str_key("parent_id")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                start_ns: sp
                    .get_str_key("start")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                duration_ns: sp
                    .get_str_key("duration")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                error: sp
                    .get_str_key("error")
                    .and_then(MsgpackValue::as_i64)
                    .unwrap_or(0) as i32,
                span_type: sp
                    .get_str_key("type")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("")
                    .to_string(),
                ..RawDatadogSpan::default()
            };
            if let Some(meta) = sp.get_str_key("meta").and_then(MsgpackValue::as_map) {
                for (k, v) in meta {
                    if let (Some(ks), Some(vs)) = (k.as_str(), v.as_str()) {
                        raw.meta.push((ks.to_string(), vs.to_string()));
                    }
                }
            }
            if let Some(metrics) = sp.get_str_key("metrics").and_then(MsgpackValue::as_map) {
                for (k, v) in metrics {
                    if let (Some(ks), Some(num)) = (k.as_str(), v.as_f64()) {
                        raw.metrics.push((ks.to_string(), num));
                    }
                }
            }
            out.push(raw);
        }
    }
    out
}

fn decode_datadog_traces_proto(bytes: &[u8]) -> Result<Vec<RawDatadogSpan>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut agent_host = String::new();
    let mut agent_env = String::new();
    let mut spans = Vec::new();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        match (field, wt) {
            (1, 2) => agent_host = reader.read_string()?,
            (2, 2) => agent_env = reader.read_string()?,
            (5, 2) => {
                // TracerPayload
                let mut tpr = reader.read_submessage()?;
                let mut tp_host = String::new();
                let mut tp_env = String::new();
                let mut chunks: Vec<&[u8]> = Vec::new();
                while tpr.has_remaining() {
                    let (f, w) = tpr.read_tag()?;
                    match (f, w) {
                        (6, 2) => chunks.push(tpr.read_bytes()?),
                        (8, 2) => tp_env = tpr.read_string()?,
                        (9, 2) => tp_host = tpr.read_string()?,
                        _ => tpr.skip_field(w)?,
                    }
                }
                let eff_host = if tp_host.is_empty() {
                    agent_host.clone()
                } else {
                    tp_host
                };
                let eff_env = if tp_env.is_empty() {
                    agent_env.clone()
                } else {
                    tp_env
                };
                for chunk_bytes in chunks {
                    let mut cr = ProtoReader::new(chunk_bytes);
                    while cr.has_remaining() {
                        let (cf, cw) = cr.read_tag()?;
                        if cf == 3 && cw == 2 {
                            let mut sp = read_datadog_proto_span(cr.read_submessage()?)?;
                            if sp.host.is_empty() {
                                sp.host = eff_host.clone();
                            }
                            if sp.env.is_empty() {
                                sp.env = eff_env.clone();
                            }
                            spans.push(sp);
                        } else {
                            cr.skip_field(cw)?;
                        }
                    }
                }
            }
            (11, 2) => {
                // IdxTracerPayload (v1 string table protocol)
                let mut idx_spans = read_datadog_idx_tracer_payload(
                    reader.read_submessage()?,
                    &agent_host,
                    &agent_env,
                )?;
                spans.append(&mut idx_spans);
            }
            _ => reader.skip_field(wt)?,
        }
    }
    Ok(spans)
}

fn read_datadog_proto_span(mut r: ProtoReader<'_>) -> Result<RawDatadogSpan, WireCodecError> {
    let mut sp = RawDatadogSpan::default();
    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 2) => sp.service = r.read_string()?,
            (2, 2) => sp.name = r.read_string()?,
            (3, 2) => sp.resource = r.read_string()?,
            (4, 0) => sp.trace_id_low = r.read_varint()?,
            (5, 0) => sp.span_id = r.read_varint()?,
            (6, 0) => sp.parent_id = r.read_varint()?,
            (7, 0) => sp.start_ns = r.read_varint()?,
            (8, 0) => sp.duration_ns = r.read_varint()?,
            (9, 0) => sp.error = r.read_varint()? as i32,
            (10, 2) => {
                let mut kv = r.read_submessage()?;
                let mut k = String::new();
                let mut v = String::new();
                while kv.has_remaining() {
                    let (kf, kw) = kv.read_tag()?;
                    match (kf, kw) {
                        (1, 2) => k = kv.read_string()?,
                        (2, 2) => v = kv.read_string()?,
                        _ => kv.skip_field(kw)?,
                    }
                }
                if !k.is_empty() {
                    sp.meta.push((k, v));
                }
            }
            (11, 2) => {
                let mut kv = r.read_submessage()?;
                let mut k = String::new();
                let mut v = 0.0f64;
                while kv.has_remaining() {
                    let (kf, kw) = kv.read_tag()?;
                    match (kf, kw) {
                        (1, 2) => k = kv.read_string()?,
                        (2, 1) => v = kv.read_f64()?,
                        _ => kv.skip_field(kw)?,
                    }
                }
                if !k.is_empty() {
                    sp.metrics.push((k, v));
                }
            }
            (12, 2) => sp.span_type = r.read_string()?,
            _ => r.skip_field(wt)?,
        }
    }
    Ok(sp)
}

fn read_datadog_idx_tracer_payload(
    mut r: ProtoReader<'_>,
    agent_host: &str,
    agent_env: &str,
) -> Result<Vec<RawDatadogSpan>, WireCodecError> {
    let mut strings: Vec<String> = Vec::new();
    let mut env_ref = 0usize;
    let mut host_ref = 0usize;
    let mut raw_chunks: Vec<&[u8]> = Vec::new();

    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 2) => strings.push(r.read_string()?),
            (7, 0) => env_ref = r.read_varint()? as usize,
            (8, 0) => host_ref = r.read_varint()? as usize,
            (11, 2) => raw_chunks.push(r.read_bytes()?),
            _ => r.skip_field(wt)?,
        }
    }

    let str_at = |idx: usize| -> String { strings.get(idx).cloned().unwrap_or_default() };
    let tp_env = {
        let s = str_at(env_ref);
        if s.is_empty() {
            agent_env.to_string()
        } else {
            s
        }
    };
    let tp_host = {
        let s = str_at(host_ref);
        if s.is_empty() {
            agent_host.to_string()
        } else {
            s
        }
    };

    let mut out = Vec::new();
    for chunk_bytes in raw_chunks {
        let mut cr = ProtoReader::new(chunk_bytes);
        let mut trace_id_hex: Option<String> = None;
        let mut raw_spans: Vec<&[u8]> = Vec::new();
        while cr.has_remaining() {
            let (cf, cw) = cr.read_tag()?;
            match (cf, cw) {
                (4, 2) => raw_spans.push(cr.read_bytes()?),
                (6, 2) => {
                    let b = cr.read_bytes()?;
                    if !b.is_empty() {
                        trace_id_hex = Some(hex::encode(b));
                    }
                }
                _ => cr.skip_field(cw)?,
            }
        }
        for sp_bytes in raw_spans {
            let mut sr = ProtoReader::new(sp_bytes);
            let mut sp = RawDatadogSpan {
                trace_id_hex: trace_id_hex.clone(),
                env: tp_env.clone(),
                host: tp_host.clone(),
                ..RawDatadogSpan::default()
            };
            while sr.has_remaining() {
                let (sf, sw) = sr.read_tag()?;
                match (sf, sw) {
                    (1, 0) => sp.service = str_at(sr.read_varint()? as usize),
                    (2, 0) => sp.name = str_at(sr.read_varint()? as usize),
                    (3, 0) => sp.resource = str_at(sr.read_varint()? as usize),
                    (4, 1) => sp.span_id = sr.read_fixed64()?,
                    (5, 0) => sp.parent_id = sr.read_varint()?,
                    (6, 1) => sp.start_ns = sr.read_fixed64()?,
                    (7, 0) => sp.duration_ns = sr.read_varint()?,
                    (8, 0) => sp.error = if sr.read_varint()? != 0 { 1 } else { 0 },
                    (10, 0) => sp.span_type = str_at(sr.read_varint()? as usize),
                    (13, 0) => {
                        let e = str_at(sr.read_varint()? as usize);
                        if !e.is_empty() {
                            sp.env = e;
                        }
                    }
                    _ => sr.skip_field(sw)?,
                }
            }
            out.push(sp);
        }
    }
    Ok(out)
}

// ============================================================================
// 4. Sentry Full OTLP Translator (Errors, Transactions + Child Spans, Logs, Check-ins, Feedback)
// ============================================================================

/// Result of translating a Sentry envelope or `/store` event into OTLP traces and logs.
#[derive(Debug, Default)]
pub struct DecodedSentryPayload {
    /// Envelope/event ID returned in `{"id": "..."}` (if any).
    pub event_id: Option<String>,
    /// Translated OTLP traces (error spans with `"exception"` events, transactions + child spans, span items).
    pub traces: OtlpTracesRequest,
    /// Translated OTLP logs (message events, Sentry log items, cron check-ins, user feedback).
    pub logs: OtlpLogsRequest,
}

/// Normalizes a hex ID (stripping hyphens, lowercasing, zero-padding to `len`).
/// Returns `None` if empty, non-hex, too long, or all zeros.
pub fn normalize_hex_id(raw: &str, len: usize) -> Option<String> {
    let stripped: String = raw.trim().chars().filter(|&c| c != '-').collect();
    if stripped.is_empty()
        || stripped.len() > len
        || !stripped.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let lower = stripped.to_ascii_lowercase();
    let padded = format!("{lower:0>len$}");
    padded.bytes().any(|b| b != b'0').then_some(padded)
}

fn sentry_timestamp_ns(value: Option<&Value>, fallback_ns: u64) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|secs| (secs * 1_000_000_000.0) as u64)
            .unwrap_or(fallback_ns),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                datetime_to_unix_nano(dt.with_timezone(&Utc))
            } else if let Ok(secs) = trimmed.parse::<f64>() {
                if secs.is_finite() && secs > 0.0 {
                    (secs * 1_000_000_000.0) as u64
                } else {
                    fallback_ns
                }
            } else {
                fallback_ns
            }
        }
        _ => fallback_ns,
    }
}

fn sentry_service_resource(ev: &Value, env_hdr: Option<&Value>) -> OtlpResource {
    let mut attrs = Vec::new();
    let release = ev
        .get("release")
        .and_then(Value::as_str)
        .or_else(|| {
            env_hdr
                .and_then(|h| h.get("release"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let environment = ev
        .get("environment")
        .and_then(Value::as_str)
        .or_else(|| {
            env_hdr
                .and_then(|h| h.get("environment"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let server_name = ev
        .get("server_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tag_service = ev.get("tags").and_then(Value::as_object).and_then(|tags| {
        tags.get("service.name")
            .or_else(|| tags.get("service"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let release_service = release
        .and_then(|r| r.split_once('@'))
        .map(|(name, _)| name.trim())
        .filter(|s| !s.is_empty());

    if let Some(svc) = tag_service.or(release_service) {
        attrs.push(kv_str("service.name", svc));
    }
    if let Some(rel) = release {
        attrs.push(kv_str("service.version", rel));
    }
    if let Some(env) = environment {
        attrs.push(kv_str("deployment.environment.name", env));
    }
    if let Some(host) = server_name {
        attrs.push(kv_str("host.name", host));
    }
    OtlpResource {
        attributes: attrs,
        dropped_attributes_count: 0,
    }
}

fn format_sentry_stacktrace(stacktrace: Option<&Value>) -> String {
    let Some(frames) = stacktrace
        .and_then(|s| s.get("frames"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut lines = Vec::with_capacity(frames.len());
    // Sentry orders frames oldest-first; display newest-first (standard traceback order)
    for frame in frames.iter().rev() {
        let func = frame
            .get("function")
            .and_then(Value::as_str)
            .unwrap_or("<anonymous>");
        let file = frame
            .get("filename")
            .or_else(|| frame.get("abs_path"))
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        let lineno = frame.get("lineno").and_then(Value::as_i64);
        let colno = frame.get("colno").and_then(Value::as_i64);
        let loc = match (lineno, colno) {
            (Some(l), Some(c)) => format!("{file}:{l}:{c}"),
            (Some(l), None) => format!("{file}:{l}"),
            _ => file.to_string(),
        };
        lines.push(format!("    at {func} ({loc})"));
    }
    lines.join("\n")
}

fn append_sentry_common_attrs(ev: &Value, attrs: &mut Vec<KeyValue>) {
    if let Some(eid) = ev.get("event_id").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.event_id", eid));
    }
    if let Some(platform) = ev.get("platform").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.platform", platform));
    }
    if let Some(rel) = ev.get("release").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.release", rel));
    }
    if let Some(env) = ev.get("environment").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.environment", env));
    }
    if let Some(tags) = ev.get("tags").and_then(Value::as_object) {
        for (k, v) in tags {
            if let Some(s) = v.as_str() {
                attrs.push(kv_str(k, s));
            } else if !v.is_null() {
                attrs.push(kv_str(k, v.to_string()));
            }
        }
    }
}

/// Translates a single Sentry event JSON object (error, transaction, or message) into OTLP spans/logs.
pub fn translate_sentry_event_value(
    ev: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(ev, env_hdr);

    if ev.get("type").and_then(Value::as_str) == Some("transaction") {
        translate_sentry_transaction(ev, resource, now_ns, out);
        return;
    }

    if let Some(values) = ev
        .get("exception")
        .and_then(|e| e.get("values"))
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
    {
        let ts_ns = sentry_timestamp_ns(ev.get("timestamp"), now_ns);
        let trace_ctx = ev.get("contexts").and_then(|c| c.get("trace"));
        let trace_id = trace_ctx
            .and_then(|t| t.get("trace_id"))
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 32))
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        let parent_span_id = trace_ctx
            .and_then(|t| t.get("span_id"))
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 16))
            .unwrap_or_default();
        let span_id = Uuid::new_v4().simple().to_string()[..16].to_string();

        let mut attrs = Vec::new();
        append_sentry_common_attrs(ev, &mut attrs);
        let mut events = Vec::with_capacity(values.len());
        let mut first_name = "Sentry Exception".to_string();

        for (i, exc) in values.iter().enumerate() {
            let exc_type = exc.get("type").and_then(Value::as_str).unwrap_or("Error");
            let exc_val = exc.get("value").and_then(Value::as_str).unwrap_or("");
            if i == 0 {
                first_name = if exc_val.is_empty() {
                    exc_type.to_string()
                } else {
                    format!("{exc_type}: {exc_val}")
                };
            }
            let stack = format_sentry_stacktrace(exc.get("stacktrace"));
            let mut ev_attrs = vec![
                kv_str("exception.type", exc_type),
                kv_str("exception.message", exc_val),
            ];
            if !stack.is_empty() {
                ev_attrs.push(kv_str("exception.stacktrace", stack));
            }
            events.push(OtlpSpanEvent {
                time_unix_nano: ts_ns,
                name: "exception".to_string(),
                attributes: ev_attrs,
                dropped_attributes_count: 0,
            });
        }

        let span = OtlpSpan {
            trace_id,
            span_id,
            trace_state: String::new(),
            parent_span_id,
            flags: 0,
            name: first_name,
            kind: 1,
            start_time_unix_nano: ts_ns,
            end_time_unix_nano: ts_ns,
            attributes: attrs,
            dropped_attributes_count: 0,
            events,
            links: Vec::new(),
            status_code: 2, // Error
            status_message: String::new(),
        };
        push_sentry_spans(out, resource, vec![span]);
        return;
    }

    // Message / generic event -> OTLP LogRecord
    let ts_ns = sentry_timestamp_ns(ev.get("timestamp"), now_ns);
    let msg = ev
        .get("message")
        .and_then(|m| {
            m.as_str()
                .or_else(|| m.get("formatted").and_then(Value::as_str))
        })
        .unwrap_or("Sentry event");
    let level_raw = ev.get("level").and_then(Value::as_str).unwrap_or("info");
    let sev_num = log_severity_number_from_text(level_raw).max(1);
    let sev_text = canonical_severity_text_for_number(sev_num).to_string();
    let trace_ctx = ev.get("contexts").and_then(|c| c.get("trace"));
    let trace_id = trace_ctx
        .and_then(|t| t.get("trace_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
        .unwrap_or_default();
    let span_id = trace_ctx
        .and_then(|t| t.get("span_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .unwrap_or_default();

    let mut attrs = Vec::new();
    append_sentry_common_attrs(ev, &mut attrs);
    let record = OtlpLogRecord {
        time_unix_nano: ts_ns,
        observed_time_unix_nano: now_ns,
        severity_number: sev_num,
        severity_text: sev_text,
        body: Some(AnyValue::String(msg.to_string())),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id,
        span_id,
        event_name: String::new(),
    };
    push_sentry_logs(out, resource, vec![record]);
}

fn translate_sentry_transaction(
    tx: &Value,
    resource: OtlpResource,
    now_ns: u64,
    out: &mut DecodedSentryPayload,
) {
    let tx_name = tx
        .get("transaction")
        .and_then(Value::as_str)
        .unwrap_or("sentry.transaction")
        .to_string();
    let trace_ctx = tx.get("contexts").and_then(|c| c.get("trace"));
    let trace_id = trace_ctx
        .and_then(|t| t.get("trace_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    let root_span_id = trace_ctx
        .and_then(|t| t.get("span_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..16].to_string());
    let root_parent_id = trace_ctx
        .and_then(|t| t.get("parent_span_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .unwrap_or_default();
    let start_ns = sentry_timestamp_ns(tx.get("start_timestamp"), now_ns);
    let end_ns = sentry_timestamp_ns(tx.get("timestamp"), start_ns).max(start_ns);
    let root_status_str = trace_ctx
        .and_then(|t| t.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let root_status_code = sentry_span_status(root_status_str);

    let mut root_attrs = Vec::new();
    append_sentry_common_attrs(tx, &mut root_attrs);
    if let Some(op) = trace_ctx.and_then(|t| t.get("op")).and_then(Value::as_str) {
        root_attrs.push(kv_str("sentry.op", op));
    }

    let mut spans = Vec::new();
    spans.push(OtlpSpan {
        trace_id: trace_id.clone(),
        span_id: root_span_id.clone(),
        trace_state: String::new(),
        parent_span_id: root_parent_id,
        flags: 0,
        name: tx_name,
        kind: 2, // Server / transaction root
        start_time_unix_nano: start_ns,
        end_time_unix_nano: end_ns,
        attributes: root_attrs,
        dropped_attributes_count: 0,
        events: Vec::new(),
        links: Vec::new(),
        status_code: root_status_code,
        status_message: String::new(),
    });

    // Emit every child span in `tx.spans[]`!
    if let Some(children) = tx.get("spans").and_then(Value::as_array) {
        for child in children {
            let Some(cobj) = child.as_object() else {
                continue;
            };
            let c_span_id = cobj
                .get("span_id")
                .and_then(Value::as_str)
                .and_then(|s| normalize_hex_id(s, 16))
                .unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..16].to_string());
            let c_parent_id = cobj
                .get("parent_span_id")
                .and_then(Value::as_str)
                .and_then(|s| normalize_hex_id(s, 16))
                .unwrap_or_else(|| root_span_id.clone());
            let c_op = cobj.get("op").and_then(Value::as_str).unwrap_or("");
            let c_desc = cobj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let c_name = if !c_desc.is_empty() {
                c_desc.to_string()
            } else if !c_op.is_empty() {
                c_op.to_string()
            } else {
                "sentry.span".to_string()
            };
            let c_start = sentry_timestamp_ns(cobj.get("start_timestamp"), start_ns);
            let c_end = sentry_timestamp_ns(cobj.get("timestamp"), c_start).max(c_start);
            let c_status = cobj
                .get("status")
                .and_then(Value::as_str)
                .map(sentry_span_status)
                .unwrap_or(0);
            let mut c_attrs = Vec::new();
            if !c_op.is_empty() {
                c_attrs.push(kv_str("sentry.op", c_op));
            }
            if let Some(data) = cobj.get("data").and_then(Value::as_object) {
                for (k, v) in data {
                    if let Some(s) = v.as_str() {
                        c_attrs.push(kv_str(k, s));
                    } else if let Some(n) = v.as_f64() {
                        c_attrs.push(kv_double(k, n));
                    } else if !v.is_null() {
                        c_attrs.push(kv_str(k, v.to_string()));
                    }
                }
            }
            spans.push(OtlpSpan {
                trace_id: trace_id.clone(),
                span_id: c_span_id,
                trace_state: String::new(),
                parent_span_id: c_parent_id,
                flags: 0,
                name: c_name,
                kind: 3, // Client/internal child span
                start_time_unix_nano: c_start,
                end_time_unix_nano: c_end,
                attributes: c_attrs,
                dropped_attributes_count: 0,
                events: Vec::new(),
                links: Vec::new(),
                status_code: c_status,
                status_message: String::new(),
            });
        }
    }

    push_sentry_spans(out, resource, spans);
}

fn sentry_span_status(status: &str) -> i32 {
    match status.trim().to_ascii_lowercase().as_str() {
        "" => 0,
        "ok" => 1,
        _ => 2,
    }
}

/// Translates Sentry envelope `"log"` item (`{"items": [...]}`).
pub fn translate_sentry_log_item(
    payload: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(payload, env_hdr);
    let Some(items) = payload.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut records = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let ts_ns = sentry_timestamp_ns(obj.get("timestamp"), now_ns);
        let sev_num = obj
            .get("severity_number")
            .and_then(Value::as_i64)
            .map(|n| n.clamp(0, 24) as i32)
            .filter(|&n| n > 0)
            .unwrap_or_else(|| {
                let lvl = obj.get("level").and_then(Value::as_str).unwrap_or("info");
                log_severity_number_from_text(lvl).max(9)
            });
        let sev_text = canonical_severity_text_for_number(sev_num).to_string();
        let body = obj
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let trace_id = obj
            .get("trace_id")
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 32))
            .unwrap_or_default();
        let mut attrs = Vec::new();
        if let Some(a_obj) = obj.get("attributes").and_then(Value::as_object) {
            for (k, v) in a_obj {
                let val_str = v
                    .get("value")
                    .and_then(|inner| {
                        inner
                            .as_str()
                            .map(ToString::to_string)
                            .or_else(|| Some(inner.to_string()))
                    })
                    .or_else(|| v.as_str().map(ToString::to_string))
                    .unwrap_or_else(|| v.to_string());
                attrs.push(kv_str(k, val_str));
            }
        }
        records.push(OtlpLogRecord {
            time_unix_nano: ts_ns,
            observed_time_unix_nano: now_ns,
            severity_number: sev_num,
            severity_text: sev_text,
            body: Some(AnyValue::String(body)),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id,
            span_id: String::new(),
            event_name: String::new(),
        });
    }
    if !records.is_empty() {
        push_sentry_logs(out, resource, records);
    }
}

/// Translates Sentry envelope `"check_in"` (Sentry Crons) into an OTLP log record.
pub fn translate_sentry_check_in(
    payload: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(payload, env_hdr);
    let slug = payload
        .get("monitor_slug")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("ok");
    let is_error = matches!(
        status.to_ascii_lowercase().as_str(),
        "error" | "missed" | "timeout"
    );
    let sev_num = if is_error { 17 } else { 9 };
    let mut attrs = vec![
        kv_str("sentry.monitor.slug", slug),
        kv_str("sentry.check_in.status", status),
    ];
    if let Some(id) = payload.get("check_in_id").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.check_in.id", id));
    }
    if let Some(dur) = payload.get("duration").and_then(Value::as_f64) {
        attrs.push(kv_double("sentry.check_in.duration", dur));
    }
    let record = OtlpLogRecord {
        time_unix_nano: now_ns,
        observed_time_unix_nano: now_ns,
        severity_number: sev_num,
        severity_text: canonical_severity_text_for_number(sev_num).to_string(),
        body: Some(AnyValue::String(format!("Cron check-in {slug}: {status}"))),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: String::new(),
        span_id: String::new(),
        event_name: "sentry.check_in".to_string(),
    };
    push_sentry_logs(out, resource, vec![record]);
}

/// Translates Sentry envelope `"feedback"` / `"user_report"` into an OTLP log record.
pub fn translate_sentry_feedback(
    payload: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(payload, env_hdr);
    let feedback_ctx = payload.get("contexts").and_then(|c| c.get("feedback"));
    let msg = feedback_ctx
        .and_then(|f| f.get("message"))
        .or_else(|| payload.get("comments"))
        .or_else(|| payload.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("User feedback");
    let mut attrs = Vec::new();
    if let Some(assoc) = feedback_ctx
        .and_then(|f| f.get("associated_event_id"))
        .or_else(|| payload.get("event_id"))
        .and_then(Value::as_str)
    {
        attrs.push(kv_str("sentry.feedback.associated_event_id", assoc));
    }
    let record = OtlpLogRecord {
        time_unix_nano: sentry_timestamp_ns(payload.get("timestamp"), now_ns),
        observed_time_unix_nano: now_ns,
        severity_number: 9,
        severity_text: "Information".to_string(),
        body: Some(AnyValue::String(msg.to_string())),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: String::new(),
        span_id: String::new(),
        event_name: "sentry.feedback".to_string(),
    };
    push_sentry_logs(out, resource, vec![record]);
}

fn push_sentry_spans(out: &mut DecodedSentryPayload, resource: OtlpResource, spans: Vec<OtlpSpan>) {
    if spans.is_empty() {
        return;
    }
    out.traces.resource_spans.push(ResourceSpans {
        resource: (!resource.attributes.is_empty()).then_some(resource),
        scope_spans: vec![ScopeSpans {
            scope: Some(InstrumentationScope {
                name: "oneuptime-sentry".to_string(),
                ..InstrumentationScope::default()
            }),
            spans,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    });
}

fn push_sentry_logs(
    out: &mut DecodedSentryPayload,
    resource: OtlpResource,
    records: Vec<OtlpLogRecord>,
) {
    if records.is_empty() {
        return;
    }
    out.logs.resource_logs.push(ResourceLogs {
        resource: (!resource.attributes.is_empty()).then_some(resource),
        scope_logs: vec![ScopeLogs {
            scope: Some(InstrumentationScope {
                name: "oneuptime-sentry".to_string(),
                ..InstrumentationScope::default()
            }),
            log_records: records,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    });
}

/// Converts a JSON map of string/primitive attributes into OTLP `KeyValue` attributes.
pub fn json_map_to_key_values(map: &Map<String, Value>) -> Vec<KeyValue> {
    let mut out = Vec::with_capacity(map.len());
    for (k, v) in map {
        match v {
            Value::String(s) => out.push(kv_str(k, s)),
            Value::Bool(b) => out.push(KeyValue {
                key: k.clone(),
                value: AnyValue::Bool(*b),
            }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    out.push(KeyValue {
                        key: k.clone(),
                        value: AnyValue::Int(i),
                    });
                } else if let Some(f) = n.as_f64() {
                    out.push(kv_double(k, f));
                }
            }
            Value::Null => {}
            other => out.push(kv_str(k, other.to_string())),
        }
    }
    out
}
