//! Pure-Rust zero-unsafe OTLP Protobuf Wire & JSON Decoder/Encoder and exact
//! ClickHouse `JSONEachRow` row models (`LogItemV3`, `MetricItemV3`,
//! `SpanItemV3`, `ProfileItemV3`, `ProfileSampleItemV3`, `ProfileStackV1`,
//! `ExceptionItemV3`, `SecurityAddressVaultV1`, `SecurityUserVaultV1`,
//! `ScrubRuleValueCountV1`).

mod json;
mod json_tree;
mod memory;
mod models;
mod proto;
mod rows;

pub use json::*;
pub use memory::decoded_bytes;
pub(crate) use memory::MAX_DECODED_BYTES;
pub use models::*;
pub use proto::*;
pub use rows::*;

pub(super) use crate::exception::is_reported_exception_event;
pub(super) use base64::alphabet;
pub(super) use base64::engine::general_purpose::{
    GeneralPurpose, GeneralPurposeConfig, STANDARD as BASE64_STD,
};
pub(super) use base64::engine::DecodePaddingMode;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{Map as JsonMap, Value as JsonValue};
pub(super) use sha2::{Digest, Sha256};
pub(super) use std::collections::{BTreeMap, BTreeSet};
pub(super) use thiserror::Error;
pub(super) use uuid::Uuid;

/// OTLP DataPoint flag indicating explicitly missing / stale series value.
pub const FLAG_NO_RECORDED_VALUE: u32 = 1;

/// ClickHouse table names for telemetry signals and sidecar tables.
pub const TABLE_LOG_V3: &str = "LogItemV3";
/// ClickHouse table name for metrics.
pub const TABLE_METRIC_V3: &str = "MetricItemV3";
/// ClickHouse table name for spans.
pub const TABLE_SPAN_V3: &str = "SpanItemV3";
/// ClickHouse table name for profiles.
pub const TABLE_PROFILE_V3: &str = "ProfileItemV3";
/// ClickHouse table name for profile samples.
pub const TABLE_PROFILE_SAMPLE_V3: &str = "ProfileSampleItemV3";
/// ClickHouse table name for deduplicated profile stacks.
pub const TABLE_PROFILE_STACK_V1: &str = "ProfileStackV1";
/// ClickHouse table name for exception occurrences.
pub const TABLE_EXCEPTION_V3: &str = "ExceptionItemV3";
/// ClickHouse sidecar table for hashed IP address vault.
pub const TABLE_SECURITY_ADDRESS_VAULT_V1: &str = "SecurityAddressVaultV1";
/// ClickHouse sidecar table for hashed user vault.
pub const TABLE_SECURITY_USER_VAULT_V1: &str = "SecurityUserVaultV1";
/// ClickHouse sidecar table for scrub rule value counts.
pub const TABLE_SCRUB_RULE_VALUE_COUNT_V1: &str = "ScrubRuleValueCountV1";
/// What changed in a project: deploys, rollbacks, configuration.
pub const TABLE_CHANGE_EVENT_V1: &str = "ChangeEventV1";

/// Errors produced while decoding OTLP protobuf or JSON payloads.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CodecError {
    /// Unexpected end of protobuf buffer.
    #[error("unexpected EOF while decoding protobuf")]
    UnexpectedEof,
    /// Malformed varint (> 10 bytes).
    #[error("malformed protobuf varint")]
    MalformedVarint,
    /// Invalid protobuf wire type or field tag 0.
    #[error("invalid protobuf wire type {0}")]
    InvalidWireType(u8),
    /// Invalid UTF-8 string in protobuf message.
    #[error("invalid UTF-8 in protobuf string")]
    InvalidUtf8,
    /// Invalid JSON payload.
    #[error("invalid OTLP JSON: {0}")]
    InvalidJson(String),
    /// Values nested deeper than protobufjs reads (`util.recursionLimit`).
    #[error("maximum nesting depth exceeded")]
    TooDeep,
}

/// How deep protobufjs (`util.recursionLimit`) reads nested messages. A value
/// is counted from the attribute or body that holds it, so a payload Node
/// reads is never refused here, and none is read deep enough to exhaust the
/// stack.
pub(super) const MAX_NESTING_DEPTH: u32 = 100;

// ============================================================================
// 1. Zero-Unsafe Protobuf Wire Reader & Writer
// ============================================================================

/// Zero-unsafe streaming reader over a protobuf wire slice.
#[derive(Debug, Clone)]
pub struct ProtoReader<'a> {
    pub(super) buf: &'a [u8],
    pub(super) pos: usize,
}

impl<'a> ProtoReader<'a> {
    /// Creates a new reader over `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Returns `true` when all bytes have been consumed.
    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// Reads the next `(field_number, wire_type)` tag, or `None` at EOF.
    pub fn next_tag(&mut self) -> Result<Option<(u32, u8)>, CodecError> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        let raw = self.read_varint()?;
        let field_num = u32::try_from(raw >> 3).map_err(|_| CodecError::MalformedVarint)?;
        let wire_type = (raw & 0x07) as u8;
        if field_num == 0 {
            return Err(CodecError::InvalidWireType(wire_type));
        }
        Ok(Some((field_num, wire_type)))
    }

    /// Reads an unsigned base-128 varint.
    pub fn read_varint(&mut self) -> Result<u64, CodecError> {
        let mut result = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            if self.pos >= self.buf.len() {
                return Err(CodecError::UnexpectedEof);
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            result |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err(CodecError::MalformedVarint)
    }

    /// Reads a zigzag-encoded `sint32`.
    pub fn read_sint32(&mut self) -> Result<i32, CodecError> {
        let n = self.read_varint()? as u32;
        Ok(((n >> 1) as i32) ^ -((n & 1) as i32))
    }

    /// Reads a little-endian `fixed32`.
    pub fn read_fixed32(&mut self) -> Result<u32, CodecError> {
        if self.pos + 4 > self.buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        let val = u32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(val)
    }

    /// Reads a little-endian `fixed64`.
    pub fn read_fixed64(&mut self) -> Result<u64, CodecError> {
        if self.pos + 8 > self.buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        let val = u64::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
            self.buf[self.pos + 4],
            self.buf[self.pos + 5],
            self.buf[self.pos + 6],
            self.buf[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(val)
    }

    /// Reads a little-endian `sfixed64`.
    pub fn read_sfixed64(&mut self) -> Result<i64, CodecError> {
        Ok(self.read_fixed64()? as i64)
    }

    /// Reads an IEEE-754 little-endian `double`.
    pub fn read_double(&mut self) -> Result<f64, CodecError> {
        Ok(f64::from_bits(self.read_fixed64()?))
    }

    /// Reads a length-delimited byte slice.
    pub fn read_bytes(&mut self) -> Result<&'a [u8], CodecError> {
        let len = usize::try_from(self.read_varint()?).map_err(|_| CodecError::MalformedVarint)?;
        let end = self.pos.checked_add(len).ok_or(CodecError::UnexpectedEof)?;
        if end > self.buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Reads a length-delimited UTF-8 string.
    pub fn read_string(&mut self) -> Result<String, CodecError> {
        let bytes = self.read_bytes()?;
        std::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|_| CodecError::InvalidUtf8)
    }

    /// Skips an unknown field according to its wire type.
    pub fn skip_field(&mut self, wire_type: u8) -> Result<(), CodecError> {
        match wire_type {
            0 => {
                let _ = self.read_varint()?;
                Ok(())
            }
            1 => {
                let _ = self.read_fixed64()?;
                Ok(())
            }
            2 => {
                let _ = self.read_bytes()?;
                Ok(())
            }
            5 => {
                let _ = self.read_fixed32()?;
                Ok(())
            }
            other => Err(CodecError::InvalidWireType(other)),
        }
    }
}

/// Zero-unsafe protobuf wire encoder for tests and gRPC responses.
#[derive(Debug, Default, Clone)]
pub struct ProtoWriter {
    pub(super) buf: Vec<u8>,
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

    pub(super) fn write_varint_raw(&mut self, mut val: u64) {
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
