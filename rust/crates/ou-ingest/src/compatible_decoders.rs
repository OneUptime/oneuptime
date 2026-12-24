//! Full wire-format decoders & OTLP translators for compatible observability protocols:
//! - Prometheus Remote Write 1.0 (`prometheus.WriteRequest`) and 2.0 (`io.prometheus.write.v2.Request`)
//!   including native histograms (exponential & custom-bucket), exemplars, and metric metadata
//! - Datadog Series v1/v2 (JSON + protobuf `MetricPayload`) and Sketches (protobuf `SketchPayload` + JSON)
//! - Datadog Traces (protobuf `AgentPayload` + `IdxTracerPayload`, MessagePack v0.3/v0.4/v0.5, JSON)
//! - Sentry Envelopes & Store (error events with stacktraces, transactions + child spans, logs,
//!   check-ins, user feedback, standalone spans)

use crate::otlp_bridge::kv_str;
use crate::wire::{ProtoReader, WireCodecError};
use ou_telemetry::otlp_codec::{
    ExponentialBuckets, ExponentialHistogramDataPoint, HistogramDataPoint, InstrumentationScope,
    KeyValue, NumberDataPoint, NumberValue, OtlpExemplar, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpResource, ResourceMetrics, ScopeMetrics,
};
use ou_telemetry::unpacked::{attributes_bytes, Unpacked, UnpackedTooLarge};
use std::collections::{BTreeMap, HashMap};

mod datadog;
mod sentry;
pub use datadog::*;
pub use sentry::*;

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
    let mut unpacked = Unpacked::default();
    let (series_list, family_meta) = if is_v2 {
        read_prometheus_v2_wire(proto_bytes, &mut unpacked)?
    } else {
        read_prometheus_v1_wire(proto_bytes)?
    };
    Ok(translate_prometheus_series(
        series_list,
        &family_meta,
        &mut unpacked,
    )?)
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
    unpacked: &mut Unpacked,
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
                                ex.labels.push((unpacked.copy(k)?, unpacked.copy(v)?));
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
                        help: unpacked.copy(symbols.get(help_ref).map_or("", String::as_str))?,
                        unit: unpacked.copy(symbols.get(unit_ref).map_or("", String::as_str))?,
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
                    if s.metric_name.is_none() {
                        s.metric_name = Some(unpacked.copy(v)?);
                    }
                } else if k.is_empty() {
                    s.unnamed_or_invalid_label |= !v.is_empty();
                } else if !v.is_empty() {
                    s.labels.push((unpacked.copy(k)?, unpacked.copy(v)?));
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
    unpacked: &mut Unpacked,
) -> Result<DecodedPrometheusWrite, UnpackedTooLarge> {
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

        // Every point has its own copy of the labels and the exemplars, and each of the at most
        // three metrics one of the name, the help text and the unit.
        let texts = meta.map_or(0, |meta| meta.help.len() + meta.unit.len()) + metric_name.len();
        unpacked.add(3 * texts)?;
        let of_a_point = exemplars
            .iter()
            .map(|exemplar| attributes_bytes(&exemplar.filtered_attributes))
            .fold(attributes_bytes(&attrs), usize::saturating_add);
        unpacked.records(series.samples.len() + series.histograms.len(), of_a_point)?;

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
                unpacked.add(size_of_val(pos.bucket_counts.as_slice()))?;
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
                unpacked.add(size_of_val(positive.bucket_counts.as_slice()))?;
                unpacked.add(size_of_val(negative.bucket_counts.as_slice()))?;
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
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ProtoWriter;

    fn zigzag64(v: i64) -> u64 {
        ((v << 1) ^ (v >> 63)) as u64
    }

    fn zigzag32(v: i32) -> u64 {
        u64::from(((v << 1) ^ (v >> 31)) as u32)
    }

    fn write_prom_label(w: &mut ProtoWriter, k: &str, v: &str) {
        let mut lw = ProtoWriter::new();
        lw.write_string_field(1, k);
        lw.write_string_field(2, v);
        w.write_bytes_field(1, &lw.into_bytes());
    }

    fn encode_span(offset: i32, length: u32) -> Vec<u8> {
        let mut sw = ProtoWriter::new();
        sw.write_varint_field(1, zigzag32(offset));
        sw.write_varint_field(2, u64::from(length));
        sw.into_bytes()
    }

    #[test]
    fn decodes_prometheus_v1_metrics_metadata_exemplars_native_histograms_and_refusals() {
        assert!(is_prometheus_v2_content_type(
            "application/x-protobuf;proto=io.prometheus.write.v2.Request"
        ));
        assert!(!is_prometheus_v2_content_type("application/x-protobuf"));

        let mut req = ProtoWriter::new();

        // Series 1: Counter with exemplar, valid sample, negative ts sample, NaN staleness, and exponential histogram
        let mut ts1 = ProtoWriter::new();
        write_prom_label(&mut ts1, "__name__", "http_requests_total");
        write_prom_label(&mut ts1, "job", "api");
        write_prom_label(&mut ts1, "instance", "10.0.0.1:8080");
        write_prom_label(&mut ts1, "le", "0.5");
        // valid sample
        let mut s1 = ProtoWriter::new();
        s1.write_f64_field(1, 42.0);
        s1.write_varint_field(2, 1_700_000_000_000);
        ts1.write_bytes_field(2, &s1.into_bytes());
        // NaN staleness sample (counted, skipped from points)
        let mut s_nan = ProtoWriter::new();
        s_nan.write_f64_field(1, f64::NAN);
        s_nan.write_varint_field(2, 1_700_000_001_000);
        ts1.write_bytes_field(2, &s_nan.into_bytes());
        // negative ts sample (refused)
        let mut s_neg = ProtoWriter::new();
        s_neg.write_f64_field(1, 1.0);
        s_neg.write_varint_field(2, (-5i64) as u64);
        ts1.write_bytes_field(2, &s_neg.into_bytes());
        // exemplar with trace_id & span_id
        let mut ex = ProtoWriter::new();
        write_prom_label(&mut ex, "trace_id", "0123456789abcdef0123456789abcdef");
        write_prom_label(&mut ex, "span_id", "0123456789abcdef");
        ex.write_f64_field(2, 0.25);
        ex.write_varint_field(3, 1_700_000_000_000);
        ts1.write_bytes_field(3, &ex.into_bytes());
        // exponential native histogram (int deltas + negative float counts + multi-span gap)
        let mut h1 = ProtoWriter::new();
        h1.write_varint_field(1, 10);
        h1.write_f64_field(3, 12.5);
        h1.write_varint_field(4, zigzag32(2));
        h1.write_f64_field(5, 0.001);
        h1.write_varint_field(6, 2);
        h1.write_bytes_field(11, &encode_span(1, 2));
        h1.write_bytes_field(11, &encode_span(2, 1));
        h1.write_varint_field(12, zigzag64(3));
        h1.write_varint_field(12, zigzag64(-1));
        h1.write_varint_field(12, zigzag64(2));
        h1.write_bytes_field(8, &encode_span(0, 2));
        h1.write_f64_field(10, 1.4);
        h1.write_f64_field(10, -2.0);
        h1.write_varint_field(15, 1_700_000_000_000);
        h1.write_varint_field(17, 1_699_999_000_000);
        ts1.write_bytes_field(4, &h1.into_bytes());
        // custom-bucket histogram (schema == -53) + float count/zero_count + packed counts/bounds
        let mut h2 = ProtoWriter::new();
        h2.write_f64_field(2, 5.0);
        h2.write_f64_field(3, 7.5);
        h2.write_varint_field(4, zigzag32(-53));
        h2.write_f64_field(7, 1.0);
        h2.write_bytes_field(11, &encode_span(0, 2));
        let mut packed_pos_counts = Vec::new();
        packed_pos_counts.extend_from_slice(&2.0f64.to_le_bytes());
        packed_pos_counts.extend_from_slice(&3.0f64.to_le_bytes());
        h2.write_bytes_field(13, &packed_pos_counts);
        let mut packed_bounds = Vec::new();
        packed_bounds.extend_from_slice(&0.1f64.to_le_bytes());
        packed_bounds.extend_from_slice(&1.0f64.to_le_bytes());
        h2.write_bytes_field(16, &packed_bounds);
        h2.write_varint_field(15, 1_700_000_000_000);
        ts1.write_bytes_field(4, &h2.into_bytes());
        // unreadable histogram (too few deltas for span length) + negative ts histogram
        let mut h_bad = ProtoWriter::new();
        h_bad.write_varint_field(4, zigzag32(0));
        h_bad.write_bytes_field(11, &encode_span(0, 5));
        h_bad.write_varint_field(15, 1_700_000_000_000);
        ts1.write_bytes_field(4, &h_bad.into_bytes());
        let mut h_bad_custom = ProtoWriter::new();
        h_bad_custom.write_varint_field(4, zigzag32(-53));
        h_bad_custom.write_bytes_field(11, &encode_span(0, 5));
        h_bad_custom.write_varint_field(15, 1_700_000_000_000);
        ts1.write_bytes_field(4, &h_bad_custom.into_bytes());
        let mut h_neg = ProtoWriter::new();
        h_neg.write_varint_field(15, (-1i64) as u64);
        ts1.write_bytes_field(4, &h_neg.into_bytes());
        req.write_bytes_field(1, &ts1.into_bytes());

        // Series 2: non-monotonic _sum metric
        let mut ts2 = ProtoWriter::new();
        write_prom_label(&mut ts2, "__name__", "req_duration_sum");
        let mut s2 = ProtoWriter::new();
        s2.write_f64_field(1, 3.5);
        s2.write_varint_field(2, 1_700_000_000_000);
        ts2.write_bytes_field(2, &s2.into_bytes());
        req.write_bytes_field(1, &ts2.into_bytes());

        // Series 3: missing __name__ (refused)
        let mut ts3 = ProtoWriter::new();
        write_prom_label(&mut ts3, "env", "prod");
        let mut s3 = ProtoWriter::new();
        s3.write_f64_field(1, 1.0);
        s3.write_varint_field(2, 1_700_000_000_000);
        ts3.write_bytes_field(2, &s3.into_bytes());
        req.write_bytes_field(1, &ts3.into_bytes());

        // Series 4: unnamed label (refused)
        let mut ts4 = ProtoWriter::new();
        write_prom_label(&mut ts4, "__name__", "bad_lbl");
        write_prom_label(&mut ts4, "", "oops");
        let mut s4 = ProtoWriter::new();
        s4.write_f64_field(1, 1.0);
        s4.write_varint_field(2, 1_700_000_000_000);
        ts4.write_bytes_field(2, &s4.into_bytes());
        req.write_bytes_field(1, &ts4.into_bytes());

        // Metadata entries covering Counter(1), Gauge(2), Histogram(3), Summary(5), Unknown(99)
        for (kind, family, help, unit) in [
            (1u64, "http_requests", "Total HTTP requests", "1"),
            (2, "cpu_usage", "CPU", "%"),
            (3, "req_duration", "Dur", "s"),
            (5, "lat_summary", "Lat", "s"),
            (99, "misc", "Misc", ""),
        ] {
            let mut m = ProtoWriter::new();
            m.write_varint_field(1, kind);
            m.write_string_field(2, family);
            m.write_string_field(4, help);
            m.write_string_field(5, unit);
            req.write_bytes_field(3, &m.into_bytes());
        }

        let decoded = decode_prometheus_remote_write(&req.into_bytes(), false).ok();
        assert!(decoded.is_some());
        if let Some(d) = decoded {
            assert_eq!(d.samples_written, 3);
            assert_eq!(d.histograms_written, 2);
            assert_eq!(d.exemplars_written, 1);
            let refusal = d.refusal_text();
            assert!(refusal.is_some());
            if let Some(msg) = refusal {
                assert!(msg.contains("negative timestamp"));
                assert!(msg.contains("buckets cannot be read"));
                assert!(msg.contains("no metric name"));
                assert!(msg.contains("label that has no name"));
            }
        }
    }

    #[test]
    fn decodes_prometheus_v2_wire_symbols_created_ts_exemplars_metadata_and_invalid_refs() {
        let mut req = ProtoWriter::new();
        // Symbol table (field 4): 0="", 1="__name__", 2="jobs_created", 3="jobs_active",
        // 4="job", 5="worker", 6="trace_id", 7="abcdef0123456789abcdef0123456789", 8="help text", 9="items"
        for sym in [
            "",
            "__name__",
            "jobs_created",
            "jobs_active",
            "job",
            "worker",
            "trace_id",
            "abcdef0123456789abcdef0123456789",
            "help text",
            "items",
        ] {
            req.write_string_field(4, sym);
        }

        // Valid v2 series with packed label_refs, sample + start_ts, exemplar, metadata, created_ts
        let mut ts = ProtoWriter::new();
        let mut packed_refs = ProtoWriter::new();
        for r in [1u64, 3, 4, 5] {
            packed_refs.write_raw_varint(r);
        }
        ts.write_bytes_field(1, &packed_refs.into_bytes());
        let mut s = ProtoWriter::new();
        s.write_f64_field(1, 9.0);
        s.write_varint_field(2, 1_700_000_000_000);
        s.write_varint_field(3, 0);
        ts.write_bytes_field(2, &s.into_bytes());
        let mut ex = ProtoWriter::new();
        let mut ex_refs = ProtoWriter::new();
        ex_refs.write_raw_varint(6);
        ex_refs.write_raw_varint(7);
        ex.write_bytes_field(1, &ex_refs.into_bytes());
        ex.write_f64_field(2, 9.0);
        ex.write_varint_field(3, 1_700_000_000_000);
        ts.write_bytes_field(4, &ex.into_bytes());
        let mut meta = ProtoWriter::new();
        meta.write_varint_field(1, 2); // Gauge
        meta.write_varint_field(3, 8);
        meta.write_varint_field(4, 9);
        ts.write_bytes_field(5, &meta.into_bytes());
        ts.write_varint_field(6, 1_699_000_000_000);
        req.write_bytes_field(5, &ts.into_bytes());

        // Invalid odd label_refs + out-of-range symbol refs series
        let mut bad_odd = ProtoWriter::new();
        bad_odd.write_varint_field(1, 1);
        let mut s_bad = ProtoWriter::new();
        s_bad.write_f64_field(1, 1.0);
        s_bad.write_varint_field(2, 1_700_000_000_000);
        bad_odd.write_bytes_field(2, &s_bad.into_bytes());
        req.write_bytes_field(5, &bad_odd.into_bytes());

        let mut bad_oob = ProtoWriter::new();
        bad_oob.write_varint_field(1, 99);
        bad_oob.write_varint_field(1, 100);
        bad_oob.write_varint_field(1, 0);
        bad_oob.write_varint_field(1, 5);
        let mut s_oob = ProtoWriter::new();
        s_oob.write_f64_field(1, 1.0);
        s_oob.write_varint_field(2, 1_700_000_000_000);
        bad_oob.write_bytes_field(2, &s_oob.into_bytes());
        req.write_bytes_field(5, &bad_oob.into_bytes());

        let decoded = decode_prometheus_remote_write(&req.into_bytes(), true).ok();
        assert!(decoded.is_some());
        if let Some(d) = decoded {
            assert_eq!(d.samples_written, 1);
            assert_eq!(d.exemplars_written, 1);
            assert!(d.refusal_text().is_some());
            assert_eq!(d.request.resource_metrics.len(), 1);
        }

        // Bucket span overflow rejection (> 65_536 buckets & gap > 65_536)
        assert!(decode_prom_buckets(
            &[RawPromBucketSpan {
                offset: 0,
                length: 70_000
            }],
            &[],
            &[]
        )
        .is_err());
        assert!(decode_prom_buckets(
            &[
                RawPromBucketSpan {
                    offset: 0,
                    length: 1
                },
                RawPromBucketSpan {
                    offset: 70_000,
                    length: 1
                }
            ],
            &[1, 1],
            &[]
        )
        .is_err());
        assert!(decode_prom_buckets(
            &[RawPromBucketSpan {
                offset: 0,
                length: 2
            }],
            &[],
            &[1.0]
        )
        .is_err());
    }
}
