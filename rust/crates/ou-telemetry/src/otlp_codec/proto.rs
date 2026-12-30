//! OTLP protobuf decoders.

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
