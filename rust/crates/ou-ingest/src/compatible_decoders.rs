//! Prometheus Remote Write 1.0 (`prometheus.WriteRequest`) and 2.0
//! (`io.prometheus.write.v2.Request`) as OTLP metrics, including native histograms (exponential &
//! custom-bucket), exemplars and metric metadata.

use crate::otlp_bridge::kv_str;
use crate::otlp_fields;
use crate::wire::{ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_runtime::turns::out_of_the_way;
use ou_telemetry::kept_times::{is_metric_left_out, max_age_days};
use ou_telemetry::otlp_codec::{
    ExponentialBuckets, ExponentialHistogramDataPoint, HistogramDataPoint, InstrumentationScope,
    KeyValue, NumberDataPoint, NumberValue, OtlpExemplar, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpResource, ResourceMetrics, ScopeMetrics,
};
use ou_telemetry::unpacked::{attributes_bytes, Unpacked, UnpackedTooLarge};
use prometheus_types::KnownTypes;
pub use prometheus_types::PrometheusTypes;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

mod prometheus_types;

/// Why Prometheus Remote Write refuses samples or native histograms (`PrometheusRefusalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrometheusRefusal {
    /// Series has no `__name__` label.
    MissingName,
    /// Series has a label without a name or an out-of-range v2 symbol reference.
    InvalidLabels,
    /// Sample or histogram carries a negative timestamp.
    InvalidTimestamp,
    /// Sample or histogram is older than what is stored under its own time.
    TooOld,
    /// Native histogram spans/buckets are malformed.
    UnreadableHistogram,
}

impl PrometheusRefusal {
    fn words(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::MissingName => "of series with no metric name (__name__)",
            Self::InvalidLabels => {
                "of series with a label that has no name, or a label reference outside the symbols"
            }
            Self::InvalidTimestamp => "with a negative timestamp",
            Self::TooOld => return format!("of more than {} days ago", max_age_days()).into(),
            Self::UnreadableHistogram => "whose buckets cannot be read",
        })
    }
}

/// Decoded Prometheus Remote Write 1.0 or 2.0 request as a typed `OtlpMetricsRequest`
/// plus exact accepted/refused counters matching Prometheus Remote Write 2.0 headers.
#[derive(Debug, Default)]
pub(crate) struct DecodedPrometheusWrite {
    /// Translated OTLP metrics request ready for `ingest_otlp_metrics`.
    pub(crate) request: OtlpMetricsRequest,
    /// Accepted scalar samples (including NaN staleness markers & `_created`).
    pub(crate) samples_written: usize,
    /// Accepted native histograms.
    pub(crate) histograms_written: usize,
    /// Accepted exemplars linked to samples.
    pub(crate) exemplars_written: usize,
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

    fn refuse_series(&mut self, reason: PrometheusRefusal, series: &RawPromSeries) {
        self.refuse(reason, false, series.samples.len());
        self.refuse(reason, true, series.histograms.len());
    }

    /// Plain-text description of partial-write refusals (HTTP 400), or `None` when none refused.
    pub(crate) fn refusal_text(&self) -> Option<String> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum PromMetricKind {
    Counter,
    Gauge,
    GaugeHistogram,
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
    count: f64,
    sum: f64,
    schema: i32,
    zero_threshold: f64,
    zero_count: f64,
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

/// Whether a request with this `Content-Type` is remote write 2.0, not 1.0, which names its
/// message or none. `None` for a message that is not read (Node's `versionOf`).
pub(crate) fn is_prometheus_v2(content_type: &str) -> Option<bool> {
    let proto = content_type.split(';').skip(1).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        let is_proto = name.trim().eq_ignore_ascii_case("proto");
        is_proto.then(|| value.trim().trim_matches('"'))
    });
    match proto {
        None | Some("prometheus.WriteRequest") => Some(false),
        Some("io.prometheus.write.v2.Request") => Some(true),
        Some(_) => None,
    }
}

/// A remote write request as it came.
#[derive(Debug)]
pub(crate) struct PrometheusRequest {
    is_v2: bool,
    /// How long its protobuf was.
    bytes: usize,
    series: Vec<RawPromSeries>,
    /// What 1.0 says of families of metrics; 2.0 says it with each series.
    families: Vec<(String, PromMetadata)>,
    unpacked: Unpacked,
}

impl PrometheusRequest {
    /// Whether a request holds any series, found without reading them. One that cannot be read
    /// that far holds none.
    pub(crate) fn holds_series(proto_bytes: &[u8], is_v2: bool) -> bool {
        let series = if is_v2 { 5 } else { 1 };
        let mut reader = ProtoReader::new(proto_bytes);
        while reader.has_remaining() {
            match reader.read_tag() {
                Ok((field, _)) if field == series => return true,
                Ok((_, wire_type)) if reader.skip_field(wire_type).is_ok() => {}
                _ => return false,
            }
        }
        false
    }

    /// Reads the protobuf bytes of a request in version 1.0 or 2.0.
    pub(crate) fn read(proto_bytes: &[u8], is_v2: bool) -> Result<Self, WireCodecError> {
        let mut unpacked = Unpacked::default();
        let (series, families) = if is_v2 {
            let series = read_prometheus_v2_wire(proto_bytes, &mut unpacked)?;
            (series, Vec::new())
        } else {
            read_prometheus_v1_wire(proto_bytes)?
        };
        Ok(Self {
            is_v2,
            bytes: proto_bytes.len(),
            series,
            families,
            unpacked,
        })
    }

    /// The request's series as OTLP metrics. In version 1.0 their types are mostly those that the
    /// project's requests before it brought, which are in `types`; this one's are kept there too.
    pub(crate) async fn into_metrics(
        self,
        types: &PrometheusTypes,
        project_id: &str,
    ) -> Result<DecodedPrometheusWrite, WireCodecError> {
        let known = if self.is_v2 {
            Arc::default()
        } else {
            types.known_with(project_id, &self.families).await
        };
        let bytes = self.bytes;
        Ok(out_of_the_way(bytes, || translate_prometheus_series(self, &known)).await?)
    }
}

type SeriesAndFamilies = (Vec<RawPromSeries>, Vec<(String, PromMetadata)>);

fn read_prometheus_v1_wire(proto_bytes: &[u8]) -> Result<SeriesAndFamilies, WireCodecError> {
    let mut reader = ProtoReader::new(proto_bytes);
    let mut series_list = Vec::new();
    let mut families = Vec::new();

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
                let mut kind = None;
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
                    families.push((family, PromMetadata { kind, help, unit }));
                }
            }
            _ => reader.skip_field(wt)?,
        }
    }

    Ok((series_list, families))
}

fn read_prometheus_v2_wire(
    proto_bytes: &[u8],
    unpacked: &mut Unpacked,
) -> Result<Vec<RawPromSeries>, WireCodecError> {
    let mut reader = ProtoReader::new(proto_bytes);
    let mut symbols: Vec<String> = Vec::new();
    let mut series = Vec::new();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        match (field, wt) {
            (4, 2) => symbols.push(reader.read_string()?),
            (5, 2) => series.push(reader.read_submessage()?),
            _ => reader.skip_field(wt)?,
        }
    }

    let mut series_list = Vec::with_capacity(series.len());
    for mut ts in series {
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
                    let (pairs, left_over) = ex_refs.as_chunks::<2>();
                    let labels: Option<Vec<(&String, &String)>> = pairs
                        .iter()
                        .map(|[k, v]| Some((symbols.get(*k as usize)?, symbols.get(*v as usize)?)))
                        .collect();
                    // One whose labels are not among the symbols names no trace.
                    if let (Some(labels), []) = (labels, left_over) {
                        for (k, v) in labels {
                            if !k.is_empty() && !v.is_empty() {
                                ex.labels.push((unpacked.copy(k)?, unpacked.copy(v)?));
                            }
                        }
                        s.exemplars.push(ex);
                    }
                }
                (5, 2) => {
                    let mut mr = ts.read_submessage()?;
                    let mut kind = None;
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
                        kind,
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

        // When the series began, for what does not say it itself.
        let samples = s.samples.iter_mut().map(|(_, ms, start)| (*ms, start));
        let histograms = s
            .histograms
            .iter_mut()
            .map(|h| (h.timestamp_ms, &mut h.start_timestamp_ms));
        for (ms, start_ms) in samples.chain(histograms) {
            if start_unix_nano(*start_ms, ms) == 0 {
                *start_ms = created_ts_ms;
            }
        }
        series_list.push(s);
    }

    Ok(series_list)
}

fn read_prometheus_histogram(mut r: ProtoReader<'_>) -> Result<RawPromHistogram, WireCodecError> {
    let mut h = RawPromHistogram::default();
    while r.has_remaining() {
        let (field, wt) = r.read_tag()?;
        match (field, wt) {
            (1, 0) => h.count = r.read_varint()? as f64,
            (2, 1) => h.count = r.read_f64()?,
            (3, 1) => h.sum = r.read_f64()?,
            (4, 0) => h.schema = r.read_sint32()?,
            (5, 1) => h.zero_threshold = r.read_f64()?,
            (6, 0) => h.zero_count = r.read_varint()? as f64,
            (7, 1) => h.zero_count = r.read_f64()?,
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

/// The type a sender gives a metric, by the number both versions have for it. A gauge histogram,
/// an info metric and a state set go up and down, as a gauge does.
fn prom_metric_kind_from_wire(code: u64) -> Option<PromMetricKind> {
    match code {
        1 => Some(PromMetricKind::Counter),
        2 | 6 | 7 => Some(PromMetricKind::Gauge),
        4 => Some(PromMetricKind::GaugeHistogram),
        3 => Some(PromMetricKind::Histogram),
        5 => Some(PromMetricKind::Summary),
        _ => None,
    }
}

/// Both versions' number for a histogram with bounds of its own (custom buckets).
const CUSTOM_BUCKETS_SCHEMA: i32 = -53;
/// The schemas of the other native histograms, whose buckets grow by a factor.
const EXPONENTIAL_SCHEMAS: RangeInclusive<i32> = -4..=8;
/// The most buckets of one side of a native histogram, the empty ones between its spans counted:
/// Prometheus itself stops at a few hundred.
const MAX_NATIVE_BUCKETS: usize = 16_384;
/// OTLP's number for a sum or a histogram of all there was since its start.
const CUMULATIVE: i32 = 2;

/// How the samples of a series are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromShape {
    Gauge,
    Sum { is_monotonic: bool },
}

/// The points of a series.
#[derive(Default)]
struct PromPoints {
    numbers: Vec<NumberDataPoint>,
    explicit: Vec<HistogramDataPoint>,
    exponential: Vec<ExponentialHistogramDataPoint>,
}

fn unix_nano(ms: i64) -> u64 {
    u64::try_from(ms).unwrap_or(0).saturating_mul(1_000_000)
}

/// When what a point counts began; 0 for one that does not say, or that says a time after its own.
fn start_unix_nano(start_ms: i64, ms: i64) -> u64 {
    if start_ms <= ms {
        unix_nano(start_ms)
    } else {
        0
    }
}

/// What the names of metrics have after that of their family.
const FAMILY_SUFFIXES: [&str; 8] = [
    "_total", "_bucket", "_count", "_sum", "_created", "_gcount", "_gsum", "_info",
];

/// What `families` has for the metric `name`: under its name, or under that of the family it
/// belongs to, as `http_requests` for `http_requests_total`.
fn of_family<'a, T>(name: &str, families: &'a HashMap<String, T>) -> Option<&'a T> {
    families.get(name).or_else(|| {
        FAMILY_SUFFIXES
            .iter()
            .filter_map(|suffix| name.strip_suffix(suffix))
            .find_map(|family| families.get(family))
    })
}

/// The histograms and summaries of a request, by what comes in it: a bucket, a quantile, or a
/// count and its sum. It is for a sender that says no types.
fn histograms_and_summaries(entries: &[RawPromSeries]) -> HashSet<String> {
    let mut families = HashSet::new();
    let (mut counts, mut sums) = (HashSet::new(), HashSet::new());
    for entry in entries {
        let Some(name) = entry.metric_name.as_deref() else {
            continue;
        };
        if entry.labels.iter().any(|(label, _)| label == "quantile") {
            families.insert(name);
        }
        if let Some(family) = name.strip_suffix("_bucket") {
            families.insert(family);
        } else if let Some(family) = name.strip_suffix("_count") {
            counts.insert(family);
        } else if let Some(family) = name.strip_suffix("_sum") {
            sums.insert(family);
        }
    }
    families.extend(counts.intersection(&sums));
    families.into_iter().map(str::to_string).collect()
}

/// How the samples of a series are stored (Node's `shapeOf`), by its type or, without one, by
/// Prometheus' names. `None` for when a count began (`_created`), which is no metric of its own.
fn prom_shape(
    name: &str,
    has_le: bool,
    kind: Option<PromMetricKind>,
    families: &HashSet<String>,
) -> Option<PromShape> {
    const COUNT: PromShape = PromShape::Sum { is_monotonic: true };
    // What is observed may be negative, so its sum may go down.
    const SUM: PromShape = PromShape::Sum {
        is_monotonic: false,
    };
    let in_a_family = |suffix: &str| {
        name.strip_suffix(suffix)
            .is_some_and(|family| families.contains(family))
    };
    Some(match kind {
        Some(PromMetricKind::Gauge | PromMetricKind::GaugeHistogram) => PromShape::Gauge,
        Some(_) if name.ends_with("_created") => return None,
        Some(PromMetricKind::Counter) => COUNT,
        Some(PromMetricKind::Histogram | PromMetricKind::Summary) if name.ends_with("_sum") => SUM,
        Some(PromMetricKind::Histogram) => COUNT,
        Some(PromMetricKind::Summary) if name.ends_with("_count") => COUNT,
        Some(PromMetricKind::Summary) => PromShape::Gauge,
        None if name.ends_with("_total") || (has_le && name.ends_with("_bucket")) => COUNT,
        None if in_a_family("_count") => COUNT,
        None if in_a_family("_sum") => SUM,
        None => PromShape::Gauge,
    })
}

/// Makes the entries of a series one: Prometheus sends each sample and each exemplar as an entry
/// of its own, and an exemplar's says no type.
fn join_entries(entries: &mut Vec<RawPromSeries>) {
    fn series(entry: &RawPromSeries) -> (bool, &Option<String>, &[(String, String)]) {
        let invalid = entry.unnamed_or_invalid_label;
        (invalid, &entry.metric_name, &entry.labels)
    }
    for entry in entries.iter_mut() {
        entry.labels.sort_unstable();
    }
    entries.sort_by(|a, b| series(a).cmp(&series(b)));
    entries.dedup_by(|entry, first| {
        let same = series(entry) == series(first);
        if same {
            first.samples.append(&mut entry.samples);
            first.histograms.append(&mut entry.histograms);
            first.exemplars.append(&mut entry.exemplars);
            if entry
                .metadata
                .as_ref()
                .is_some_and(|own| own.kind.is_some())
            {
                first.metadata = entry.metadata.take();
            }
        }
        same
    });
}

/// The count of each bucket, from what each has more than the one before it.
fn counts_of_deltas(deltas: &[i64]) -> Vec<f64> {
    let counts = deltas.iter().scan(0i64, |count, delta| {
        *count = count.saturating_add(*delta);
        Some(*count as f64)
    });
    counts.collect()
}

/// The buckets of one side of a native histogram without gaps: the number of the first, and the
/// count of each. A span begins as many buckets after the one before it as its offset says.
/// `None` when the spans and the counts do not fit each other.
fn prom_buckets(spans: &[RawPromBucketSpan], counts: &[f64]) -> Option<(i32, Vec<u64>)> {
    let in_spans: usize = spans.iter().map(|span| span.length as usize).sum();
    if in_spans != counts.len() || !counts.iter().all(|count| count.is_finite()) {
        return None;
    }
    let mut buckets = Vec::new();
    let mut counts = counts.iter().map(|count| count.round() as u64);
    for (at, span) in spans.iter().enumerate() {
        let gap = if at == 0 {
            0
        } else {
            usize::try_from(span.offset).ok()?
        };
        let end = buckets.len() + gap + span.length as usize;
        if end > MAX_NATIVE_BUCKETS {
            return None;
        }
        buckets.resize(buckets.len() + gap, 0);
        buckets.extend(counts.by_ref().take(span.length as usize));
    }
    Some((spans.first().map_or(0, |span| span.offset), buckets))
}

impl PromPoints {
    /// Adds a native histogram: one with bounds of its own as a histogram, any other as an
    /// exponential one. Returns how many buckets it has, `None` when it cannot be read.
    fn add_histogram(&mut self, hist: RawPromHistogram, attributes: &[KeyValue]) -> Option<usize> {
        // Its counts are whole ones, each more or less than the one before, or fractions.
        let is_float = !(hist.positive_counts.is_empty() && hist.negative_counts.is_empty());
        let (positive, negative) = if is_float {
            (hist.positive_counts, hist.negative_counts)
        } else {
            (
                counts_of_deltas(&hist.positive_deltas),
                counts_of_deltas(&hist.negative_deltas),
            )
        };
        let (first, positive) = prom_buckets(&hist.positive_spans, &positive)?;
        let (first_negative, negative) = prom_buckets(&hist.negative_spans, &negative)?;
        if hist.count < 0.0 {
            return None;
        }
        let count = hist.count.round() as u64;
        let start_time_unix_nano = start_unix_nano(hist.start_timestamp_ms, hist.timestamp_ms);
        let time_unix_nano = unix_nano(hist.timestamp_ms);

        if hist.schema == CUSTOM_BUCKETS_SCHEMA {
            let explicit_bounds = hist.custom_values;
            if !explicit_bounds.iter().all(|bound| bound.is_finite()) {
                return None;
            }
            // Bucket i ends at bound i, and the last one has no end.
            let mut bucket_counts = vec![0; explicit_bounds.len() + 1];
            for (at, count) in (i64::from(first)..).zip(positive) {
                let at = usize::try_from(at).ok()?;
                *bucket_counts.get_mut(at)? = count;
            }
            let buckets = bucket_counts.len();
            self.explicit.push(HistogramDataPoint {
                attributes: attributes.to_vec(),
                start_time_unix_nano,
                time_unix_nano,
                count,
                sum: Some(hist.sum),
                bucket_counts,
                explicit_bounds,
                ..HistogramDataPoint::default()
            });
            return Some(buckets);
        }
        if !EXPONENTIAL_SCHEMAS.contains(&hist.schema) {
            return None;
        }
        let buckets = positive.len() + negative.len();
        // Prometheus' bucket i is OpenTelemetry's bucket i - 1.
        let side = |first: i32, bucket_counts| ExponentialBuckets {
            offset: first.saturating_sub(1),
            bucket_counts,
        };
        self.exponential.push(ExponentialHistogramDataPoint {
            attributes: attributes.to_vec(),
            start_time_unix_nano,
            time_unix_nano,
            count,
            sum: Some(hist.sum),
            scale: hist.schema,
            zero_count: hist.zero_count.round() as u64,
            positive: side(first, positive),
            negative: side(first_negative, negative),
            zero_threshold: if hist.zero_threshold.is_finite() {
                hist.zero_threshold.max(0.0)
            } else {
                0.0
            },
            ..ExponentialHistogramDataPoint::default()
        });
        Some(buckets)
    }

    /// Puts each exemplar on the point nearest to it in time, the later of two that are as near:
    /// the scrape that counted it. A point keeps the nearest of its exemplars, as its row has
    /// one trace. Returns how many points have one.
    fn attach(&mut self, exemplars: Vec<OtlpExemplar>) -> usize {
        let numbers = self.numbers.iter_mut();
        let explicit = self.explicit.iter_mut();
        let exponential = self.exponential.iter_mut();
        let mut points: Vec<(u64, &mut Vec<OtlpExemplar>)> = numbers
            .map(|point| (point.time_unix_nano, &mut point.exemplars))
            .chain(explicit.map(|point| (point.time_unix_nano, &mut point.exemplars)))
            .chain(exponential.map(|point| (point.time_unix_nano, &mut point.exemplars)))
            .collect();
        points.sort_by_key(|(time, _)| *time);
        for exemplar in exemplars {
            let distance = |time: u64| time.abs_diff(exemplar.time_unix_nano);
            let after = points.partition_point(|(time, _)| *time < exemplar.time_unix_nano);
            let nearest = (after.saturating_sub(1)..points.len().min(after + 1))
                .rev()
                .min_by_key(|at| distance(points[*at].0));
            let Some((time, kept)) = nearest.map(|at| &mut points[at]) else {
                break;
            };
            let nearer = kept
                .first()
                .is_none_or(|kept| distance(*time) < time.abs_diff(kept.time_unix_nano));
            if nearer {
                **kept = vec![exemplar];
            }
        }
        points.iter().filter(|(_, kept)| !kept.is_empty()).count()
    }

    /// Its metrics, each of one kind of points.
    fn into_metrics(self, shape: PromShape) -> Vec<OtlpMetricData> {
        let mut metrics = Vec::new();
        if !self.numbers.is_empty() {
            metrics.push(match shape {
                PromShape::Gauge => OtlpMetricData::Gauge(self.numbers),
                PromShape::Sum { is_monotonic } => OtlpMetricData::Sum {
                    data_points: self.numbers,
                    aggregation_temporality: CUMULATIVE,
                    is_monotonic,
                },
            });
        }
        if !self.exponential.is_empty() {
            metrics.push(OtlpMetricData::ExponentialHistogram {
                data_points: self.exponential,
                aggregation_temporality: CUMULATIVE,
            });
        }
        if !self.explicit.is_empty() {
            metrics.push(OtlpMetricData::Histogram {
                data_points: self.explicit,
                aggregation_temporality: CUMULATIVE,
            });
        }
        metrics
    }
}

/// An exemplar that names a trace. Any other is of no use: what a point keeps of it is the trace.
fn exemplar_of_a_trace(exemplar: RawPromExemplar) -> Option<OtlpExemplar> {
    let mut trace_id = None;
    let mut span_id = None;
    let mut filtered_attributes = Vec::new();
    for (name, value) in exemplar.labels {
        let is = |names: [&str; 2]| names.iter().any(|one| name.eq_ignore_ascii_case(one));
        let is_id = if trace_id.is_none() && is(["trace_id", "traceid"]) {
            trace_id = otlp_fields::normalize_hex_id(&value, 32);
            trace_id.is_some()
        } else if span_id.is_none() && is(["span_id", "spanid"]) {
            span_id = otlp_fields::normalize_hex_id(&value, 16);
            span_id.is_some()
        } else {
            false
        };
        if !is_id {
            filtered_attributes.push(kv_str(name, value));
        }
    }
    let value = exemplar.value;
    Some(OtlpExemplar {
        filtered_attributes,
        time_unix_nano: unix_nano(exemplar.timestamp_ms),
        value: value.is_finite().then_some(NumberValue::Double(value)),
        span_id: span_id.unwrap_or_default(),
        trace_id: trace_id?,
    })
}

fn translate_prometheus_series(
    request: PrometheusRequest,
    known: &KnownTypes,
) -> Result<DecodedPrometheusWrite, UnpackedTooLarge> {
    let mut entries = request.series;
    let mut unpacked = request.unpacked;
    let said: HashMap<String, PromMetadata> = request.families.into_iter().collect();
    let mut out = DecodedPrometheusWrite::default();
    let families = histograms_and_summaries(&entries);
    // Only an exemplar looks for the other entries of its series.
    if entries.iter().any(|entry| !entry.exemplars.is_empty()) {
        join_entries(&mut entries);
    }
    let now = Utc::now();
    let is_too_old = |ms: i64| {
        let time = DateTime::from_timestamp_millis(ms);
        time.is_some_and(|time| is_metric_left_out(time, now))
    };
    // Group translated metrics by (job, instance) resource so OTel Prometheus compatibility applies.
    let mut grouped: BTreeMap<(String, String), Vec<OtlpMetric>> = BTreeMap::new();

    for series in entries {
        if series.unnamed_or_invalid_label {
            out.refuse_series(PrometheusRefusal::InvalidLabels, &series);
            continue;
        }
        let Some(metric_name) = series.metric_name.as_deref().filter(|n| !n.is_empty()) else {
            out.refuse_series(PrometheusRefusal::MissingName, &series);
            continue;
        };

        let own = series.metadata.as_ref();
        let meta = own.or_else(|| of_family(metric_name, &said));
        let label = |name: &str| {
            let found = series.labels.iter().find(|(label, _)| label == name);
            found.map(|(_, value)| value.clone())
        };
        let kind = meta
            .and_then(|meta| meta.kind)
            .or_else(|| known.kind_of(metric_name));
        let shape = prom_shape(metric_name, label("le").is_some(), kind, &families);
        let resource = (
            label("job").unwrap_or_default(),
            label("instance").unwrap_or_default(),
        );
        let attributes: Vec<KeyValue> = series.labels.iter().map(|(k, v)| kv_str(k, v)).collect();

        // Every point has its own copy of the labels, each of the at most three metrics one of the
        // name, the help text and the unit.
        let texts = meta.map_or(0, |meta| meta.help.len() + meta.unit.len()) + metric_name.len();
        unpacked.add(3 * texts)?;
        unpacked.records(
            series.samples.len() + series.histograms.len(),
            attributes_bytes(&attributes),
        )?;

        let mut points = PromPoints::default();
        let (mut refused, mut too_old) = (0, 0);
        for (value, ms, start_ms) in series.samples {
            if ms < 0 {
                refused += 1;
                continue;
            }
            if is_too_old(ms) {
                too_old += 1;
                continue;
            }
            out.samples_written += 1;
            // A staleness marker (NaN) says that there is no sample.
            let Some(shape) = shape.filter(|_| value.is_finite()) else {
                continue;
            };
            points.numbers.push(NumberDataPoint {
                attributes: attributes.clone(),
                start_time_unix_nano: match shape {
                    PromShape::Gauge => 0,
                    PromShape::Sum { .. } => start_unix_nano(start_ms, ms),
                },
                time_unix_nano: unix_nano(ms),
                value: Some(NumberValue::Double(value)),
                ..NumberDataPoint::default()
            });
        }
        out.refuse(PrometheusRefusal::InvalidTimestamp, false, refused);
        out.refuse(PrometheusRefusal::TooOld, false, too_old);

        for hist in series.histograms {
            if hist.timestamp_ms < 0 {
                out.refuse(PrometheusRefusal::InvalidTimestamp, true, 1);
            } else if is_too_old(hist.timestamp_ms) {
                out.refuse(PrometheusRefusal::TooOld, true, 1);
            } else if !hist.sum.is_finite() || !hist.count.is_finite() {
                // Its staleness marker is a sum that is none.
                out.histograms_written += 1;
            } else if let Some(buckets) = points.add_histogram(hist, &attributes) {
                out.histograms_written += 1;
                unpacked.add(buckets.saturating_mul(size_of::<u64>()))?;
            } else {
                out.refuse(PrometheusRefusal::UnreadableHistogram, true, 1);
            }
        }

        let exemplars: Vec<OtlpExemplar> = series
            .exemplars
            .into_iter()
            .filter_map(exemplar_of_a_trace)
            .collect();
        for exemplar in &exemplars {
            unpacked.add(attributes_bytes(&exemplar.filtered_attributes))?;
        }
        out.exemplars_written += points.attach(exemplars);

        let metrics = points.into_metrics(shape.unwrap_or(PromShape::Gauge));
        grouped
            .entry(resource)
            .or_default()
            .extend(metrics.into_iter().map(|data| OtlpMetric {
                name: metric_name.to_string(),
                description: meta.map(|m| m.help.clone()).unwrap_or_default(),
                unit: meta.map(|m| m.unit.clone()).unwrap_or_default(),
                data,
            }));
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
                        name: "prometheus-remote-write".to_string(),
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
    use ou_telemetry::kept_times::keep_fixed_times;

    /// A request as metrics, of whose types nothing is known.
    fn decoded(proto_bytes: &[u8], is_v2: bool) -> Result<DecodedPrometheusWrite, WireCodecError> {
        keep_fixed_times();
        let request = PrometheusRequest::read(proto_bytes, is_v2)?;
        Ok(translate_prometheus_series(
            request,
            &KnownTypes::default(),
        )?)
    }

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
        for (content_type, is_v2) in [
            ("application/x-protobuf;proto=io.prometheus.write.v2.Request", Some(true)),
            (
                "application/x-protobuf; mode=stateless; Proto = \"io.prometheus.write.v2.Request\"",
                Some(true),
            ),
            ("application/x-protobuf;proto=prometheus.WriteRequest", Some(false)),
            ("application/x-protobuf", Some(false)),
            ("", Some(false)),
            ("application/x-protobuf;proto=foo.Bar", None),
        ] {
            assert_eq!(is_prometheus_v2(content_type), is_v2, "{content_type}");
        }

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
        // exponential native histogram (int deltas on both sides + multi-span gap)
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
        h1.write_varint_field(9, zigzag64(1));
        h1.write_varint_field(9, zigzag64(1));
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

        let decoded = decoded(&req.into_bytes(), false).ok();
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

        let decoded = decoded(&req.into_bytes(), true).ok();
        assert!(decoded.is_some());
        if let Some(d) = decoded {
            assert_eq!(d.samples_written, 1);
            assert_eq!(d.exemplars_written, 1);
            assert!(d.refusal_text().is_some());
            assert_eq!(d.request.resource_metrics.len(), 1);
        }

        // More buckets than a histogram has, in one span and between two, and too few counts.
        let span = |offset, length| RawPromBucketSpan { offset, length };
        assert_eq!(prom_buckets(&[span(0, 20_000)], &[1.0; 20_000]), None);
        let apart = [span(0, 1), span(20_000, 1)];
        assert_eq!(prom_buckets(&apart, &[1.0, 2.0]), None);
        assert_eq!(prom_buckets(&[span(0, 2)], &[1.0]), None);
        assert_eq!(
            prom_buckets(&[span(3, 1), span(2, 1)], &[1.0, 2.0]),
            Some((3, vec![1, 0, 0, 2]))
        );
    }
}
