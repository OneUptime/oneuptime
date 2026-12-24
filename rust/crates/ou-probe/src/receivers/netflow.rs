//! Passive UDP network flow collector supporting NetFlow v5, NetFlow v9 (with
//! per-exporter template cache), IPFIX (v10), and sFlow v5 binary decoding,
//! ephemeral-port-folding `FlowAggregator`, rate limiting, and batched forwarding
//! to `POST /probe/network-flow`.

use crate::client::ProbeApiClient;
use crate::receivers::flow_address_namer::FlowAddressNamer;
use crate::receivers::{
    forward_with_retries, normalize_source_ip, recv_from_any, take_one, ListenAddresses,
    MinuteLimiter,
};
use crate::wire::{NetworkFlowFormat, NetworkFlowRecord};
use chrono::{DateTime, Utc};
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// Maximum aggregated flow records per POST to `/probe/network-flow`.
pub const FLOW_FLUSH_BATCH_SIZE: usize = 1500;
/// Maximum buffered aggregated conversations before shedding oldest.
pub const MAX_BUFFERED_FLOW_RECORDS: usize = 15_000;
/// Ephemeral client port threshold (RFC 6335: `49152..=65535`).
pub const EPHEMERAL_PORT_MIN: u16 = 49_152;
/// Maximum NetFlow v9 / IPFIX templates retained across all exporters per cache.
const MAX_CACHED_TEMPLATES: usize = 4_096;
/// Maximum NetFlow v9 / IPFIX templates retained per exporter IP address.
const MAX_TEMPLATES_PER_EXPORTER: usize = 256;
/// Maximum fields accepted in a single NetFlow v9 / IPFIX template.
const MAX_TEMPLATE_FIELDS: usize = 512;
/// Idle lifetime of a cached NetFlow v9 / IPFIX template before eviction.
const TEMPLATE_TTL: Duration = Duration::from_secs(3_600);

// ---------------------------------------------------------------------------
// NetFlow v9 / IPFIX template cache
// ---------------------------------------------------------------------------

type TemplateKey = (String, u32, u16);

#[derive(Debug, Clone, Copy)]
struct TemplateField {
    field_type: u16,
    length: u16,
    is_enterprise: bool,
}

#[derive(Debug, Clone)]
struct FlowTemplate {
    fields: Vec<TemplateField>,
    record_len: usize,
    last_seen: Instant,
}

#[derive(Debug, Default)]
struct TemplateCache {
    entries: HashMap<TemplateKey, FlowTemplate>,
    exporter_counts: HashMap<String, usize>,
}

impl TemplateCache {
    fn insert(&mut self, key: TemplateKey, fields: Vec<TemplateField>, record_len: usize) {
        self.insert_at(key, fields, record_len, Instant::now());
    }

    fn insert_at(
        &mut self,
        key: TemplateKey,
        fields: Vec<TemplateField>,
        record_len: usize,
        now: Instant,
    ) {
        if fields.len() > MAX_TEMPLATE_FIELDS || record_len == 0 {
            return;
        }
        if let Some(existing) = self.entries.get_mut(&key) {
            existing.fields = fields;
            existing.record_len = record_len;
            existing.last_seen = now;
            return;
        }

        let exporter_count = self.exporter_counts.get(&key.0).copied().unwrap_or(0);
        if exporter_count >= MAX_TEMPLATES_PER_EXPORTER
            || self.entries.len() >= MAX_CACHED_TEMPLATES
        {
            self.evict_expired(now);
        }

        if self.exporter_counts.get(&key.0).copied().unwrap_or(0) >= MAX_TEMPLATES_PER_EXPORTER {
            if let Some(oldest) = self
                .entries
                .iter()
                .filter(|((exp, _, _), _)| exp == &key.0)
                .min_by_key(|(_, tmpl)| tmpl.last_seen)
                .map(|(k, _)| k.clone())
            {
                self.remove_key(&oldest);
            }
        }

        if self.entries.len() >= MAX_CACHED_TEMPLATES {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, tmpl)| tmpl.last_seen)
                .map(|(k, _)| k.clone())
            {
                self.remove_key(&oldest);
            }
        }

        *self.exporter_counts.entry(key.0.clone()).or_insert(0) += 1;
        self.entries.insert(
            key,
            FlowTemplate {
                fields,
                record_len,
                last_seen: now,
            },
        );
    }

    fn get_mut(&mut self, key: &TemplateKey) -> Option<&FlowTemplate> {
        self.get_mut_at(key, Instant::now())
    }

    fn get_mut_at(&mut self, key: &TemplateKey, now: Instant) -> Option<&FlowTemplate> {
        let expired = self
            .entries
            .get(key)
            .is_some_and(|tmpl| now.saturating_duration_since(tmpl.last_seen) > TEMPLATE_TTL);
        if expired {
            self.remove_key(key);
            return None;
        }
        let tmpl = self.entries.get_mut(key)?;
        tmpl.last_seen = now;
        Some(tmpl)
    }

    fn remove_key(&mut self, key: &TemplateKey) {
        if self.entries.remove(key).is_some() {
            if let Some(count) = self.exporter_counts.get_mut(&key.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.exporter_counts.remove(&key.0);
                }
            }
        }
    }

    fn evict_expired(&mut self, now: Instant) {
        let expired_keys: Vec<TemplateKey> = self
            .entries
            .iter()
            .filter(|(_, tmpl)| now.saturating_duration_since(tmpl.last_seen) > TEMPLATE_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired_keys {
            self.remove_key(&key);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn exporter_len(&self, exporter: &str) -> usize {
        self.exporter_counts.get(exporter).copied().unwrap_or(0)
    }

    #[cfg(test)]
    fn keys(&self) -> impl Iterator<Item = &TemplateKey> {
        self.entries.keys()
    }
}

/// Stateful binary decoder for NetFlow v5, NetFlow v9, IPFIX, and sFlow v5 datagrams.
#[derive(Debug, Default)]
pub struct FlowDatagramDecoder {
    v9_templates: TemplateCache,
    ipfix_templates: TemplateCache,
    /// NetFlow v9 and IPFIX data sets decoded since the last [`Self::take_waiting_for_template`]
    /// whose template had not arrived yet.
    waiting_for_template: usize,
}

impl FlowDatagramDecoder {
    /// Creates an empty `FlowDatagramDecoder`.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many NetFlow v9 and IPFIX data sets could not be read for want of their template
    /// since this was last asked, which it resets.
    pub fn take_waiting_for_template(&mut self) -> usize {
        std::mem::take(&mut self.waiting_for_template)
    }

    /// Detects the wire format from header bytes and decodes all flow records in `datagram`.
    pub fn decode(
        &mut self,
        datagram: &[u8],
        exporter_ip: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NetworkFlowRecord>, String> {
        if datagram.len() < 4 {
            return Err("flow datagram shorter than 4 bytes".to_string());
        }
        // sFlow v5 begins with u32 version == 5 (`00 00 00 05`), whereas NetFlow v5
        // has u16 version == 5 (`00 05`) followed by u16 count (`1..=30`).
        let first_u32 = u32::from_be_bytes([datagram[0], datagram[1], datagram[2], datagram[3]]);
        if first_u32 == 5 {
            return decode_sflow_v5(datagram, exporter_ip, now);
        }
        let version = u16::from_be_bytes([datagram[0], datagram[1]]);
        match version {
            5 => decode_netflow_v5(datagram, exporter_ip),
            9 => self.decode_netflow_v9(datagram, exporter_ip),
            10 => self.decode_ipfix(datagram, exporter_ip, now),
            other => Err(format!("unsupported flow export version {other}")),
        }
    }

    fn decode_netflow_v9(
        &mut self,
        pkt: &[u8],
        exporter_ip: &str,
    ) -> Result<Vec<NetworkFlowRecord>, String> {
        if pkt.len() < 20 {
            return Err("NetFlow v9 header shorter than 20 bytes".to_string());
        }
        let sys_uptime_ms = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
        let unix_secs = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
        let source_id = u32::from_be_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]);
        let export_ms = i64::from(unix_secs) * 1000;

        let mut records = Vec::new();
        let mut offset = 20usize;
        while offset + 4 <= pkt.len() {
            let flowset_id = u16::from_be_bytes([pkt[offset], pkt[offset + 1]]);
            let flowset_len = usize::from(u16::from_be_bytes([pkt[offset + 2], pkt[offset + 3]]));
            if flowset_len < 4 || offset + flowset_len > pkt.len() {
                break;
            }
            let body = &pkt[offset + 4..offset + flowset_len];
            offset += flowset_len;

            if flowset_id == 0 {
                // Template FlowSet
                let mut pos = 0usize;
                while pos + 4 <= body.len() {
                    let tmpl_id = u16::from_be_bytes([body[pos], body[pos + 1]]);
                    let field_count =
                        usize::from(u16::from_be_bytes([body[pos + 2], body[pos + 3]]));
                    pos += 4;
                    let Some(fields_bytes) = field_count.checked_mul(4) else {
                        break;
                    };
                    if field_count > MAX_TEMPLATE_FIELDS
                        || fields_bytes > body.len().saturating_sub(pos)
                    {
                        break;
                    }
                    let mut fields = Vec::with_capacity(field_count);
                    let mut rec_len = 0usize;
                    for _ in 0..field_count {
                        let ftype = u16::from_be_bytes([body[pos], body[pos + 1]]);
                        let flen = u16::from_be_bytes([body[pos + 2], body[pos + 3]]);
                        pos += 4;
                        rec_len = rec_len.saturating_add(usize::from(flen));
                        fields.push(TemplateField {
                            field_type: ftype,
                            length: flen,
                            is_enterprise: false,
                        });
                    }
                    if rec_len > 0 {
                        self.v9_templates.insert(
                            (exporter_ip.to_string(), source_id, tmpl_id),
                            fields,
                            rec_len,
                        );
                    }
                }
            } else if flowset_id >= 256 {
                let key = (exporter_ip.to_string(), source_id, flowset_id);
                if let Some(tmpl) = self.v9_templates.get_mut(&key) {
                    let mut pos = 0usize;
                    while tmpl.record_len <= body.len().saturating_sub(pos) {
                        if let Some(rec) = decode_templated_record(
                            &body[pos..pos + tmpl.record_len],
                            &tmpl.fields,
                            exporter_ip,
                            export_ms,
                            Some(sys_uptime_ms),
                            NetworkFlowFormat::NetFlowV9,
                        ) {
                            records.push(rec);
                        }
                        pos += tmpl.record_len;
                    }
                } else {
                    self.waiting_for_template += 1;
                }
            }
        }
        Ok(records)
    }

    fn decode_ipfix(
        &mut self,
        pkt: &[u8],
        exporter_ip: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<NetworkFlowRecord>, String> {
        if pkt.len() < 16 {
            return Err("IPFIX header shorter than 16 bytes".to_string());
        }
        let msg_len = usize::from(u16::from_be_bytes([pkt[2], pkt[3]])).min(pkt.len());
        let export_secs = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
        let obs_domain_id = u32::from_be_bytes([pkt[12], pkt[13], pkt[14], pkt[15]]);
        let export_ms = if export_secs > 0 {
            i64::from(export_secs) * 1000
        } else {
            now.timestamp_millis()
        };

        let mut records = Vec::new();
        let mut offset = 16usize;
        while offset + 4 <= msg_len {
            let set_id = u16::from_be_bytes([pkt[offset], pkt[offset + 1]]);
            let set_len = usize::from(u16::from_be_bytes([pkt[offset + 2], pkt[offset + 3]]));
            if set_len < 4 || offset + set_len > msg_len {
                break;
            }
            let body = &pkt[offset + 4..offset + set_len];
            offset += set_len;

            if set_id == 2 {
                // IPFIX Template Set
                let mut pos = 0usize;
                while pos + 4 <= body.len() {
                    let tmpl_id = u16::from_be_bytes([body[pos], body[pos + 1]]);
                    let field_count =
                        usize::from(u16::from_be_bytes([body[pos + 2], body[pos + 3]]));
                    pos += 4;
                    // Every IPFIX field specifier is at least 4 bytes (8 bytes when enterprise bit is set).
                    let max_possible_fields = body.len().saturating_sub(pos) / 4;
                    if field_count > MAX_TEMPLATE_FIELDS || field_count > max_possible_fields {
                        break;
                    }
                    let mut fields = Vec::with_capacity(field_count);
                    let mut rec_len = 0usize;
                    let mut ok = true;
                    for _ in 0..field_count {
                        if pos + 4 > body.len() {
                            ok = false;
                            break;
                        }
                        let raw_type = u16::from_be_bytes([body[pos], body[pos + 1]]);
                        let flen = u16::from_be_bytes([body[pos + 2], body[pos + 3]]);
                        pos += 4;
                        let is_ent = (raw_type & 0x8000) != 0;
                        if is_ent {
                            if pos + 4 > body.len() {
                                ok = false;
                                break;
                            }
                            pos += 4; // skip 32-bit Enterprise Number
                        }
                        rec_len = rec_len.saturating_add(usize::from(flen));
                        fields.push(TemplateField {
                            field_type: raw_type & 0x7fff,
                            length: flen,
                            is_enterprise: is_ent,
                        });
                    }
                    if ok && rec_len > 0 {
                        self.ipfix_templates.insert(
                            (exporter_ip.to_string(), obs_domain_id, tmpl_id),
                            fields,
                            rec_len,
                        );
                    }
                }
            } else if set_id >= 256 {
                let key = (exporter_ip.to_string(), obs_domain_id, set_id);
                if let Some(tmpl) = self.ipfix_templates.get_mut(&key) {
                    let mut pos = 0usize;
                    while tmpl.record_len <= body.len().saturating_sub(pos) {
                        if let Some(rec) = decode_templated_record(
                            &body[pos..pos + tmpl.record_len],
                            &tmpl.fields,
                            exporter_ip,
                            export_ms,
                            None,
                            NetworkFlowFormat::Ipfix,
                        ) {
                            records.push(rec);
                        }
                        pos += tmpl.record_len;
                    }
                } else {
                    self.waiting_for_template += 1;
                }
            }
        }
        Ok(records)
    }
}

fn decode_netflow_v5(pkt: &[u8], exporter_ip: &str) -> Result<Vec<NetworkFlowRecord>, String> {
    if pkt.len() < 24 {
        return Err("NetFlow v5 header shorter than 24 bytes".to_string());
    }
    let count = usize::from(u16::from_be_bytes([pkt[2], pkt[3]]));
    let sys_uptime_ms = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
    let unix_secs = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
    let unix_nsecs = u32::from_be_bytes([pkt[12], pkt[13], pkt[14], pkt[15]]);
    let sampling_raw = u16::from_be_bytes([pkt[22], pkt[23]]);
    let sampling_rate = u32::from(sampling_raw & 0x3fff).max(1);
    let export_ms = i64::from(unix_secs) * 1000 + i64::from(unix_nsecs / 1_000_000);

    let max_records = (pkt.len() - 24) / 48;
    let actual_count = count.min(max_records);
    let mut records = Vec::with_capacity(actual_count);
    for idx in 0..actual_count {
        let base = 24 + idx * 48;
        let r = &pkt[base..base + 48];
        let src_ip = Ipv4Addr::new(r[0], r[1], r[2], r[3]).to_string();
        let dst_ip = Ipv4Addr::new(r[4], r[5], r[6], r[7]).to_string();
        let input_if = u32::from(u16::from_be_bytes([r[12], r[13]]));
        let output_if = u32::from(u16::from_be_bytes([r[14], r[15]]));
        let packets = u64::from(u32::from_be_bytes([r[16], r[17], r[18], r[19]]))
            .saturating_mul(u64::from(sampling_rate));
        let octets = u64::from(u32::from_be_bytes([r[20], r[21], r[22], r[23]]))
            .saturating_mul(u64::from(sampling_rate));
        let first_up = u32::from_be_bytes([r[24], r[25], r[26], r[27]]);
        let last_up = u32::from_be_bytes([r[28], r[29], r[30], r[31]]);
        let src_port = u16::from_be_bytes([r[32], r[33]]);
        let dst_port = u16::from_be_bytes([r[34], r[35]]);
        let tcp_flags = r[37];
        let proto = r[38];
        let tos = r[39];

        let start_ms = export_ms - i64::from(sys_uptime_ms.saturating_sub(first_up));
        let end_ms = export_ms - i64::from(sys_uptime_ms.saturating_sub(last_up));
        let flow_start_at =
            DateTime::<Utc>::from_timestamp_millis(start_ms).unwrap_or_else(Utc::now);
        let flow_end_at = DateTime::<Utc>::from_timestamp_millis(end_ms).unwrap_or(flow_start_at);

        records.push(NetworkFlowRecord {
            exporter_ip_address: exporter_ip.to_string(),
            source_ip_address: src_ip,
            destination_ip_address: dst_ip,
            source_port: src_port,
            destination_port: dst_port,
            protocol_number: proto,
            octets,
            packets,
            flow_start_at,
            flow_end_at,
            input_interface_index: Some(input_if),
            output_interface_index: Some(output_if),
            tcp_flags: Some(tcp_flags),
            tos: Some(tos),
            flow_format: Some(NetworkFlowFormat::NetFlowV5),
            sampling_rate: Some(sampling_rate),
            flow_count: Some(1),
        });
    }
    Ok(records)
}

fn decode_templated_record(
    rec: &[u8],
    fields: &[TemplateField],
    exporter_ip: &str,
    export_ms: i64,
    sys_uptime_ms: Option<u32>,
    format: NetworkFlowFormat,
) -> Option<NetworkFlowRecord> {
    let mut src_ip: Option<String> = None;
    let mut dst_ip: Option<String> = None;
    let mut src_port: u16 = 0;
    let mut dst_port: u16 = 0;
    let mut proto: u8 = 0;
    let mut octets: u64 = 0;
    let mut packets: u64 = 0;
    let mut in_if: Option<u32> = None;
    let mut out_if: Option<u32> = None;
    let mut tcp_flags: Option<u8> = None;
    let mut tos: Option<u8> = None;
    let mut start_ms = export_ms;
    let mut end_ms = export_ms;

    let mut pos = 0usize;
    for f in fields {
        let len = usize::from(f.length);
        let slice = rec.get(pos..pos + len)?;
        pos += len;
        if f.is_enterprise {
            continue;
        }
        match f.field_type {
            1 => octets = read_be_u64(slice),      // IN_BYTES / octetDeltaCount
            2 => packets = read_be_u64(slice),     // IN_PKTS / packetDeltaCount
            4 => proto = read_be_u64(slice) as u8, // PROTOCOL
            5 => tos = Some(read_be_u64(slice) as u8), // SRC_TOS
            6 => tcp_flags = Some(read_be_u64(slice) as u8),
            7 => src_port = read_be_u64(slice) as u16, // L4_SRC_PORT
            8 if len == 4 => {
                src_ip = Some(Ipv4Addr::new(slice[0], slice[1], slice[2], slice[3]).to_string());
            }
            10 => in_if = Some(read_be_u64(slice) as u32),
            11 => dst_port = read_be_u64(slice) as u16, // L4_DST_PORT
            12 if len == 4 => {
                dst_ip = Some(Ipv4Addr::new(slice[0], slice[1], slice[2], slice[3]).to_string());
            }
            14 => out_if = Some(read_be_u64(slice) as u32),
            21 => {
                // LAST_SWITCHED (ms uptime)
                if let Some(up) = sys_uptime_ms {
                    let last = read_be_u64(slice) as u32;
                    end_ms = export_ms - i64::from(up.saturating_sub(last));
                }
            }
            22 => {
                // FIRST_SWITCHED (ms uptime)
                if let Some(up) = sys_uptime_ms {
                    let first = read_be_u64(slice) as u32;
                    start_ms = export_ms - i64::from(up.saturating_sub(first));
                }
            }
            27 if len == 16 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(slice);
                src_ip = Some(Ipv6Addr::from(b).to_string());
            }
            28 if len == 16 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(slice);
                dst_ip = Some(Ipv6Addr::from(b).to_string());
            }
            152 => start_ms = read_be_u64(slice) as i64, // flowStartMilliseconds
            153 => end_ms = read_be_u64(slice) as i64,   // flowEndMilliseconds
            _ => {}
        }
    }

    let source_ip_address = src_ip?;
    let destination_ip_address = dst_ip?;
    let flow_start_at = DateTime::<Utc>::from_timestamp_millis(start_ms).unwrap_or_else(Utc::now);
    let flow_end_at = DateTime::<Utc>::from_timestamp_millis(end_ms).unwrap_or(flow_start_at);

    Some(NetworkFlowRecord {
        exporter_ip_address: exporter_ip.to_string(),
        source_ip_address,
        destination_ip_address,
        source_port: src_port,
        destination_port: dst_port,
        protocol_number: proto,
        octets,
        packets: packets.max(1),
        flow_start_at,
        flow_end_at,
        input_interface_index: in_if,
        output_interface_index: out_if,
        tcp_flags,
        tos,
        flow_format: Some(format),
        sampling_rate: Some(1),
        flow_count: Some(1),
    })
}

fn decode_sflow_v5(
    pkt: &[u8],
    exporter_ip: &str,
    now: DateTime<Utc>,
) -> Result<Vec<NetworkFlowRecord>, String> {
    if pkt.len() < 28 {
        return Err("sFlow v5 datagram too short".to_string());
    }
    let addr_type = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
    let addr_len = match addr_type {
        1 => 4usize,
        2 => 16usize,
        other => return Err(format!("unsupported sFlow agent address type {other}")),
    };
    let header_end = 8 + addr_len + 16; // sub_agent(4), seq(4), uptime(4), num_samples(4)
    if pkt.len() < header_end {
        return Err("sFlow v5 header truncated".to_string());
    }
    let num_samples = u32::from_be_bytes([
        pkt[header_end - 4],
        pkt[header_end - 3],
        pkt[header_end - 2],
        pkt[header_end - 1],
    ]);

    let mut records = Vec::new();
    let mut pos = header_end;
    for _ in 0..num_samples {
        if pos + 8 > pkt.len() {
            break;
        }
        let sample_type = u32::from_be_bytes([pkt[pos], pkt[pos + 1], pkt[pos + 2], pkt[pos + 3]]);
        let Ok(sample_len) = usize::try_from(u32::from_be_bytes([
            pkt[pos + 4],
            pkt[pos + 5],
            pkt[pos + 6],
            pkt[pos + 7],
        ])) else {
            break;
        };
        pos += 8;
        if sample_len > pkt.len().saturating_sub(pos) {
            break;
        }
        let body = &pkt[pos..pos + sample_len];
        pos += sample_len;

        // Flow sample (format 1) or Expanded Flow Sample (format 3)
        let is_expanded = sample_type == 3;
        if sample_type != 1 && !is_expanded {
            continue;
        }
        let min_hdr = if is_expanded { 44 } else { 32 };
        if body.len() < min_hdr {
            continue;
        }
        let (sampling_rate, in_if, out_if, rec_count, mut rec_pos) = if is_expanded {
            let rate = u32::from_be_bytes([body[12], body[13], body[14], body[15]]).max(1);
            let input = u32::from_be_bytes([body[28], body[29], body[30], body[31]]);
            let output = u32::from_be_bytes([body[36], body[37], body[38], body[39]]);
            let cnt = u32::from_be_bytes([body[40], body[41], body[42], body[43]]);
            (rate, input, output, cnt, 44usize)
        } else {
            let rate = u32::from_be_bytes([body[8], body[9], body[10], body[11]]).max(1);
            let input = u32::from_be_bytes([body[20], body[21], body[22], body[23]]) & 0x3fff_ffff;
            let output = u32::from_be_bytes([body[24], body[25], body[26], body[27]]) & 0x3fff_ffff;
            let cnt = u32::from_be_bytes([body[28], body[29], body[30], body[31]]);
            (rate, input, output, cnt, 32usize)
        };

        for _ in 0..rec_count {
            if rec_pos + 8 > body.len() {
                break;
            }
            let fmt = u32::from_be_bytes([
                body[rec_pos],
                body[rec_pos + 1],
                body[rec_pos + 2],
                body[rec_pos + 3],
            ]);
            let Ok(rlen) = usize::try_from(u32::from_be_bytes([
                body[rec_pos + 4],
                body[rec_pos + 5],
                body[rec_pos + 6],
                body[rec_pos + 7],
            ])) else {
                break;
            };
            rec_pos += 8;
            if rlen > body.len().saturating_sub(rec_pos) {
                break;
            }
            let rdata = &body[rec_pos..rec_pos + rlen];
            rec_pos += rlen;

            // Raw packet header (format == 1)
            if fmt == 1 && rdata.len() >= 16 {
                let header_proto = u32::from_be_bytes([rdata[0], rdata[1], rdata[2], rdata[3]]);
                let frame_len = u32::from_be_bytes([rdata[4], rdata[5], rdata[6], rdata[7]]);
                let Ok(hdr_len) = usize::try_from(u32::from_be_bytes([
                    rdata[12], rdata[13], rdata[14], rdata[15],
                ])) else {
                    continue;
                };
                if header_proto == 1 && hdr_len <= rdata.len().saturating_sub(16) {
                    if let Some(parsed) = parse_ethernet_ip_header(&rdata[16..16 + hdr_len]) {
                        records.push(NetworkFlowRecord {
                            exporter_ip_address: exporter_ip.to_string(),
                            source_ip_address: parsed.src_ip,
                            destination_ip_address: parsed.dst_ip,
                            source_port: parsed.src_port,
                            destination_port: parsed.dst_port,
                            protocol_number: parsed.protocol,
                            octets: u64::from(frame_len).saturating_mul(u64::from(sampling_rate)),
                            packets: u64::from(sampling_rate),
                            flow_start_at: now,
                            flow_end_at: now,
                            input_interface_index: Some(in_if),
                            output_interface_index: Some(out_if),
                            tcp_flags: parsed.tcp_flags,
                            tos: parsed.tos,
                            flow_format: Some(NetworkFlowFormat::SFlow),
                            sampling_rate: Some(sampling_rate),
                            flow_count: Some(1),
                        });
                    }
                }
            }
        }
    }
    Ok(records)
}

struct ParsedL3L4 {
    src_ip: String,
    dst_ip: String,
    src_port: u16,
    dst_port: u16,
    protocol: u8,
    tcp_flags: Option<u8>,
    tos: Option<u8>,
}

fn parse_ethernet_ip_header(frame: &[u8]) -> Option<ParsedL3L4> {
    if frame.len() < 14 {
        return None;
    }
    let mut ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    let mut offset = 14usize;
    // Strip 802.1Q / QinQ VLAN tags
    while (ethertype == 0x8100 || ethertype == 0x88a8) && offset + 4 <= frame.len() {
        ethertype = u16::from_be_bytes([frame[offset + 2], frame[offset + 3]]);
        offset += 4;
    }
    let l3 = frame.get(offset..)?;
    if ethertype == 0x0800 && l3.len() >= 20 {
        let ihl = usize::from(l3[0] & 0x0f) * 4;
        if ihl < 20 || l3.len() < ihl {
            return None;
        }
        let tos = Some(l3[1]);
        let protocol = l3[9];
        let src_ip = Ipv4Addr::new(l3[12], l3[13], l3[14], l3[15]).to_string();
        let dst_ip = Ipv4Addr::new(l3[16], l3[17], l3[18], l3[19]).to_string();
        let l4 = &l3[ihl..];
        let (src_port, dst_port, tcp_flags) = parse_l4_ports(protocol, l4);
        return Some(ParsedL3L4 {
            src_ip,
            dst_ip,
            src_port,
            dst_port,
            protocol,
            tcp_flags,
            tos,
        });
    }
    if ethertype == 0x86dd && l3.len() >= 40 {
        let protocol = l3[6];
        let mut s = [0u8; 16];
        s.copy_from_slice(&l3[8..24]);
        let mut d = [0u8; 16];
        d.copy_from_slice(&l3[24..40]);
        let l4 = &l3[40..];
        let (src_port, dst_port, tcp_flags) = parse_l4_ports(protocol, l4);
        return Some(ParsedL3L4 {
            src_ip: Ipv6Addr::from(s).to_string(),
            dst_ip: Ipv6Addr::from(d).to_string(),
            src_port,
            dst_port,
            protocol,
            tcp_flags,
            tos: None,
        });
    }
    None
}

fn parse_l4_ports(protocol: u8, l4: &[u8]) -> (u16, u16, Option<u8>) {
    if (protocol == 6 || protocol == 17) && l4.len() >= 4 {
        let sp = u16::from_be_bytes([l4[0], l4[1]]);
        let dp = u16::from_be_bytes([l4[2], l4[3]]);
        let flags = if protocol == 6 && l4.len() >= 14 {
            Some(l4[13])
        } else {
            None
        };
        (sp, dp, flags)
    } else {
        (0, 0, None)
    }
}

fn read_be_u64(slice: &[u8]) -> u64 {
    let mut acc = 0u64;
    for &b in slice.iter().take(8) {
        acc = (acc << 8) | u64::from(b);
    }
    acc
}

// ---------------------------------------------------------------------------
// FlowAggregator (ephemeral port folding + conversation summation)
// ---------------------------------------------------------------------------

/// Folds ephemeral client ports (`>= 49152`) to `0` when talking to a service port (`< 49152`).
pub fn fold_ephemeral_ports(proto: u8, src_port: u16, dst_port: u16) -> (u16, u16) {
    if proto != 6 && proto != 17 {
        return (0, 0);
    }
    if src_port >= EPHEMERAL_PORT_MIN && dst_port < EPHEMERAL_PORT_MIN {
        (0, dst_port)
    } else if dst_port >= EPHEMERAL_PORT_MIN && src_port < EPHEMERAL_PORT_MIN {
        (src_port, 0)
    } else {
        (src_port, dst_port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FlowAggKey {
    exporter: String,
    src_ip: String,
    dst_ip: String,
    src_port: u16,
    dst_port: u16,
    proto: u8,
    format: Option<NetworkFlowFormat>,
}

/// Bounded in-memory flow conversation aggregator.
#[derive(Debug)]
pub struct FlowAggregator {
    max_records: usize,
    entries: HashMap<FlowAggKey, NetworkFlowRecord>,
    /// Conversations evicted to make room since [`Self::take_shed_count`] was last asked.
    shed: usize,
}

impl FlowAggregator {
    /// Creates a new `FlowAggregator` capped at `max_records` distinct conversations.
    pub fn new(max_records: usize) -> Self {
        Self {
            max_records: max_records.max(1),
            entries: HashMap::new(),
            shed: 0,
        }
    }

    /// Number of currently aggregated conversations.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no conversations are buffered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Adds a decoded flow record, folding ephemeral ports and summing matching conversations.
    pub fn add(&mut self, mut rec: NetworkFlowRecord) {
        let (sp, dp) =
            fold_ephemeral_ports(rec.protocol_number, rec.source_port, rec.destination_port);
        rec.source_port = sp;
        rec.destination_port = dp;

        let key = FlowAggKey {
            exporter: rec.exporter_ip_address.clone(),
            src_ip: rec.source_ip_address.clone(),
            dst_ip: rec.destination_ip_address.clone(),
            src_port: sp,
            dst_port: dp,
            proto: rec.protocol_number,
            format: rec.flow_format,
        };

        if let Some(existing) = self.entries.get_mut(&key) {
            existing.octets = existing.octets.saturating_add(rec.octets);
            existing.packets = existing.packets.saturating_add(rec.packets);
            existing.flow_count = Some(
                existing
                    .flow_count
                    .unwrap_or(1)
                    .saturating_add(rec.flow_count.unwrap_or(1)),
            );
            if rec.flow_start_at < existing.flow_start_at {
                existing.flow_start_at = rec.flow_start_at;
            }
            if rec.flow_end_at > existing.flow_end_at {
                existing.flow_end_at = rec.flow_end_at;
            }
            if let Some(flags) = rec.tcp_flags {
                existing.tcp_flags = Some(existing.tcp_flags.unwrap_or(0) | flags);
            }
            return;
        }

        let evicted = (self.entries.len() >= self.max_records)
            .then(|| self.entries.keys().next().cloned())
            .flatten();
        if let Some(evicted) = evicted {
            self.entries.remove(&evicted);
            self.shed += 1;
        }
        self.entries.insert(key, rec);
    }

    /// How many conversations were evicted to make room since this was last asked, which it
    /// resets.
    pub fn take_shed_count(&mut self) -> usize {
        std::mem::take(&mut self.shed)
    }

    /// Drains up to `limit` aggregated conversations for batched upload.
    pub fn drain(&mut self, limit: usize) -> Vec<NetworkFlowRecord> {
        let keys: Vec<FlowAggKey> = self.entries.keys().take(limit).cloned().collect();
        keys.iter().filter_map(|k| self.entries.remove(k)).collect()
    }
}

/// How many exporters the collector keeps statistics of: the most recently heard stay
/// (`MAX_TRACKED_EXPORTERS`).
const MAX_TRACKED_EXPORTERS: usize = 2000;

/// How often the collector says what it could not read, and from whom
/// (`PROBLEM_REPORT_INTERVAL_MS`).
const PROBLEM_REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// Old flow versions some gear still offers, named so the collector can say what a device sends
/// (`UNSUPPORTED_NETFLOW_VERSIONS`, `UNSUPPORTED_SFLOW_VERSIONS`).
const UNSUPPORTED_NETFLOW_VERSIONS: [u16; 4] = [1, 6, 7, 8];
const UNSUPPORTED_SFLOW_VERSIONS: std::ops::RangeInclusive<u32> = 2..=4;

/// The format a datagram's first bytes say it is, of those the collector reads.
fn format_of(datagram: &[u8]) -> Option<&'static str> {
    let first = datagram.get(..4)?;
    if u32::from_be_bytes([first[0], first[1], first[2], first[3]]) == 5 {
        return Some("sFlow");
    }
    match u16::from_be_bytes([first[0], first[1]]) {
        5 => Some("NetFlow v5"),
        9 => Some("NetFlow v9"),
        10 => Some("IPFIX"),
        _ => None,
    }
}

/// What a datagram in a flow format the collector does not read is, in words ("NetFlow v8").
fn unsupported_format(datagram: &[u8]) -> Option<String> {
    let first = datagram.get(..4)?;
    let first_word = u16::from_be_bytes([first[0], first[1]]);
    if first_word == 0 {
        let version = u32::from_be_bytes([first[0], first[1], first[2], first[3]]);
        return UNSUPPORTED_SFLOW_VERSIONS
            .contains(&version)
            .then(|| format!("sFlow v{version}"));
    }
    UNSUPPORTED_NETFLOW_VERSIONS
        .contains(&first_word)
        .then(|| format!("NetFlow v{first_word}"))
}

/// What the collector has heard from one exporter since its last report (`FlowExporterStatistics`).
#[derive(Debug, Clone)]
struct ExporterStatistics {
    format: Option<&'static str>,
    /// Flows taken from it since the probe started: one that sent some was read.
    flows: u64,
    malformed: u64,
    unsupported: u64,
    unsupported_format: Option<String>,
    waiting_for_template: u64,
    last_seen: Instant,
}

/// The statistics of the exporters heard lately, at most [`MAX_TRACKED_EXPORTERS`].
#[derive(Debug, Default)]
struct Exporters {
    by_address: HashMap<String, ExporterStatistics>,
    last_report: Option<Instant>,
}

impl Exporters {
    /// The statistics of `address`, made when it is new; the exporter heard least lately makes
    /// room for it.
    fn of(&mut self, address: &str, now: Instant) -> &mut ExporterStatistics {
        if !self.by_address.contains_key(address) && self.by_address.len() >= MAX_TRACKED_EXPORTERS
        {
            let oldest = self
                .by_address
                .iter()
                .min_by_key(|(_, statistics)| statistics.last_seen)
                .map(|(address, _)| address.clone());
            if let Some(oldest) = oldest {
                self.by_address.remove(&oldest);
            }
        }
        let statistics = self
            .by_address
            .entry(address.to_string())
            .or_insert_with(|| ExporterStatistics {
                format: None,
                flows: 0,
                malformed: 0,
                unsupported: 0,
                unsupported_format: None,
                waiting_for_template: 0,
                last_seen: now,
            });
        statistics.last_seen = now;
        statistics
    }

    /// What went wrong with whom since the last report, once a minute at most, as the Node
    /// collector's `reportProblems` said it; the counts start again.
    fn report(&mut self, now: Instant) -> Vec<(tracing::Level, String)> {
        if self
            .last_report
            .is_some_and(|at| now.saturating_duration_since(at) < PROBLEM_REPORT_INTERVAL)
        {
            return Vec::new();
        }
        self.last_report = Some(now);
        let mut lines = Vec::new();
        let mut addresses: Vec<&String> = self.by_address.keys().collect();
        addresses.sort();
        for address in addresses {
            let Some(statistics) = self.by_address.get(address) else {
                continue;
            };
            if statistics.unsupported > 0 {
                lines.push((
                    tracing::Level::WARN,
                    format!(
                        "Flow collector: {address} sends {} ({} datagram(s)), which is not supported. Configure it to export NetFlow v9, IPFIX or sFlow v5.",
                        statistics.unsupported_format.as_deref().unwrap_or("a flow format"),
                        statistics.unsupported
                    ),
                ));
            }
            if statistics.malformed > 0 {
                lines.push((
                    tracing::Level::WARN,
                    format!(
                        "Flow collector: {} datagram(s) from {address} could not be read (cut short or not flow export).",
                        statistics.malformed
                    ),
                ));
            }
            if statistics.waiting_for_template > 0 && statistics.flows == 0 {
                lines.push((
                    tracing::Level::INFO,
                    format!(
                        "Flow collector: {address} sends {} data, but not yet the templates to read it. They arrive with the device's next template refresh; set its template timeout to 60 seconds so that is soon.",
                        statistics.format.unwrap_or("flow")
                    ),
                ));
            }
        }
        for statistics in self.by_address.values_mut() {
            statistics.malformed = 0;
            statistics.unsupported = 0;
            statistics.waiting_for_template = 0;
        }
        lines
    }
}

/// Writes a line of the collector's report at its level.
fn log_line(level: tracing::Level, line: &str) {
    match level {
        tracing::Level::ERROR => tracing::error!("{line}"),
        tracing::Level::WARN => tracing::warn!("{line}"),
        _ => tracing::info!("{line}"),
    }
}

/// Stateful UDP flow collector (`NetFlow v5/v9`, `IPFIX`, `sFlow v5`) with batch forwarder.
///
/// One collector serves every port it listens on, as the Node probe's did: its limit a minute,
/// its templates and its buffer are the probe's, not a port's.
#[derive(Debug, Clone)]
pub struct NetFlowReceiver {
    client: ProbeApiClient,
    limiter: Arc<MinuteLimiter>,
    decoder: Arc<Mutex<FlowDatagramDecoder>>,
    aggregator: Arc<Mutex<FlowAggregator>>,
    exporters: Arc<Mutex<Exporters>>,
    namer: Arc<FlowAddressNamer>,
    /// Held while a flush runs: a flush asked for meanwhile has nothing to add (`isFlushing`).
    flushing: Arc<tokio::sync::Mutex<()>>,
}

impl NetFlowReceiver {
    /// Creates a new `NetFlowReceiver`, whose flows' addresses `namer` names.
    pub fn new(
        client: ProbeApiClient,
        rate_limit_per_minute: u32,
        namer: Arc<FlowAddressNamer>,
    ) -> Self {
        Self {
            client,
            limiter: Arc::new(MinuteLimiter::new(rate_limit_per_minute)),
            decoder: Arc::new(Mutex::new(FlowDatagramDecoder::new())),
            aggregator: Arc::new(Mutex::new(FlowAggregator::new(MAX_BUFFERED_FLOW_RECORDS))),
            exporters: Arc::new(Mutex::new(Exporters::default())),
            namer,
            flushing: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Current number of aggregated conversations buffered.
    pub fn buffered_count(&self) -> usize {
        self.aggregator.lock().len()
    }

    /// Decodes a flow datagram from `peer` and merges its records into the buffer. A datagram
    /// spends a slot of the probe's limit a minute only once it is read and holds flows, so a
    /// device's templates are learned past the limit; returns the flows taken.
    pub fn ingest_datagram(&self, datagram: &[u8], peer: SocketAddr) -> usize {
        let src = normalize_source_ip(peer.ip());
        let (decoded, waiting_for_template) = {
            let mut decoder = self.decoder.lock();
            let decoded = decoder.decode(datagram, &src, Utc::now());
            (decoded, decoder.take_waiting_for_template())
        };
        let format = format_of(datagram);
        let records = {
            let mut exporters = self.exporters.lock();
            let statistics = exporters.of(&src, Instant::now());
            statistics.waiting_for_template += waiting_for_template as u64;
            if format.is_some() {
                statistics.format = format;
            }
            match decoded {
                Ok(records) => records,
                Err(reason) => {
                    if let Some(unsupported) = unsupported_format(datagram) {
                        statistics.unsupported += 1;
                        statistics.unsupported_format = Some(unsupported);
                    } else if format.is_some() {
                        statistics.malformed += 1;
                    }
                    tracing::debug!(exporter = %src, %reason, "could not read a flow datagram");
                    return 0;
                }
            }
        };
        if records.is_empty() {
            return 0;
        }

        let admission = self.limiter.take();
        if admission.dropped_last_minute > 0 {
            tracing::warn!(
                "Flow collector dropped {} datagram(s) in the last minute (limit {} a minute): the Traffic pages are missing that traffic. Raise PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE if this probe has the room.",
                admission.dropped_last_minute,
                self.limiter.limit_per_minute()
            );
        }
        if !admission.allowed {
            return 0;
        }

        let count = records.len();
        if let Some(statistics) = self.exporters.lock().by_address.get_mut(&src) {
            statistics.flows = statistics.flows.saturating_add(count as u64);
        }
        let shed = {
            let mut aggregator = self.aggregator.lock();
            for rec in records {
                aggregator.add(rec);
            }
            aggregator.take_shed_count()
        };
        if shed > 0 {
            tracing::warn!(
                "Flow collector holds more than {MAX_BUFFERED_FLOW_RECORDS} conversations waiting to be forwarded; dropped the {shed} oldest (OneUptime may be unreachable)."
            );
        }
        count
    }

    /// Says, once a minute at most, what the collector could not read and from whom.
    pub fn report_problems(&self) {
        let lines = self.exporters.lock().report(Instant::now());
        for (level, line) in lines {
            log_line(level, &line);
        }
    }

    /// Flushes all aggregated flow conversations to `POST /probe/network-flow`, with the names
    /// known for their addresses. The busiest addresses without one are looked up meanwhile,
    /// and named from a later batch on. A batch that is not stored is logged, and the next one
    /// gets its own tries; the error says the last one lost.
    pub async fn flush(&self) -> Result<usize, String> {
        let Ok(_flushing) = self.flushing.try_lock() else {
            return Ok(0);
        };
        let forwarded = self.forward().await;
        self.namer.pump();
        forwarded
    }

    async fn forward(&self) -> Result<usize, String> {
        let mut total = 0usize;
        let mut lost = None;
        loop {
            let batch = self.aggregator.lock().drain(FLOW_FLUSH_BATCH_SIZE);
            if batch.is_empty() {
                break;
            }
            self.namer.note(&batch);
            let names = self.namer.names_for(&batch);
            let n = batch.len();
            match forward_with_retries(|| self.client.send_network_flow_batch(&batch, &names)).await
            {
                Ok(()) => total += n,
                Err(failure) => {
                    let line =
                        format!("Flow collector failed to forward a batch of {n} flow record(s): {failure}.");
                    tracing::error!("{line}");
                    lost = Some(line);
                }
            }
        }
        match lost {
            Some(line) => Err(line),
            None => Ok(total),
        }
    }

    /// Runs the UDP collector and periodic flush loop until `shutdown` fires.
    pub async fn run_on_socket(
        self,
        socket: UdpSocket,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        self.run_on_sockets(vec![socket], flush_interval, shutdown)
            .await;
    }

    /// Runs the collector on `sockets` (a port's IPv4 and IPv6 sockets) until `shutdown` fires:
    /// a flush every `flush_interval`, and a report of what it could not read once a minute.
    pub async fn run_on_sockets(
        self,
        sockets: Vec<UdpSocket>,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        let mut buf = [0u8; 65535];
        let mut tick = tokio::time::interval(flush_interval);
        let mut shutdown_fut = Box::pin(shutdown.wait());

        loop {
            tokio::select! {
                _ = &mut shutdown_fut => {
                    let _ = self.flush().await;
                    return;
                }
                _ = tick.tick() => {
                    if self.buffered_count() > 0 {
                        let _ = self.flush().await;
                    }
                    self.report_problems();
                }
                (_, res) = recv_from_any(&sockets, &mut buf) => self.on_recv(res, &buf).await,
            }
        }
    }

    /// Handles one `recv_from` result: ingests the datagram and flushes early once a
    /// full batch is buffered. A failed receive is skipped.
    async fn on_recv(&self, res: std::io::Result<(usize, SocketAddr)>, buf: &[u8]) {
        if let Ok((len, peer)) = res {
            let take = || self.ingest_datagram(&buf[..len], peer);
            take_one("A flow packet", peer, take).await;
            if self.buffered_count() >= FLOW_FLUSH_BATCH_SIZE {
                let _ = self.flush().await;
            }
        }
    }
}

/// Opens the collector's sockets on `port`: `BIND_HOST`'s, and IPv6 beside it when that is every
/// IPv4 address. Says in the log where it listens, and why IPv6 did not open.
pub async fn bind_flow_port(bind_host: &str, port: u16) -> std::io::Result<Vec<UdpSocket>> {
    let addresses = ListenAddresses::of(bind_host, port)?;
    let (sockets, ipv6_error) = crate::receivers::bind_udp(addresses).await?;
    tracing::info!(
        "Flow collector listening for NetFlow, IPFIX and sFlow on {}",
        addresses.primary
    );
    match (addresses.ipv6, ipv6_error) {
        (Some(ipv6), None) => {
            tracing::info!("Flow collector listening for NetFlow, IPFIX and sFlow on {ipv6}")
        }
        (Some(_), Some(error)) => tracing::warn!(
            "Flow collector could not bind udp6 port {port} ({error}); this host may not have IPv6. IPv4 reception on port {port} is unaffected."
        ),
        (None, _) => {}
    }
    Ok(sockets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receivers::flow_address_namer::FlowNameSettings;
    use crate::test_support::{
        decode_json_body, dns_name, dns_question, dns_reply, joined, probe_client, serve,
        spawn_ingest_collector, FakeDns,
    };
    use axum::http::StatusCode;
    use ou_runtime::ShutdownController;
    use serde_json::{json, Value};
    use std::collections::VecDeque;

    const FLOW_ROUTE: &str = "/probe-ingest/probe/network-flow";

    /// A namer that looks nothing up.
    fn nameless() -> Arc<FlowAddressNamer> {
        FlowAddressNamer::new(FlowNameSettings {
            is_enabled: false,
            looks_up_private_addresses: false,
            lookups_per_minute: 0,
            servers: Vec::new(),
        })
    }

    /// #14538: a batch carries the names known for its addresses, and the others are looked up
    /// meanwhile, for the next one.
    #[tokio::test]
    async fn a_batch_carries_the_dns_names_known_for_its_addresses(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every address is fs01.corp.example, whose own address is 10.0.0.5.
        let dns = FakeDns::start(|query| {
            let (record_type, data) = if dns_question(query).ends_with(".in-addr.arpa") {
                (12, dns_name("fs01.corp.example"))
            } else {
                (1, vec![10, 0, 0, 5])
            };
            Some(dns_reply(query, 0, &[(None, record_type, 60, data)]))
        })
        .await?;
        let forwarded: Arc<Mutex<Vec<Value>>> = Arc::default();
        let kept = Arc::clone(&forwarded);
        let app = axum::Router::new().route(
            FLOW_ROUTE,
            axum::routing::post(
                move |headers: axum::http::HeaderMap, body: axum::body::Bytes| async move {
                    kept.lock().push(decode_json_body(&headers, &body));
                    StatusCode::OK
                },
            ),
        );
        let base_url = format!("http://{}", serve(app).await?);
        let namer = FlowAddressNamer::new(FlowNameSettings {
            is_enabled: true,
            looks_up_private_addresses: true,
            lookups_per_minute: 300,
            servers: vec![dns.address],
        });
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 100, namer);
        let exporter: SocketAddr = "10.0.0.1:2055".parse()?;
        receiver.ingest_datagram(&build_netflow_v5_sample(50001, 10), exporter);
        receiver.flush().await?;
        // Both addresses are asked about, and only the one the name points back to has it.
        tokio::time::timeout(Duration::from_secs(10), async {
            while dns.queries().len() < 4 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        })
        .await?;
        receiver.ingest_datagram(&build_netflow_v5_sample(50001, 10), exporter);
        receiver.flush().await?;
        let names: Vec<Value> = forwarded
            .lock()
            .iter()
            .map(|body| body["addressNames"].clone())
            .collect();
        assert_eq!(
            names,
            [Value::Null, json!({"10.0.0.5": "fs01.corp.example"})]
        );
        Ok(())
    }

    fn build_netflow_v5_sample(src_port: u16, octets: u32) -> Vec<u8> {
        let mut pkt = vec![0u8; 24 + 48];
        pkt[0..2].copy_from_slice(&5u16.to_be_bytes()); // version 5
        pkt[2..4].copy_from_slice(&1u16.to_be_bytes()); // count 1
        pkt[4..8].copy_from_slice(&100_000u32.to_be_bytes()); // sys_uptime
        pkt[8..12].copy_from_slice(&1_765_000_000u32.to_be_bytes()); // unix_secs
        pkt[22..24].copy_from_slice(&2u16.to_be_bytes()); // sampling rate = 2
                                                          // Record at offset 24
        pkt[24..28].copy_from_slice(&[10, 0, 0, 5]); // src IP
        pkt[28..32].copy_from_slice(&[10, 0, 0, 10]); // dst IP
        pkt[36..38].copy_from_slice(&1u16.to_be_bytes()); // input if
        pkt[38..40].copy_from_slice(&2u16.to_be_bytes()); // output if
        pkt[40..44].copy_from_slice(&10u32.to_be_bytes()); // packets
        pkt[44..48].copy_from_slice(&octets.to_be_bytes()); // octets
        pkt[48..52].copy_from_slice(&95_000u32.to_be_bytes()); // first
        pkt[52..56].copy_from_slice(&99_000u32.to_be_bytes()); // last
        pkt[56..58].copy_from_slice(&src_port.to_be_bytes());
        pkt[58..60].copy_from_slice(&443u16.to_be_bytes());
        pkt[61] = 0x18; // PSH+ACK
        pkt[62] = 6; // TCP
        pkt
    }

    fn build_netflow_v9_template_and_data() -> Vec<u8> {
        let mut pkt = Vec::new();
        // 20-byte header
        pkt.extend_from_slice(&9u16.to_be_bytes()); // version 9
        pkt.extend_from_slice(&2u16.to_be_bytes()); // count 2
        pkt.extend_from_slice(&50_000u32.to_be_bytes()); // uptime
        pkt.extend_from_slice(&1_765_000_000u32.to_be_bytes()); // unix_secs
        pkt.extend_from_slice(&1u32.to_be_bytes()); // seq
        pkt.extend_from_slice(&7u32.to_be_bytes()); // source_id
                                                    // Template FlowSet (id=0): 7 fields -> 4 + 4 + 7*4 = 36 bytes
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&36u16.to_be_bytes());
        pkt.extend_from_slice(&256u16.to_be_bytes()); // template id
        pkt.extend_from_slice(&7u16.to_be_bytes()); // field count
        for (ft, fl) in [
            (8u16, 4u16),
            (12, 4),
            (7, 2),
            (11, 2),
            (4, 1),
            (1, 4),
            (2, 4),
        ] {
            pkt.extend_from_slice(&ft.to_be_bytes());
            pkt.extend_from_slice(&fl.to_be_bytes());
        }
        // Data FlowSet (id=256): header(4) + rec(21) + pad(3) = 28 bytes
        pkt.extend_from_slice(&256u16.to_be_bytes());
        pkt.extend_from_slice(&28u16.to_be_bytes());
        pkt.extend_from_slice(&[192, 168, 1, 20]); // src
        pkt.extend_from_slice(&[8, 8, 8, 8]); // dst
        pkt.extend_from_slice(&51000u16.to_be_bytes()); // src port
        pkt.extend_from_slice(&53u16.to_be_bytes()); // dst port
        pkt.push(17); // UDP
        pkt.extend_from_slice(&600u32.to_be_bytes()); // octets
        pkt.extend_from_slice(&3u32.to_be_bytes()); // packets
        pkt.extend_from_slice(&[0, 0, 0]); // padding
        pkt
    }

    fn build_ipfix_template_and_data() -> Vec<u8> {
        let mut body = Vec::new();
        // Template Set (id=2): 5 fields (16 + 4*5 = 28 -> 4 + 4 + 20 = 28)
        body.extend_from_slice(&2u16.to_be_bytes());
        body.extend_from_slice(&28u16.to_be_bytes());
        body.extend_from_slice(&300u16.to_be_bytes()); // template id
        body.extend_from_slice(&5u16.to_be_bytes());
        for (ft, fl) in [(8u16, 4u16), (12, 4), (4, 1), (1, 8), (2, 8)] {
            body.extend_from_slice(&ft.to_be_bytes());
            body.extend_from_slice(&fl.to_be_bytes());
        }
        // Data Set (id=300): 4 + 25 = 29 bytes
        body.extend_from_slice(&300u16.to_be_bytes());
        body.extend_from_slice(&29u16.to_be_bytes());
        body.extend_from_slice(&[172, 16, 0, 1]);
        body.extend_from_slice(&[172, 16, 0, 2]);
        body.push(1); // ICMP
        body.extend_from_slice(&128u64.to_be_bytes());
        body.extend_from_slice(&2u64.to_be_bytes());

        let total_len = (16 + body.len()) as u16;
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&10u16.to_be_bytes()); // IPFIX v10
        pkt.extend_from_slice(&total_len.to_be_bytes());
        pkt.extend_from_slice(&1_765_000_000u32.to_be_bytes());
        pkt.extend_from_slice(&1u32.to_be_bytes()); // seq
        pkt.extend_from_slice(&99u32.to_be_bytes()); // obs_domain_id
        pkt.extend_from_slice(&body);
        pkt
    }

    fn build_sflow_v5_sample() -> Vec<u8> {
        // Ethernet (14) + VLAN (4) + IPv4 (20) + TCP (14) = 52 bytes
        let mut frame = vec![0u8; 52];
        frame[12..14].copy_from_slice(&0x8100u16.to_be_bytes()); // VLAN
        frame[16..18].copy_from_slice(&0x0800u16.to_be_bytes()); // IPv4
        let ip = 18;
        frame[ip] = 0x45; // v4, IHL=5 (20 bytes)
        frame[ip + 9] = 6; // TCP
        frame[ip + 12..ip + 16].copy_from_slice(&[10, 10, 0, 1]);
        frame[ip + 16..ip + 20].copy_from_slice(&[10, 10, 0, 2]);
        let tcp = ip + 20;
        frame[tcp..tcp + 2].copy_from_slice(&55000u16.to_be_bytes());
        frame[tcp + 2..tcp + 4].copy_from_slice(&80u16.to_be_bytes());
        frame[tcp + 13] = 0x02; // SYN

        let mut raw_rec = Vec::new();
        raw_rec.extend_from_slice(&1u32.to_be_bytes()); // header_proto = Ethernet
        raw_rec.extend_from_slice(&1500u32.to_be_bytes()); // frame_len
        raw_rec.extend_from_slice(&4u32.to_be_bytes()); // stripped
        raw_rec.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        raw_rec.extend_from_slice(&frame);

        let mut sample_body = Vec::new();
        sample_body.extend_from_slice(&1u32.to_be_bytes()); // seq
        sample_body.extend_from_slice(&1u32.to_be_bytes()); // source_id
        sample_body.extend_from_slice(&100u32.to_be_bytes()); // sampling_rate = 100
        sample_body.extend_from_slice(&1000u32.to_be_bytes()); // sample_pool
        sample_body.extend_from_slice(&0u32.to_be_bytes()); // drops
        sample_body.extend_from_slice(&3u32.to_be_bytes()); // in_if
        sample_body.extend_from_slice(&4u32.to_be_bytes()); // out_if
        sample_body.extend_from_slice(&1u32.to_be_bytes()); // num_records
        sample_body.extend_from_slice(&1u32.to_be_bytes()); // record fmt = raw hdr
        sample_body.extend_from_slice(&(raw_rec.len() as u32).to_be_bytes());
        sample_body.extend_from_slice(&raw_rec);

        let mut pkt = Vec::new();
        pkt.extend_from_slice(&5u32.to_be_bytes()); // sFlow v5
        pkt.extend_from_slice(&1u32.to_be_bytes()); // IPv4 agent
        pkt.extend_from_slice(&[10, 0, 0, 1]);
        pkt.extend_from_slice(&0u32.to_be_bytes()); // sub_agent
        pkt.extend_from_slice(&1u32.to_be_bytes()); // seq
        pkt.extend_from_slice(&10_000u32.to_be_bytes()); // uptime
        pkt.extend_from_slice(&1u32.to_be_bytes()); // num_samples
        pkt.extend_from_slice(&1u32.to_be_bytes()); // sample_type = flow sample
        pkt.extend_from_slice(&(sample_body.len() as u32).to_be_bytes());
        pkt.extend_from_slice(&sample_body);
        pkt
    }

    #[tokio::test]
    async fn decodes_netflow_v5_v9_ipfix_sflow_aggregates_and_batches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        let now = Utc::now();

        let v5 = dec.decode(&build_netflow_v5_sample(50001, 500), "10.0.0.1", now)?;
        assert_eq!(v5.len(), 1);
        assert_eq!(v5[0].octets, 1000); // 500 * sampling_rate 2
        assert_eq!(v5[0].flow_format, Some(NetworkFlowFormat::NetFlowV5));

        let v9 = dec.decode(&build_netflow_v9_template_and_data(), "10.0.0.1", now)?;
        assert_eq!(v9.len(), 1);
        assert_eq!(v9[0].destination_port, 53);
        assert_eq!(v9[0].flow_format, Some(NetworkFlowFormat::NetFlowV9));

        let ipfix = dec.decode(&build_ipfix_template_and_data(), "10.0.0.1", now)?;
        assert_eq!(ipfix.len(), 1);
        assert_eq!(ipfix[0].octets, 128);
        assert_eq!(ipfix[0].flow_format, Some(NetworkFlowFormat::Ipfix));

        let sflow = dec.decode(&build_sflow_v5_sample(), "10.0.0.1", now)?;
        assert_eq!(sflow.len(), 1);
        assert_eq!(sflow[0].destination_port, 80);
        assert_eq!(sflow[0].octets, 150_000); // 1500 * 100
        assert_eq!(sflow[0].packets, 100);
        assert_eq!(sflow[0].flow_format, Some(NetworkFlowFormat::SFlow));

        // Aggregator folds ephemeral client ports and sums matching conversations
        let mut agg = FlowAggregator::new(100);
        assert!(agg.is_empty());
        agg.add(v5[0].clone());
        let v5_b = dec.decode(&build_netflow_v5_sample(50002, 700), "10.0.0.1", now)?;
        agg.add(v5_b[0].clone());
        assert_eq!(agg.len(), 1);
        let drained = agg.drain(10);
        assert_eq!(drained[0].source_port, 0); // ephemeral folded
        assert_eq!(drained[0].destination_port, 443);
        assert_eq!(drained[0].octets, 2400);
        assert_eq!(drained[0].flow_count, Some(2));

        // Live UDP collector + batch forwarder test
        let (base_url, received) =
            spawn_ingest_collector(FLOW_ROUTE, "flowRecords", StatusCode::OK).await?;
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 1000, nameless());
        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_addr = udp.local_addr()?;

        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_on_socket(udp, Duration::from_millis(40), sig)
                .await;
        });

        let sender = UdpSocket::bind("127.0.0.1:0").await?;
        sender
            .send_to(&build_netflow_v5_sample(50010, 250), udp_addr)
            .await?;
        sender.send_to(&build_sflow_v5_sample(), udp_addr).await?;

        tokio::time::sleep(Duration::from_millis(120)).await;
        let gate = ou_runtime::StartupGate::new("OneUptime", "done");
        shutdown.trigger(&gate);
        joined(task).await?;

        assert_eq!(received.lock().len(), 2);
        Ok(())
    }

    #[test]
    fn netflow_ipfix_sflow_ipv6_expanded_errors_and_aggregator_eviction(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        let now = Utc::now();

        // Unknown / short datagrams
        assert!(dec.decode(&[0u8; 2], "10.0.0.1", now).is_err());
        assert!(dec.decode(&[0, 99, 0, 1], "10.0.0.1", now).is_err());
        assert!(dec.decode(&[0, 5, 0, 1], "10.0.0.1", now).is_err()); // short v5
        assert!(dec.decode(&[0, 9, 0, 1], "10.0.0.1", now).is_err()); // short v9
        assert!(dec.decode(&[0, 10, 0, 1], "10.0.0.1", now).is_err()); // short IPFIX
        assert!(dec
            .decode(&[0, 0, 0, 5, 0, 0, 0, 1], "10.0.0.1", now)
            .is_err()); // short sFlow

        // NetFlow v9 with IPv6 + TOS + TCP flags + in/out if + FIRST/LAST_SWITCHED + enterprise/unknown + options set skip
        let mut v9 = Vec::new();
        v9.extend_from_slice(&9u16.to_be_bytes());
        v9.extend_from_slice(&3u16.to_be_bytes());
        v9.extend_from_slice(&100_000u32.to_be_bytes());
        v9.extend_from_slice(&1_765_000_000u32.to_be_bytes());
        v9.extend_from_slice(&2u32.to_be_bytes());
        v9.extend_from_slice(&8u32.to_be_bytes());
        // Options template FlowSet (id=1) - skipped cleanly
        v9.extend_from_slice(&1u16.to_be_bytes());
        v9.extend_from_slice(&8u16.to_be_bytes());
        v9.extend_from_slice(&[0u8; 4]);
        // Template FlowSet (id=0): 11 fields
        let fields = [
            (27u16, 16u16), // IPv6 src
            (28, 16),       // IPv6 dst
            (5, 1),         // TOS
            (6, 1),         // TCP flags
            (10, 2),        // in_if
            (14, 2),        // out_if
            (21, 4),        // LAST_SWITCHED
            (22, 4),        // FIRST_SWITCHED
            (152, 8),       // flowStartMs
            (153, 8),       // flowEndMs
            (999, 2),       // unknown ignored
        ];
        let tmpl_len = (4 + 4 + fields.len() * 4) as u16;
        v9.extend_from_slice(&0u16.to_be_bytes());
        v9.extend_from_slice(&tmpl_len.to_be_bytes());
        v9.extend_from_slice(&260u16.to_be_bytes());
        v9.extend_from_slice(&(fields.len() as u16).to_be_bytes());
        for (ft, fl) in fields {
            v9.extend_from_slice(&ft.to_be_bytes());
            v9.extend_from_slice(&fl.to_be_bytes());
        }
        // Data FlowSet (id=260): 4 + 64 = 68 bytes
        v9.extend_from_slice(&260u16.to_be_bytes());
        v9.extend_from_slice(&68u16.to_be_bytes());
        let mut ip6_a = [0u8; 16];
        ip6_a[15] = 1;
        let mut ip6_b = [0u8; 16];
        ip6_b[15] = 2;
        v9.extend_from_slice(&ip6_a);
        v9.extend_from_slice(&ip6_b);
        v9.push(0x10); // tos
        v9.push(0x02); // flags
        v9.extend_from_slice(&5u16.to_be_bytes()); // in_if
        v9.extend_from_slice(&6u16.to_be_bytes()); // out_if
        v9.extend_from_slice(&99_000u32.to_be_bytes());
        v9.extend_from_slice(&90_000u32.to_be_bytes());
        v9.extend_from_slice(&1_765_000_000_000u64.to_be_bytes());
        v9.extend_from_slice(&1_765_000_005_000u64.to_be_bytes());
        v9.extend_from_slice(&0u16.to_be_bytes());
        let v9_recs = dec.decode(&v9, "10.0.0.9", now)?;
        assert_eq!(v9_recs.len(), 1);
        assert_eq!(v9_recs[0].source_ip_address, "::1");
        assert_eq!(v9_recs[0].destination_ip_address, "::2");
        assert_eq!(v9_recs[0].tos, Some(0x10));
        assert_eq!(v9_recs[0].input_interface_index, Some(5));

        // IPFIX enterprise field (MSB set -> +4 bytes enterprise number)
        let mut ipfix_body = Vec::new();
        ipfix_body.extend_from_slice(&2u16.to_be_bytes()); // Template set
        ipfix_body.extend_from_slice(&24u16.to_be_bytes()); // 4 + 4 + (4+4+8) = 24
        ipfix_body.extend_from_slice(&310u16.to_be_bytes());
        ipfix_body.extend_from_slice(&3u16.to_be_bytes());
        ipfix_body.extend_from_slice(&8u16.to_be_bytes());
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&12u16.to_be_bytes());
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&(0x8000u16 | 100u16).to_be_bytes()); // enterprise
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&12345u32.to_be_bytes()); // enterprise ID
        ipfix_body.extend_from_slice(&310u16.to_be_bytes());
        ipfix_body.extend_from_slice(&16u16.to_be_bytes());
        ipfix_body.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 1]);
        let mut ipfix_pkt = Vec::new();
        ipfix_pkt.extend_from_slice(&10u16.to_be_bytes());
        ipfix_pkt.extend_from_slice(&((16 + ipfix_body.len()) as u16).to_be_bytes());
        ipfix_pkt.extend_from_slice(&1_765_000_000u32.to_be_bytes());
        ipfix_pkt.extend_from_slice(&1u32.to_be_bytes());
        ipfix_pkt.extend_from_slice(&1u32.to_be_bytes());
        ipfix_pkt.extend_from_slice(&ipfix_body);
        assert_eq!(dec.decode(&ipfix_pkt, "10.0.0.9", now)?.len(), 1);

        // sFlow v5 with IPv6 agent (addr_type=2), Expanded Flow Sample (type=3), and IPv6 UDP Ethernet frame
        let mut eth_v6 = vec![0u8; 14 + 40 + 8];
        eth_v6[12..14].copy_from_slice(&0x86ddu16.to_be_bytes());
        eth_v6[14 + 6] = 17; // UDP
        eth_v6[14 + 23] = 1; // ::1
        eth_v6[14 + 39] = 2; // ::2
        eth_v6[54..56].copy_from_slice(&50000u16.to_be_bytes());
        eth_v6[56..58].copy_from_slice(&53u16.to_be_bytes());
        let mut raw_rec = Vec::new();
        raw_rec.extend_from_slice(&1u32.to_be_bytes());
        raw_rec.extend_from_slice(&200u32.to_be_bytes());
        raw_rec.extend_from_slice(&0u32.to_be_bytes());
        raw_rec.extend_from_slice(&(eth_v6.len() as u32).to_be_bytes());
        raw_rec.extend_from_slice(&eth_v6);
        let mut exp_body = vec![0u8; 44];
        exp_body[12..16].copy_from_slice(&10u32.to_be_bytes()); // rate
        exp_body[40..44].copy_from_slice(&1u32.to_be_bytes()); // rec_count=1
        exp_body.extend_from_slice(&1u32.to_be_bytes()); // fmt=1
        exp_body.extend_from_slice(&(raw_rec.len() as u32).to_be_bytes());
        exp_body.extend_from_slice(&raw_rec);
        let mut sf6 = Vec::new();
        sf6.extend_from_slice(&5u32.to_be_bytes());
        sf6.extend_from_slice(&2u32.to_be_bytes()); // IPv6 agent
        sf6.extend_from_slice(&[0u8; 16]);
        sf6.extend_from_slice(&0u32.to_be_bytes());
        sf6.extend_from_slice(&1u32.to_be_bytes());
        sf6.extend_from_slice(&100u32.to_be_bytes());
        sf6.extend_from_slice(&2u32.to_be_bytes()); // 2 samples: counter sample (skipped) + expanded flow sample
        sf6.extend_from_slice(&2u32.to_be_bytes()); // counter sample
        sf6.extend_from_slice(&4u32.to_be_bytes());
        sf6.extend_from_slice(&[0u8; 4]);
        sf6.extend_from_slice(&3u32.to_be_bytes()); // expanded flow sample
        sf6.extend_from_slice(&(exp_body.len() as u32).to_be_bytes());
        sf6.extend_from_slice(&exp_body);
        let sf6_recs = dec.decode(&sf6, "::1", now)?;
        assert_eq!(sf6_recs.len(), 1);
        assert_eq!(sf6_recs[0].destination_port, 53);

        // Bad sFlow agent address type & parse_ethernet_ip_header edge cases
        let mut bad_sf = vec![0u8; 32];
        bad_sf[0..4].copy_from_slice(&5u32.to_be_bytes());
        bad_sf[4..8].copy_from_slice(&99u32.to_be_bytes());
        assert!(dec.decode(&bad_sf, "10.0.0.1", now).is_err());
        assert!(parse_ethernet_ip_header(&[0u8; 4]).is_none());
        assert!(parse_ethernet_ip_header(&[0u8; 20]).is_none()); // ethertype 0x0000
        assert_eq!(parse_l4_ports(1, &[0, 0]), (0, 0, None));

        // fold_ephemeral_ports all branches + FlowAggregator capacity eviction
        assert_eq!(fold_ephemeral_ports(1, 50000, 80), (0, 0));
        assert_eq!(fold_ephemeral_ports(6, 443, 55000), (443, 0));
        assert_eq!(fold_ephemeral_ports(6, 80, 443), (80, 443));

        let mut small_agg = FlowAggregator::new(1);
        small_agg.add(v9_recs[0].clone());
        small_agg.add(sf6_recs[0].clone()); // triggers eviction of oldest
        assert_eq!(small_agg.len(), 1);
        Ok(())
    }

    fn flowset(id: u16, body: &[u8]) -> Vec<u8> {
        let mut set = id.to_be_bytes().to_vec();
        set.extend_from_slice(
            &u16::try_from(body.len() + 4)
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        set.extend_from_slice(body);
        set
    }

    fn template(id: u16, fields: &[(u16, u16)]) -> Vec<u8> {
        let mut body = id.to_be_bytes().to_vec();
        body.extend_from_slice(
            &u16::try_from(fields.len())
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        for (field_type, len) in fields {
            body.extend_from_slice(&field_type.to_be_bytes());
            body.extend_from_slice(&len.to_be_bytes());
        }
        body
    }

    fn v9_packet(sets: &[u8]) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&9u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes()); // count
        pkt.extend_from_slice(&50_000u32.to_be_bytes()); // sys uptime
        pkt.extend_from_slice(&1_765_000_000u32.to_be_bytes()); // unix secs
        pkt.extend_from_slice(&1u32.to_be_bytes()); // sequence
        pkt.extend_from_slice(&7u32.to_be_bytes()); // source id
        pkt.extend_from_slice(sets);
        pkt
    }

    fn ipfix_packet(export_secs: u32, sets: &[u8]) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&10u16.to_be_bytes());
        pkt.extend_from_slice(
            &u16::try_from(16 + sets.len())
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        pkt.extend_from_slice(&export_secs.to_be_bytes());
        pkt.extend_from_slice(&1u32.to_be_bytes()); // sequence
        pkt.extend_from_slice(&99u32.to_be_bytes()); // observation domain
        pkt.extend_from_slice(sets);
        pkt
    }

    const IPV4_PAIR: [u8; 8] = [10, 0, 0, 1, 10, 0, 0, 2];

    #[test]
    fn netflow_v9_skips_unusable_templates_and_unknown_flowsets(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        // A template that claims 10 fields but carries one is dropped.
        let mut overclaimed = template(256, &[(8, 4)]);
        overclaimed[2..4].copy_from_slice(&10u16.to_be_bytes());
        let sets = [
            flowset(0, &overclaimed),
            // Zero-length fields make a template with no record length: dropped.
            flowset(0, &template(257, &[(8, 0), (12, 0)])),
            // A usable template whose records carry no IP addresses.
            flowset(0, &template(258, &[(1, 4)])),
            flowset(256, &IPV4_PAIR),
            flowset(257, &IPV4_PAIR),
            flowset(258, &500u32.to_be_bytes()),
            flowset(300, &IPV4_PAIR),
        ]
        .concat();
        let records = dec.decode(&v9_packet(&sets), "10.0.0.1", Utc::now())?;
        assert!(records.is_empty());
        let stored: Vec<u16> = dec.v9_templates.keys().map(|k| k.2).collect();
        assert_eq!(stored, vec![258]);
        Ok(())
    }

    #[test]
    fn netflow_v9_keeps_records_decoded_before_a_truncated_flowset(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        let valid = [
            flowset(0, &template(260, &[(8, 4), (12, 4)])),
            flowset(260, &IPV4_PAIR),
        ]
        .concat();
        // A flowset header claiming fewer than 4 bytes stops decoding...
        let mut too_short = v9_packet(&valid);
        too_short.extend_from_slice(&[1, 4, 0, 2]);
        assert_eq!(dec.decode(&too_short, "10.0.0.1", Utc::now())?.len(), 1);
        // ...as does one claiming more bytes than the datagram holds.
        let mut overrun = v9_packet(&valid);
        overrun.extend_from_slice(&[1, 4, 0, 200]);
        let records = dec.decode(&overrun, "10.0.0.1", Utc::now())?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].destination_ip_address, "10.0.0.2");
        Ok(())
    }

    #[test]
    fn ipfix_drops_truncated_templates_and_ignores_options_and_unknown_sets(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        // Claims two fields, carries one.
        let mut cut_field_list = template(400, &[(8, 4)]);
        cut_field_list[2..4].copy_from_slice(&2u16.to_be_bytes());
        // Enterprise field whose 4-byte enterprise number is missing.
        let cut_enterprise = template(401, &[(0x8000 | 5, 4)]);
        let sets = [
            flowset(2, &cut_field_list),
            flowset(2, &cut_enterprise),
            flowset(2, &template(402, &[(1, 4)])),
            flowset(3, &[0u8; 8]),
            flowset(400, &IPV4_PAIR),
            flowset(402, &500u32.to_be_bytes()),
            flowset(500, &IPV4_PAIR),
        ]
        .concat();
        let records = dec.decode(&ipfix_packet(1_765_000_000, &sets), "10.0.0.1", Utc::now())?;
        assert!(records.is_empty());
        let stored: Vec<u16> = dec.ipfix_templates.keys().map(|k| k.2).collect();
        assert_eq!(stored, vec![402]);
        Ok(())
    }

    #[test]
    fn ipfix_without_export_time_stamps_flows_at_receipt_and_ignores_uptime_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        let now = Utc::now();
        let mut record = IPV4_PAIR.to_vec();
        record.extend_from_slice(&1_000u32.to_be_bytes()); // LAST_SWITCHED
        record.extend_from_slice(&2_000u32.to_be_bytes()); // FIRST_SWITCHED
        let mut sets = [
            flowset(2, &template(410, &[(8, 4), (12, 4), (21, 4), (22, 4)])),
            flowset(410, &record),
        ]
        .concat();
        // A trailing set header claiming fewer than 4 bytes ends the message.
        sets.extend_from_slice(&[0, 2, 0, 2]);
        let records = dec.decode(&ipfix_packet(0, &sets), "10.0.0.1", now)?;
        assert_eq!(records.len(), 1);
        // IPFIX has no sysUptime, so uptime-relative fields cannot move the times.
        assert_eq!(
            records[0].flow_start_at.timestamp_millis(),
            now.timestamp_millis()
        );
        assert_eq!(
            records[0].flow_end_at.timestamp_millis(),
            now.timestamp_millis()
        );
        Ok(())
    }

    #[test]
    fn netflow_v5_decodes_only_the_records_actually_present(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut pkt = build_netflow_v5_sample(50001, 500);
        pkt[2..4].copy_from_slice(&3u16.to_be_bytes()); // header claims 3 records
        let records = FlowDatagramDecoder::new().decode(&pkt, "10.0.0.1", Utc::now())?;
        assert_eq!(records.len(), 1);
        Ok(())
    }

    fn sflow_datagram(claimed_samples: u32, samples: &[u8]) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&5u32.to_be_bytes());
        pkt.extend_from_slice(&1u32.to_be_bytes()); // IPv4 agent
        pkt.extend_from_slice(&[10, 0, 0, 1]);
        pkt.extend_from_slice(&0u32.to_be_bytes()); // sub agent
        pkt.extend_from_slice(&1u32.to_be_bytes()); // sequence
        pkt.extend_from_slice(&10_000u32.to_be_bytes()); // uptime
        pkt.extend_from_slice(&claimed_samples.to_be_bytes());
        pkt.extend_from_slice(samples);
        pkt
    }

    fn sflow_sample(sample_type: u32, body: &[u8]) -> Vec<u8> {
        let mut sample = sample_type.to_be_bytes().to_vec();
        sample.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_be_bytes());
        sample.extend_from_slice(body);
        sample
    }

    /// Flow sample (format 1) body with sampling rate 1 and the given flow records.
    fn flow_sample_body(claimed_records: u32, records: &[u8]) -> Vec<u8> {
        let mut body = vec![0u8; 32];
        body[8..12].copy_from_slice(&1u32.to_be_bytes());
        body[28..32].copy_from_slice(&claimed_records.to_be_bytes());
        body.extend_from_slice(records);
        body
    }

    fn raw_header_record(header_protocol: u32, frame: &[u8]) -> Vec<u8> {
        let mut data = header_protocol.to_be_bytes().to_vec();
        data.extend_from_slice(&64u32.to_be_bytes()); // frame length
        data.extend_from_slice(&0u32.to_be_bytes()); // stripped
        data.extend_from_slice(&u32::try_from(frame.len()).unwrap_or(u32::MAX).to_be_bytes());
        data.extend_from_slice(frame);
        sflow_sample(1, &data) // flow record: format 1 + length + data
    }

    fn ipv4_udp_frame() -> Vec<u8> {
        let mut frame = vec![0u8; 14 + 20 + 8];
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        frame[14 + 9] = 17;
        frame[26..30].copy_from_slice(&[10, 9, 0, 1]);
        frame[30..34].copy_from_slice(&[10, 9, 0, 2]);
        frame[34..36].copy_from_slice(&5353u16.to_be_bytes());
        frame[36..38].copy_from_slice(&53u16.to_be_bytes());
        frame
    }

    #[test]
    fn sflow_skips_records_it_cannot_use_and_keeps_the_valid_one(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut arp_frame = vec![0u8; 42];
        arp_frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
        let records = [
            sflow_sample(1001, &[0u8; 8]), // extended switch data: not a raw header
            raw_header_record(11, &ipv4_udp_frame()), // header protocol is IPv4, not Ethernet
            raw_header_record(1, &arp_frame), // Ethernet, but not IP
            raw_header_record(1, &ipv4_udp_frame()),
        ]
        .concat();
        let samples = [
            sflow_sample(1, &flow_sample_body(4, &records)),
            sflow_sample(1, &[0u8; 16]), // shorter than a flow sample header
        ]
        .concat();
        let decoded = FlowDatagramDecoder::new().decode(
            &sflow_datagram(2, &samples),
            "10.0.0.1",
            Utc::now(),
        )?;
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].source_ip_address, "10.9.0.1");
        assert_eq!(decoded[0].destination_port, 53);
        Ok(())
    }

    #[test]
    fn sflow_stops_at_overclaimed_or_overrunning_samples_and_records(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::new();
        let now = Utc::now();
        let good = raw_header_record(1, &ipv4_udp_frame());

        // Two samples claimed, one present.
        let one_sample = sflow_sample(1, &flow_sample_body(1, &good));
        assert_eq!(
            dec.decode(&sflow_datagram(2, &one_sample), "10.0.0.1", now)?
                .len(),
            1
        );

        // A sample whose declared length runs past the datagram.
        let mut overrun_sample = one_sample.clone();
        overrun_sample.extend_from_slice(&1u32.to_be_bytes());
        overrun_sample.extend_from_slice(&1_000u32.to_be_bytes());
        assert_eq!(
            dec.decode(&sflow_datagram(2, &overrun_sample), "10.0.0.1", now)?
                .len(),
            1
        );

        // Two records claimed, one present.
        let short_records = sflow_sample(1, &flow_sample_body(2, &good));
        assert_eq!(
            dec.decode(&sflow_datagram(1, &short_records), "10.0.0.1", now)?
                .len(),
            1
        );

        // A record whose declared length runs past its sample.
        let mut overrun_record = good.clone();
        overrun_record.extend_from_slice(&1u32.to_be_bytes());
        overrun_record.extend_from_slice(&500u32.to_be_bytes());
        let sample = sflow_sample(1, &flow_sample_body(2, &overrun_record));
        assert_eq!(
            dec.decode(&sflow_datagram(1, &sample), "10.0.0.1", now)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn sflow_rejects_a_truncated_ipv6_agent_header() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&5u32.to_be_bytes());
        pkt.extend_from_slice(&2u32.to_be_bytes()); // IPv6 agent: needs 40 header bytes
        pkt.extend_from_slice(&[0u8; 24]);
        let err = FlowDatagramDecoder::new().decode(&pkt, "10.0.0.1", Utc::now());
        assert_eq!(err, Err("sFlow v5 header truncated".to_string()));
    }

    #[test]
    fn ethernet_parser_rejects_ipv4_headers_with_an_impossible_ihl() {
        let mut frame = ipv4_udp_frame();
        frame[14] = 0x44; // IHL of 16 bytes, below the IPv4 minimum
        assert!(parse_ethernet_ip_header(&frame).is_none());
        frame[14] = 0x4f; // IHL of 60 bytes, longer than the packet
        frame.truncate(14 + 24);
        assert!(parse_ethernet_ip_header(&frame).is_none());
    }

    fn flow_record(
        source_ip: &str,
        start_ms: i64,
        end_ms: i64,
        tcp_flags: Option<u8>,
    ) -> NetworkFlowRecord {
        NetworkFlowRecord {
            exporter_ip_address: "10.0.0.1".to_string(),
            source_ip_address: source_ip.to_string(),
            destination_ip_address: "10.0.0.2".to_string(),
            source_port: 443,
            destination_port: 8443,
            protocol_number: 6,
            octets: 100,
            packets: 1,
            flow_start_at: DateTime::<Utc>::from_timestamp_millis(start_ms).unwrap_or_default(),
            flow_end_at: DateTime::<Utc>::from_timestamp_millis(end_ms).unwrap_or_default(),
            input_interface_index: None,
            output_interface_index: None,
            tcp_flags,
            tos: None,
            flow_format: Some(NetworkFlowFormat::Ipfix),
            sampling_rate: Some(1),
            flow_count: Some(1),
        }
    }

    #[test]
    fn aggregator_widens_the_time_window_and_keeps_flags_when_merging() {
        let mut agg = FlowAggregator::new(10);
        agg.add(flow_record("10.0.0.5", 2_000, 3_000, Some(0x02)));
        agg.add(flow_record("10.0.0.5", 1_000, 4_000, None));
        let merged = agg.drain(10);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].flow_start_at.timestamp_millis(), 1_000);
        assert_eq!(merged[0].flow_end_at.timestamp_millis(), 4_000);
        assert_eq!(merged[0].tcp_flags, Some(0x02));
        assert_eq!(merged[0].octets, 200);
        assert_eq!(merged[0].flow_count, Some(2));
    }

    #[test]
    fn aggregator_evicts_when_full_and_drains_at_most_the_limit() {
        let mut full = FlowAggregator::new(1);
        full.add(flow_record("10.0.0.5", 1_000, 2_000, None));
        full.add(flow_record("10.0.0.6", 1_000, 2_000, None));
        let kept = full.drain(10);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].source_ip_address, "10.0.0.6");

        let mut agg = FlowAggregator::new(10);
        for ip in ["10.0.0.5", "10.0.0.6", "10.0.0.7"] {
            agg.add(flow_record(ip, 1_000, 2_000, None));
        }
        assert_eq!(agg.drain(2).len(), 2);
        assert_eq!(agg.len(), 1);
        assert!(agg.drain(0).is_empty());
    }

    /// `build_netflow_v9_template_and_data`, cut in two: its template alone, and its data alone.
    fn v9_template_then_data() -> (Vec<u8>, Vec<u8>) {
        let whole = build_netflow_v9_template_and_data();
        let template_only = whole[..56].to_vec();
        let mut data_only = whole[..20].to_vec();
        data_only.extend_from_slice(&whole[56..]);
        (template_only, data_only)
    }

    #[test]
    fn a_datagram_spends_the_probe_s_limit_only_once_it_is_read_and_holds_flows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // One a minute, for the probe: every port's collector is a clone of one.
        let receiver = NetFlowReceiver::new(probe_client("http://127.0.0.1:9")?, 1, nameless());
        let other_port = receiver.clone();
        let router: SocketAddr = "10.0.0.1:2055".parse()?;
        let switch: SocketAddr = "10.0.0.2:4739".parse()?;

        // Not flow export, and a template alone: read, but no slot spent.
        assert_eq!(receiver.ingest_datagram(&[0, 99, 0, 1], router), 0);
        let (template_only, data_only) = v9_template_then_data();
        assert_eq!(receiver.ingest_datagram(&template_only[..20], switch), 0);
        assert_eq!(receiver.limiter.dropped_total(), 0);

        // One sender may take the whole limit, where it had half of it.
        assert_eq!(
            receiver.ingest_datagram(&build_netflow_v5_sample(50001, 10), router),
            1
        );
        assert_eq!(receiver.buffered_count(), 1);

        // Past the limit, on another port, a template is still learned...
        assert_eq!(other_port.ingest_datagram(&template_only, switch), 0);
        assert_eq!(receiver.limiter.dropped_total(), 0);
        // ...so the data after it is read, and only then dropped.
        assert_eq!(other_port.ingest_datagram(&data_only, switch), 0);
        assert_eq!(receiver.limiter.dropped_total(), 1);
        assert_eq!(receiver.buffered_count(), 1);
        Ok(())
    }

    #[test]
    fn what_the_collector_could_not_read_is_said_once_a_minute(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = crate::test_support::capture_logs();
        let receiver = NetFlowReceiver::new(probe_client("http://127.0.0.1:9")?, 100, nameless());
        let old_router: SocketAddr = "10.0.0.8:2055".parse()?;
        let broken: SocketAddr = "10.0.0.9:2055".parse()?;
        let waiting: SocketAddr = "10.0.0.10:2055".parse()?;
        let mut netflow_v8 = vec![0u8; 24];
        netflow_v8[1] = 8;
        receiver.ingest_datagram(&netflow_v8, old_router);
        receiver.ingest_datagram(&netflow_v8, old_router);
        let mut sflow_v4 = vec![0u8; 28];
        sflow_v4[3] = 4;
        receiver.ingest_datagram(&sflow_v4, old_router);
        // A NetFlow v9 header cut short.
        receiver.ingest_datagram(&[0, 9, 0, 1, 0, 0], broken);
        let (_, data_only) = v9_template_then_data();
        receiver.ingest_datagram(&data_only, waiting);

        receiver.report_problems();
        assert_eq!(
            logs.count(
                "Flow collector: 10.0.0.8 sends sFlow v4 (3 datagram(s)), which is not supported. Configure it to export NetFlow v9, IPFIX or sFlow v5."
            ),
            1
        );
        assert_eq!(
            logs.count(
                "Flow collector: 1 datagram(s) from 10.0.0.9 could not be read (cut short or not flow export)."
            ),
            1
        );
        assert_eq!(
            logs.count(
                "Flow collector: 10.0.0.10 sends NetFlow v9 data, but not yet the templates to read it."
            ),
            1
        );

        // Within the minute: nothing more, though there is more to say.
        receiver.ingest_datagram(&netflow_v8, old_router);
        receiver.report_problems();
        assert_eq!(logs.count("Flow collector: 10.0.0.8 sends"), 1);
        Ok(())
    }

    #[test]
    fn an_exporter_heard_from_lately_is_kept_over_one_heard_from_long_ago() {
        let mut exporters = Exporters::default();
        let start = Instant::now();
        for index in 0..MAX_TRACKED_EXPORTERS {
            exporters.of(&format!("10.1.{}.{}", index / 250, index % 250), start);
        }
        // The first one again, then a new one: the one heard from least lately goes.
        exporters.of("10.1.0.0", start + Duration::from_secs(1));
        exporters.of("10.9.9.9", start + Duration::from_secs(2));
        assert_eq!(exporters.by_address.len(), MAX_TRACKED_EXPORTERS);
        assert!(exporters.by_address.contains_key("10.1.0.0"));
        assert!(exporters.by_address.contains_key("10.9.9.9"));
    }

    #[tokio::test]
    async fn a_batch_answered_503_is_sent_again_and_stored(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let answers = Arc::new(Mutex::new(VecDeque::from([
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::SERVICE_UNAVAILABLE,
        ])));
        let tries = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = axum::Router::new().route(
            FLOW_ROUTE,
            axum::routing::post({
                let answers = Arc::clone(&answers);
                let tries = Arc::clone(&tries);
                move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                    let answers = Arc::clone(&answers);
                    let tries = Arc::clone(&tries);
                    async move {
                        tries.lock().push(decode_json_body(&headers, &body));
                        answers.lock().pop_front().unwrap_or(StatusCode::OK)
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let receiver =
            NetFlowReceiver::new(probe_client(&format!("http://{addr}"))?, 100, nameless());
        receiver
            .aggregator
            .lock()
            .add(flow_record("10.0.0.5", 1_000, 2_000, None));

        let started = std::time::Instant::now();
        assert_eq!(receiver.flush().await?, 1);
        // Two waits: of 1 to 2 seconds, then of 2 to 4.
        assert!(started.elapsed() >= Duration::from_secs(3));
        let tries = tries.lock().clone();
        assert_eq!(tries.len(), 3);
        // Every try carries the same batch.
        assert!(tries
            .iter()
            .all(|body| body["flowRecords"] == tries[0]["flowRecords"]));
        Ok(())
    }

    #[tokio::test]
    async fn a_lost_batch_is_logged_and_the_next_one_still_goes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = crate::test_support::capture_logs();
        // Not 400 or 415, which the client reads as gzip refused, and sends again plain.
        let answers = Arc::new(Mutex::new(VecDeque::from([
            StatusCode::UNPROCESSABLE_ENTITY,
        ])));
        let taken = Arc::new(Mutex::new(0usize));
        let app = axum::Router::new().route(
            FLOW_ROUTE,
            axum::routing::post({
                let answers = Arc::clone(&answers);
                let taken = Arc::clone(&taken);
                move || {
                    let answers = Arc::clone(&answers);
                    let taken = Arc::clone(&taken);
                    async move {
                        let answer = answers.lock().pop_front().unwrap_or(StatusCode::OK);
                        if answer == StatusCode::OK {
                            *taken.lock() += 1;
                        }
                        answer
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let receiver = NetFlowReceiver::new(
            probe_client(&format!("http://{addr}"))?,
            100_000,
            nameless(),
        );
        // Two batches' worth.
        {
            let mut aggregator = receiver.aggregator.lock();
            for index in 0..(FLOW_FLUSH_BATCH_SIZE + 1) {
                aggregator.add(flow_record(
                    &format!("10.2.{}.{}", index / 250, index % 250),
                    1_000,
                    2_000,
                    None,
                ));
            }
        }
        let err = receiver.flush().await.err().ok_or("a batch was lost")?;
        assert!(err.contains("HTTP 422"), "{err}");
        // A 422 is not sent again; the other batch went on its own.
        assert_eq!(*taken.lock(), 1);
        assert_eq!(receiver.buffered_count(), 0);
        assert_eq!(
            logs.count(&format!(
                "Flow collector failed to forward a batch of {FLOW_FLUSH_BATCH_SIZE} flow record(s): OneUptime answered HTTP 422."
            )),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn flush_reports_a_rejected_upload() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) =
            spawn_ingest_collector(FLOW_ROUTE, "flowRecords", StatusCode::BAD_REQUEST).await?;
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 100, nameless());
        receiver
            .aggregator
            .lock()
            .add(flow_record("10.0.0.5", 1_000, 2_000, None));
        let err = receiver.flush().await.err().ok_or("flush should fail")?;
        assert!(err.contains("400"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn a_full_batch_is_flushed_as_soon_as_it_is_buffered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(FLOW_ROUTE, "flowRecords", StatusCode::OK).await?;
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 100, nameless());
        for i in 0..FLOW_FLUSH_BATCH_SIZE - 1 {
            let ip = format!("10.1.{}.{}", i / 256, i % 256);
            receiver
                .aggregator
                .lock()
                .add(flow_record(&ip, 1_000, 2_000, None));
        }
        let peer: SocketAddr = "10.0.0.1:2055".parse()?;
        // A failed receive is skipped without touching the buffer.
        receiver
            .on_recv(Err(std::io::Error::other("recv failed")), &[])
            .await;
        assert_eq!(receiver.buffered_count(), FLOW_FLUSH_BATCH_SIZE - 1);
        assert!(received.lock().is_empty());

        let datagram = build_netflow_v5_sample(50001, 10);
        receiver
            .on_recv(Ok((datagram.len(), peer)), &datagram)
            .await;
        assert_eq!(receiver.buffered_count(), 0);
        assert_eq!(received.lock().len(), FLOW_FLUSH_BATCH_SIZE);
        Ok(())
    }

    #[tokio::test]
    async fn flows_from_an_ipv6_exporter_are_heard_beside_ipv4_ones(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(port) = crate::test_support::port_free_on_both_loopbacks() else {
            eprintln!("skipped: this host has no IPv6 loopback");
            return Ok(());
        };
        let (base_url, received) =
            spawn_ingest_collector(FLOW_ROUTE, "flowRecords", StatusCode::OK).await?;
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 100, nameless());
        let sockets = bind_flow_port("0.0.0.0", port).await?;
        assert_eq!(sockets.len(), 2);
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_on_sockets(sockets, Duration::from_millis(40), sig)
                .await;
        });

        let datagram = build_netflow_v5_sample(50001, 10);
        UdpSocket::bind("127.0.0.1:0")
            .await?
            .send_to(&datagram, ("127.0.0.1", port))
            .await?;
        UdpSocket::bind("[::1]:0")
            .await?
            .send_to(&datagram, ("::1", port))
            .await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let mut exporters: Vec<String> = received
            .lock()
            .iter()
            .map(|record| {
                record["exporterIpAddress"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        exporters.sort();
        assert_eq!(exporters, vec!["127.0.0.1".to_string(), "::1".to_string()]);
        Ok(())
    }

    fn build_v9_template_packet(source_id: u32, template_id: u16, field_count: u16) -> Vec<u8> {
        let mut flowset = Vec::new();
        flowset.extend_from_slice(&0u16.to_be_bytes()); // flowset_id = 0 (template)
        let flowset_len = (4usize + 4 + usize::from(field_count) * 4) as u16;
        flowset.extend_from_slice(&flowset_len.to_be_bytes());
        flowset.extend_from_slice(&template_id.to_be_bytes());
        flowset.extend_from_slice(&field_count.to_be_bytes());
        for _ in 0..field_count {
            flowset.extend_from_slice(&8u16.to_be_bytes()); // IPV4_SRC_ADDR
            flowset.extend_from_slice(&4u16.to_be_bytes());
        }

        let mut pkt = Vec::with_capacity(20 + flowset.len());
        pkt.extend_from_slice(&9u16.to_be_bytes()); // version 9
        pkt.extend_from_slice(&1u16.to_be_bytes()); // count
        pkt.extend_from_slice(&1_000u32.to_be_bytes()); // sys_uptime
        pkt.extend_from_slice(&1_700_000_000u32.to_be_bytes()); // unix_secs
        pkt.extend_from_slice(&1u32.to_be_bytes()); // sequence
        pkt.extend_from_slice(&source_id.to_be_bytes());
        pkt.extend_from_slice(&flowset);
        pkt
    }

    fn build_ipfix_template_packet(
        obs_domain_id: u32,
        template_id: u16,
        field_count: u16,
    ) -> Vec<u8> {
        let mut set = Vec::new();
        set.extend_from_slice(&2u16.to_be_bytes()); // set_id = 2 (template)
        let set_len = (4usize + 4 + usize::from(field_count) * 4) as u16;
        set.extend_from_slice(&set_len.to_be_bytes());
        set.extend_from_slice(&template_id.to_be_bytes());
        set.extend_from_slice(&field_count.to_be_bytes());
        for _ in 0..field_count {
            set.extend_from_slice(&8u16.to_be_bytes());
            set.extend_from_slice(&4u16.to_be_bytes());
        }

        let total_len = (16 + set.len()) as u16;
        let mut pkt = Vec::with_capacity(usize::from(total_len));
        pkt.extend_from_slice(&10u16.to_be_bytes()); // version 10 (IPFIX)
        pkt.extend_from_slice(&total_len.to_be_bytes());
        pkt.extend_from_slice(&1_700_000_000u32.to_be_bytes());
        pkt.extend_from_slice(&1u32.to_be_bytes());
        pkt.extend_from_slice(&obs_domain_id.to_be_bytes());
        pkt.extend_from_slice(&set);
        pkt
    }

    #[test]
    fn template_caches_bound_per_exporter_and_global_flooding_and_expire_by_ttl(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut decoder = FlowDatagramDecoder::new();
        let now = Utc::now();

        // Single exporter flooding 500 distinct v9 templates is capped at MAX_TEMPLATES_PER_EXPORTER.
        for i in 0..500u16 {
            let pkt = build_v9_template_packet(1, 256 + i, 2);
            let recs = decoder
                .decode(&pkt, "198.51.100.1", now)
                .map_err(std::io::Error::other)?;
            assert!(recs.is_empty());
        }
        assert_eq!(
            decoder.v9_templates.exporter_len("198.51.100.1"),
            MAX_TEMPLATES_PER_EXPORTER
        );
        assert_eq!(decoder.v9_templates.len(), MAX_TEMPLATES_PER_EXPORTER);

        // 100 exporters x 100 templates = 10,000 templates is capped globally at MAX_CACHED_TEMPLATES.
        for exp in 0..100u32 {
            let ip = format!("198.51.{}.{}", exp / 256, exp % 256);
            for tmpl in 0..100u16 {
                let v9 = build_v9_template_packet(exp, 256 + tmpl, 2);
                decoder
                    .decode(&v9, &ip, now)
                    .map_err(std::io::Error::other)?;
                let ipfix = build_ipfix_template_packet(exp, 256 + tmpl, 2);
                decoder
                    .decode(&ipfix, &ip, now)
                    .map_err(std::io::Error::other)?;
            }
        }
        assert_eq!(decoder.v9_templates.len(), MAX_CACHED_TEMPLATES);
        assert_eq!(decoder.ipfix_templates.len(), MAX_CACHED_TEMPLATES);

        // Templates with > MAX_TEMPLATE_FIELDS fields are rejected even when well-formed.
        let mut big_decoder = FlowDatagramDecoder::new();
        let too_many_fields = (MAX_TEMPLATE_FIELDS + 1) as u16;
        let big_v9 = build_v9_template_packet(1, 300, too_many_fields);
        big_decoder
            .decode(&big_v9, "198.51.100.9", now)
            .map_err(std::io::Error::other)?;
        assert_eq!(big_decoder.v9_templates.len(), 0);
        let big_ipfix = build_ipfix_template_packet(1, 300, too_many_fields);
        big_decoder
            .decode(&big_ipfix, "198.51.100.9", now)
            .map_err(std::io::Error::other)?;
        assert_eq!(big_decoder.ipfix_templates.len(), 0);

        // TTL expiration removes stale templates on lookup and eviction.
        let mut cache = TemplateCache::default();
        let t0 = Instant::now();
        let key = ("198.51.100.2".to_string(), 1, 256);
        let field = vec![TemplateField {
            field_type: 8,
            length: 4,
            is_enterprise: false,
        }];
        cache.insert_at(key.clone(), field, 4, t0);
        // Active lookup at exactly TEMPLATE_TTL succeeds and refreshes last_seen.
        let t_refresh = t0 + TEMPLATE_TTL;
        assert!(cache.get_mut_at(&key, t_refresh).is_some());
        assert!(cache
            .get_mut_at(&key, t_refresh + Duration::from_secs(1))
            .is_some());
        // Idle past TEMPLATE_TTL expires the template and decrements exporter_counts.
        assert!(cache
            .get_mut_at(&key, t_refresh + Duration::from_secs(2) + TEMPLATE_TTL)
            .is_none());
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.exporter_len("198.51.100.2"), 0);
        Ok(())
    }

    #[test]
    fn truncated_v5_and_ipfix_packets_with_u16_max_counts_do_not_overallocate(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut decoder = FlowDatagramDecoder::new();
        let now = Utc::now();

        // 24-byte NetFlow v5 header claiming count = 65535 records.
        let mut v5 = vec![0u8; 24];
        v5[0..2].copy_from_slice(&5u16.to_be_bytes());
        v5[2..4].copy_from_slice(&u16::MAX.to_be_bytes());
        let recs = decoder
            .decode(&v5, "198.51.100.10", now)
            .map_err(std::io::Error::other)?;
        assert!(recs.is_empty());

        // 24-byte IPFIX packet with Template Set header claiming field_count = 65535.
        let mut ipfix = Vec::with_capacity(24);
        ipfix.extend_from_slice(&10u16.to_be_bytes()); // version 10
        ipfix.extend_from_slice(&24u16.to_be_bytes()); // msg_len = 24
        ipfix.extend_from_slice(&1_700_000_000u32.to_be_bytes());
        ipfix.extend_from_slice(&1u32.to_be_bytes());
        ipfix.extend_from_slice(&1u32.to_be_bytes()); // obs_domain_id
        ipfix.extend_from_slice(&2u16.to_be_bytes()); // set_id = 2 (Template Set)
        ipfix.extend_from_slice(&8u16.to_be_bytes()); // set_len = 8 (4-byte set hdr + 4-byte tmpl hdr)
        ipfix.extend_from_slice(&256u16.to_be_bytes()); // template_id
        ipfix.extend_from_slice(&u16::MAX.to_be_bytes()); // field_count = 65535
        let recs = decoder
            .decode(&ipfix, "198.51.100.10", now)
            .map_err(std::io::Error::other)?;
        assert!(recs.is_empty());
        assert_eq!(decoder.ipfix_templates.len(), 0);
        Ok(())
    }

    #[test]
    fn sflow_v5_lengths_above_u16_max_do_not_truncate_and_misframe(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut decoder = FlowDatagramDecoder::new();
        let now = Utc::now();

        // Build an sFlow v5 datagram whose first sample declares sample_len = 0x0001_0000 (65536).
        // Previously `as u16` silently truncated this to 0, letting the loop consume trailing bytes
        // as a second sample.
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&5u32.to_be_bytes()); // version 5
        pkt.extend_from_slice(&1u32.to_be_bytes()); // IPv4 agent address
        pkt.extend_from_slice(&[198, 51, 100, 1]);
        pkt.extend_from_slice(&0u32.to_be_bytes()); // sub_agent
        pkt.extend_from_slice(&1u32.to_be_bytes()); // seq
        pkt.extend_from_slice(&1_000u32.to_be_bytes()); // uptime
        pkt.extend_from_slice(&2u32.to_be_bytes()); // num_samples = 2

        // Sample 1: format=1, sample_len = 0x0001_0000 (exceeds packet length, must break)
        pkt.extend_from_slice(&1u32.to_be_bytes());
        pkt.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        // Trailing bytes that would be mis-parsed if sample_len wrapped to 0
        pkt.extend_from_slice(&[0u8; 64]);

        let recs = decoder
            .decode(&pkt, "198.51.100.1", now)
            .map_err(std::io::Error::other)?;
        assert!(recs.is_empty());
        Ok(())
    }
}
