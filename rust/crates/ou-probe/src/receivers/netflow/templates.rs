//! NetFlow v9 (RFC 3954) and IPFIX (RFC 7011), whose data cannot be read by itself
//! (`TemplateFlowDecoder.ts`). An exporter says every few minutes which fields its records have,
//! in templates. In option records it says of itself how it samples, when it started and which
//! address it goes by. What each exporter said is kept here, and data that comes before its
//! template is held until the template arrives.

use super::{uptime_to_wall_clock, wall_clock, Decoded, DecodedFlow, MAX_SAMPLING_RATE};
use bytes::Buf;
use chrono::{DateTime, TimeDelta, Utc};
use ou_config::oldest_key_map::OldestKeyMap;
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};

const NETFLOW_V9: u16 = 9;
const IPFIX: u16 = 10;

/// What a set holds, by its number: templates, option templates, or from 256 on the data of the
/// template of that number.
const V9_TEMPLATES: u16 = 0;
const V9_OPTION_TEMPLATES: u16 = 1;
const IPFIX_TEMPLATES: u16 = 2;
const IPFIX_OPTION_TEMPLATES: u16 = 3;
const FIRST_TEMPLATE: u16 = 256;

/// A template that is not announced again for so long is forgotten (`TEMPLATE_TTL_MS`).
const TEMPLATE_TTL: TimeDelta = TimeDelta::minutes(30);
/// How many templates are kept between all exporters (`MAX_CACHED_TEMPLATES`), and of one. Past
/// the first the exporters heard longest ago go, past the second the exporter's oldest template.
const MAX_TEMPLATES: usize = 4_000;
const MAX_TEMPLATES_PER_EXPORTER: usize = 256;
const MAX_FIELDS_PER_TEMPLATE: usize = 512;
/// How many exporters are remembered (`MAX_EXPORTER_STATES`).
const MAX_EXPORTERS: usize = 5_000;
const MAX_SAMPLERS_PER_EXPORTER: usize = 256;

/// How long data waits for its template (`PENDING_TTL_MS`), and how much of it
/// (`MAX_PENDING_BYTES`, `MAX_PENDING_SETS_PER_TEMPLATE`).
const WAITING_TTL: TimeDelta = TimeDelta::minutes(10);
const MAX_WAITING_BYTES: usize = 4 * 1024 * 1024;
const MAX_WAITING_SETS_PER_TEMPLATE: usize = 32;
/// What holding a set takes beside its data, so that very small ones count too.
const BYTES_PER_WAITING_SET: usize = 128;
/// How many flows are read at once of what has waited. A flow takes many times the bytes that its
/// record has, and no device's records are so short that it had more of them waiting.
const MAX_WAITED_FLOWS: usize = 250_000;

/// The length of a field whose records each say how long theirs is (RFC 7011, section 7).
const VARIABLE_LENGTH: u16 = 0xffff;
/// The mark of an IPFIX field that a vendor has numbered. The vendor's number follows.
const ENTERPRISE_BIT: u16 = 0x8000;
const IANA: u32 = 0;

// The fields that are read, by their IANA numbers, which NetFlow v9 shares.
const OCTETS: u16 = 1;
const PACKETS: u16 = 2;
const PROTOCOL: u16 = 4;
const TOS: u16 = 5;
const TCP_FLAGS: u16 = 6;
const SOURCE_PORT: u16 = 7;
const SOURCE_IPV4: u16 = 8;
const INPUT_INTERFACE: u16 = 10;
const DESTINATION_PORT: u16 = 11;
const DESTINATION_IPV4: u16 = 12;
const OUTPUT_INTERFACE: u16 = 14;
const END_UPTIME: u16 = 21;
const START_UPTIME: u16 = 22;
const POST_OCTETS: u16 = 23;
const POST_PACKETS: u16 = 24;
const SOURCE_IPV6: u16 = 27;
const DESTINATION_IPV6: u16 = 28;
const SAMPLING_INTERVAL: u16 = 34;
const SAMPLER: u16 = 48;
const SAMPLER_RANDOM_INTERVAL: u16 = 50;
const TOTAL_OCTETS: u16 = 85;
const TOTAL_PACKETS: u16 = 86;
const EXPORTER_IPV4: u16 = 130;
const EXPORTER_IPV6: u16 = 131;
const START_SECONDS: u16 = 150;
const END_SECONDS: u16 = 151;
const START_MILLISECONDS: u16 = 152;
const END_MILLISECONDS: u16 = 153;
const START_MICROSECONDS: u16 = 154;
const END_MICROSECONDS: u16 = 155;
const START_NANOSECONDS: u16 = 156;
const END_NANOSECONDS: u16 = 157;
const START_MICROSECONDS_AGO: u16 = 158;
const END_MICROSECONDS_AGO: u16 = 159;
const EXPORTER_STARTED_AT: u16 = 160;
const INITIATOR_OCTETS: u16 = 231;
const RESPONDER_OCTETS: u16 = 232;
const INPUT_PHYSICAL_INTERFACE: u16 = 252;
const OUTPUT_PHYSICAL_INTERFACE: u16 = 253;
const INITIATOR_PACKETS: u16 = 298;
const RESPONDER_PACKETS: u16 = 299;
const SELECTOR: u16 = 302;
const SAMPLED_PACKETS: u16 = 305;
const SKIPPED_PACKETS: u16 = 306;
const SAMPLE_SIZE: u16 = 309;
const SAMPLE_POPULATION: u16 = 310;
const OBSERVED_AT: u16 = 323;

/// Who sends a datagram (`getExporterKey`): its address and port, the format's version, and the
/// part of the device it names (a source ID in v9, an observation domain in IPFIX). Two routers
/// behind one NAT share the address, not the port, and both number their templates from 256.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Exporter {
    address: IpAddr,
    port: u16,
    version: u16,
    domain: u32,
}

/// When a datagram was sent, and by the device's uptime, which IPFIX does not say.
#[derive(Debug, Clone, Copy)]
struct Export {
    sent_at: DateTime<Utc>,
    uptime_ms: Option<u32>,
}

impl Export {
    /// Sent at `seconds`, or just now by a device that does not know the time.
    fn at(seconds: u32, uptime_ms: Option<u32>, now: DateTime<Utc>) -> Self {
        let sent_at = DateTime::from_timestamp(seconds.into(), 0).filter(|_| seconds > 0);
        Self {
            sent_at: sent_at.unwrap_or(now),
            uptime_ms,
        }
    }
}

/// Reads NetFlow v9 and IPFIX with what each exporter said before.
#[derive(Debug, Default)]
pub(super) struct TemplateDecoder {
    /// The exporters, the one heard longest ago first.
    exporters: OldestKeyMap<Exporter, ExporterState>,
    /// How many templates they have between them.
    templates: usize,
    waiting: WaitingData,
}

impl TemplateDecoder {
    /// Reads a NetFlow v9 datagram. None when it is too short for one.
    pub(super) fn decode_v9(
        &mut self,
        datagram: &[u8],
        (address, port): (IpAddr, u16),
        now: DateTime<Utc>,
    ) -> Option<Decoded> {
        let mut rest = datagram;
        rest.try_get_u32().ok()?; // the version, and how many records follow
        let uptime_ms = rest.try_get_u32().ok()?;
        let sent_at = rest.try_get_u32().ok()?;
        rest.try_get_u32().ok()?; // the datagram's number
        let exporter = Exporter {
            address,
            port,
            version: NETFLOW_V9,
            domain: rest.try_get_u32().ok()?,
        };
        let export = Export::at(sent_at, Some(uptime_ms), now);
        Some(self.read_sets(exporter, export, rest, now))
    }

    /// Reads an IPFIX message. None when it is too short for one.
    pub(super) fn decode_ipfix(
        &mut self,
        datagram: &[u8],
        (address, port): (IpAddr, u16),
        now: DateTime<Utc>,
    ) -> Option<Decoded> {
        let mut rest = datagram;
        rest.try_get_u16().ok()?; // the version
        let length = usize::from(rest.try_get_u16().ok()?);
        let sent_at = rest.try_get_u32().ok()?;
        rest.try_get_u32().ok()?; // the message's number
        let exporter = Exporter {
            address,
            port,
            version: IPFIX,
            domain: rest.try_get_u32().ok()?,
        };
        // The length counts the header. What stands behind it is not of this message.
        let sets_length = length.checked_sub(datagram.len() - rest.len())?;
        let sets = rest.get(..sets_length);
        let export = Export::at(sent_at, None, now);
        let mut decoded = self.read_sets(exporter, export, sets.unwrap_or(rest), now);
        decoded.is_cut_short |= sets.is_none();
        Some(decoded)
    }

    fn read_sets(
        &mut self,
        exporter: Exporter,
        export: Export,
        mut rest: &[u8],
        now: DateTime<Utc>,
    ) -> Decoded {
        let mut decoded = Decoded::default();
        // Taken out while it is worked on, and put back as the one heard last.
        let mut state = self.exporters.remove(&exporter).unwrap_or_default();
        self.templates = self.templates.saturating_sub(state.templates.len());
        state
            .templates
            .retain(|_, template| now - template.announced_at <= TEMPLATE_TTL);

        let mut are_templates_announced = false;
        while rest.len() >= 4 {
            let Some((number, set)) = take_set(&mut rest) else {
                decoded.is_cut_short = true;
                break;
            };
            match (exporter.version, number) {
                (NETFLOW_V9, V9_TEMPLATES | V9_OPTION_TEMPLATES)
                | (IPFIX, IPFIX_TEMPLATES | IPFIX_OPTION_TEMPLATES) => {
                    are_templates_announced = true;
                    if state
                        .read_templates(set, exporter.version, number, now)
                        .is_none()
                    {
                        decoded.is_cut_short = true;
                    }
                }
                (_, FIRST_TEMPLATE..) => {
                    if state.templates.contains_key(&number) {
                        state.read_data(number, set, export, &mut decoded);
                    } else if self.waiting.hold(exporter, number, set, export, now) {
                        decoded.waiting_for_template += 1;
                    }
                }
                // The other numbers are reserved.
                _ => {}
            }
        }
        // At the end, as what the datagram says of the exporter holds for this data too.
        if are_templates_announced {
            for (template, set) in self.waiting.take(exporter, &state.templates, now) {
                if decoded.flows.len() >= MAX_WAITED_FLOWS {
                    break;
                }
                state.read_data(template, &set.data, set.export, &mut decoded);
            }
        }

        decoded.exporter = state.itself.address;
        if !state.templates.is_empty() || state.itself != ExporterFacts::default() {
            self.templates += state.templates.len();
            self.exporters.insert(exporter, state);
        }
        while self.templates > MAX_TEMPLATES || self.exporters.len() > MAX_EXPORTERS {
            let Some((_, quietest)) = self.exporters.pop_oldest() else {
                break;
            };
            self.templates = self.templates.saturating_sub(quietest.templates.len());
        }
        decoded
    }
}

/// Takes the next set: its number and what it holds. None when it cannot be as long as it says.
fn take_set<'a>(rest: &mut &'a [u8]) -> Option<(u16, &'a [u8])> {
    let number = rest.try_get_u16().ok()?;
    // The length counts the header too.
    let length = usize::from(rest.try_get_u16().ok()?).checked_sub(4)?;
    let (set, after) = rest.split_at_checked(length)?;
    *rest = after;
    Some((number, set))
}

/// A field of a template.
#[derive(Debug)]
struct Field {
    /// Its number, unless it is one that is not read: a vendor's own, or what an option record
    /// of v9 is about (its scope), which is numbered differently.
    element: Option<u16>,
    length: u16,
}

#[derive(Debug)]
struct Template {
    fields: Vec<Field>,
    /// Whether its records are about the exporter, not about flows.
    is_options: bool,
    /// The fewest bytes a record takes. What is left of a set below that is padding.
    shortest_record: usize,
    announced_at: DateTime<Utc>,
}

/// The next thing in a set of templates.
enum Announcement {
    Template(u16, Vec<Field>),
    /// A template that an IPFIX exporter takes back.
    Withdrawn(u16),
    /// Nothing more but padding.
    End,
}

/// Takes the next template of the set `number`. None when it is cut short or makes no sense.
fn take_template(rest: &mut &[u8], version: u16, number: u16) -> Option<Announcement> {
    let are_v9_options = version == NETFLOW_V9 && number == V9_OPTION_TEMPLATES;
    if rest.len() < if are_v9_options { 6 } else { 4 } {
        return Some(Announcement::End);
    }
    let id = rest.try_get_u16().ok()?;
    let mut count = usize::from(rest.try_get_u16().ok()?);
    // How many fields at the start say what an option record is about.
    let mut scopes = 0;
    if are_v9_options {
        // Both are counts of bytes, 4 a field.
        let options = usize::from(rest.try_get_u16().ok()?);
        if id < FIRST_TEMPLATE
            || !count.is_multiple_of(4)
            || !options.is_multiple_of(4)
            || count + options == 0
        {
            return Some(Announcement::End);
        }
        scopes = count / 4;
        count = (count + options) / 4;
    } else if count == 0 {
        return Some(match version {
            IPFIX => Announcement::Withdrawn(id),
            _ => Announcement::End,
        });
    } else if version == IPFIX && number == IPFIX_OPTION_TEMPLATES {
        scopes = usize::from(rest.try_get_u16().ok()?);
        if scopes == 0 || scopes > count {
            return None;
        }
    }
    if id < FIRST_TEMPLATE || count > MAX_FIELDS_PER_TEMPLATE {
        return None;
    }
    let mut fields = Vec::with_capacity(count);
    for index in 0..count {
        let mut element = rest.try_get_u16().ok()?;
        let length = rest.try_get_u16().ok()?;
        // The scope has numbers of its own in v9, not in IPFIX.
        let mut is_read = version == IPFIX || index >= scopes;
        if version == IPFIX && element & ENTERPRISE_BIT != 0 {
            element &= !ENTERPRISE_BIT;
            is_read = rest.try_get_u32().ok()? == IANA;
        }
        // No record has a byte of a field without a length. With the others alone, going through a
        // set takes no more steps than it has bytes.
        if length > 0 {
            fields.push(Field {
                element: is_read.then_some(element),
                length,
            });
        }
    }
    Some(Announcement::Template(id, fields))
}

/// What an exporter has said.
#[derive(Debug, Default)]
struct ExporterState {
    templates: HashMap<u16, Template>,
    itself: ExporterFacts,
}

impl ExporterState {
    /// Learns the templates of the set `number`. None when the set is cut short.
    fn read_templates(
        &mut self,
        mut rest: &[u8],
        version: u16,
        number: u16,
        now: DateTime<Utc>,
    ) -> Option<()> {
        let is_options = matches!(number, V9_OPTION_TEMPLATES | IPFIX_OPTION_TEMPLATES);
        loop {
            match take_template(&mut rest, version, number)? {
                Announcement::Template(id, fields) => self.learn(id, fields, is_options, now),
                // Numbered as a set of templates, it takes back all of that kind.
                Announcement::Withdrawn(IPFIX_TEMPLATES | IPFIX_OPTION_TEMPLATES) => self
                    .templates
                    .retain(|_, template| template.is_options != is_options),
                Announcement::Withdrawn(id) => {
                    self.templates.remove(&id);
                }
                Announcement::End => return Some(()),
            }
        }
    }

    fn learn(&mut self, id: u16, fields: Vec<Field>, is_options: bool, now: DateTime<Utc>) {
        let shortest_record: usize = fields
            .iter()
            .map(|field| match field.length {
                VARIABLE_LENGTH => 1,
                length => usize::from(length),
            })
            .sum();
        // A set of records without a single byte would never end.
        if shortest_record == 0 {
            return;
        }
        if self.templates.len() >= MAX_TEMPLATES_PER_EXPORTER && !self.templates.contains_key(&id) {
            let oldest = self
                .templates
                .iter()
                .min_by_key(|(_, template)| template.announced_at)
                .map(|(id, _)| *id);
            if let Some(oldest) = oldest {
                self.templates.remove(&oldest);
            }
        }
        self.templates.insert(
            id,
            Template {
                fields,
                is_options,
                shortest_record,
                announced_at: now,
            },
        );
    }

    /// Reads the records of a set by their template.
    fn read_data(&mut self, template: u16, mut set: &[u8], export: Export, decoded: &mut Decoded) {
        let Some(template) = self.templates.get(&template) else {
            return;
        };
        while set.len() >= template.shortest_record {
            let Some(record) = Record::take(&mut set, &template.fields) else {
                decoded.is_cut_short = true;
                return;
            };
            if template.is_options {
                self.itself.learn(&record);
            } else {
                decoded.flows.push(self.itself.flow(&record, export));
            }
        }
    }
}

/// What an exporter says of itself in option records (`ExporterState`).
#[derive(Debug, Default, PartialEq)]
struct ExporterFacts {
    /// Of how many packets it takes one, for every flow.
    sampling_rate: Option<u32>,
    /// The same of each sampler (v9) or selector (IPFIX), which the flows name.
    samplers: HashMap<u64, u32>,
    started_at_ms: Option<i64>,
    /// The address it goes by, which may not be the one it sends from.
    address: Option<IpAddr>,
}

impl ExporterFacts {
    /// Learns from an option record (`applyOptionRecord`). One about something else, such as the
    /// name of an interface, says nothing here.
    fn learn(&mut self, record: &Record) {
        if let Some(rate) = record.sampling_rate() {
            if let Some(sampler) = record.sampler() {
                if self.samplers.len() < MAX_SAMPLERS_PER_EXPORTER
                    || self.samplers.contains_key(&sampler)
                {
                    self.samplers.insert(sampler, rate);
                }
            } else {
                self.sampling_rate = Some(rate);
            }
        }
        let started_at_ms = record.time(EXPORTER_STARTED_AT).filter(|at| *at > 0);
        self.started_at_ms = started_at_ms.or(self.started_at_ms);
        let address = record.address(EXPORTER_IPV4, EXPORTER_IPV6);
        let address = address.filter(|address| !address.is_unspecified());
        self.address = address.or(self.address);
    }

    /// A record as a flow (`toDecodedFlowRecord`).
    fn flow(&self, record: &Record, export: Export) -> DecodedFlow {
        let number = |element| record.number(element).unwrap_or(0);
        let port = |element| u16::try_from(number(element)).unwrap_or(u16::MAX);
        let byte = |element| u8::try_from(number(element)).unwrap_or(u8::MAX);
        let interface = |logical, physical| {
            let number = record.number(logical).or_else(|| record.number(physical));
            u32::try_from(number.unwrap_or(0)).unwrap_or(u32::MAX)
        };
        // An address the record does not name is 0.0.0.0.
        let address = |ipv4, ipv6| {
            let address = record.address(ipv4, ipv6);
            address.unwrap_or(Ipv4Addr::UNSPECIFIED.into())
        };
        let by_sampler = || self.samplers.get(&record.sampler()?).copied();
        let sampling_rate = by_sampler()
            .or_else(|| record.sampling_rate())
            .or(self.sampling_rate);
        let (started_at, ended_at) = self.times(record, export);
        DecodedFlow {
            source: address(SOURCE_IPV4, SOURCE_IPV6),
            destination: address(DESTINATION_IPV4, DESTINATION_IPV6),
            source_port: port(SOURCE_PORT),
            destination_port: port(DESTINATION_PORT),
            protocol: byte(PROTOCOL),
            octets: record.count(
                OCTETS,
                POST_OCTETS,
                [INITIATOR_OCTETS, RESPONDER_OCTETS],
                TOTAL_OCTETS,
            ),
            packets: record.count(
                PACKETS,
                POST_PACKETS,
                [INITIATOR_PACKETS, RESPONDER_PACKETS],
                TOTAL_PACKETS,
            ),
            started_at,
            ended_at,
            input_interface: interface(INPUT_INTERFACE, INPUT_PHYSICAL_INTERFACE),
            output_interface: interface(OUTPUT_INTERFACE, OUTPUT_PHYSICAL_INTERFACE),
            tcp_flags: number(TCP_FLAGS) as u8,
            tos: byte(TOS),
            sampling_rate: sampling_rate.unwrap_or(1),
        }
    }

    /// When a flow began and ended (`readFlowTimes`), by whichever clock its record uses. Without
    /// one, and when a clock runs ahead, that is when the datagram was sent.
    fn times(&self, record: &Record, export: Export) -> (DateTime<Utc>, DateTime<Utc>) {
        let sent_at_ms = export.sent_at.timestamp_millis();
        let by_uptime = |element| {
            let uptime_ms = record.time(element)?;
            if let Some(uptime_at_export_ms) = export.uptime_ms {
                // Both are the same counter of 32 bits.
                return Some(uptime_to_wall_clock(
                    uptime_ms as u32,
                    uptime_at_export_ms,
                    sent_at_ms,
                ));
            }
            let started_at_ms = record.time(EXPORTER_STARTED_AT).or(self.started_at_ms)?;
            Some(started_at_ms.saturating_add(uptime_ms))
        };
        let read = |milliseconds, seconds, microseconds, nanoseconds, microseconds_ago, uptime| {
            let in_seconds = || Some(record.time(seconds)?.saturating_mul(1000));
            let before_export = || Some(sent_at_ms - record.time(microseconds_ago)? / 1000);
            record
                .time(milliseconds)
                .or_else(in_seconds)
                .or_else(|| record.ntp_time(microseconds))
                .or_else(|| record.ntp_time(nanoseconds))
                .or_else(before_export)
                .or_else(|| by_uptime(uptime))
                .or_else(|| record.time(OBSERVED_AT))
        };
        let start = read(
            START_MILLISECONDS,
            START_SECONDS,
            START_MICROSECONDS,
            START_NANOSECONDS,
            START_MICROSECONDS_AGO,
            START_UPTIME,
        );
        let end = read(
            END_MILLISECONDS,
            END_SECONDS,
            END_MICROSECONDS,
            END_NANOSECONDS,
            END_MICROSECONDS_AGO,
            END_UPTIME,
        );
        let started_at = wall_clock(start, export.sent_at);
        let ended_at = wall_clock(end.or(start), export.sent_at);
        (started_at, ended_at.max(started_at))
    }
}

/// The fields of a record, by their numbers.
struct Record<'a>(Vec<(u16, &'a [u8])>);

impl<'a> Record<'a> {
    /// Takes the next record of a set. None when the set ends in the middle of it.
    fn take(rest: &mut &'a [u8], fields: &[Field]) -> Option<Self> {
        let mut read = Vec::with_capacity(fields.len());
        for field in fields {
            let length = match field.length {
                // A byte says how long it is, or that the two bytes behind it do.
                VARIABLE_LENGTH => match rest.try_get_u8().ok()? {
                    u8::MAX => usize::from(rest.try_get_u16().ok()?),
                    length => usize::from(length),
                },
                length => usize::from(length),
            };
            let (value, after) = rest.split_at_checked(length)?;
            *rest = after;
            if let Some(element) = field.element {
                read.push((element, value));
            }
        }
        Some(Self(read))
    }

    /// The bytes of a field: of the first, in a record that has it twice.
    fn bytes(&self, element: u16) -> Option<&'a [u8]> {
        let mut fields = self.0.iter();
        fields.find_map(|(number, value)| (*number == element).then_some(*value))
    }

    /// A field as a number, which is 0 when it has more bytes than a number has.
    fn number(&self, element: u16) -> Option<u64> {
        let bytes = self.bytes(element).map(|bytes| match bytes.len() {
            0..=8 => bytes,
            _ => &[],
        })?;
        Some(
            bytes
                .iter()
                .fold(0, |number, byte| (number << 8) | u64::from(*byte)),
        )
    }

    /// A field as a time, or as a stretch of it.
    fn time(&self, element: u16) -> Option<i64> {
        self.number(element)
            .map(|number| i64::try_from(number).unwrap_or(i64::MAX))
    }

    /// The milliseconds since 1970 of a field with an NTP timestamp: the seconds since 1900, and
    /// a fraction of 2^32.
    fn ntp_time(&self, element: u16) -> Option<i64> {
        const SECONDS_FROM_1900_TO_1970: i64 = 2_208_988_800;
        let mut timestamp = self.bytes(element).filter(|bytes| bytes.len() == 8)?;
        let seconds = i64::from(timestamp.try_get_u32().ok()?);
        let fraction = i64::from(timestamp.try_get_u32().ok()?);
        Some((seconds - SECONDS_FROM_1900_TO_1970) * 1000 + ((fraction * 1000) >> 32))
    }

    fn address(&self, ipv4: u16, ipv6: u16) -> Option<IpAddr> {
        let ipv4 = self
            .bytes(ipv4)
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok());
        let ipv6 = self
            .bytes(ipv6)
            .and_then(|bytes| <[u8; 16]>::try_from(bytes).ok());
        ipv4.map(IpAddr::from).or(ipv6.map(IpAddr::from))
    }

    /// The bytes or packets of a flow: as they came in, as they left the device, both ways of a
    /// connection through a firewall together, or all since the flow began.
    fn count(&self, came_in: u16, left: u16, both_ways: [u16; 2], total: u16) -> u64 {
        let both_ways = both_ways.map(|element| self.number(element));
        let sum = both_ways
            .iter()
            .flatten()
            .fold(0, |sum: u64, count| sum.saturating_add(*count));
        self.number(came_in)
            .or_else(|| self.number(left))
            .or_else(|| both_ways.iter().any(Option::is_some).then_some(sum))
            .or_else(|| self.number(total))
            .unwrap_or(0)
    }

    /// Which sampler or selector took the packets.
    fn sampler(&self) -> Option<u64> {
        self.number(SAMPLER).or_else(|| self.number(SELECTOR))
    }

    /// Of how many packets the record says one is taken (`readSamplingRate`): in so many words, as
    /// how many are taken and skipped in turn, or as a sample of a population.
    fn sampling_rate(&self) -> Option<u32> {
        let above_zero = |number: Option<u64>| number.filter(|number| *number > 0);
        let interval = self
            .number(SAMPLING_INTERVAL)
            .or_else(|| self.number(SAMPLER_RANDOM_INTERVAL));
        let rate = if let Some(interval) = above_zero(interval) {
            interval as f64
        } else if let Some(sampled) = above_zero(self.number(SAMPLED_PACKETS)) {
            let skipped = self.number(SKIPPED_PACKETS).unwrap_or(0);
            1.0 + skipped as f64 / sampled as f64
        } else {
            let size = above_zero(self.number(SAMPLE_SIZE))?;
            above_zero(self.number(SAMPLE_POPULATION))? as f64 / size as f64
        };
        Some(rate.round().clamp(1.0, MAX_SAMPLING_RATE.into()) as u32)
    }
}

/// Data sets that came before their templates (`pending`).
#[derive(Debug, Default)]
struct WaitingData {
    /// By whose they are, their template, and the order they came in.
    sets: BTreeMap<(Exporter, u16, u64), WaitingSet>,
    /// The same, the oldest first.
    arrivals: BTreeMap<u64, (Exporter, u16)>,
    bytes: usize,
    next: u64,
}

/// A data set, and when its datagram was sent, for the times of its flows.
#[derive(Debug)]
struct WaitingSet {
    data: Vec<u8>,
    export: Export,
    since: DateTime<Utc>,
}

impl WaitingData {
    /// Holds a set until its template arrives. False when there is no more room.
    fn hold(
        &mut self,
        exporter: Exporter,
        template: u16,
        data: &[u8],
        export: Export,
        now: DateTime<Utc>,
    ) -> bool {
        self.drop_old(now);
        let of_template = (exporter, template, 0)..=(exporter, template, u64::MAX);
        if self.bytes + data.len() + BYTES_PER_WAITING_SET > MAX_WAITING_BYTES
            || self.sets.range(of_template).count() >= MAX_WAITING_SETS_PER_TEMPLATE
        {
            return false;
        }
        self.bytes += data.len() + BYTES_PER_WAITING_SET;
        self.arrivals.insert(self.next, (exporter, template));
        self.sets.insert(
            (exporter, template, self.next),
            WaitingSet {
                data: data.to_vec(),
                export,
                since: now,
            },
        );
        self.next += 1;
        true
    }

    /// Takes out what waits for the templates that `exporter` has announced now: option data first,
    /// as what it says, such as a sampling rate, holds for the flows after it.
    fn take(
        &mut self,
        exporter: Exporter,
        templates: &HashMap<u16, Template>,
        now: DateTime<Utc>,
    ) -> Vec<(u16, WaitingSet)> {
        self.drop_old(now);
        let announced = templates.iter().filter(|(_, it)| it.announced_at == now);
        let mut known: Vec<_> = announced
            .flat_map(|(&id, template)| {
                let of_template = (exporter, id, 0)..=(exporter, id, u64::MAX);
                let places = self.sets.range(of_template).map(|(place, _)| *place);
                places.map(|place| (!template.is_options, place))
            })
            .collect();
        known.sort_unstable();
        known
            .into_iter()
            .filter_map(|(_, place)| Some((place.1, self.remove(place)?)))
            .collect()
    }

    fn drop_old(&mut self, now: DateTime<Utc>) {
        while let Some((&number, &(exporter, template))) = self.arrivals.first_key_value() {
            let place = (exporter, template, number);
            let is_fresh = |set: &WaitingSet| now - set.since <= WAITING_TTL;
            if self.sets.get(&place).is_some_and(is_fresh) {
                return;
            }
            self.remove(place);
        }
    }

    fn remove(&mut self, place: (Exporter, u16, u64)) -> Option<WaitingSet> {
        self.arrivals.remove(&place.2);
        let set = self.sets.remove(&place)?;
        self.bytes = self
            .bytes
            .saturating_sub(set.data.len() + BYTES_PER_WAITING_SET);
        Some(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const SOME_FIELDS: [(u16, u16); 3] = [(SOURCE_IPV4, 4), (DESTINATION_IPV4, 4), (PACKETS, 1)];
    /// A flow of 7 packets by a template of `SOME_FIELDS`.
    const RECORD: [u8; 9] = [10, 0, 0, 1, 10, 0, 0, 2, 7];

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_000_000 + seconds, 0).unwrap_or_default()
    }

    fn set(number: u16, body: &[u8]) -> Vec<u8> {
        let length = u16::try_from(body.len() + 4).unwrap_or(u16::MAX);
        [&number.to_be_bytes(), &length.to_be_bytes(), body].concat()
    }

    fn template(id: u16, fields: &[(u16, u16)]) -> Vec<u8> {
        let mut body = id.to_be_bytes().to_vec();
        body.extend(
            u16::try_from(fields.len())
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        for (element, length) in fields {
            body.extend(element.to_be_bytes());
            body.extend(length.to_be_bytes());
        }
        set(V9_TEMPLATES, &body)
    }

    fn router(number: u32) -> Exporter {
        Exporter {
            address: Ipv4Addr::from(number).into(),
            port: 2055,
            version: NETFLOW_V9,
            domain: number,
        }
    }

    /// Reads a datagram of `exporter` with `sets`.
    fn decode(
        decoder: &mut TemplateDecoder,
        exporter: Exporter,
        sets: &[Vec<u8>],
        now: DateTime<Utc>,
    ) -> Option<Decoded> {
        let sets = sets.concat();
        let sender = (exporter.address, exporter.port);
        let domain = exporter.domain.to_be_bytes();
        if exporter.version == IPFIX {
            let length = u16::try_from(16 + sets.len()).unwrap_or(u16::MAX);
            let header = [&[0, 10][..], &length.to_be_bytes(), &[0; 8], &domain].concat();
            decoder.decode_ipfix(&[header, sets].concat(), sender, now)
        } else {
            let header = [&[0, 9][..], &[0; 14], &domain].concat();
            decoder.decode_v9(&[header, sets].concat(), sender, now)
        }
    }

    /// The same, and says how many flows it brought, and how many data sets wait.
    fn read(
        decoder: &mut TemplateDecoder,
        exporter: Exporter,
        sets: &[Vec<u8>],
        now: DateTime<Utc>,
    ) -> Option<(usize, usize)> {
        let decoded = decode(decoder, exporter, sets, now)?;
        Some((decoded.flows.len(), decoded.waiting_for_template))
    }

    #[test]
    fn a_template_is_forgotten_half_an_hour_after_it_was_last_announced() {
        let decoder = &mut TemplateDecoder::default();
        let announced = template(256, &SOME_FIELDS);
        assert_eq!(
            read(decoder, router(1), std::slice::from_ref(&announced), at(0)),
            Some((0, 0))
        );
        // That its data keeps coming says nothing of whether it still holds.
        for minutes in [1, 29, 30] {
            let read = read(decoder, router(1), &[set(256, &RECORD)], at(minutes * 60));
            assert_eq!(read, Some((1, 0)), "after {minutes} minutes");
        }
        let late = read(decoder, router(1), &[set(256, &RECORD)], at(30 * 60 + 1));
        assert_eq!(late, Some((0, 1)));
        // Announced again, it reads what waited too.
        let sets = [announced, set(256, &RECORD)];
        assert_eq!(read(decoder, router(1), &sets, at(31 * 60)), Some((2, 0)));
    }

    #[test]
    fn an_exporter_keeps_its_newest_templates_and_none_with_too_many_fields() {
        let decoder = &mut TemplateDecoder::default();
        for index in 0..500 {
            let sets = [template(256 + index, &SOME_FIELDS)];
            read(decoder, router(1), &sets, at(index.into()));
        }
        assert_eq!(decoder.templates, MAX_TEMPLATES_PER_EXPORTER);
        let data = [set(256, &RECORD), set(755, &RECORD)];
        assert_eq!(read(decoder, router(1), &data, at(500)), Some((1, 1)));

        let too_many = vec![(PACKETS, 1); MAX_FIELDS_PER_TEMPLATE + 1];
        let sets = [template(300, &too_many), set(300, &[0; 600])];
        let decoder = &mut TemplateDecoder::default();
        assert_eq!(read(decoder, router(1), &sets, at(0)), Some((0, 1)));
        assert_eq!(decoder.templates, 0);
    }

    /// How many fields are kept of each of an exporter's templates.
    fn kept_fields(decoder: &TemplateDecoder, exporter: Exporter) -> Vec<usize> {
        let state = decoder.exporters.get(&exporter);
        let templates = state.into_iter().flat_map(|state| state.templates.values());
        templates.map(|template| template.fields.len()).collect()
    }

    /// A template may have fields that no record has a byte of, such as what an option is about.
    /// Kept, each of them would be gone through with every record, however short the records are.
    #[test]
    fn a_field_without_a_byte_is_read_past_and_not_kept() {
        let body =
            |numbers: &[u16]| -> Vec<u8> { numbers.iter().flat_map(|n| n.to_be_bytes()).collect() };
        let v9 = router(1);
        let ipfix = Exporter {
            version: IPFIX,
            ..v9
        };

        // `SOME_FIELDS`, with fields of no bytes before, between and behind them.
        let fields = [
            &[PACKETS, 0, 61, 0, SOURCE_IPV4, 4, 61, 0][..],
            &[DESTINATION_IPV4, 4, PACKETS, 1, PACKETS, 0],
        ]
        .concat();
        // A vendor's field has the vendor's number behind it.
        let and_a_vendor_s = [&fields[..], &[ENTERPRISE_BIT | 7, 0, 0, 9]].concat();
        for (exporter, number, count, fields) in [
            (v9, V9_TEMPLATES, 7, fields),
            (ipfix, IPFIX_TEMPLATES, 8, and_a_vendor_s),
        ] {
            let version = exporter.version;
            let announced = set(number, &body(&[&[256, count], &fields[..]].concat()));
            let decoder = &mut TemplateDecoder::default();
            let decoded = decode(decoder, exporter, &[announced, set(256, &RECORD)], at(0));
            let flows: Vec<_> = decoded
                .iter()
                .flat_map(|decoded| &decoded.flows)
                .map(|flow| (flow.source, flow.destination, flow.packets))
                .collect();
            let [from, to] = [[10, 0, 0, 1], [10, 0, 0, 2]].map(IpAddr::from);
            assert_eq!(flows, [(from, to, 7)], "version {version}");
            assert_eq!(kept_fields(decoder, exporter), [3], "version {version}");
        }

        // An option that says of the device itself, with no byte for which, that it takes 1 of 100.
        for (exporter, number, counts) in [
            (v9, V9_OPTION_TEMPLATES, [4, 8]),
            (ipfix, IPFIX_OPTION_TEMPLATES, [3, 1]),
        ] {
            let version = exporter.version;
            let fields = [1, 0, SAMPLING_INTERVAL, 4, 61, 0];
            let sets = [
                set(number, &body(&[&[257], &counts[..], &fields].concat())),
                set(257, &[0, 0, 0, 100]),
            ];
            let decoder = &mut TemplateDecoder::default();
            assert_eq!(read(decoder, exporter, &sets, at(0)), Some((0, 0)));
            let state = decoder.exporters.get(&exporter);
            let rate = state.and_then(|state| state.itself.sampling_rate);
            assert_eq!(rate, Some(100), "version {version}");
            assert_eq!(kept_fields(decoder, exporter), [1], "version {version}");
        }
    }

    /// A flow takes many times the bytes that its record has, so what has waited is not all read at
    /// once however short its records are.
    #[test]
    fn what_has_waited_is_read_up_to_a_number_of_flows() -> Result<(), String> {
        let decoder = &mut TemplateDecoder::default();
        let records = vec![1; 60_000];
        let templates = [256, 257].map(|id| template(id, &[(PACKETS, 1)]));
        for id in [256, 257] {
            for _ in 0..MAX_WAITING_SETS_PER_TEMPLATE {
                let waits = read(decoder, router(1), &[set(id, &records)], at(0));
                assert_eq!(waits, Some((0, 1)));
            }
        }
        let (flows, _) = read(decoder, router(1), &templates, at(1)).ok_or("not read")?;
        let most = MAX_WAITED_FLOWS + records.len();
        assert!((MAX_WAITED_FLOWS..most).contains(&flows), "{flows}");
        // Nothing of it waits on.
        assert!(decoder.waiting.sets.is_empty());
        assert_eq!(read(decoder, router(1), &templates, at(2)), Some((0, 0)));
        Ok(())
    }

    /// Each announcement went through all that waits for the exporter's other templates: with so
    /// much of it, for minutes.
    #[test]
    fn an_announcement_looks_only_at_what_waits_for_its_templates() {
        let decoder = &mut TemplateDecoder::default();
        let others: Vec<_> = (300..4300).map(|id| set(id, &[])).collect();
        for _ in 0..8 {
            read(decoder, router(1), &others, at(0));
        }
        let waiting = decoder.waiting.sets.len();
        assert_eq!(waiting, 8 * others.len());

        let announced = [template(256, &SOME_FIELDS)];
        let begun = Instant::now();
        for number in 0..10_000 {
            assert_eq!(read(decoder, router(1), &announced, at(1)), Some((0, 0)));
            let took = begun.elapsed();
            assert!(took < Duration::from_secs(20), "{number} took {took:?}");
        }
        assert_eq!(decoder.waiting.sets.len(), waiting);
    }

    #[test]
    fn the_exporters_heard_from_longest_ago_make_room() {
        let decoder = &mut TemplateDecoder::default();
        let templates: Vec<_> = (256..356).map(|id| template(id, &SOME_FIELDS)).collect();
        for number in 1..=40 {
            read(decoder, router(number), &templates, at(0));
        }
        assert_eq!(decoder.templates, MAX_TEMPLATES);
        // The first is heard from again, so the second makes room for one more.
        let data = [set(256, &RECORD)];
        assert_eq!(read(decoder, router(1), &data, at(1)), Some((1, 0)));
        read(decoder, router(41), &templates, at(2));
        assert_eq!(decoder.templates, MAX_TEMPLATES);
        let after = [1, 2, 3].map(|number| read(decoder, router(number), &data, at(3)));
        assert_eq!(after, [Some((1, 0)), Some((0, 1)), Some((1, 0))]);

        // Those of whom only a sampling rate is known are as many as `MAX_EXPORTERS`.
        let decoder = &mut TemplateDecoder::default();
        let sets = [
            // One field, which is what the option is about too: the sampling rate.
            set(IPFIX_OPTION_TEMPLATES, &[1, 0, 0, 1, 0, 1, 0, 34, 0, 4]),
            set(256, &[0, 0, 0, 100]),
            // Takes the option templates back.
            set(IPFIX_OPTION_TEMPLATES, &[0, 3, 0, 0]),
        ];
        let count = u32::try_from(MAX_EXPORTERS).unwrap_or(u32::MAX);
        let version = IPFIX;
        for number in 1..=count + 1 {
            let exporter = Exporter {
                version,
                ..router(number)
            };
            read(decoder, exporter, &sets, at(0));
        }
        assert_eq!(
            (decoder.templates, decoder.exporters.len()),
            (0, MAX_EXPORTERS)
        );
        let is_known = |number| {
            let exporter = Exporter {
                version,
                ..router(number)
            };
            decoder.exporters.contains_key(&exporter)
        };
        assert_eq!([1, 2, count + 1].map(is_known), [false, true, true]);
    }

    #[test]
    fn data_waits_for_its_template_up_to_ten_minutes_and_within_bounds() {
        let announced = [template(256, &SOME_FIELDS)];
        let data = [set(256, &RECORD)];

        let decoder = &mut TemplateDecoder::default();
        for _ in 0..MAX_WAITING_SETS_PER_TEMPLATE {
            assert_eq!(read(decoder, router(1), &data, at(0)), Some((0, 1)));
        }
        // One more finds no room, but another template's data does.
        assert_eq!(read(decoder, router(1), &data, at(0)), Some((0, 0)));
        assert_eq!(
            read(decoder, router(1), &[set(257, &RECORD)], at(0)),
            Some((0, 1))
        );
        let read_now = read(decoder, router(1), &announced, at(600));
        assert_eq!(read_now, Some((MAX_WAITING_SETS_PER_TEMPLATE, 0)));
        assert_eq!(decoder.waiting.sets.len(), 1);

        let decoder = &mut TemplateDecoder::default();
        read(decoder, router(1), &data, at(0));
        assert_eq!(read(decoder, router(1), &announced, at(601)), Some((0, 0)));
        assert_eq!(decoder.waiting.bytes, 0);
        assert!(decoder.waiting.arrivals.is_empty());

        // All exporters share the room.
        let decoder = &mut TemplateDecoder::default();
        let big = vec![0; 60_000];
        let waiting: usize = (0..100)
            .filter_map(|domain| read(decoder, router(domain), &[set(256, &big)], at(0)))
            .map(|(_, waiting)| waiting)
            .sum();
        let room = MAX_WAITING_BYTES / (big.len() + BYTES_PER_WAITING_SET);
        assert_eq!(waiting, room);
        // What is too old makes room again.
        assert_eq!(
            read(decoder, router(1), &[set(256, &big)], at(601)),
            Some((0, 1))
        );
        assert_eq!(decoder.waiting.sets.len(), 1);
    }
}
