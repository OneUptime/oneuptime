//! OTLP protobuf decoders and encoders.

use super::*;

// ============================================================================
// 3. OTLP Protobuf Decoders
// ============================================================================

/// An id off the protobuf wire in lowercase hex: for the 8- and 16-byte ids
/// OTLP carries, what Node's `Text.convertOtlpIdToHex` makes of the base64
/// protobufjs renders them as. An all-zero id stays zeros, as there.
pub(super) fn bytes_to_hex(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

/// An `AnyValue` at nesting `depth` (its `ArrayValue` or `KeyValueList` one
/// deeper, their values two).
pub(super) fn decode_any_value_pb(bytes: &[u8], depth: u32) -> Result<AnyValue, CodecError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(CodecError::TooDeep);
    }
    let mut r = ProtoReader::new(bytes);
    let mut val = AnyValue::Empty;
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => val = AnyValue::String(r.read_string()?),
            (2, 0) => val = AnyValue::Bool(r.read_varint()? != 0),
            (3, 0) => val = AnyValue::Int(r.read_varint()? as i64),
            (4, 1) => val = AnyValue::Double(r.read_double()?),
            (5, 2) => {
                let inner = r.read_bytes()?;
                let mut arr = Vec::new();
                let mut ar = ProtoReader::new(inner);
                while let Some((af, awt)) = ar.next_tag()? {
                    if af == 1 && awt == 2 {
                        arr.push(decode_any_value_pb(ar.read_bytes()?, depth + 2)?);
                    } else {
                        ar.skip_field(awt)?;
                    }
                }
                val = AnyValue::Array(arr);
            }
            (6, 2) => {
                let inner = r.read_bytes()?;
                let mut kvs = Vec::new();
                let mut kr = ProtoReader::new(inner);
                while let Some((kf, kwt)) = kr.next_tag()? {
                    if kf == 1 && kwt == 2 {
                        kvs.push(decode_kv_pb(kr.read_bytes()?, depth + 2)?);
                    } else {
                        kr.skip_field(kwt)?;
                    }
                }
                val = AnyValue::KvList(kvs);
            }
            (7, 2) => val = AnyValue::Bytes(r.read_bytes()?.to_vec()),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(val)
}

/// A `KeyValue` at nesting `depth`.
pub(super) fn decode_kv_pb(bytes: &[u8], depth: u32) -> Result<KeyValue, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut key = String::new();
    let mut value = AnyValue::Empty;
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => key = r.read_string()?,
            (2, 2) => value = decode_any_value_pb(r.read_bytes()?, depth + 1)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(KeyValue { key, value })
}

pub(super) fn decode_resource_pb(bytes: &[u8]) -> Result<OtlpResource, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut res = OtlpResource::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => res.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (2, 0) => res.dropped_attributes_count = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(res)
}

pub(super) fn decode_scope_pb(bytes: &[u8]) -> Result<InstrumentationScope, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut scope = InstrumentationScope::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => scope.name = r.read_string()?,
            (2, 2) => scope.version = r.read_string()?,
            (3, 2) => scope.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (4, 0) => scope.dropped_attributes_count = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(scope)
}

/// Decodes an OTLP/Protobuf `ExportLogsServiceRequest` (or `LogsData`).
pub fn decode_logs_protobuf(bytes: &[u8]) -> Result<OtlpLogsRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpLogsRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 && wt == 2 {
            req.resource_logs
                .push(decode_resource_logs_pb(r.read_bytes()?)?);
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(req)
}

pub(super) fn decode_resource_logs_pb(bytes: &[u8]) -> Result<ResourceLogs, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rl = ResourceLogs::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rl.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rl.scope_logs.push(decode_scope_logs_pb(r.read_bytes()?)?),
            (3, 2) => rl.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rl)
}

pub(super) fn decode_scope_logs_pb(bytes: &[u8]) -> Result<ScopeLogs, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut sl = ScopeLogs::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => sl.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => sl.log_records.push(decode_log_record_pb(r.read_bytes()?)?),
            (3, 2) => sl.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(sl)
}

pub(super) fn decode_log_record_pb(bytes: &[u8]) -> Result<OtlpLogRecord, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rec = OtlpLogRecord::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 1) => rec.time_unix_nano = r.read_fixed64()?,
            (2, 0) => rec.severity_number = r.read_varint()? as i32,
            (3, 2) => rec.severity_text = r.read_string()?,
            (5, 2) => rec.body = Some(decode_any_value_pb(r.read_bytes()?, 0)?),
            (6, 2) => rec.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (7, 0) => rec.dropped_attributes_count = r.read_varint()? as u32,
            (8, 5) => rec.flags = r.read_fixed32()?,
            (9, 2) => rec.trace_id = bytes_to_hex(r.read_bytes()?),
            (10, 2) => rec.span_id = bytes_to_hex(r.read_bytes()?),
            (11, 1) => rec.observed_time_unix_nano = r.read_fixed64()?,
            (12, 2) => rec.event_name = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rec)
}

/// Decodes an OTLP/Protobuf `ExportTraceServiceRequest` (or `TracesData`).
pub fn decode_traces_protobuf(bytes: &[u8]) -> Result<OtlpTracesRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpTracesRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 && wt == 2 {
            req.resource_spans
                .push(decode_resource_spans_pb(r.read_bytes()?)?);
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(req)
}

pub(super) fn decode_resource_spans_pb(bytes: &[u8]) -> Result<ResourceSpans, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rs = ResourceSpans::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rs.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rs.scope_spans.push(decode_scope_spans_pb(r.read_bytes()?)?),
            (3, 2) => rs.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rs)
}

pub(super) fn decode_scope_spans_pb(bytes: &[u8]) -> Result<ScopeSpans, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut ss = ScopeSpans::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => ss.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => ss.spans.push(decode_span_pb(r.read_bytes()?)?),
            (3, 2) => ss.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(ss)
}

pub(super) fn decode_span_pb(bytes: &[u8]) -> Result<OtlpSpan, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut span = OtlpSpan::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => span.trace_id = bytes_to_hex(r.read_bytes()?),
            (2, 2) => span.span_id = bytes_to_hex(r.read_bytes()?),
            (3, 2) => span.trace_state = r.read_string()?,
            (4, 2) => span.parent_span_id = bytes_to_hex(r.read_bytes()?),
            (5, 2) => span.name = r.read_string()?,
            (6, 0) => span.kind = r.read_varint()? as i32,
            (7, 1) => span.start_time_unix_nano = r.read_fixed64()?,
            (8, 1) => span.end_time_unix_nano = r.read_fixed64()?,
            (9, 2) => span.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (10, 0) => span.dropped_attributes_count = r.read_varint()? as u32,
            (11, 2) => span.events.push(decode_span_event_pb(r.read_bytes()?)?),
            (13, 2) => span.links.push(decode_span_link_pb(r.read_bytes()?)?),
            (15, 2) => {
                let mut sr = ProtoReader::new(r.read_bytes()?);
                while let Some((sf, swt)) = sr.next_tag()? {
                    match (sf, swt) {
                        (2, 2) => span.status_message = sr.read_string()?,
                        (3, 0) => span.status_code = sr.read_varint()? as i32,
                        (_, w) => sr.skip_field(w)?,
                    }
                }
            }
            (16, 5) => span.flags = r.read_fixed32()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(span)
}

pub(super) fn decode_span_event_pb(bytes: &[u8]) -> Result<OtlpSpanEvent, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut ev = OtlpSpanEvent::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 1) => ev.time_unix_nano = r.read_fixed64()?,
            (2, 2) => ev.name = r.read_string()?,
            (3, 2) => ev.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (4, 0) => ev.dropped_attributes_count = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(ev)
}

pub(super) fn decode_span_link_pb(bytes: &[u8]) -> Result<OtlpSpanLink, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut link = OtlpSpanLink::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => link.trace_id = bytes_to_hex(r.read_bytes()?),
            (2, 2) => link.span_id = bytes_to_hex(r.read_bytes()?),
            (3, 2) => link.trace_state = r.read_string()?,
            (4, 2) => link.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (5, 0) => link.dropped_attributes_count = r.read_varint()? as u32,
            (6, 5) => link.flags = r.read_fixed32()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(link)
}

/// Decodes an OTLP/Protobuf `ExportMetricsServiceRequest` (or `MetricsData`).
pub fn decode_metrics_protobuf(bytes: &[u8]) -> Result<OtlpMetricsRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpMetricsRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 && wt == 2 {
            req.resource_metrics
                .push(decode_resource_metrics_pb(r.read_bytes()?)?);
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(req)
}

pub(super) fn decode_resource_metrics_pb(bytes: &[u8]) -> Result<ResourceMetrics, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rm = ResourceMetrics::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rm.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rm
                .scope_metrics
                .push(decode_scope_metrics_pb(r.read_bytes()?)?),
            (3, 2) => rm.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rm)
}

pub(super) fn decode_scope_metrics_pb(bytes: &[u8]) -> Result<ScopeMetrics, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut sm = ScopeMetrics::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => sm.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => sm.metrics.push(decode_metric_pb(r.read_bytes()?)?),
            (3, 2) => sm.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(sm)
}

pub(super) fn decode_metric_pb(bytes: &[u8]) -> Result<OtlpMetric, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut m = OtlpMetric::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => m.name = r.read_string()?,
            (2, 2) => m.description = r.read_string()?,
            (3, 2) => m.unit = r.read_string()?,
            (5, 2) => {
                let mut gr = ProtoReader::new(r.read_bytes()?);
                let mut pts = Vec::new();
                while let Some((gf, gwt)) = gr.next_tag()? {
                    if gf == 1 && gwt == 2 {
                        pts.push(decode_number_dp_pb(gr.read_bytes()?)?);
                    } else {
                        gr.skip_field(gwt)?;
                    }
                }
                m.data = OtlpMetricData::Gauge(pts);
            }
            (7, 2) => {
                let mut sr = ProtoReader::new(r.read_bytes()?);
                let mut data_points = Vec::new();
                let mut aggregation_temporality = 0;
                let mut is_monotonic = false;
                while let Some((sf, swt)) = sr.next_tag()? {
                    match (sf, swt) {
                        (1, 2) => data_points.push(decode_number_dp_pb(sr.read_bytes()?)?),
                        (2, 0) => aggregation_temporality = sr.read_varint()? as i32,
                        (3, 0) => is_monotonic = sr.read_varint()? != 0,
                        (_, w) => sr.skip_field(w)?,
                    }
                }
                m.data = OtlpMetricData::Sum {
                    data_points,
                    aggregation_temporality,
                    is_monotonic,
                };
            }
            (9, 2) => {
                let mut hr = ProtoReader::new(r.read_bytes()?);
                let mut data_points = Vec::new();
                let mut aggregation_temporality = 0;
                while let Some((hf, hwt)) = hr.next_tag()? {
                    match (hf, hwt) {
                        (1, 2) => data_points.push(decode_histogram_dp_pb(hr.read_bytes()?)?),
                        (2, 0) => aggregation_temporality = hr.read_varint()? as i32,
                        (_, w) => hr.skip_field(w)?,
                    }
                }
                m.data = OtlpMetricData::Histogram {
                    data_points,
                    aggregation_temporality,
                };
            }
            (10, 2) => {
                let mut er = ProtoReader::new(r.read_bytes()?);
                let mut data_points = Vec::new();
                let mut aggregation_temporality = 0;
                while let Some((ef, ewt)) = er.next_tag()? {
                    match (ef, ewt) {
                        (1, 2) => data_points.push(decode_exp_histogram_dp_pb(er.read_bytes()?)?),
                        (2, 0) => aggregation_temporality = er.read_varint()? as i32,
                        (_, w) => er.skip_field(w)?,
                    }
                }
                m.data = OtlpMetricData::ExponentialHistogram {
                    data_points,
                    aggregation_temporality,
                };
            }
            (11, 2) => {
                let mut sr = ProtoReader::new(r.read_bytes()?);
                let mut pts = Vec::new();
                while let Some((sf, swt)) = sr.next_tag()? {
                    if sf == 1 && swt == 2 {
                        pts.push(decode_summary_dp_pb(sr.read_bytes()?)?);
                    } else {
                        sr.skip_field(swt)?;
                    }
                }
                m.data = OtlpMetricData::Summary(pts);
            }
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(m)
}

pub(super) fn decode_exemplar_pb(bytes: &[u8]) -> Result<OtlpExemplar, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut ex = OtlpExemplar::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => ex.time_unix_nano = r.read_fixed64()?,
            (3, 1) => ex.value = Some(NumberValue::Double(r.read_double()?)),
            (4, 2) => ex.span_id = bytes_to_hex(r.read_bytes()?),
            (5, 2) => ex.trace_id = bytes_to_hex(r.read_bytes()?),
            (6, 1) => ex.value = Some(NumberValue::Int(r.read_sfixed64()?)),
            (7, 2) => ex
                .filtered_attributes
                .push(decode_kv_pb(r.read_bytes()?, 0)?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(ex)
}

pub(super) fn decode_number_dp_pb(bytes: &[u8]) -> Result<NumberDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = NumberDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.value = Some(NumberValue::Double(r.read_double()?)),
            (5, 2) => dp.exemplars.push(decode_exemplar_pb(r.read_bytes()?)?),
            (6, 1) => dp.value = Some(NumberValue::Int(r.read_sfixed64()?)),
            (7, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (8, 0) => dp.flags = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

pub(super) fn decode_histogram_dp_pb(bytes: &[u8]) -> Result<HistogramDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = HistogramDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.count = r.read_fixed64()?,
            (5, 1) => dp.sum = Some(r.read_double()?),
            (6, 1) => dp.bucket_counts.push(r.read_fixed64()?),
            (6, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    dp.bucket_counts.push(pr.read_fixed64()?);
                }
            }
            (7, 1) => dp.explicit_bounds.push(r.read_double()?),
            (7, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    dp.explicit_bounds.push(pr.read_double()?);
                }
            }
            (8, 2) => dp.exemplars.push(decode_exemplar_pb(r.read_bytes()?)?),
            (9, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (10, 0) => dp.flags = r.read_varint()? as u32,
            (11, 1) => dp.min = Some(r.read_double()?),
            (12, 1) => dp.max = Some(r.read_double()?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

pub(super) fn decode_exp_buckets_pb(bytes: &[u8]) -> Result<ExponentialBuckets, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut b = ExponentialBuckets::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => b.offset = r.read_sint32()?,
            (2, 0) => b.bucket_counts.push(r.read_varint()?),
            (2, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    b.bucket_counts.push(pr.read_varint()?);
                }
            }
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(b)
}

pub(super) fn decode_exp_histogram_dp_pb(
    bytes: &[u8],
) -> Result<ExponentialHistogramDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = ExponentialHistogramDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.count = r.read_fixed64()?,
            (5, 1) => dp.sum = Some(r.read_double()?),
            (6, 0) => dp.scale = r.read_sint32()?,
            (7, 1) => dp.zero_count = r.read_fixed64()?,
            (8, 2) => dp.positive = decode_exp_buckets_pb(r.read_bytes()?)?,
            (9, 2) => dp.negative = decode_exp_buckets_pb(r.read_bytes()?)?,
            (10, 0) => dp.flags = r.read_varint()? as u32,
            (11, 2) => dp.exemplars.push(decode_exemplar_pb(r.read_bytes()?)?),
            (12, 1) => dp.min = Some(r.read_double()?),
            (13, 1) => dp.max = Some(r.read_double()?),
            (14, 1) => dp.zero_threshold = r.read_double()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

pub(super) fn decode_summary_dp_pb(bytes: &[u8]) -> Result<SummaryDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = SummaryDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.count = r.read_fixed64()?,
            (5, 1) => dp.sum = r.read_double()?,
            (6, 2) => {
                let mut qr = ProtoReader::new(r.read_bytes()?);
                let mut qv = QuantileValue::default();
                while let Some((qf, qwt)) = qr.next_tag()? {
                    match (qf, qwt) {
                        (1, 1) => qv.quantile = qr.read_double()?,
                        (2, 1) => qv.value = qr.read_double()?,
                        (_, w) => qr.skip_field(w)?,
                    }
                }
                dp.quantile_values.push(qv);
            }
            (7, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (8, 0) => dp.flags = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

/// Decodes an OTLP/Protobuf `ExportProfilesServiceRequest` (or `ProfilesData`).
pub fn decode_profiles_protobuf(bytes: &[u8]) -> Result<OtlpProfilesRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpProfilesRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => req
                .resource_profiles
                .push(decode_resource_profiles_pb(r.read_bytes()?)?),
            (2, 2) => req.dictionary = decode_profiles_dict_pb(r.read_bytes()?)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(req)
}

pub(super) fn decode_profiles_dict_pb(bytes: &[u8]) -> Result<ProfilesDictionary, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut d = ProfilesDictionary::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => d
                .mapping_table
                .push(decode_profile_mapping_pb(r.read_bytes()?)?),
            (2, 2) => d
                .location_table
                .push(decode_profile_location_pb(r.read_bytes()?)?),
            (3, 2) => d
                .function_table
                .push(decode_profile_function_pb(r.read_bytes()?)?),
            (4, 2) => d.link_table.push(decode_profile_link_pb(r.read_bytes()?)?),
            (5, 2) => d.string_table.push(r.read_string()?),
            (6, 2) => d
                .attribute_table
                .push(decode_profile_kv_unit_pb(r.read_bytes()?)?),
            (7, 2) => d
                .stack_table
                .push(decode_profile_stack_pb(r.read_bytes()?)?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(d)
}

pub(super) fn read_repeated_i32(
    r: &mut ProtoReader<'_>,
    wt: u8,
    out: &mut Vec<i32>,
) -> Result<(), CodecError> {
    match wt {
        0 => out.push(r.read_varint()? as i32),
        2 => {
            let mut pr = ProtoReader::new(r.read_bytes()?);
            while !pr.is_empty() {
                out.push(pr.read_varint()? as i32);
            }
        }
        other => return Err(CodecError::InvalidWireType(other)),
    }
    Ok(())
}

pub(super) fn decode_profile_mapping_pb(bytes: &[u8]) -> Result<ProfileMapping, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut m = ProfileMapping::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => m.memory_start = r.read_varint()?,
            (2, 0) => m.memory_limit = r.read_varint()?,
            (3, 0) => m.file_offset = r.read_varint()?,
            (4, 0) => m.filename_strindex = r.read_varint()? as i32,
            (5, w) => read_repeated_i32(&mut r, w, &mut m.attribute_indices)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(m)
}

pub(super) fn decode_profile_stack_pb(bytes: &[u8]) -> Result<ProfileStack, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut s = ProfileStack::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 {
            read_repeated_i32(&mut r, wt, &mut s.location_indices)?;
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(s)
}

pub(super) fn decode_profile_location_pb(bytes: &[u8]) -> Result<ProfileLocation, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut loc = ProfileLocation::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => loc.mapping_index = r.read_varint()? as i32,
            (2, 0) => loc.address = r.read_varint()?,
            (3, 2) => {
                let mut lr = ProtoReader::new(r.read_bytes()?);
                let mut line = ProfileLine::default();
                while let Some((lf, lwt)) = lr.next_tag()? {
                    match (lf, lwt) {
                        (1, 0) => line.function_index = lr.read_varint()? as i32,
                        (2, 0) => line.line = lr.read_varint()? as i64,
                        (3, 0) => line.column = lr.read_varint()? as i64,
                        (_, w) => lr.skip_field(w)?,
                    }
                }
                loc.lines.push(line);
            }
            (4, w) => read_repeated_i32(&mut r, w, &mut loc.attribute_indices)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(loc)
}

pub(super) fn decode_profile_function_pb(bytes: &[u8]) -> Result<ProfileFunction, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut f = ProfileFunction::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => f.name_strindex = r.read_varint()? as i32,
            (2, 0) => f.system_name_strindex = r.read_varint()? as i32,
            (3, 0) => f.filename_strindex = r.read_varint()? as i32,
            (4, 0) => f.start_line = r.read_varint()? as i64,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(f)
}

pub(super) fn decode_profile_link_pb(bytes: &[u8]) -> Result<ProfileLink, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut l = ProfileLink::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => l.trace_id = bytes_to_hex(r.read_bytes()?),
            (2, 2) => l.span_id = bytes_to_hex(r.read_bytes()?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(l)
}

pub(super) fn decode_profile_kv_unit_pb(
    bytes: &[u8],
) -> Result<ProfileKeyValueAndUnit, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut kv = ProfileKeyValueAndUnit::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => kv.key_strindex = r.read_varint()? as i32,
            (2, 2) => kv.value = Some(decode_any_value_pb(r.read_bytes()?, 0)?),
            (3, 0) => kv.unit_strindex = r.read_varint()? as i32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(kv)
}

pub(super) fn decode_resource_profiles_pb(bytes: &[u8]) -> Result<ResourceProfiles, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rp = ResourceProfiles::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rp.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rp
                .scope_profiles
                .push(decode_scope_profiles_pb(r.read_bytes()?)?),
            (3, 2) => rp.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rp)
}

pub(super) fn decode_scope_profiles_pb(bytes: &[u8]) -> Result<ScopeProfiles, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut sp = ScopeProfiles::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => sp.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => sp.profiles.push(decode_profile_pb(r.read_bytes()?)?),
            (3, 2) => sp.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(sp)
}

pub(super) fn decode_value_type_pb(bytes: &[u8]) -> Result<ProfileValueType, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut vt = ProfileValueType::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => vt.type_strindex = r.read_varint()? as i32,
            (2, 0) => vt.unit_strindex = r.read_varint()? as i32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(vt)
}

pub(super) fn decode_profile_pb(bytes: &[u8]) -> Result<OtlpProfile, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut p = OtlpProfile::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => p.sample_type = Some(decode_value_type_pb(r.read_bytes()?)?),
            (2, 2) => p.samples.push(decode_profile_sample_pb(r.read_bytes()?)?),
            (3, 1) => p.time_unix_nano = r.read_fixed64()?,
            (4, 0) => p.duration_nano = r.read_varint()?,
            (5, 2) => p.period_type = Some(decode_value_type_pb(r.read_bytes()?)?),
            (6, 0) => p.period = r.read_varint()? as i64,
            (7, 2) => p.profile_id = bytes_to_hex(r.read_bytes()?),
            (8, 0) => p.dropped_attributes_count = r.read_varint()? as u32,
            (9, 2) => p.original_payload_format = r.read_string()?,
            (11, w) => read_repeated_i32(&mut r, w, &mut p.attribute_indices)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(p)
}

pub(super) fn decode_profile_sample_pb(bytes: &[u8]) -> Result<OtlpProfileSample, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut s = OtlpProfileSample::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => s.stack_index = r.read_varint()? as i32,
            (2, w) => read_repeated_i32(&mut r, w, &mut s.attribute_indices)?,
            (3, 0) => s.link_index = r.read_varint()? as i32,
            (4, 0) => s.values.push(r.read_varint()? as i64),
            (4, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    s.values.push(pr.read_varint()? as i64);
                }
            }
            (5, 1) => s.timestamps_unix_nano.push(r.read_fixed64()?),
            (5, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    s.timestamps_unix_nano.push(pr.read_fixed64()?);
                }
            }
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(s)
}

// ============================================================================
// 4. OTLP Protobuf Encoders (Round-Trip & gRPC Testing)
// ============================================================================

pub(super) fn encode_any_value_pb(val: &AnyValue) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    match val {
        AnyValue::Empty => {}
        AnyValue::String(s) => w.write_string(1, s),
        AnyValue::Bool(b) => w.write_varint(2, u64::from(*b)),
        AnyValue::Int(i) => w.write_varint(3, *i as u64),
        AnyValue::Double(d) => w.write_double(4, *d),
        AnyValue::Array(items) => {
            let mut aw = ProtoWriter::new();
            for item in items {
                aw.write_bytes(1, &encode_any_value_pb(item));
            }
            w.write_bytes(5, &aw.into_bytes());
        }
        AnyValue::KvList(kvs) => {
            let mut kw = ProtoWriter::new();
            for kv in kvs {
                kw.write_bytes(1, &encode_kv_pb(kv));
            }
            w.write_bytes(6, &kw.into_bytes());
        }
        AnyValue::Bytes(b) => w.write_bytes(7, b),
    }
    w.into_bytes()
}

pub(super) fn encode_kv_pb(kv: &KeyValue) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    w.write_string(1, &kv.key);
    w.write_bytes(2, &encode_any_value_pb(&kv.value));
    w.into_bytes()
}

pub(super) fn encode_resource_pb(res: &OtlpResource) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for kv in &res.attributes {
        w.write_bytes(1, &encode_kv_pb(kv));
    }
    if res.dropped_attributes_count > 0 {
        w.write_varint(2, u64::from(res.dropped_attributes_count));
    }
    w.into_bytes()
}

pub(super) fn encode_scope_pb(scope: &InstrumentationScope) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    if !scope.name.is_empty() {
        w.write_string(1, &scope.name);
    }
    if !scope.version.is_empty() {
        w.write_string(2, &scope.version);
    }
    for kv in &scope.attributes {
        w.write_bytes(3, &encode_kv_pb(kv));
    }
    w.into_bytes()
}

pub(super) fn hex_to_bytes(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap_or_default()
}

/// Encodes `OtlpLogsRequest` to OTLP/Protobuf wire bytes.
pub fn encode_logs_protobuf(req: &OtlpLogsRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rl in &req.resource_logs {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rl.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for sl in &rl.scope_logs {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &sl.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for rec in &sl.log_records {
                let mut lw = ProtoWriter::new();
                if rec.time_unix_nano > 0 {
                    lw.write_fixed64(1, rec.time_unix_nano);
                }
                if rec.severity_number != 0 {
                    lw.write_varint(2, rec.severity_number as u64);
                }
                if !rec.severity_text.is_empty() {
                    lw.write_string(3, &rec.severity_text);
                }
                if let Some(body) = &rec.body {
                    lw.write_bytes(5, &encode_any_value_pb(body));
                }
                for kv in &rec.attributes {
                    lw.write_bytes(6, &encode_kv_pb(kv));
                }
                if rec.dropped_attributes_count > 0 {
                    lw.write_varint(7, u64::from(rec.dropped_attributes_count));
                }
                if rec.flags > 0 {
                    lw.write_fixed32(8, rec.flags);
                }
                if !rec.trace_id.is_empty() {
                    lw.write_bytes(9, &hex_to_bytes(&rec.trace_id));
                }
                if !rec.span_id.is_empty() {
                    lw.write_bytes(10, &hex_to_bytes(&rec.span_id));
                }
                if rec.observed_time_unix_nano > 0 {
                    lw.write_fixed64(11, rec.observed_time_unix_nano);
                }
                if !rec.event_name.is_empty() {
                    lw.write_string(12, &rec.event_name);
                }
                sw.write_bytes(2, &lw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    w.into_bytes()
}

/// Encodes `OtlpTracesRequest` to OTLP/Protobuf wire bytes.
pub fn encode_traces_protobuf(req: &OtlpTracesRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rs in &req.resource_spans {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rs.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for ss in &rs.scope_spans {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &ss.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for sp in &ss.spans {
                let mut spw = ProtoWriter::new();
                if !sp.trace_id.is_empty() {
                    spw.write_bytes(1, &hex_to_bytes(&sp.trace_id));
                }
                if !sp.span_id.is_empty() {
                    spw.write_bytes(2, &hex_to_bytes(&sp.span_id));
                }
                if !sp.trace_state.is_empty() {
                    spw.write_string(3, &sp.trace_state);
                }
                if !sp.parent_span_id.is_empty() {
                    spw.write_bytes(4, &hex_to_bytes(&sp.parent_span_id));
                }
                if !sp.name.is_empty() {
                    spw.write_string(5, &sp.name);
                }
                if sp.kind != 0 {
                    spw.write_varint(6, sp.kind as u64);
                }
                if sp.start_time_unix_nano > 0 {
                    spw.write_fixed64(7, sp.start_time_unix_nano);
                }
                if sp.end_time_unix_nano > 0 {
                    spw.write_fixed64(8, sp.end_time_unix_nano);
                }
                for kv in &sp.attributes {
                    spw.write_bytes(9, &encode_kv_pb(kv));
                }
                for ev in &sp.events {
                    let mut ew = ProtoWriter::new();
                    if ev.time_unix_nano > 0 {
                        ew.write_fixed64(1, ev.time_unix_nano);
                    }
                    ew.write_string(2, &ev.name);
                    for kv in &ev.attributes {
                        ew.write_bytes(3, &encode_kv_pb(kv));
                    }
                    spw.write_bytes(11, &ew.into_bytes());
                }
                for link in &sp.links {
                    let mut lw = ProtoWriter::new();
                    if !link.trace_id.is_empty() {
                        lw.write_bytes(1, &hex_to_bytes(&link.trace_id));
                    }
                    if !link.span_id.is_empty() {
                        lw.write_bytes(2, &hex_to_bytes(&link.span_id));
                    }
                    for kv in &link.attributes {
                        lw.write_bytes(4, &encode_kv_pb(kv));
                    }
                    spw.write_bytes(13, &lw.into_bytes());
                }
                if sp.status_code != 0 || !sp.status_message.is_empty() {
                    let mut stw = ProtoWriter::new();
                    if !sp.status_message.is_empty() {
                        stw.write_string(2, &sp.status_message);
                    }
                    if sp.status_code != 0 {
                        stw.write_varint(3, sp.status_code as u64);
                    }
                    spw.write_bytes(15, &stw.into_bytes());
                }
                if sp.flags > 0 {
                    spw.write_fixed32(16, sp.flags);
                }
                sw.write_bytes(2, &spw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    w.into_bytes()
}

pub(super) fn encode_exemplar_pb(ex: &OtlpExemplar) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    if ex.time_unix_nano > 0 {
        w.write_fixed64(2, ex.time_unix_nano);
    }
    match ex.value {
        Some(NumberValue::Double(d)) => w.write_double(3, d),
        Some(NumberValue::Int(i)) => w.write_sfixed64(6, i),
        None => {}
    }
    if !ex.span_id.is_empty() {
        w.write_bytes(4, &hex_to_bytes(&ex.span_id));
    }
    if !ex.trace_id.is_empty() {
        w.write_bytes(5, &hex_to_bytes(&ex.trace_id));
    }
    for kv in &ex.filtered_attributes {
        w.write_bytes(7, &encode_kv_pb(kv));
    }
    w.into_bytes()
}

pub(super) fn encode_number_dp_pb(dp: &NumberDataPoint) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    if dp.start_time_unix_nano > 0 {
        w.write_fixed64(2, dp.start_time_unix_nano);
    }
    if dp.time_unix_nano > 0 {
        w.write_fixed64(3, dp.time_unix_nano);
    }
    match dp.value {
        Some(NumberValue::Double(d)) => w.write_double(4, d),
        Some(NumberValue::Int(i)) => w.write_sfixed64(6, i),
        None => {}
    }
    for ex in &dp.exemplars {
        w.write_bytes(5, &encode_exemplar_pb(ex));
    }
    for kv in &dp.attributes {
        w.write_bytes(7, &encode_kv_pb(kv));
    }
    if dp.flags > 0 {
        w.write_varint(8, u64::from(dp.flags));
    }
    w.into_bytes()
}

/// Encodes `OtlpMetricsRequest` to OTLP/Protobuf wire bytes.
pub fn encode_metrics_protobuf(req: &OtlpMetricsRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rm in &req.resource_metrics {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rm.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for sm in &rm.scope_metrics {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &sm.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for m in &sm.metrics {
                let mut mw = ProtoWriter::new();
                mw.write_string(1, &m.name);
                if !m.description.is_empty() {
                    mw.write_string(2, &m.description);
                }
                if !m.unit.is_empty() {
                    mw.write_string(3, &m.unit);
                }
                match &m.data {
                    OtlpMetricData::Empty => {}
                    OtlpMetricData::Gauge(pts) => {
                        let mut gw = ProtoWriter::new();
                        for dp in pts {
                            gw.write_bytes(1, &encode_number_dp_pb(dp));
                        }
                        mw.write_bytes(5, &gw.into_bytes());
                    }
                    OtlpMetricData::Sum {
                        data_points,
                        aggregation_temporality,
                        is_monotonic,
                    } => {
                        let mut sumw = ProtoWriter::new();
                        for dp in data_points {
                            sumw.write_bytes(1, &encode_number_dp_pb(dp));
                        }
                        if *aggregation_temporality != 0 {
                            sumw.write_varint(2, *aggregation_temporality as u64);
                        }
                        if *is_monotonic {
                            sumw.write_varint(3, 1);
                        }
                        mw.write_bytes(7, &sumw.into_bytes());
                    }
                    OtlpMetricData::Histogram {
                        data_points,
                        aggregation_temporality,
                    } => {
                        let mut hw = ProtoWriter::new();
                        for dp in data_points {
                            let mut dpw = ProtoWriter::new();
                            if dp.start_time_unix_nano > 0 {
                                dpw.write_fixed64(2, dp.start_time_unix_nano);
                            }
                            if dp.time_unix_nano > 0 {
                                dpw.write_fixed64(3, dp.time_unix_nano);
                            }
                            dpw.write_fixed64(4, dp.count);
                            if let Some(s) = dp.sum {
                                dpw.write_double(5, s);
                            }
                            for &c in &dp.bucket_counts {
                                dpw.write_fixed64(6, c);
                            }
                            for &b in &dp.explicit_bounds {
                                dpw.write_double(7, b);
                            }
                            for ex in &dp.exemplars {
                                dpw.write_bytes(8, &encode_exemplar_pb(ex));
                            }
                            for kv in &dp.attributes {
                                dpw.write_bytes(9, &encode_kv_pb(kv));
                            }
                            if dp.flags > 0 {
                                dpw.write_varint(10, u64::from(dp.flags));
                            }
                            if let Some(mn) = dp.min {
                                dpw.write_double(11, mn);
                            }
                            if let Some(mx) = dp.max {
                                dpw.write_double(12, mx);
                            }
                            hw.write_bytes(1, &dpw.into_bytes());
                        }
                        if *aggregation_temporality != 0 {
                            hw.write_varint(2, *aggregation_temporality as u64);
                        }
                        mw.write_bytes(9, &hw.into_bytes());
                    }
                    OtlpMetricData::ExponentialHistogram {
                        data_points,
                        aggregation_temporality,
                    } => {
                        let mut ew = ProtoWriter::new();
                        for dp in data_points {
                            let mut dpw = ProtoWriter::new();
                            for kv in &dp.attributes {
                                dpw.write_bytes(1, &encode_kv_pb(kv));
                            }
                            if dp.start_time_unix_nano > 0 {
                                dpw.write_fixed64(2, dp.start_time_unix_nano);
                            }
                            if dp.time_unix_nano > 0 {
                                dpw.write_fixed64(3, dp.time_unix_nano);
                            }
                            dpw.write_fixed64(4, dp.count);
                            if let Some(s) = dp.sum {
                                dpw.write_double(5, s);
                            }
                            dpw.write_sint32(6, dp.scale);
                            dpw.write_fixed64(7, dp.zero_count);
                            let mut pb = ProtoWriter::new();
                            pb.write_sint32(1, dp.positive.offset);
                            for &c in &dp.positive.bucket_counts {
                                pb.write_varint(2, c);
                            }
                            dpw.write_bytes(8, &pb.into_bytes());
                            let mut nb = ProtoWriter::new();
                            nb.write_sint32(1, dp.negative.offset);
                            for &c in &dp.negative.bucket_counts {
                                nb.write_varint(2, c);
                            }
                            dpw.write_bytes(9, &nb.into_bytes());
                            if dp.flags > 0 {
                                dpw.write_varint(10, u64::from(dp.flags));
                            }
                            for ex in &dp.exemplars {
                                dpw.write_bytes(11, &encode_exemplar_pb(ex));
                            }
                            if let Some(mn) = dp.min {
                                dpw.write_double(12, mn);
                            }
                            if let Some(mx) = dp.max {
                                dpw.write_double(13, mx);
                            }
                            ew.write_bytes(1, &dpw.into_bytes());
                        }
                        if *aggregation_temporality != 0 {
                            ew.write_varint(2, *aggregation_temporality as u64);
                        }
                        mw.write_bytes(10, &ew.into_bytes());
                    }
                    OtlpMetricData::Summary(pts) => {
                        let mut sumw = ProtoWriter::new();
                        for dp in pts {
                            let mut dpw = ProtoWriter::new();
                            if dp.start_time_unix_nano > 0 {
                                dpw.write_fixed64(2, dp.start_time_unix_nano);
                            }
                            if dp.time_unix_nano > 0 {
                                dpw.write_fixed64(3, dp.time_unix_nano);
                            }
                            dpw.write_fixed64(4, dp.count);
                            dpw.write_double(5, dp.sum);
                            for qv in &dp.quantile_values {
                                let mut qw = ProtoWriter::new();
                                qw.write_double(1, qv.quantile);
                                qw.write_double(2, qv.value);
                                dpw.write_bytes(6, &qw.into_bytes());
                            }
                            for kv in &dp.attributes {
                                dpw.write_bytes(7, &encode_kv_pb(kv));
                            }
                            if dp.flags > 0 {
                                dpw.write_varint(8, u64::from(dp.flags));
                            }
                            sumw.write_bytes(1, &dpw.into_bytes());
                        }
                        mw.write_bytes(11, &sumw.into_bytes());
                    }
                }
                sw.write_bytes(2, &mw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    w.into_bytes()
}

/// Encodes `OtlpProfilesRequest` to OTLP/Protobuf wire bytes.
pub fn encode_profiles_protobuf(req: &OtlpProfilesRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rp in &req.resource_profiles {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rp.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for sp in &rp.scope_profiles {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &sp.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for prof in &sp.profiles {
                let mut pw = ProtoWriter::new();
                if let Some(st) = &prof.sample_type {
                    let mut vw = ProtoWriter::new();
                    vw.write_varint(1, st.type_strindex as u64);
                    vw.write_varint(2, st.unit_strindex as u64);
                    pw.write_bytes(1, &vw.into_bytes());
                }
                for sample in &prof.samples {
                    let mut saw = ProtoWriter::new();
                    saw.write_varint(1, sample.stack_index as u64);
                    for &ai in &sample.attribute_indices {
                        saw.write_varint(2, ai as u64);
                    }
                    if sample.link_index != 0 {
                        saw.write_varint(3, sample.link_index as u64);
                    }
                    for &v in &sample.values {
                        saw.write_varint(4, v as u64);
                    }
                    for &ts in &sample.timestamps_unix_nano {
                        saw.write_fixed64(5, ts);
                    }
                    pw.write_bytes(2, &saw.into_bytes());
                }
                if prof.time_unix_nano > 0 {
                    pw.write_fixed64(3, prof.time_unix_nano);
                }
                if prof.duration_nano > 0 {
                    pw.write_varint(4, prof.duration_nano);
                }
                if let Some(pt) = &prof.period_type {
                    let mut vw = ProtoWriter::new();
                    vw.write_varint(1, pt.type_strindex as u64);
                    vw.write_varint(2, pt.unit_strindex as u64);
                    pw.write_bytes(5, &vw.into_bytes());
                }
                if prof.period != 0 {
                    pw.write_varint(6, prof.period as u64);
                }
                if !prof.profile_id.is_empty() {
                    pw.write_bytes(7, &hex_to_bytes(&prof.profile_id));
                }
                if !prof.original_payload_format.is_empty() {
                    pw.write_string(9, &prof.original_payload_format);
                }
                for &ai in &prof.attribute_indices {
                    pw.write_varint(11, ai as u64);
                }
                sw.write_bytes(2, &pw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    let mut dw = ProtoWriter::new();
    for map in &req.dictionary.mapping_table {
        let mut mw = ProtoWriter::new();
        if map.memory_start != 0 {
            mw.write_varint(1, map.memory_start);
        }
        if map.memory_limit != 0 {
            mw.write_varint(2, map.memory_limit);
        }
        if map.file_offset != 0 {
            mw.write_varint(3, map.file_offset);
        }
        if map.filename_strindex != 0 {
            mw.write_varint(4, map.filename_strindex as u64);
        }
        for &ai in &map.attribute_indices {
            mw.write_varint(5, ai as u64);
        }
        dw.write_bytes(1, &mw.into_bytes());
    }
    for loc in &req.dictionary.location_table {
        let mut lw = ProtoWriter::new();
        lw.write_varint(1, loc.mapping_index as u64);
        lw.write_varint(2, loc.address);
        for line in &loc.lines {
            let mut lnw = ProtoWriter::new();
            lnw.write_varint(1, line.function_index as u64);
            lnw.write_varint(2, line.line as u64);
            lnw.write_varint(3, line.column as u64);
            lw.write_bytes(3, &lnw.into_bytes());
        }
        dw.write_bytes(2, &lw.into_bytes());
    }
    for func in &req.dictionary.function_table {
        let mut fw = ProtoWriter::new();
        fw.write_varint(1, func.name_strindex as u64);
        fw.write_varint(2, func.system_name_strindex as u64);
        fw.write_varint(3, func.filename_strindex as u64);
        fw.write_varint(4, func.start_line as u64);
        dw.write_bytes(3, &fw.into_bytes());
    }
    for link in &req.dictionary.link_table {
        let mut lkw = ProtoWriter::new();
        if !link.trace_id.is_empty() {
            lkw.write_bytes(1, &hex_to_bytes(&link.trace_id));
        }
        if !link.span_id.is_empty() {
            lkw.write_bytes(2, &hex_to_bytes(&link.span_id));
        }
        dw.write_bytes(4, &lkw.into_bytes());
    }
    for s in &req.dictionary.string_table {
        dw.write_string(5, s);
    }
    for kv in &req.dictionary.attribute_table {
        let mut kvw = ProtoWriter::new();
        kvw.write_varint(1, kv.key_strindex as u64);
        if let Some(v) = &kv.value {
            kvw.write_bytes(2, &encode_any_value_pb(v));
        }
        kvw.write_varint(3, kv.unit_strindex as u64);
        dw.write_bytes(6, &kvw.into_bytes());
    }
    for stack in &req.dictionary.stack_table {
        let mut stw = ProtoWriter::new();
        for &li in &stack.location_indices {
            stw.write_varint(1, li as u64);
        }
        dw.write_bytes(7, &stw.into_bytes());
    }
    let dict_bytes = dw.into_bytes();
    if !dict_bytes.is_empty() {
        w.write_bytes(2, &dict_bytes);
    }
    w.into_bytes()
}
