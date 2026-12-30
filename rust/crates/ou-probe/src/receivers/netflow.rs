//! The flow collector (`NetFlowReceiver.ts`): takes NetFlow v5 and v9, IPFIX and sFlow v5 on any
//! of its ports, reads them into flows of one shape, sums those of a conversation that arrive
//! close together, and sends the sums to `POST /probe/network-flow` in batches. What OneUptime does
//! not take now waits ([`super::waiting`]).

mod aggregator;
mod packet_header;
mod ports;
mod sflow;
mod templates;

use crate::client::ProbeApiClient;
use crate::receivers::flow_address_namer::FlowAddressNamer;
use crate::receivers::waiting::{Forwarder, Forwards, Sent, Waiting};
use crate::receivers::{
    forward_with_retries, normalize_source_ip, receive_and_forward, recv_from_any, take_one,
    ForwardFailure, RateLimiter,
};
use crate::wire::{NetworkFlowFormat, NetworkFlowRecord};
use aggregator::FlowAggregator;
use bytes::Buf;
use chrono::{DateTime, Utc};
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use templates::TemplateDecoder;
use tokio::net::UdpSocket;
use tokio::sync::Notify;

/// Maximum aggregated flow records per POST to `/probe/network-flow`.
pub const FLOW_FLUSH_BATCH_SIZE: usize = 1500;
/// Maximum buffered aggregated conversations before shedding oldest.
pub const MAX_BUFFERED_FLOW_RECORDS: usize = 15_000;
/// For how long the flows of a conversation are summed while OneUptime takes none. The Traffic page
/// shows no shorter time, and with one row a minute the flows of a longer time fit in the queue.
const LONGEST_WINDOW: Duration = Duration::from_secs(60);
/// A rate past this is not one that anybody set (`MAX_SAMPLING_RATE`).
const MAX_SAMPLING_RATE: u32 = 16_777_216;

/// A flow as a device tells of it (`DecodedFlowRecord`): its counts are of the packets that were
/// sampled, and its ports are both as they were.
#[derive(Debug)]
struct DecodedFlow {
    source: IpAddr,
    destination: IpAddr,
    source_port: u16,
    destination_port: u16,
    protocol: u8,
    octets: u64,
    packets: u64,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    /// The number of the interface it came in by, 0 when that is not known.
    input_interface: u32,
    output_interface: u32,
    tcp_flags: u8,
    tos: u8,
    /// Of how many packets the device looked at one.
    sampling_rate: u32,
}

impl DecodedFlow {
    /// The flow as the server takes it (`FlowDatagramDecoder.normalize`): counts for the traffic
    /// there was, by the sampling rate, and no port of a client's. None without any traffic.
    fn into_record(self, format: NetworkFlowFormat, exporter: &str) -> Option<NetworkFlowRecord> {
        let is_nobody_s = self.source.is_unspecified() && self.destination.is_unspecified();
        if is_nobody_s || (self.octets == 0 && self.packets == 0) {
            return None;
        }
        let sampling_rate = self.sampling_rate.clamp(1, MAX_SAMPLING_RATE);
        let (source_port, destination_port) =
            ports::fold_client_port(self.protocol, self.source_port, self.destination_port);
        Some(NetworkFlowRecord {
            exporter_ip_address: exporter.to_string(),
            source_ip_address: normalize_source_ip(self.source),
            destination_ip_address: normalize_source_ip(self.destination),
            source_port,
            destination_port,
            protocol_number: self.protocol,
            octets: self.octets.saturating_mul(sampling_rate.into()),
            packets: self.packets.saturating_mul(sampling_rate.into()),
            flow_start_at: self.started_at,
            flow_end_at: self.ended_at,
            input_interface_index: Some(self.input_interface),
            output_interface_index: Some(self.output_interface),
            tcp_flags: Some(self.tcp_flags),
            tos: Some(self.tos),
            flow_format: Some(format),
            sampling_rate: Some(sampling_rate),
            flow_count: Some(1),
        })
    }
}

/// What a datagram told, in any of the formats.
#[derive(Debug, Default)]
struct Decoded {
    flows: Vec<DecodedFlow>,
    /// The address the device goes by, if it says one.
    exporter: Option<IpAddr>,
    /// How many data sets wait for their template.
    waiting_for_template: usize,
    /// Whether it ended before what it announced.
    is_cut_short: bool,
}

/// What the collector takes from a datagram (`FlowDatagramResult`).
#[derive(Debug)]
struct ReadDatagram {
    /// The device it tells of: by the address the device goes by, else by the one it sent from.
    exporter: String,
    format: Option<NetworkFlowFormat>,
    flows: Vec<NetworkFlowRecord>,
    waiting_for_template: usize,
    is_readable: bool,
}

/// Reads the datagrams of every format the collector takes (`FlowDatagramDecoder`), and keeps
/// what some of them say for those after them.
#[derive(Debug, Default)]
struct FlowDatagramDecoder {
    templates: TemplateDecoder,
}

impl FlowDatagramDecoder {
    fn read(&mut self, datagram: &[u8], source: SocketAddr, now: DateTime<Utc>) -> ReadDatagram {
        let from = (source.ip().to_canonical(), source.port());
        let format = format_of(datagram);
        let decoded = match format {
            Some(NetworkFlowFormat::NetFlowV5) => decode_v5(datagram),
            Some(NetworkFlowFormat::NetFlowV9) => self.templates.decode_v9(datagram, from, now),
            Some(NetworkFlowFormat::Ipfix) => self.templates.decode_ipfix(datagram, from, now),
            Some(NetworkFlowFormat::SFlow) => sflow::decode(datagram, now),
            None => None,
        };
        // One that is cut short counts as read when it told of a flow before that.
        let is_readable = decoded
            .as_ref()
            .is_some_and(|decoded| !decoded.is_cut_short || !decoded.flows.is_empty());
        let decoded = decoded.unwrap_or_default();
        let exporter = decoded.exporter.filter(|address| !address.is_unspecified());
        let exporter = normalize_source_ip(exporter.unwrap_or(from.0));
        let flows = decoded.flows.into_iter();
        ReadDatagram {
            flows: flows
                .filter_map(|flow| flow.into_record(format?, &exporter))
                .collect(),
            exporter,
            format,
            waiting_for_template: decoded.waiting_for_template,
            is_readable,
        }
    }
}

/// Reads NetFlow v5 (`NetFlowV5Parser.ts`): a header of 24 bytes, then records of 48, each a flow
/// between IPv4 addresses. None when it is too short for the header.
fn decode_v5(datagram: &[u8]) -> Option<Decoded> {
    let mut rest = datagram;
    rest.try_get_u16().ok()?; // the version
    let count = usize::from(rest.try_get_u16().ok()?);
    let uptime_ms = rest.try_get_u32().ok()?;
    let seconds = i64::from(rest.try_get_u32().ok()?);
    let nanoseconds = i64::from(rest.try_get_u32().ok()?);
    rest.try_get_u32().ok()?; // how many flows were sent before
    rest.try_get_u16().ok()?; // the part of the device

    // The two highest bits say how it picks the packets.
    let sampling_rate = u32::from(rest.try_get_u16().ok()? & 0x3fff);
    let sent_at = DateTime::from_timestamp_millis(seconds * 1000 + nanoseconds / 1_000_000)?;
    // A record names its fields in the order in which they are taken here.
    let read = |mut record: &[u8]| {
        let at = |ms| {
            wall_clock(
                Some(uptime_to_wall_clock(ms, uptime_ms, seconds * 1000)),
                sent_at,
            )
        };
        let source = Ipv4Addr::from(record.try_get_u32().ok()?);
        let destination = Ipv4Addr::from(record.try_get_u32().ok()?);
        record.try_get_u32().ok()?; // the next router
        Some(DecodedFlow {
            source: source.into(),
            destination: destination.into(),
            input_interface: record.try_get_u16().ok()?.into(),
            output_interface: record.try_get_u16().ok()?.into(),
            packets: record.try_get_u32().ok()?.into(),
            octets: record.try_get_u32().ok()?.into(),
            started_at: at(record.try_get_u32().ok()?),
            ended_at: at(record.try_get_u32().ok()?),
            source_port: record.try_get_u16().ok()?,
            destination_port: record.try_get_u16().ok()?,
            // Behind a byte of padding.
            tcp_flags: record.try_get_u16().ok()? as u8,
            protocol: record.try_get_u8().ok()?,
            tos: record.try_get_u8().ok()?,
            sampling_rate,
        })
    };
    Some(Decoded {
        flows: rest
            .as_chunks::<48>()
            .0
            .iter()
            .take(count)
            .filter_map(|record| read(record))
            .collect(),
        ..Decoded::default()
    })
}

/// When a device that was up for `uptime_ms` then said that something was at `at_ms` of its
/// uptime, in milliseconds since 1970 (`uptimeToWallClock`). Its counter begins again every 49.7
/// days, and may run a beat ahead of the one it sends by: the two are never further apart than
/// half of that, before or after.
fn uptime_to_wall_clock(at_ms: u32, uptime_ms: u32, sent_at_ms: i64) -> i64 {
    sent_at_ms + i64::from(at_ms.wrapping_sub(uptime_ms) as i32)
}

/// A time of a flow, from milliseconds since 1970. When there is none, or it is later than its
/// datagram, by a clock that runs ahead, the time is the datagram's.
fn wall_clock(ms: Option<i64>, sent_at: DateTime<Utc>) -> DateTime<Utc> {
    ms.filter(|ms| (0..=sent_at.timestamp_millis()).contains(ms))
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or(sent_at)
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

/// The format a datagram's first bytes say it is, of those the collector reads. The version of
/// sFlow takes 4 bytes, so its first two are zero, which no version of NetFlow is.
fn format_of(datagram: &[u8]) -> Option<NetworkFlowFormat> {
    match datagram.first_chunk::<4>()? {
        [0, 0, 0, 5] => Some(NetworkFlowFormat::SFlow),
        [0, 5, ..] => Some(NetworkFlowFormat::NetFlowV5),
        [0, 9, ..] => Some(NetworkFlowFormat::NetFlowV9),
        [0, 10, ..] => Some(NetworkFlowFormat::Ipfix),
        _ => None,
    }
}

/// A format's name in the collector's report.
fn name_of(format: NetworkFlowFormat) -> &'static str {
    match format {
        NetworkFlowFormat::NetFlowV5 => "NetFlow v5",
        NetworkFlowFormat::NetFlowV9 => "NetFlow v9",
        NetworkFlowFormat::Ipfix => "IPFIX",
        NetworkFlowFormat::SFlow => "sFlow",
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
    format: Option<NetworkFlowFormat>,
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
                        statistics.format.map_or("flow", name_of)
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
    limiter: Arc<RateLimiter>,
    decoder: Arc<Mutex<FlowDatagramDecoder>>,
    /// The conversations heard since the last flush.
    aggregator: Arc<Mutex<FlowAggregator>>,
    /// Those of earlier flushes that OneUptime does not have yet.
    waiting: Arc<Mutex<Waiting<NetworkFlowRecord>>>,
    exporters: Arc<Mutex<Exporters>>,
    namer: Arc<FlowAddressNamer>,
    batch_is_full: Arc<Notify>,
    forwarder: Arc<Forwarder<NetworkFlowRecord>>,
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
            limiter: Arc::new(RateLimiter::per_minute(rate_limit_per_minute)),
            decoder: Arc::new(Mutex::new(FlowDatagramDecoder::default())),
            aggregator: Arc::new(Mutex::new(FlowAggregator::new(MAX_BUFFERED_FLOW_RECORDS))),
            waiting: Arc::new(Mutex::new(Waiting::new(
                MAX_BUFFERED_FLOW_RECORDS,
                size_of_val,
            ))),
            exporters: Arc::new(Mutex::new(Exporters::default())),
            namer,
            batch_is_full: Arc::default(),
            forwarder: Arc::new(Forwarder::new("flow records", false)),
        }
    }

    /// Current number of aggregated conversations that wait for OneUptime.
    #[cfg(test)]
    pub fn buffered_count(&self) -> usize {
        self.aggregator.lock().len() + self.waiting.lock().len() + self.forwarder.kept_count()
    }

    /// Decodes a flow datagram from `peer` and merges its records into the buffer. A datagram
    /// spends a slot of the probe's limit a minute only once it is read and holds flows, so a
    /// device's templates are learned past the limit; returns the flows taken.
    pub fn ingest_datagram(&self, datagram: &[u8], peer: SocketAddr) -> usize {
        let read = self.decoder.lock().read(datagram, peer, Utc::now());
        let exporter = &read.exporter;
        {
            let mut exporters = self.exporters.lock();
            let statistics = exporters.of(exporter, Instant::now());
            statistics.waiting_for_template += read.waiting_for_template as u64;
            statistics.format = read.format.or(statistics.format);
            if let Some(unsupported) = unsupported_format(datagram) {
                statistics.unsupported += 1;
                statistics.unsupported_format = Some(unsupported);
            } else if read.format.is_some() && !read.is_readable {
                statistics.malformed += 1;
            }
        }
        if !read.is_readable {
            tracing::debug!(exporter, "could not read a flow datagram");
        }
        if read.flows.is_empty() {
            return 0;
        }

        let admission = self.limiter.take_for(peer.ip(), || false);
        if let Some(before) = admission.dropped_before {
            tracing::warn!(
                "Flow collector dropped {} datagram(s) in the last minute (limit {} a minute): the Traffic pages are missing that traffic. {} Raise PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE if this probe has the room.",
                before.dropped,
                self.limiter.limit(),
                before.who_took_most()
            );
        }
        if !admission.allowed {
            return 0;
        }

        let count = read.flows.len();
        if let Some(statistics) = self.exporters.lock().by_address.get_mut(exporter) {
            statistics.flows = statistics.flows.saturating_add(count as u64);
        }
        let (shed, waiting) = {
            let mut aggregator = self.aggregator.lock();
            for flow in read.flows {
                aggregator.add(flow);
            }
            (aggregator.take_shed_count(), aggregator.len())
        };
        if waiting >= FLOW_FLUSH_BATCH_SIZE {
            self.batch_is_full.notify_one();
        }
        self.say_drops(shed);
        count
    }

    /// Says once a minute how many conversations were dropped for want of room, the `shed` ones
    /// among them.
    fn say_drops(&self, shed: usize) {
        let drops = {
            let mut waiting = self.waiting.lock();
            waiting.count_dropped(shed);
            waiting.drops_to_say("flow records")
        };
        if let Some(drops) = drops {
            tracing::warn!("Flow collector: {drops}");
        }
    }

    /// Says, once a minute at most, what the collector could not read and from whom.
    pub fn report_problems(&self) {
        let lines = self.exporters.lock().report(Instant::now());
        for (level, line) in lines {
            log_line(level, &line);
        }
    }

    /// Sends OneUptime the conversations heard since the last flush (`POST /probe/network-flow`),
    /// with the names known for their addresses, as [`Forwarder::forward`] does: what it cannot
    /// take now waits on. The busiest addresses without a name are looked up meanwhile, and named
    /// from a later batch on.
    pub async fn flush(&self) -> Result<usize, String> {
        let older_wait = self.waiting.lock().len() + self.forwarder.kept_count() > 0;
        if !older_wait || self.aggregator.lock().age() >= LONGEST_WINDOW {
            self.close_window();
        }
        let forwarded = self.forwarder.forward(self).await;
        self.namer.pump();
        forwarded
    }

    /// Puts what was heard since the last flush in the queue.
    fn close_window(&self) {
        let heard = self.aggregator.lock().drain(usize::MAX);
        {
            let mut waiting = self.waiting.lock();
            heard.into_iter().for_each(|flow| waiting.push(flow));
        }
        self.say_drops(0);
    }

    /// Runs the UDP collector and periodic flush loop until `shutdown` fires.
    #[cfg(test)]
    pub async fn run_on_socket(
        self,
        socket: UdpSocket,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        self.run_on_sockets(vec![socket], flush_interval, shutdown)
            .await;
    }

    /// Runs the collector on `sockets` (a port's IPv4 and IPv6 sockets) until `shutdown` fires,
    /// and beside it a flush every `flush_interval` and a report of what it could not read once a
    /// minute.
    pub async fn run_on_sockets(
        self,
        sockets: Vec<UdpSocket>,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        let receive = async {
            let mut datagram = vec![0u8; 65_535];
            let mut shutdown = pin!(shutdown.wait());
            loop {
                tokio::select! {
                    () = &mut shutdown => return,
                    (_, received) = recv_from_any(&sockets, &mut datagram) => {
                        // A failed receive is skipped.
                        if let Ok((length, peer)) = received {
                            let take = || self.ingest_datagram(&datagram[..length], peer);
                            take_one("A flow packet", peer, take).await;
                        }
                    }
                }
            }
        };
        receive_and_forward(receive, flush_interval, &self.batch_is_full, || async {
            // What goes wrong is logged there.
            let _ = self.flush().await;
            self.report_problems();
            !self.forwarder.is_away()
        })
        .await;
        self.close_window();
        self.forwarder.say_lost_at_the_end(&self);
    }
}

impl Forwards for NetFlowReceiver {
    type Item = NetworkFlowRecord;

    fn next_batch(&self) -> Vec<NetworkFlowRecord> {
        let batch = self.waiting.lock().take(FLOW_FLUSH_BATCH_SIZE);
        self.namer.note(&batch);
        batch
    }

    async fn send(&self, batch: &[NetworkFlowRecord]) -> Result<Sent, ForwardFailure> {
        let names = self.namer.names_for(batch);
        forward_with_retries(|| self.client.send_network_flow_batch(batch, &names)).await?;
        Ok(Sent::Whole)
    }

    fn lost(&self, batch: &[NetworkFlowRecord], failure: &ForwardFailure) -> String {
        let count = batch.len();
        format!("Flow collector failed to forward a batch of {count} flow record(s): {failure}.")
    }

    fn last_taken_at(&self) -> Option<tokio::time::Instant> {
        self.client.last_taken_at()
    }
}

#[cfg(test)]
mod tests {
    use super::packet_header::read_packet_header;
    use super::*;
    use crate::receivers::flow_address_namer::FlowNameSettings;
    use crate::receivers::{bind_udp, ListenAddresses};
    use crate::test_support::{
        decode_json_body, dns_name, dns_question, dns_reply, failing_socket, joined, probe_client,
        serve, spawn_changing_collector, spawn_ingest_collector, wait_until, FakeDns,
    };
    use axum::http::StatusCode;
    use chrono::TimeDelta;
    use ou_runtime::ShutdownController;
    use serde::Deserialize;
    use serde_json::{json, Value};
    use std::collections::VecDeque;

    const FLOW_ROUTE: &str = "/probe-ingest/probe/network-flow";

    impl FlowDatagramDecoder {
        /// The flows of a datagram that `exporter` sent, or an error when it cannot be read.
        fn decode(
            &mut self,
            datagram: &[u8],
            exporter: &str,
            now: DateTime<Utc>,
        ) -> Result<Vec<NetworkFlowRecord>, String> {
            let exporter: IpAddr = exporter.parse().map_err(|_| "not an address")?;
            let read = self.read(datagram, SocketAddr::new(exporter, 2055), now);
            if read.is_readable {
                Ok(read.flows)
            } else {
                Err("the datagram cannot be read".to_string())
            }
        }
    }

    /// A namer that looks nothing up.
    fn nameless() -> Arc<FlowAddressNamer> {
        FlowAddressNamer::new(FlowNameSettings {
            is_enabled: false,
            looks_up_private_addresses: false,
            lookups_per_minute: 0,
            servers: Vec::new(),
        })
    }

    /// What each of these devices sends is read and summed up as by the flow collector of the Node
    /// 18.8.0 probe, whose own classes computed the file. The captures of real exporters are those
    /// of its tests.
    #[test]
    fn every_export_is_read_as_the_node_probe_read_it() -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Deserialize)]
        struct Case {
            name: String,
            datagrams: Vec<Sent>,
            conversations: Vec<NetworkFlowRecord>,
        }
        #[derive(Deserialize)]
        struct Sent {
            after: i64,
            from: SocketAddr,
            hex: String,
            read: Value,
        }
        let sorted = |mut flows: Vec<NetworkFlowRecord>| {
            flows.sort_by_key(|flow| format!("{flow:?}"));
            flows
        };

        let cases = include_str!("../../tests/fixtures/flow_exports.json");
        let cases: Vec<Case> = serde_json::from_str(cases)?;
        let start = DateTime::parse_from_rfc3339("2026-01-01T00:01:40Z")?.to_utc();
        let mut differences = Vec::new();
        for case in cases {
            let mut decoder = FlowDatagramDecoder::default();
            let mut aggregator = FlowAggregator::new(MAX_BUFFERED_FLOW_RECORDS);
            for (number, sent) in case.datagrams.into_iter().enumerate() {
                let now = start + TimeDelta::seconds(sent.after);
                let read = decoder.read(&hex::decode(sent.hex)?, sent.from, now);
                let what = json!({
                    "exporter": read.exporter,
                    "isReadable": read.is_readable,
                    "flows": read.flows.len(),
                    "waiting": read.waiting_for_template,
                });
                if what != sent.read {
                    let name = &case.name;
                    differences.push(format!("{name}, {number}: {what}, not {}", sent.read));
                }
                read.flows.into_iter().for_each(|flow| aggregator.add(flow));
            }
            let (is, should) = (
                sorted(aggregator.drain(usize::MAX)),
                sorted(case.conversations),
            );
            if is != should {
                differences.push(format!("{}: {is:#?}, not {should:#?}", case.name));
            }
        }
        assert!(differences.is_empty(), "{}", differences.join("\n"));
        Ok(())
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
        let mut dec = FlowDatagramDecoder::default();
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
        assert_eq!(agg.len(), 0);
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
        let mut dec = FlowDatagramDecoder::default();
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
        // Template FlowSet (id=0): 12 fields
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
            (2, 4),         // packets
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
        // Data FlowSet (id=260): 4 + 68 = 72 bytes
        v9.extend_from_slice(&260u16.to_be_bytes());
        v9.extend_from_slice(&72u16.to_be_bytes());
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
        v9.extend_from_slice(&3u32.to_be_bytes());
        let v9_recs = dec.decode(&v9, "10.0.0.9", now)?;
        assert_eq!(v9_recs.len(), 1);
        assert_eq!(v9_recs[0].source_ip_address, "::1");
        assert_eq!(v9_recs[0].destination_ip_address, "::2");
        assert_eq!(v9_recs[0].tos, Some(0x10));
        assert_eq!(v9_recs[0].input_interface_index, Some(5));

        // IPFIX enterprise field (MSB set -> +4 bytes enterprise number)
        let mut ipfix_body = Vec::new();
        ipfix_body.extend_from_slice(&2u16.to_be_bytes()); // Template set
        ipfix_body.extend_from_slice(&28u16.to_be_bytes()); // 4 + 4 + (4+4+8+4) = 28
        ipfix_body.extend_from_slice(&310u16.to_be_bytes());
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&8u16.to_be_bytes());
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&12u16.to_be_bytes());
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&(0x8000u16 | 100u16).to_be_bytes()); // enterprise
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&12345u32.to_be_bytes()); // enterprise ID
        ipfix_body.extend_from_slice(&2u16.to_be_bytes()); // packets
        ipfix_body.extend_from_slice(&4u16.to_be_bytes());
        ipfix_body.extend_from_slice(&310u16.to_be_bytes());
        ipfix_body.extend_from_slice(&20u16.to_be_bytes());
        ipfix_body.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 1, 0, 0, 0, 9]);
        let mut ipfix_pkt = Vec::new();
        ipfix_pkt.extend_from_slice(&10u16.to_be_bytes());
        ipfix_pkt.extend_from_slice(&((16 + ipfix_body.len()) as u16).to_be_bytes());
        ipfix_pkt.extend_from_slice(&1_765_000_000u32.to_be_bytes());
        ipfix_pkt.extend_from_slice(&1u32.to_be_bytes());
        ipfix_pkt.extend_from_slice(&1u32.to_be_bytes());
        ipfix_pkt.extend_from_slice(&ipfix_body);
        let ipfix_recs = dec.decode(&ipfix_pkt, "10.0.0.9", now)?;
        assert_eq!(ipfix_recs.len(), 1);
        assert_eq!(ipfix_recs[0].packets, 9);

        // sFlow v5 with IPv6 agent (addr_type=2), Expanded Flow Sample (type=3), and IPv6 UDP Ethernet frame
        let mut eth_v6 = vec![0u8; 14 + 40 + 8];
        eth_v6[12..14].copy_from_slice(&0x86ddu16.to_be_bytes());
        eth_v6[14] = 0x60; // version 6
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

        // Bad sFlow agent address type, a frame without its addresses, and one of no known kind
        let mut bad_sf = vec![0u8; 32];
        bad_sf[0..4].copy_from_slice(&5u32.to_be_bytes());
        bad_sf[4..8].copy_from_slice(&99u32.to_be_bytes());
        assert!(dec.decode(&bad_sf, "10.0.0.1", now).is_err());
        assert_eq!(read_packet_header(1, &[0u8; 4]), None);
        assert_eq!(read_packet_header(1, &[0u8; 20]), None); // ethertype 0x0000

        // FlowAggregator capacity eviction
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
        let mut dec = FlowDatagramDecoder::default();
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
        let read = dec.read(&v9_packet(&sets), "10.0.0.1:2055".parse()?, Utc::now());
        assert!(read.flows.is_empty());
        // Only the data of 258 found its template.
        assert_eq!(read.waiting_for_template, 3);
        Ok(())
    }

    #[test]
    fn netflow_v9_keeps_records_decoded_before_a_truncated_flowset(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::default();
        let record = [&IPV4_PAIR[..], &[7]].concat(); // of 7 packets
        let valid = [
            flowset(0, &template(260, &[(8, 4), (12, 4), (2, 1)])),
            flowset(260, &record),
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
        let mut dec = FlowDatagramDecoder::default();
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
        let message = ipfix_packet(1_765_000_000, &sets);
        let read = dec.read(&message, "10.0.0.1:2055".parse()?, Utc::now());
        assert!(read.flows.is_empty());
        // Only the data of 402 found its template.
        assert_eq!(read.waiting_for_template, 2);
        Ok(())
    }

    #[test]
    fn ipfix_without_export_time_stamps_flows_at_receipt_and_ignores_uptime_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut dec = FlowDatagramDecoder::default();
        let now = Utc::now();
        let mut record = IPV4_PAIR.to_vec();
        record.extend_from_slice(&1_000u32.to_be_bytes()); // LAST_SWITCHED
        record.extend_from_slice(&2_000u32.to_be_bytes()); // FIRST_SWITCHED
        record.push(7); // packets
        let fields = [(8, 4), (12, 4), (21, 4), (22, 4), (2, 1)];
        let mut sets = [flowset(2, &template(410, &fields)), flowset(410, &record)].concat();
        // A trailing set header claiming fewer than 4 bytes ends the message.
        sets.extend_from_slice(&[0, 2, 0, 2]);
        let records = dec.decode(&ipfix_packet(0, &sets), "10.0.0.1", now)?;
        assert_eq!(records.len(), 1);
        // IPFIX has no sysUptime, and this exporter never said when it started, so
        // uptime-relative fields cannot move the times.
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
        let records = FlowDatagramDecoder::default().decode(&pkt, "10.0.0.1", Utc::now())?;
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
        let decoded = FlowDatagramDecoder::default().decode(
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
        let mut dec = FlowDatagramDecoder::default();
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
        let read = FlowDatagramDecoder::default().decode(&pkt, "10.0.0.1", Utc::now());
        assert!(read.is_err());
    }

    #[test]
    fn an_ipv4_header_longer_than_the_sample_still_says_who_talked_to_whom() {
        let mut frame = ipv4_udp_frame();
        frame[14] = 0x44; // IHL of 16 bytes, below the IPv4 minimum
        assert_eq!(read_packet_header(1, &frame), None);
        frame[14] = 0x4f; // IHL of 60 bytes: options that were not sampled, nor the ports
        frame.truncate(14 + 24);
        let read = read_packet_header(1, &frame)
            .map(|header| (header.source, header.source_port, header.destination_port));
        assert_eq!(read, Some((Ipv4Addr::new(10, 9, 0, 1).into(), 0, 0)));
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
        // ...so the data after it is read. The switch had nothing of this minute, so it is taken
        // once (#17779), and dropped after that.
        assert_eq!(other_port.ingest_datagram(&data_only, switch), 1);
        assert_eq!(other_port.ingest_datagram(&data_only, switch), 0);
        assert_eq!(receiver.limiter.dropped_total(), 1);
        assert_eq!(receiver.buffered_count(), 2);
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

    /// Issue #17705: the traffic of the time while OneUptime is away is on the page once it is back.
    #[tokio::test]
    async fn flows_wait_for_a_oneuptime_that_is_away() -> Result<(), Box<dyn std::error::Error>> {
        let answer = Arc::new(Mutex::new(StatusCode::SERVICE_UNAVAILABLE));
        let (base_url, taken) =
            spawn_changing_collector(FLOW_ROUTE, "flowRecords", Arc::clone(&answer)).await?;
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 100, nameless());
        let hear = |start_ms| {
            let flow = flow_record("10.0.0.5", start_ms, start_ms, None);
            receiver.aggregator.lock().add(flow);
        };
        hear(1_000);
        assert!(receiver.flush().await.is_err());
        hear(2_000);
        assert_eq!(receiver.buffered_count(), 2);

        *answer.lock() = StatusCode::OK;
        assert_eq!(receiver.flush().await?, 1);
        assert_eq!(receiver.flush().await?, 1);
        assert_eq!(receiver.buffered_count(), 0);
        let taken: Vec<NetworkFlowRecord> =
            serde_json::from_value(Value::Array(taken.lock().clone()))?;
        let started = taken
            .iter()
            .map(|flow| flow.flow_start_at.timestamp_millis());
        assert_eq!(started.collect::<Vec<_>>(), [1_000, 2_000]);
        Ok(())
    }

    /// While OneUptime is away, a conversation that goes on is one row a minute: the traffic page
    /// shows it at the right time, and a long time fits in the queue.
    #[tokio::test(start_paused = true)]
    async fn a_conversation_is_one_row_a_minute_while_oneuptime_is_away(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let receiver = NetFlowReceiver::new(probe_client("http://127.0.0.1:1")?, 100, nameless());
        let start = tokio::time::Instant::now();
        let elapsed_ms = || i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
        let mut heard = 0;
        while start.elapsed() < Duration::from_secs(600) {
            let flow = flow_record("10.0.0.5", elapsed_ms(), elapsed_ms(), None);
            receiver.aggregator.lock().add(flow);
            heard += 100;
            assert!(receiver.flush().await.is_err());
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        receiver.close_window();
        let rows = receiver.waiting.lock().take(usize::MAX);
        assert!((6..=11).contains(&rows.len()), "{}", rows.len());
        // The first one was sent, and is kept to be sent again.
        assert_eq!(receiver.buffered_count(), 1);
        let octets: u64 = rows.iter().map(|row| row.octets).sum();
        assert_eq!(octets, heard - 100);
        for row in rows {
            let lasted = row.flow_end_at - row.flow_start_at;
            assert!(lasted < TimeDelta::seconds(100), "{lasted}");
        }
        Ok(())
    }

    /// Flows that OneUptime may have are not sent again: they would count twice.
    #[tokio::test]
    async fn a_batch_that_oneuptime_may_have_is_not_sent_again(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) =
            spawn_ingest_collector(FLOW_ROUTE, "flowRecords", StatusCode::GATEWAY_TIMEOUT).await?;
        let receiver = NetFlowReceiver::new(probe_client(&base_url)?, 100, nameless());
        let flow = flow_record("10.0.0.5", 1_000, 2_000, None);
        receiver.aggregator.lock().add(flow);
        let lost = receiver.flush().await.err();
        assert_eq!(
            lost.as_deref(),
            Some("Flow collector failed to forward a batch of 1 flow record(s): OneUptime answered HTTP 504.")
        );
        assert_eq!(receiver.buffered_count(), 0);
        Ok(())
    }

    /// More conversations than the probe holds: the oldest go, and the log says so once a minute.
    #[test]
    fn the_oldest_conversations_go_once_there_are_too_many(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = crate::test_support::capture_logs();
        let receiver = NetFlowReceiver::new(probe_client("http://127.0.0.1:9")?, 100, nameless());
        let hear = |number: usize| {
            let ip = format!("10.1.{}.{}", number / 256, number % 256);
            let flow = flow_record(&ip, 1_000, 2_000, None);
            receiver.aggregator.lock().add(flow);
        };
        (0..MAX_BUFFERED_FLOW_RECORDS).for_each(hear);
        receiver.close_window();
        (0..3).for_each(hear);
        receiver.close_window();
        assert_eq!(receiver.buffered_count(), MAX_BUFFERED_FLOW_RECORDS);
        let oldest = receiver.waiting.lock().take(1);
        assert_eq!(oldest[0].source_ip_address, "10.1.0.3");
        assert_eq!(logs.count("Flow collector: too many flow records waited for OneUptime, so the oldest 3 were dropped. This probe holds 15000 at most, fewer when they are large."), 1);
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
        let buffer = |number: usize| {
            let ip = format!("10.1.{}.{}", number / 256, number % 256);
            let record = flow_record(&ip, 1_000, 2_000, None);
            receiver.aggregator.lock().add(record);
        };
        // One is missing, and the first flush by the clock would be an hour later.
        (1..FLOW_FLUSH_BATCH_SIZE).for_each(buffer);
        assert_eq!(receiver.buffered_count(), FLOW_FLUSH_BATCH_SIZE - 1);
        let (socket, address, refused_at) = failing_socket().await?;
        let shutdown = ShutdownController::new();
        let running = receiver.clone().run_on_socket(
            socket,
            Duration::from_secs(3_600),
            shutdown.subscribe(),
        );
        let running = tokio::spawn(running);

        let exporter = UdpSocket::bind(refused_at).await?;
        let datagram = build_netflow_v5_sample(50001, 10);
        exporter.send_to(&datagram, address).await?;
        wait_until(&|| received.lock().len() == FLOW_FLUSH_BATCH_SIZE).await?;
        assert_eq!(receiver.buffered_count(), 0);
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(running).await?;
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
        let (sockets, _) = bind_udp(ListenAddresses::of("0.0.0.0", port)?).await?;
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

    #[test]
    fn truncated_v5_and_ipfix_packets_with_u16_max_counts_do_not_overallocate(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut decoder = FlowDatagramDecoder::default();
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
        assert!(decoder.decode(&ipfix, "198.51.100.10", now).is_err());
        Ok(())
    }

    #[test]
    fn sflow_v5_lengths_above_u16_max_do_not_truncate_and_misframe() {
        let mut decoder = FlowDatagramDecoder::default();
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

        // Cut short, and no flow in it.
        assert!(decoder.decode(&pkt, "198.51.100.1", now).is_err());
    }
}
