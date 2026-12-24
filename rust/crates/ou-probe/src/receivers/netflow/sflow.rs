//! sFlow v5 (`SFlowParser.ts`): a switch builds no flows, it sends the first bytes of one packet
//! in every N. Such a sample stands for N packets of its length. Everything is made of big-endian
//! words of 4 bytes.

use super::packet_header::{read_packet_header, PacketHeader};
use super::{Decoded, DecodedFlow};
use bytes::Buf;
use chrono::{DateTime, Utc};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The kinds of samples that hold a packet. The others count what went through an interface,
/// which polls read too, or are a vendor's own.
const FLOW_SAMPLE: u32 = 1;
const EXPANDED_FLOW_SAMPLE: u32 = 3;

/// The records of a sample that name a packet's addresses.
const RAW_PACKET_HEADER: u32 = 1;
const IPV4_SUMMARY: u32 = 3;
const IPV6_SUMMARY: u32 = 4;

/// The number of an interface that the switch does not know.
const UNKNOWN_INTERFACE: u32 = 0x3fff_ffff;

/// More than any real datagram has: a wrong count ends there.
const MAX_SAMPLES: u32 = 1024;
const MAX_RECORDS_PER_SAMPLE: u32 = 64;

/// Reads a datagram that came in at `now`, as sFlow has no clock of its own. None when it cannot
/// be one of sFlow v5.
pub(super) fn decode(datagram: &[u8], now: DateTime<Utc>) -> Option<Decoded> {
    let mut rest = datagram;
    rest.try_get_u32().ok()?; // the version
    let agent: IpAddr = match rest.try_get_u32().ok()? {
        1 => Ipv4Addr::from(rest.try_get_u32().ok()?).into(),
        2 => Ipv6Addr::from(rest.try_get_u128().ok()?).into(),
        _ => return None,
    };
    rest.try_get_u32().ok()?; // the agent's part that sampled
    rest.try_get_u32().ok()?; // the datagram's number
    rest.try_get_u32().ok()?; // the switch's uptime
    let samples = rest.try_get_u32().ok()?;

    let mut decoded = Decoded {
        exporter: Some(agent),
        ..Decoded::default()
    };
    for _ in 0..samples.min(MAX_SAMPLES) {
        let Some((kind, sample)) = take_block(&mut rest) else {
            decoded.is_cut_short = true;
            break;
        };
        if kind == FLOW_SAMPLE || kind == EXPANDED_FLOW_SAMPLE {
            read_flow_sample(sample, kind == EXPANDED_FLOW_SAMPLE, now, &mut decoded);
        }
    }
    Some(decoded)
}

/// Takes the next sample, or the next record of a sample: its kind and what it holds.
fn take_block<'a>(rest: &mut &'a [u8]) -> Option<(u32, &'a [u8])> {
    let kind = rest.try_get_u32().ok()?;
    let length = usize::try_from(rest.try_get_u32().ok()?).ok()?;
    let (block, after) = rest.split_at_checked(length)?;
    *rest = after;
    Some((kind, block))
}

/// What stands before the records of a sample.
struct SampleHeader {
    sampling_rate: u32,
    input_interface: u32,
    output_interface: u32,
    records: u32,
}

impl SampleHeader {
    fn take(rest: &mut &[u8], is_expanded: bool) -> Option<Self> {
        rest.try_get_u32().ok()?; // the sample's number
        rest.try_get_u32().ok()?; // where it was taken
        if is_expanded {
            rest.try_get_u32().ok()?;
        }
        let sampling_rate = rest.try_get_u32().ok()?;
        rest.try_get_u32().ok()?; // the packets it was drawn from
        rest.try_get_u32().ok()?; // the samples lost
        Some(Self {
            sampling_rate,
            input_interface: take_interface(rest, is_expanded)?,
            output_interface: take_interface(rest, is_expanded)?,
            records: rest.try_get_u32().ok()?,
        })
    }
}

/// Takes an interface's number: 0 when the packet came through none, went out of several, or the
/// switch does not know. How to read the number is a word of its own in an expanded sample, and
/// the two highest bits of it in the other.
fn take_interface(rest: &mut &[u8], is_expanded: bool) -> Option<u32> {
    let first = rest.try_get_u32().ok()?;
    let (format, number) = if is_expanded {
        (first, rest.try_get_u32().ok()?)
    } else {
        (first >> 30, first & UNKNOWN_INTERFACE)
    };
    Some(if format == 0 && number != UNKNOWN_INTERFACE {
        number
    } else {
        0
    })
}

/// Adds the packet of a sample, by the first of its records that names one.
fn read_flow_sample(mut rest: &[u8], is_expanded: bool, now: DateTime<Utc>, decoded: &mut Decoded) {
    let Some(sample) = SampleHeader::take(&mut rest, is_expanded) else {
        decoded.is_cut_short = true;
        return;
    };
    for _ in 0..sample.records.min(MAX_RECORDS_PER_SAMPLE) {
        let Some((kind, record)) = take_block(&mut rest) else {
            decoded.is_cut_short = true;
            return;
        };
        let packet = match kind {
            RAW_PACKET_HEADER => read_raw_header(record),
            IPV4_SUMMARY => read_summary(record, false),
            IPV6_SUMMARY => read_summary(record, true),
            _ => None,
        };
        if let Some((length, packet)) = packet {
            decoded.flows.push(DecodedFlow {
                source: packet.source,
                destination: packet.destination,
                source_port: packet.source_port,
                destination_port: packet.destination_port,
                protocol: packet.protocol,
                octets: length.into(),
                packets: 1,
                started_at: now,
                ended_at: now,
                input_interface: sample.input_interface,
                output_interface: sample.output_interface,
                tcp_flags: packet.tcp_flags,
                tos: packet.tos,
                sampling_rate: sample.sampling_rate,
            });
            return;
        }
    }
}

/// The length of a sampled packet's frame, and what its first bytes say.
fn read_raw_header(mut record: &[u8]) -> Option<(u32, PacketHeader)> {
    let protocol = record.try_get_u32().ok()?;
    let frame_length = record.try_get_u32().ok()?;
    record.try_get_u32().ok()?; // the bytes left out behind the header
    let header_length = usize::try_from(record.try_get_u32().ok()?).ok()?;
    let header = read_packet_header(protocol, record.get(..header_length)?)?;
    Some((frame_length, header))
}

/// The length of a packet that the switch has read itself (`sampled_ipv4`, `sampled_ipv6`), and
/// what it says of it. Every number takes 4 bytes, the ports and flags too.
fn read_summary(mut record: &[u8], is_ipv6: bool) -> Option<(u32, PacketHeader)> {
    let length = record.try_get_u32().ok()?;
    let protocol = record.try_get_u32().ok()?;
    let mut address = || -> Option<IpAddr> {
        Some(if is_ipv6 {
            Ipv6Addr::from(record.try_get_u128().ok()?).into()
        } else {
            Ipv4Addr::from(record.try_get_u32().ok()?).into()
        })
    };
    let (source, destination) = (address()?, address()?);
    let mut number = || record.try_get_u32().ok();
    let (source_port, destination_port) = (number()?, number()?);
    let (tcp_flags, tos) = (number()?, number()?);
    Some((
        length,
        PacketHeader {
            source,
            destination,
            protocol: protocol as u8,
            source_port: source_port as u16,
            destination_port: destination_port as u16,
            tcp_flags: tcp_flags as u8,
            tos: tos as u8,
        },
    ))
}
