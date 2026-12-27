//! What an OpenTelemetry SDK sends, written as protobuf: requests for tests.

use super::*;

/// Writes protobuf fields.
#[derive(Debug, Default, Clone)]
pub struct ProtoWriter {
    buf: Vec<u8>,
}

impl ProtoWriter {
    /// Creates an empty writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes the writer and returns the encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    fn write_varint_raw(&mut self, mut val: u64) {
        while val >= 0x80 {
            self.buf.push(((val as u8) & 0x7f) | 0x80);
            val >>= 7;
        }
        self.buf.push(val as u8);
    }

    /// Writes a field tag `(field_number << 3) | wire_type`.
    pub fn write_tag(&mut self, field_number: u32, wire_type: u8) {
        self.write_varint_raw((u64::from(field_number) << 3) | u64::from(wire_type));
    }

    /// Writes a varint field (wire type 0).
    pub fn write_varint(&mut self, field_number: u32, val: u64) {
        self.write_tag(field_number, 0);
        self.write_varint_raw(val);
    }

    /// Writes a zigzag-encoded `sint32` field (wire type 0).
    pub fn write_sint32(&mut self, field_number: u32, val: i32) {
        let zz = ((val << 1) ^ (val >> 31)) as u32;
        self.write_varint(field_number, u64::from(zz));
    }

    /// Writes a `fixed32` field (wire type 5).
    pub fn write_fixed32(&mut self, field_number: u32, val: u32) {
        self.write_tag(field_number, 5);
        self.buf.extend_from_slice(&val.to_le_bytes());
    }

    /// Writes a `fixed64` field (wire type 1).
    pub fn write_fixed64(&mut self, field_number: u32, val: u64) {
        self.write_tag(field_number, 1);
        self.buf.extend_from_slice(&val.to_le_bytes());
    }

    /// Writes an `sfixed64` field (wire type 1).
    pub fn write_sfixed64(&mut self, field_number: u32, val: i64) {
        self.write_fixed64(field_number, val as u64);
    }

    /// Writes a `double` field (wire type 1).
    pub fn write_double(&mut self, field_number: u32, val: f64) {
        self.write_fixed64(field_number, val.to_bits());
    }

    /// Writes a length-delimited bytes/message field (wire type 2).
    pub fn write_bytes(&mut self, field_number: u32, bytes: &[u8]) {
        self.write_tag(field_number, 2);
        self.write_varint_raw(bytes.len() as u64);
        self.buf.extend_from_slice(bytes);
    }

    /// Writes a UTF-8 string field (wire type 2).
    pub fn write_string(&mut self, field_number: u32, s: &str) {
        self.write_bytes(field_number, s.as_bytes());
    }
}

fn encode_any_value_pb(val: &AnyValue) -> Vec<u8> {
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

fn encode_kv_pb(kv: &KeyValue) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    w.write_string(1, &kv.key);
    w.write_bytes(2, &encode_any_value_pb(&kv.value));
    w.into_bytes()
}

fn encode_resource_pb(res: &OtlpResource) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for kv in &res.attributes {
        w.write_bytes(1, &encode_kv_pb(kv));
    }
    if res.dropped_attributes_count > 0 {
        w.write_varint(2, u64::from(res.dropped_attributes_count));
    }
    w.into_bytes()
}

fn encode_scope_pb(scope: &InstrumentationScope) -> Vec<u8> {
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

fn hex_to_bytes(s: &str) -> Vec<u8> {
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

fn encode_exemplar_pb(ex: &OtlpExemplar) -> Vec<u8> {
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

fn encode_number_dp_pb(dp: &NumberDataPoint) -> Vec<u8> {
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
