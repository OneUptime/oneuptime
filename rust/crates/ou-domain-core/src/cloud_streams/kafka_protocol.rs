//! The few Kafka protocol messages a partition reader needs (Node's
//! `CloudConnection/Kafka/KafkaProtocol.ts`, #14928).
//!
//! Azure Event Hubs takes Kafka clients on its namespace's own host, port 9093 (Standard tier
//! and up), and OneUptime reads a connection's event hubs that way - one partition at a time,
//! from the offset it read to last, with no consumer group to join. That is six requests of
//! the Apache Kafka protocol, each in one version every Kafka 1.0 broker and Event Hubs takes:
//!
//! ```text
//! ApiVersions (18) v0        what the broker takes
//! SaslHandshake (17) v1      the SASL mechanism: OAUTHBEARER
//! SaslAuthenticate (36) v0   the Entra token
//! Metadata (3) v1            the event hub's partitions and their leader
//! ListOffsets (2) v1         a partition's earliest and latest offsets
//! Fetch (1) v4               a partition's record batches from an offset
//! ```
//!
//! Every request is framed as its size, then a v1 header (api key, version, correlation id,
//! client id) and its body; every response as its size, the correlation id, and its body. A
//! fetch answers record batches in the v2 format (magic 2: varints, CRC-32C over the batch) -
//! older message sets (magic 0 and 1) are read too - and the last batch may be cut off by the
//! fetch's byte limit: it is left for the next fetch.
//!
//! Nothing here opens a socket; every read is bounded by the bytes it is given, and malformed
//! bytes are a [`KafkaProtocolError`].

use ou_telemetry::decompress::{gunzip, DecompressError};

/// Bytes that are not a message this reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaProtocolError(pub String);

impl std::fmt::Display for KafkaProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KafkaProtocolError {}

fn error(message: impl Into<String>) -> KafkaProtocolError {
    KafkaProtocolError(message.into())
}

/// Fetch.
pub const API_KEY_FETCH: i16 = 1;
/// ListOffsets.
pub const API_KEY_LIST_OFFSETS: i16 = 2;
/// Metadata.
pub const API_KEY_METADATA: i16 = 3;
/// SaslHandshake.
pub const API_KEY_SASL_HANDSHAKE: i16 = 17;
/// ApiVersions.
pub const API_KEY_API_VERSIONS: i16 = 18;
/// SaslAuthenticate.
pub const API_KEY_SASL_AUTHENTICATE: i16 = 36;

/// The version of each request OneUptime sends (`KAFKA_REQUEST_VERSIONS`).
pub fn request_version(api_key: i16) -> i16 {
    match api_key {
        API_KEY_FETCH => 4,
        API_KEY_LIST_OFFSETS | API_KEY_METADATA | API_KEY_SASL_HANDSHAKE => 1,
        _ => 0,
    }
}

/// ListOffsets' timestamp for a partition's first offset.
pub const EARLIEST_OFFSET: i64 = -2;
/// And for its next one.
pub const LATEST_OFFSET: i64 = -1;

/// No error.
pub const KAFKA_ERROR_NONE: i16 = 0;
/// The offset asked is no longer, or not yet, the partition's.
pub const KAFKA_ERROR_OFFSET_OUT_OF_RANGE: i16 = 1;
/// The token may not read the event hub.
pub const KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED: i16 = 29;

// ---- Writing ------------------------------------------------------------------------------

/// Writes a message's fields, big-endian, as the protocol carries them (`KafkaWriter`).
#[derive(Debug, Default)]
pub struct KafkaWriter {
    bytes: Vec<u8>,
}

impl KafkaWriter {
    /// An empty message.
    pub fn new() -> Self {
        Self::default()
    }

    /// A signed byte.
    pub fn int8(&mut self, value: i8) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// A signed 16-bit integer.
    pub fn int16(&mut self, value: i16) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// A signed 32-bit integer.
    pub fn int32(&mut self, value: i32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// A signed 64-bit integer.
    pub fn int64(&mut self, value: i64) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// A string: its length as a 16-bit integer and its UTF-8, or -1 for none.
    pub fn string(&mut self, value: Option<&str>) -> Result<&mut Self, KafkaProtocolError> {
        let Some(value) = value else {
            return Ok(self.int16(-1));
        };
        let length =
            i16::try_from(value.len()).map_err(|_| error("A string too long to write."))?;
        self.int16(length);
        self.bytes.extend_from_slice(value.as_bytes());
        Ok(self)
    }

    /// Bytes: their length as a 32-bit integer and the bytes, or -1 for none.
    pub fn bytes(&mut self, value: Option<&[u8]>) -> Result<&mut Self, KafkaProtocolError> {
        let Some(value) = value else {
            return Ok(self.int32(-1));
        };
        let length = i32::try_from(value.len()).map_err(|_| error("Bytes too long to write."))?;
        self.int32(length);
        self.bytes.extend_from_slice(value);
        Ok(self)
    }

    /// An array's count, before its items are written.
    pub fn array_count(&mut self, count: usize) -> Result<&mut Self, KafkaProtocolError> {
        let count = i32::try_from(count).map_err(|_| error("An array too long to write."))?;
        Ok(self.int32(count))
    }

    /// Bytes as they are.
    pub fn raw(&mut self, value: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(value);
        self
    }

    /// What was written.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

// ---- Reading ------------------------------------------------------------------------------

/// Reads a message's fields, each bounded by the bytes it is given (`KafkaReader`).
#[derive(Debug, Clone)]
pub struct KafkaReader<'a> {
    buffer: &'a [u8],
    offset: usize,
}

impl<'a> KafkaReader<'a> {
    /// Reads `buffer` from `offset`.
    pub fn new(buffer: &'a [u8], offset: usize) -> Self {
        Self { buffer, offset }
    }

    /// Where it is.
    pub fn position(&self) -> usize {
        self.offset
    }

    /// What is left.
    pub fn remaining(&self) -> usize {
        self.buffer.len().saturating_sub(self.offset)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], KafkaProtocolError> {
        let end = self
            .offset
            .checked_add(length)
            .filter(|end| *end <= self.buffer.len())
            .ok_or_else(|| error("The message ends before what it says it holds."))?;
        let taken = self
            .buffer
            .get(self.offset..end)
            .ok_or_else(|| error("The message ends before what it says it holds."))?;
        self.offset = end;
        Ok(taken)
    }

    fn array_of<const N: usize>(&mut self) -> Result<[u8; N], KafkaProtocolError> {
        let taken = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(taken);
        Ok(out)
    }

    /// A signed byte.
    pub fn int8(&mut self) -> Result<i8, KafkaProtocolError> {
        Ok(i8::from_be_bytes(self.array_of::<1>()?))
    }

    /// A signed 16-bit integer.
    pub fn int16(&mut self) -> Result<i16, KafkaProtocolError> {
        Ok(i16::from_be_bytes(self.array_of::<2>()?))
    }

    /// A signed 32-bit integer.
    pub fn int32(&mut self) -> Result<i32, KafkaProtocolError> {
        Ok(i32::from_be_bytes(self.array_of::<4>()?))
    }

    /// An unsigned 32-bit integer.
    pub fn uint32(&mut self) -> Result<u32, KafkaProtocolError> {
        Ok(u32::from_be_bytes(self.array_of::<4>()?))
    }

    /// A signed 64-bit integer.
    pub fn int64(&mut self) -> Result<i64, KafkaProtocolError> {
        Ok(i64::from_be_bytes(self.array_of::<8>()?))
    }

    /// A string, or none for -1.
    pub fn string(&mut self) -> Result<Option<String>, KafkaProtocolError> {
        let length = self.int16()?;
        if length == -1 {
            return Ok(None);
        }
        let length =
            usize::try_from(length).map_err(|_| error("A string of a negative length."))?;
        let bytes = self.take(length)?;
        Ok(Some(String::from_utf8_lossy(bytes).into_owned()))
    }

    /// Bytes, or none for -1.
    pub fn bytes(&mut self) -> Result<Option<&'a [u8]>, KafkaProtocolError> {
        let length = self.int32()?;
        if length == -1 {
            return Ok(None);
        }
        let length = usize::try_from(length).map_err(|_| error("Bytes of a negative length."))?;
        Ok(Some(self.take(length)?))
    }

    /// An array's count, at most `limit`: a count past it is no message this reads; none for
    /// -1.
    pub fn array_count(&mut self, limit: usize) -> Result<Option<usize>, KafkaProtocolError> {
        let count = self.int32()?;
        if count == -1 {
            return Ok(None);
        }
        match usize::try_from(count) {
            Ok(count) if count <= limit => Ok(Some(count)),
            _ => Err(error(format!(
                "An array of {count} items is past what this reads."
            ))),
        }
    }

    /// A zigzag varint of up to 64 bits: records' lengths and deltas.
    pub fn varint(&mut self) -> Result<i64, KafkaProtocolError> {
        let mut result: u64 = 0;
        for index in 0..10u32 {
            let [byte] = self.array_of::<1>()?;
            result |= u64::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                // Zigzag: 0, -1, 1, -2, 2 ...
                let magnitude = i64::try_from(result >> 1)
                    .map_err(|_| error("A varint past what this reads."))?;
                return Ok(if result & 1 == 1 {
                    -magnitude - 1
                } else {
                    magnitude
                });
            }
        }
        Err(error("A varint longer than ten bytes."))
    }

    /// The next `length` bytes.
    pub fn slice(&mut self, length: usize) -> Result<&'a [u8], KafkaProtocolError> {
        self.take(length)
    }

    /// Skips `length` bytes.
    pub fn skip(&mut self, length: usize) -> Result<(), KafkaProtocolError> {
        self.take(length).map(|_| ())
    }
}

// ---- CRC-32C, the checksum of a v2 record batch ---------------------------------------------

const fn crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                (value >> 1) ^ 0x82f6_3b78
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

const CRC32C_TABLE: [u32; 256] = crc32c_table();

/// CRC-32C (Castagnoli) of `data` (`crc32c`).
pub fn crc32c(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for byte in data {
        let index = ((crc ^ u32::from(*byte)) & 0xff) as usize;
        crc = CRC32C_TABLE[index] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

// ---- Requests -----------------------------------------------------------------------------

/// One request as it goes on the wire: its size, its header and its body (`frameRequest`).
pub fn frame_request(
    api_key: i16,
    api_version: i16,
    correlation_id: i32,
    client_id: &str,
    body: &[u8],
) -> Result<Vec<u8>, KafkaProtocolError> {
    let mut message = KafkaWriter::new();
    message
        .int16(api_key)
        .int16(api_version)
        .int32(correlation_id)
        .string(Some(client_id))?
        .raw(body);
    let message = message.into_bytes();
    let length = i32::try_from(message.len()).map_err(|_| error("A request too long to send."))?;
    let mut framed = KafkaWriter::new();
    framed.int32(length).raw(&message);
    Ok(framed.into_bytes())
}

/// A SaslHandshake's body: the mechanism.
pub fn encode_sasl_handshake(mechanism: &str) -> Result<Vec<u8>, KafkaProtocolError> {
    let mut writer = KafkaWriter::new();
    writer.string(Some(mechanism))?;
    Ok(writer.into_bytes())
}

/// A SaslAuthenticate's body: the mechanism's bytes.
pub fn encode_sasl_authenticate(auth_bytes: &[u8]) -> Result<Vec<u8>, KafkaProtocolError> {
    let mut writer = KafkaWriter::new();
    writer.bytes(Some(auth_bytes))?;
    Ok(writer.into_bytes())
}

/// The OAUTHBEARER mechanism's one message (RFC 7628): the token, as a GS2 header and a bearer
/// field.
pub fn oauth_bearer_initial_response(token: &str) -> Vec<u8> {
    format!("n,,\u{1}auth=Bearer {token}\u{1}\u{1}").into_bytes()
}

/// A Metadata request's body: the topics asked about.
pub fn encode_metadata(topics: &[&str]) -> Result<Vec<u8>, KafkaProtocolError> {
    let mut writer = KafkaWriter::new();
    writer.array_count(topics.len())?;
    for topic in topics {
        writer.string(Some(topic))?;
    }
    Ok(writer.into_bytes())
}

/// A ListOffsets request's body: each partition of `topic` at `timestamp`
/// ([`EARLIEST_OFFSET`], [`LATEST_OFFSET`]).
pub fn encode_list_offsets(
    topic: &str,
    partitions: &[i32],
    timestamp: i64,
) -> Result<Vec<u8>, KafkaProtocolError> {
    let mut writer = KafkaWriter::new();
    writer.int32(-1).array_count(1)?.string(Some(topic))?;
    writer.array_count(partitions.len())?;
    for partition in partitions {
        writer.int32(*partition).int64(timestamp);
    }
    Ok(writer.into_bytes())
}

/// One partition a fetch asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchPartitionRequest {
    /// The partition.
    pub partition: i32,
    /// The offset to read from.
    pub offset: i64,
    /// The most bytes of it.
    pub max_bytes: i32,
}

/// A Fetch request's body: partitions of `topic`, from their offsets.
pub fn encode_fetch(
    topic: &str,
    partitions: &[FetchPartitionRequest],
    max_wait_ms: i32,
    min_bytes: i32,
    max_bytes: i32,
) -> Result<Vec<u8>, KafkaProtocolError> {
    let mut writer = KafkaWriter::new();
    writer
        .int32(-1)
        .int32(max_wait_ms)
        .int32(min_bytes)
        .int32(max_bytes)
        // Read uncommitted: Event Hubs has no transactions.
        .int8(0)
        .array_count(1)?
        .string(Some(topic))?;
    writer.array_count(partitions.len())?;
    for partition in partitions {
        writer
            .int32(partition.partition)
            .int64(partition.offset)
            .int32(partition.max_bytes);
    }
    Ok(writer.into_bytes())
}

// ---- Responses ----------------------------------------------------------------------------

/// What versions of one request a broker takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiVersionRange {
    /// The request.
    pub api_key: i16,
    /// Its oldest version taken.
    pub min_version: i16,
    /// Its newest.
    pub max_version: i16,
}

/// An ApiVersions answer: its error, and what the broker takes.
pub fn decode_api_versions(body: &[u8]) -> Result<(i16, Vec<ApiVersionRange>), KafkaProtocolError> {
    let mut reader = KafkaReader::new(body, 0);
    let error_code = reader.int16()?;
    let mut versions = Vec::new();
    for _ in 0..reader.array_count(1000)?.unwrap_or(0) {
        versions.push(ApiVersionRange {
            api_key: reader.int16()?,
            min_version: reader.int16()?,
            max_version: reader.int16()?,
        });
    }
    Ok((error_code, versions))
}

/// A SaslHandshake answer: its error, and the mechanisms the broker takes.
pub fn decode_sasl_handshake(body: &[u8]) -> Result<(i16, Vec<String>), KafkaProtocolError> {
    let mut reader = KafkaReader::new(body, 0);
    let error_code = reader.int16()?;
    let mut mechanisms = Vec::new();
    for _ in 0..reader.array_count(100)?.unwrap_or(0) {
        if let Some(mechanism) = reader.string()?.filter(|mechanism| !mechanism.is_empty()) {
            mechanisms.push(mechanism);
        }
    }
    Ok((error_code, mechanisms))
}

/// A SaslAuthenticate answer: its error, and what it says.
pub fn decode_sasl_authenticate(body: &[u8]) -> Result<(i16, String), KafkaProtocolError> {
    let mut reader = KafkaReader::new(body, 0);
    let error_code = reader.int16()?;
    let message = reader.string()?.unwrap_or_default();
    Ok((error_code, message))
}

/// A broker of a Metadata answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaBroker {
    /// Its id.
    pub node_id: i32,
    /// Its host.
    pub host: String,
    /// Its port.
    pub port: i32,
}

/// A partition of a Metadata answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KafkaPartitionMetadata {
    /// Its error.
    pub error_code: i16,
    /// The partition.
    pub partition: i32,
    /// The broker that leads it.
    pub leader: i32,
}

/// A topic of a Metadata answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaTopicMetadata {
    /// Its error.
    pub error_code: i16,
    /// The topic (the event hub).
    pub topic: String,
    /// Its partitions.
    pub partitions: Vec<KafkaPartitionMetadata>,
}

/// A Metadata v1 answer: the brokers, and the topics asked about.
pub fn decode_metadata(
    body: &[u8],
) -> Result<(Vec<KafkaBroker>, Vec<KafkaTopicMetadata>), KafkaProtocolError> {
    let mut reader = KafkaReader::new(body, 0);
    let mut brokers = Vec::new();
    for _ in 0..reader.array_count(1000)?.unwrap_or(0) {
        let node_id = reader.int32()?;
        let host = reader.string()?.unwrap_or_default();
        let port = reader.int32()?;
        reader.string()?; // rack
        brokers.push(KafkaBroker {
            node_id,
            host,
            port,
        });
    }
    reader.int32()?; // controller id
    let mut topics = Vec::new();
    for _ in 0..reader.array_count(1000)?.unwrap_or(0) {
        let error_code = reader.int16()?;
        let topic = reader.string()?.unwrap_or_default();
        reader.int8()?; // is internal
        let mut partitions = Vec::new();
        for _ in 0..reader.array_count(1024)?.unwrap_or(0) {
            let partition = KafkaPartitionMetadata {
                error_code: reader.int16()?,
                partition: reader.int32()?,
                leader: reader.int32()?,
            };
            for _ in 0..reader.array_count(1000)?.unwrap_or(0) {
                reader.int32()?; // replicas
            }
            for _ in 0..reader.array_count(1000)?.unwrap_or(0) {
                reader.int32()?; // in sync
            }
            partitions.push(partition);
        }
        topics.push(KafkaTopicMetadata {
            error_code,
            topic,
            partitions,
        });
    }
    Ok((brokers, topics))
}

/// A partition's offset, of a ListOffsets answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KafkaPartitionOffset {
    /// The partition.
    pub partition: i32,
    /// Its error.
    pub error_code: i16,
    /// The offset.
    pub offset: i64,
}

/// A ListOffsets v1 answer: each partition's offset.
pub fn decode_list_offsets(body: &[u8]) -> Result<Vec<KafkaPartitionOffset>, KafkaProtocolError> {
    let mut reader = KafkaReader::new(body, 0);
    let mut offsets = Vec::new();
    for _ in 0..reader.array_count(100)?.unwrap_or(0) {
        reader.string()?; // topic
        for _ in 0..reader.array_count(1024)?.unwrap_or(0) {
            let partition = reader.int32()?;
            let error_code = reader.int16()?;
            reader.int64()?; // timestamp
            let offset = reader.int64()?;
            offsets.push(KafkaPartitionOffset {
                partition,
                error_code,
                offset,
            });
        }
    }
    Ok(offsets)
}

/// One record of a fetch: its offset, its time, and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaRecord {
    /// Its offset.
    pub offset: i64,
    /// When it was written, in epoch milliseconds.
    pub timestamp_ms: i64,
    /// Its value; none for a null value.
    pub value: Option<Vec<u8>>,
}

/// Batches whose events could not be read, which are passed over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SkippedBatches {
    /// How many.
    pub count: u32,
    /// The offset the first one starts at, and what kept it from being read.
    pub first: Option<(i64, &'static str)>,
}

impl SkippedBatches {
    fn add(&mut self, offset: i64, why: &'static str) {
        self.count += 1;
        self.first = self.first.or(Some((offset, why)));
    }
}

/// One partition of a fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaFetchedPartition {
    /// The partition.
    pub partition: i32,
    /// Its error.
    pub error_code: i16,
    /// The offset of its next record yet to be written.
    pub high_watermark: i64,
    /// The records read.
    pub records: Vec<KafkaRecord>,
    /// The offset to fetch from next: past the last whole batch read - which may be past the
    /// last record, when a batch held only control records or records compacted away.
    pub next_offset: Option<i64>,
    /// The batches passed over.
    pub skipped: SkippedBatches,
}

/// What a record set held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordSet {
    /// The records.
    pub records: Vec<KafkaRecord>,
    /// The offset to fetch from next.
    pub next_offset: Option<i64>,
    /// The batches passed over.
    pub skipped: SkippedBatches,
}

/// A Fetch v4 answer: how long the broker asks the reader to wait, and each partition. Once its
/// batches came to more than [`MAX_DECOMPRESSED_FETCH_BYTES`], the rest is left for the next
/// fetch, and a partition of which nothing was read is not among those returned.
pub fn decode_fetch(body: &[u8]) -> Result<(i32, Vec<KafkaFetchedPartition>), KafkaProtocolError> {
    let mut reader = KafkaReader::new(body, 0);
    let throttle_time_ms = reader.int32()?;
    let mut partitions = Vec::new();
    let mut unpacked = 0;
    for _ in 0..reader.array_count(100)?.unwrap_or(0) {
        reader.string()?; // topic
        for _ in 0..reader.array_count(1024)?.unwrap_or(0) {
            let partition = reader.int32()?;
            let error_code = reader.int16()?;
            let high_watermark = reader.int64()?;
            reader.int64()?; // last stable offset
            for _ in 0..reader.array_count(100_000)?.unwrap_or(0) {
                reader.int64()?; // aborted transactions
                reader.int64()?;
            }
            let set = match reader.bytes()?.filter(|records| !records.is_empty()) {
                Some(_) if unpacked > MAX_DECOMPRESSED_FETCH_BYTES => continue,
                Some(records) => decode_record_set(records, &mut unpacked)?,
                None => RecordSet::default(),
            };
            partitions.push(KafkaFetchedPartition {
                partition,
                error_code,
                high_watermark,
                records: set.records,
                next_offset: set.next_offset,
                skipped: set.skipped,
            });
        }
    }
    Ok((throttle_time_ms, partitions))
}

const COMPRESSION_NONE: i16 = 0;
const COMPRESSION_GZIP: i16 = 1;
const CONTROL_BATCH: i16 = 0x20;
/// A batch's records, once decompressed, are at most this many bytes.
pub const MAX_DECOMPRESSED_BATCH_BYTES: usize = 16 * 1024 * 1024;
/// What the batches of one answer may come to in memory before the rest is left for the next
/// fetch. An answer whose batches are not packed never comes to as much.
pub const MAX_DECOMPRESSED_FETCH_BYTES: usize = 32 * 1024 * 1024;

const DAMAGED: &str = "is damaged";
const TOO_LARGE: &str = "is larger than OneUptime takes";
const PACKED_OTHERWISE: &str = "is packed in a way that OneUptime does not read";

/// The records of a fetch's record set, every whole batch of it: v2 batches, and v0 and v1
/// message sets. A batch the set cuts off at its end is left for the next fetch
/// (`decodeRecordSet`), and so is what stands behind [`MAX_DECOMPRESSED_FETCH_BYTES`]: what the
/// batches come to is added to `unpacked`.
pub fn decode_record_set(
    data: &[u8],
    unpacked: &mut usize,
) -> Result<RecordSet, KafkaProtocolError> {
    let mut set = RecordSet::default();
    let mut position = 0usize;
    // A batch's header up to its magic byte: base offset, length, epoch.
    while data.len().saturating_sub(position) >= 17 && *unpacked <= MAX_DECOMPRESSED_FETCH_BYTES {
        let mut header = KafkaReader::new(data, position);
        let base_offset = header.int64()?;
        let length = header.int32()?;
        let length = usize::try_from(length).map_err(|_| error("A batch of a negative length."))?;
        // Cut off by the fetch's limit: left for the next fetch.
        if data.len() - position - 12 < length {
            break;
        }
        let batch = data
            .get(position + 12..position + 12 + length)
            .ok_or_else(|| error("The message ends before what it says it holds."))?;
        let magic = batch.get(4).map_or(-1, |byte| i8::from_be_bytes([*byte]));
        match magic {
            2 => {
                let (records, last_offset) = decode_batch_v2(base_offset, batch, unpacked)?;
                match records {
                    Ok(records) => set.records.extend(records),
                    Err(why) => set.skipped.add(base_offset, why),
                }
                set.next_offset = Some(last_offset + 1);
            }
            0 | 1 => {
                match decode_message_v0_v1(base_offset, batch, magic)? {
                    Some(record) => set.records.push(record),
                    None => set.skipped.add(base_offset, PACKED_OTHERWISE),
                }
                set.next_offset = Some(base_offset + 1);
            }
            other => return Err(error(format!("A batch of magic {other}."))),
        }
        position += 12 + length;
    }
    Ok(set)
}

/// A v2 batch's records, or what keeps them from being read, and the offset of the last one. What
/// it comes to is added to `unpacked`.
fn decode_batch_v2(
    base_offset: i64,
    batch: &[u8],
    unpacked: &mut usize,
) -> Result<(Result<Vec<KafkaRecord>, &'static str>, i64), KafkaProtocolError> {
    let mut reader = KafkaReader::new(batch, 0);
    reader.int32()?; // partition leader epoch
    reader.int8()?; // magic
    let crc = reader.uint32()?;
    let checked = batch
        .get(reader.position()..)
        .ok_or_else(|| error("The message ends before what it says it holds."))?;
    let attributes = reader.int16()?;
    let last_offset_delta = reader.int32()?;
    let base_timestamp = reader.int64()?;
    reader.int64()?; // max timestamp
    reader.int64()?; // producer id
    reader.int16()?; // producer epoch
    reader.int32()?; // base sequence
    let count = reader.int32()?;
    let last_offset = base_offset + i64::from(last_offset_delta);
    if crc32c(checked) != crc {
        return Ok((Err(DAMAGED), last_offset));
    }
    // Transaction markers hold no event.
    if attributes & CONTROL_BATCH != 0 {
        return Ok((Ok(Vec::new()), last_offset));
    }
    let rest = batch
        .get(reader.position()..)
        .ok_or_else(|| error("The message ends before what it says it holds."))?;
    let body = match attributes & 0x07 {
        COMPRESSION_NONE => Ok(rest.to_vec()),
        COMPRESSION_GZIP => gunzip(rest, MAX_DECOMPRESSED_BATCH_BYTES).map_err(|error| {
            // It was unpacked up to where it breaks off, and counts as the largest does.
            *unpacked += MAX_DECOMPRESSED_BATCH_BYTES;
            match error {
                DecompressError::DecompressedTooLarge { .. } => TOO_LARGE,
                _ => DAMAGED,
            }
        }),
        _ => Err(PACKED_OTHERWISE),
    };
    let body = match body {
        Ok(body) => body,
        Err(why) => return Ok((Err(why), last_offset)),
    };
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count <= 1_000_000)
        .ok_or_else(|| error(format!("A batch of {count} records.")))?;
    *unpacked += body.len() + count * size_of::<KafkaRecord>();
    let mut records = Vec::with_capacity(count.min(10_000));
    let mut record_reader = KafkaReader::new(&body, 0);
    for _ in 0..count {
        let length = record_reader.varint()?;
        let length =
            usize::try_from(length).map_err(|_| error("A record of a negative length."))?;
        let mut record = KafkaReader::new(record_reader.slice(length)?, 0);
        record.int8()?; // attributes
        let timestamp_delta = record.varint()?;
        let offset_delta = record.varint()?;
        let key_length = record.varint()?;
        if key_length > 0 {
            record.skip(usize::try_from(key_length).unwrap_or(usize::MAX))?;
        }
        let value_length = record.varint()?;
        let value = if value_length >= 0 {
            Some(
                record
                    .slice(usize::try_from(value_length).unwrap_or(usize::MAX))?
                    .to_vec(),
            )
        } else {
            None
        };
        records.push(KafkaRecord {
            offset: base_offset + offset_delta,
            timestamp_ms: base_timestamp + timestamp_delta,
            value,
        });
    }
    Ok((Ok(records), last_offset))
}

/// A v0 or v1 message: its record, or none when it wraps a compressed set this does not read.
fn decode_message_v0_v1(
    offset: i64,
    message: &[u8],
    magic: i8,
) -> Result<Option<KafkaRecord>, KafkaProtocolError> {
    let mut reader = KafkaReader::new(message, 0);
    reader.uint32()?; // crc
    reader.int8()?; // magic
    let attributes = reader.int8()?;
    let timestamp_ms = if magic == 1 { reader.int64()? } else { 0 };
    reader.bytes()?; // key
    let value = reader.bytes()?.map(<[u8]>::to_vec);
    if i16::from(attributes) & 0x07 != COMPRESSION_NONE {
        return Ok(None);
    }
    Ok(Some(KafkaRecord {
        offset,
        timestamp_ms,
        value,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    /// The token was refused.
    const KAFKA_ERROR_SASL_AUTHENTICATION_FAILED: i16 = 58;

    type TestResult = Result<(), KafkaProtocolError>;

    /// A record set that is all of an answer.
    fn decode_record_set(data: &[u8]) -> Result<RecordSet, KafkaProtocolError> {
        super::decode_record_set(data, &mut 0)
    }

    #[test]
    fn crc32c_is_castagnolis() {
        // RFC 3720's check value.
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
        assert_eq!(crc32c(b""), 0);
    }

    #[test]
    fn a_request_is_framed_with_its_size_and_header() -> TestResult {
        let framed = frame_request(
            API_KEY_METADATA,
            request_version(API_KEY_METADATA),
            7,
            "oneuptime",
            &encode_metadata(&["logs"])?,
        )?;
        let mut reader = KafkaReader::new(&framed, 0);
        assert_eq!(
            reader.int32()?,
            i32::try_from(framed.len() - 4).unwrap_or(0)
        );
        assert_eq!(reader.int16()?, API_KEY_METADATA);
        assert_eq!(reader.int16()?, 1);
        assert_eq!(reader.int32()?, 7);
        assert_eq!(reader.string()?, Some("oneuptime".to_string()));
        assert_eq!(reader.array_count(10)?, Some(1));
        assert_eq!(reader.string()?, Some("logs".to_string()));
        assert_eq!(reader.remaining(), 0);
        Ok(())
    }

    #[test]
    fn varints_are_zigzag() -> TestResult {
        for (bytes, value) in [
            (vec![0x00], 0),
            (vec![0x01], -1),
            (vec![0x02], 1),
            (vec![0x03], -2),
            (vec![0xac, 0x02], 150),
        ] {
            assert_eq!(KafkaReader::new(&bytes, 0).varint()?, value, "{bytes:?}");
        }
        assert!(KafkaReader::new(&[0x80; 11], 0).varint().is_err());
        Ok(())
    }

    fn varint(value: i64) -> Vec<u8> {
        let mut zigzag = ((value << 1) ^ (value >> 63)) as u64;
        let mut out = Vec::new();
        loop {
            let byte = (zigzag & 0x7f) as u8;
            zigzag >>= 7;
            if zigzag == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    /// The records of a v2 batch of `values`, not packed.
    fn records_of(values: &[&str]) -> Vec<u8> {
        let mut records = Vec::new();
        for (index, value) in values.iter().enumerate() {
            let mut record = vec![0u8]; // attributes
            record.extend(varint(i64::try_from(index).unwrap_or(0) * 10)); // timestamp delta
            record.extend(varint(i64::try_from(index).unwrap_or(0))); // offset delta
            record.extend(varint(-1)); // no key
            record.extend(varint(i64::try_from(value.len()).unwrap_or(0)));
            record.extend(value.as_bytes());
            record.extend(varint(0)); // no headers
            records.extend(varint(i64::try_from(record.len()).unwrap_or(0)));
            records.extend(record);
        }
        records
    }

    /// `data` packed with gzip, as one stream.
    fn gzip(data: &[u8]) -> Result<Vec<u8>, KafkaProtocolError> {
        let mut packed = GzEncoder::new(Vec::new(), Compression::default());
        packed.write_all(data).map_err(|e| error(e.to_string()))?;
        packed.finish().map_err(|e| error(e.to_string()))
    }

    /// A v2 batch of `values`, from `base_offset`, as Event Hubs writes one.
    fn batch_v2(base_offset: i64, values: &[&str], break_crc: bool) -> Vec<u8> {
        let count = i32::try_from(values.len()).unwrap_or(1);
        framed(base_offset, 0, count, &records_of(values), break_crc)
    }

    /// A v2 batch of `count` records from `base_offset`, packed as its `attributes` say.
    fn framed(
        base_offset: i64,
        attributes: i16,
        count: i32,
        records: &[u8],
        break_crc: bool,
    ) -> Vec<u8> {
        let mut checked = KafkaWriter::new();
        checked
            .int16(attributes)
            .int32(count - 1)
            .int64(1_766_000_000_000)
            .int64(1_766_000_000_000)
            .int64(-1)
            .int16(-1)
            .int32(-1)
            .int32(count)
            .raw(records);
        let checked = checked.into_bytes();
        let crc = crc32c(&checked) ^ u32::from(break_crc);
        let mut batch = KafkaWriter::new();
        batch.int32(0).int8(2).raw(&crc.to_be_bytes()).raw(&checked);
        let batch = batch.into_bytes();
        let mut framed = KafkaWriter::new();
        framed
            .int64(base_offset)
            .int32(i32::try_from(batch.len()).unwrap_or(0))
            .raw(&batch);
        framed.into_bytes()
    }

    #[test]
    fn a_record_set_reads_whole_batches_and_leaves_a_cut_one() -> TestResult {
        let mut data = batch_v2(40, &["a", "bc"], false);
        data.extend(batch_v2(42, &["broken"], true));
        let cut = batch_v2(43, &["later"], false);
        data.extend(&cut[..cut.len() - 3]);
        let set = decode_record_set(&data)?;
        assert_eq!(
            set.records,
            vec![
                KafkaRecord {
                    offset: 40,
                    timestamp_ms: 1_766_000_000_000,
                    value: Some(b"a".to_vec()),
                },
                KafkaRecord {
                    offset: 41,
                    timestamp_ms: 1_766_000_000_010,
                    value: Some(b"bc".to_vec()),
                },
            ]
        );
        // Past the broken batch, which is counted; the cut one is fetched again.
        assert_eq!(set.next_offset, Some(43));
        assert_eq!(set.skipped.first, Some((42, "is damaged")));
        assert_eq!(set.skipped.count, 1);
        Ok(())
    }

    #[test]
    fn a_batch_packed_in_several_gzip_streams_is_read_whole() -> TestResult {
        let values = ["a", "bc", "def"];
        let plain = decode_record_set(&batch_v2(40, &values, false))?;
        assert_eq!(plain.records.len(), 3);
        let records = records_of(&values);
        for streams in [1, 2, 5] {
            let parts = records.chunks(records.len().div_ceil(streams));
            let packed = parts.map(gzip).collect::<Result<Vec<_>, _>>()?.concat();
            let batch = framed(40, COMPRESSION_GZIP, 3, &packed, false);
            assert_eq!(decode_record_set(&batch)?, plain, "{streams} streams");
        }
        Ok(())
    }

    #[test]
    fn a_batch_that_cannot_be_read_is_passed_over_with_the_reason() -> TestResult {
        let records = records_of(&["a"]);
        let too_large = gzip(&vec![0u8; MAX_DECOMPRESSED_BATCH_BYTES + 1])?;
        let cut = gzip(&records)?;
        for (attributes, packed, why) in [
            (COMPRESSION_GZIP, &cut[..cut.len() - 1], "is damaged"),
            (
                COMPRESSION_GZIP,
                too_large.as_slice(),
                "is larger than OneUptime takes",
            ),
            (
                2,
                records.as_slice(),
                "is packed in a way that OneUptime does not read",
            ),
        ] {
            let mut data = framed(12, attributes, 1, packed, false);
            data.extend(framed(13, attributes, 1, packed, false));
            data.extend(batch_v2(14, &["next"], false));
            let set = decode_record_set(&data)?;
            // The first of them is told, and what stands behind them is read.
            let skipped = SkippedBatches {
                count: 2,
                first: Some((12, why)),
            };
            assert_eq!(set.skipped, skipped);
            let read: Vec<_> = set.records.iter().map(|record| record.offset).collect();
            assert_eq!((read, set.next_offset), (vec![14], Some(15)), "{why}");
        }
        Ok(())
    }

    #[test]
    fn a_fetch_answer_carries_each_partitions_records() -> TestResult {
        let records = batch_v2(7, &["{\"records\":[]}"], false);
        let mut body = KafkaWriter::new();
        body.int32(0)
            .array_count(1)?
            .string(Some("logs"))?
            .array_count(1)?
            .int32(0)
            .int16(KAFKA_ERROR_NONE)
            .int64(8)
            .int64(8)
            .array_count(0)?
            .bytes(Some(&records))?;
        let (throttle, partitions) = decode_fetch(&body.into_bytes())?;
        assert_eq!(throttle, 0);
        assert_eq!(partitions.len(), 1);
        let partition = &partitions[0];
        assert_eq!(
            (
                partition.partition,
                partition.high_watermark,
                partition.next_offset
            ),
            (0, 8, Some(8))
        );
        assert_eq!(
            partition
                .records
                .first()
                .and_then(|record| record.value.clone()),
            Some(b"{\"records\":[]}".to_vec())
        );
        Ok(())
    }

    /// A fetch's answer that holds each partition's batches.
    fn answer_of(sets: &[(i32, Vec<u8>)]) -> Result<Vec<u8>, KafkaProtocolError> {
        let mut body = KafkaWriter::new();
        body.int32(0)
            .array_count(1)?
            .string(Some("logs"))?
            .array_count(sets.len())?;
        for (partition, batches) in sets {
            body.int32(*partition)
                .int16(KAFKA_ERROR_NONE)
                .int64(72)
                .int64(72)
                .array_count(0)?
                .bytes(Some(batches))?;
        }
        Ok(body.into_bytes())
    }

    #[test]
    fn what_the_packed_batches_of_an_answer_come_to_has_a_limit() -> TestResult {
        // Six batches of 12 events of 1 MiB each, less what stands before an offset.
        let event = "0".repeat(1024 * 1024);
        let packed = gzip(&records_of(&[event.as_str(); 12]))?;
        let batches_from = |offset: i64| {
            let batches = (offset / 12..6)
                .map(|batch| framed(batch * 12, COMPRESSION_GZIP, 12, &packed, false));
            batches.collect::<Vec<_>>().concat()
        };
        let mut fetched = Vec::new();
        for (first, second) in [(0, 0), (36, 0), (72, 0), (72, 36)] {
            let answer = answer_of(&[(0, batches_from(first)), (1, batches_from(second))])?;
            let (_, partitions) = decode_fetch(&answer)?;
            let read = partitions
                .iter()
                .map(|read| (read.partition, read.records.len(), read.next_offset));
            fetched.push(read.collect::<Vec<_>>());
        }
        // A partition whose batches were not looked at is not said to be read to its end.
        assert_eq!(
            fetched,
            [
                vec![(0, 36, Some(36))],
                vec![(0, 36, Some(72))],
                vec![(0, 0, None), (1, 36, Some(36))],
                vec![(0, 0, None), (1, 36, Some(72))],
            ]
        );

        // Events of one byte take many times that, and a batch that breaks off is unpacked too.
        let tiny = gzip(&records_of(&vec!["0"; 400_000]))?;
        let broken = &packed[..packed.len() - 1];
        for (packed, count, batches_read) in [(tiny.as_slice(), 400_000, 2), (broken, 12, 3)] {
            let batches = (0..6).map(|batch| {
                let offset = batch * i64::from(count);
                framed(offset, COMPRESSION_GZIP, count, packed, false)
            });
            let answer = answer_of(&[(0, batches.collect::<Vec<_>>().concat())])?;
            let (_, partitions) = decode_fetch(&answer)?;
            let read_to = partitions.first().and_then(|read| read.next_offset);
            assert_eq!(read_to, Some(batches_read * i64::from(count)), "{count}");
        }
        Ok(())
    }

    #[test]
    fn metadata_and_offsets_are_read_as_event_hubs_answers_them() -> TestResult {
        let mut body = KafkaWriter::new();
        body.array_count(1)?
            .int32(0)
            .string(Some("ns.servicebus.windows.net"))?
            .int32(9093)
            .string(None)?
            .int32(0)
            .array_count(1)?
            .int16(KAFKA_ERROR_NONE)
            .string(Some("logs"))?
            .int8(0)
            .array_count(2)?;
        for partition in 0..2 {
            body.int16(KAFKA_ERROR_NONE)
                .int32(partition)
                .int32(0)
                .array_count(1)?
                .int32(0)
                .array_count(1)?
                .int32(0);
        }
        let (brokers, topics) = decode_metadata(&body.into_bytes())?;
        assert_eq!(brokers[0].host, "ns.servicebus.windows.net");
        assert_eq!(topics[0].partitions.len(), 2);

        let mut body = KafkaWriter::new();
        body.array_count(1)?
            .string(Some("logs"))?
            .array_count(1)?
            .int32(1)
            .int16(KAFKA_ERROR_NONE)
            .int64(-1)
            .int64(42);
        assert_eq!(
            decode_list_offsets(&body.into_bytes())?,
            vec![KafkaPartitionOffset {
                partition: 1,
                error_code: KAFKA_ERROR_NONE,
                offset: 42,
            }]
        );
        assert_eq!(
            oauth_bearer_initial_response("t0k3n"),
            b"n,,\x01auth=Bearer t0k3n\x01\x01".to_vec()
        );
        Ok(())
    }

    #[test]
    fn kafka_encoders_decoders_gzip_control_v0_v1_and_error_paths_work() -> TestResult {
        assert_eq!(request_version(API_KEY_FETCH), 4);
        assert_eq!(request_version(API_KEY_LIST_OFFSETS), 1);
        assert_eq!(request_version(API_KEY_API_VERSIONS), 0);
        assert_eq!(error("oops").to_string(), "oops");

        // Encoders
        let hs = encode_sasl_handshake("OAUTHBEARER")?;
        assert_eq!(
            KafkaReader::new(&hs, 0).string()?,
            Some("OAUTHBEARER".to_string())
        );
        let auth = encode_sasl_authenticate(b"token-bytes")?;
        assert_eq!(
            KafkaReader::new(&auth, 0).bytes()?,
            Some(&b"token-bytes"[..])
        );
        let lo = encode_list_offsets("events", &[0, 1], EARLIEST_OFFSET)?;
        assert!(!lo.is_empty());
        let fe = encode_fetch(
            "events",
            &[FetchPartitionRequest {
                partition: 0,
                offset: 10,
                max_bytes: 1024,
            }],
            500,
            1,
            4096,
        )?;
        assert!(!fe.is_empty());

        // KafkaWriter None string/bytes & KafkaReader error cases
        let mut w = KafkaWriter::new();
        w.string(None)?.bytes(None)?.int32(-1);
        let buf = w.into_bytes();
        let mut r = KafkaReader::new(&buf, 0);
        assert_eq!(r.string()?, None);
        assert_eq!(r.bytes()?, None);
        assert_eq!(r.array_count(10)?, None);

        assert!(KafkaReader::new(&[0xff, 0xfe], 0).string().is_err());
        assert!(KafkaReader::new(&[0xff, 0xff, 0xff, 0xfe], 0)
            .bytes()
            .is_err());
        assert!(KafkaReader::new(&[0, 0, 0, 50], 0).array_count(10).is_err());
        assert!(KafkaReader::new(&[0], 0).int32().is_err());

        // decode_api_versions, decode_sasl_handshake, decode_sasl_authenticate
        let mut av = KafkaWriter::new();
        av.int16(0)
            .array_count(1)?
            .int16(API_KEY_FETCH)
            .int16(0)
            .int16(4);
        let (ec, ranges) = decode_api_versions(&av.into_bytes())?;
        assert_eq!(ec, 0);
        assert_eq!(ranges[0].max_version, 4);

        let mut sh = KafkaWriter::new();
        sh.int16(0)
            .array_count(2)?
            .string(Some("OAUTHBEARER"))?
            .string(Some(""))?;
        let (ec, mechs) = decode_sasl_handshake(&sh.into_bytes())?;
        assert_eq!(ec, 0);
        assert_eq!(mechs, vec!["OAUTHBEARER".to_string()]);

        let mut sa = KafkaWriter::new();
        sa.int16(KAFKA_ERROR_SASL_AUTHENTICATION_FAILED)
            .string(Some("bad token"))?;
        let (ec, msg) = decode_sasl_authenticate(&sa.into_bytes())?;
        assert_eq!(ec, KAFKA_ERROR_SASL_AUTHENTICATION_FAILED);
        assert_eq!(msg, "bad token");

        // Build v2 batch helper with custom attributes & body (gzip, bad gzip, control, snappy, key+null value)
        let build_v2 = |base_offset: i64, attrs: i16, count: i32, payload: &[u8]| -> Vec<u8> {
            let mut checked = KafkaWriter::new();
            checked
                .int16(attrs)
                .int32(0)
                .int64(1_700_000_000_000)
                .int64(1_700_000_000_000)
                .int64(-1)
                .int16(-1)
                .int32(-1)
                .int32(count)
                .raw(payload);
            let checked = checked.into_bytes();
            let crc = crc32c(&checked);
            let mut batch = KafkaWriter::new();
            batch.int32(0).int8(2).raw(&crc.to_be_bytes()).raw(&checked);
            let batch = batch.into_bytes();
            let mut framed = KafkaWriter::new();
            framed
                .int64(base_offset)
                .int32(i32::try_from(batch.len()).unwrap_or(0))
                .raw(&batch);
            framed.into_bytes()
        };

        // Gzip-compressed v2 record with key + null value
        let mut rec = vec![0u8];
        rec.extend(varint(5)); // ts delta
        rec.extend(varint(0)); // offset delta
        rec.extend(varint(3)); // key len
        rec.extend(b"key");
        rec.extend(varint(-1)); // null value
        rec.extend(varint(0)); // headers
        let mut raw_recs = varint(i64::try_from(rec.len()).unwrap_or(0));
        raw_recs.extend(rec);
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&raw_recs).map_err(|e| error(e.to_string()))?;
        let compressed = gz.finish().map_err(|e| error(e.to_string()))?;
        let gz_set = decode_record_set(&build_v2(10, COMPRESSION_GZIP, 1, &compressed))?;
        assert_eq!(gz_set.records.len(), 1);
        assert_eq!(gz_set.records[0].value, None);
        assert_eq!(gz_set.records[0].timestamp_ms, 1_700_000_000_005);

        // Corrupt gzip -> skipped
        let bad_gz = decode_record_set(&build_v2(11, COMPRESSION_GZIP, 1, b"not-gzip"))?;
        assert_eq!(bad_gz.skipped.count, 1);
        // Unsupported compression (2 = snappy) -> skipped
        let snappy = decode_record_set(&build_v2(12, 2, 1, b"x"))?;
        assert_eq!(snappy.skipped.count, 1);
        // Control batch -> 0 records, 0 skipped
        let ctrl = decode_record_set(&build_v2(13, CONTROL_BATCH, 0, b""))?;
        assert_eq!(ctrl.skipped.count, 0);
        assert_eq!(ctrl.next_offset, Some(14));

        // v0 & v1 message sets (uncompressed & compressed)
        let mut msg_v0 = KafkaWriter::new();
        msg_v0
            .int32(0)
            .int8(0)
            .int8(0)
            .bytes(None)?
            .bytes(Some(b"v0"))?;
        let msg_v0 = msg_v0.into_bytes();
        let mut frame_v0 = KafkaWriter::new();
        frame_v0
            .int64(20)
            .int32(i32::try_from(msg_v0.len()).unwrap_or(0))
            .raw(&msg_v0);
        let s0 = decode_record_set(&frame_v0.into_bytes())?;
        assert_eq!(s0.records.len(), 1);
        assert_eq!(s0.records[0].value.as_deref(), Some(&b"v0"[..]));

        let mut msg_v1_comp = KafkaWriter::new();
        msg_v1_comp
            .int32(0)
            .int8(1)
            .int8(1) // compressed -> skipped
            .int64(999)
            .bytes(None)?
            .bytes(Some(b"gz"))?;
        let msg_v1_comp = msg_v1_comp.into_bytes();
        let mut frame_v1 = KafkaWriter::new();
        frame_v1
            .int64(21)
            .int32(i32::try_from(msg_v1_comp.len()).unwrap_or(0))
            .raw(&msg_v1_comp);
        let s1 = decode_record_set(&frame_v1.into_bytes())?;
        assert_eq!(s1.skipped.count, 1);
        assert_eq!(s1.next_offset, Some(22));

        // Bad magic -> error
        let mut bad_magic = KafkaWriter::new();
        bad_magic.int64(0).int32(6).int32(0).int8(9).int8(0);
        assert!(decode_record_set(&bad_magic.into_bytes()).is_err());

        // Fetch with aborted transaction & null record bytes
        let mut fb = KafkaWriter::new();
        fb.int32(5)
            .array_count(1)?
            .string(Some("logs"))?
            .array_count(1)?
            .int32(2)
            .int16(0)
            .int64(10)
            .int64(10)
            .array_count(1)?
            .int64(1)
            .int64(2)
            .bytes(None)?;
        let (throttle, parts) = decode_fetch(&fb.into_bytes())?;
        assert_eq!(throttle, 5);
        assert_eq!(parts[0].records.len(), 0);

        // Runtime verification of crc32c_table() matches const CRC32C_TABLE
        let table = crc32c_table();
        assert_eq!(table[0], 0);
        assert_eq!(table[255], CRC32C_TABLE[255]);
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
        Ok(())
    }
}
