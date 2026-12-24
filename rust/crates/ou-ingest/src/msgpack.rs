//! Bounded, zero-unsafe MessagePack decoder for Datadog tracer payloads (`/v0.3`, `/v0.4`, `/v0.5`).
//!
//! Mirrors Node's `Utils/Compatible/Msgpack.ts`: enforces maximum nesting depth
//! and maximum decoded element count so small hostile bodies cannot explode into
//! millions of allocations, while preserving 64-bit unsigned/signed integers
//! (`u64`/`i64`) without precision loss for Datadog trace IDs, span IDs, and
//! nanosecond timestamps.

use serde_json::Value;
use thiserror::Error;

/// Default maximum nesting depth for MessagePack containers (`MSGPACK_MAX_DEPTH`).
pub const MSGPACK_MAX_DEPTH: usize = 32;

/// Default maximum element count for a single MessagePack trace payload, Node's
/// `COMPATIBLE_JSON_MAX_VALUES`.
pub const MSGPACK_DEFAULT_MAX_ELEMENTS: usize = 1_000_000;

/// Errors returned by the bounded MessagePack decoder.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MsgpackError {
    /// Input ended prematurely or contained an invalid tag byte.
    #[error("malformed msgpack payload: {0}")]
    Malformed(String),
    /// Container nesting exceeded the configured limit.
    #[error("msgpack nesting exceeds maximum depth of {0}")]
    DepthExceeded(usize),
    /// Total decoded elements exceeded the configured ceiling.
    #[error("msgpack payload exceeds maximum of {0} elements")]
    ElementLimitExceeded(usize),
}

/// Decoded MessagePack value preserving exact 64-bit integers and non-string map keys (v0.5).
#[derive(Debug, Clone, PartialEq)]
pub enum MsgpackValue {
    /// `nil` (0xc0) or unhandled extension.
    Nil,
    /// Boolean (`false` / `true`).
    Bool(bool),
    /// Unsigned integer (up to `u64::MAX`, preserving full 64-bit Datadog trace/span IDs).
    Uint(u64),
    /// Signed integer (`i64`).
    Int(i64),
    /// IEEE-754 floating-point number.
    Float(f64),
    /// UTF-8 text (invalid sequences repaired with U+FFFD, matching Node/trace-agent).
    Str(String),
    /// Raw binary bytes (`bin 8/16/32`).
    Bin(Vec<u8>),
    /// Sequence of values.
    Array(Vec<MsgpackValue>),
    /// Ordered key-value pairs (keys may be strings or integer table indices in v0.5).
    Map(Vec<(MsgpackValue, MsgpackValue)>),
}

impl MsgpackValue {
    /// Returns string slice when this value is `Str`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns unsigned 64-bit integer when non-negative integer.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Uint(u) => Some(u),
            Self::Int(i) if i >= 0 => Some(i as u64),
            _ => None,
        }
    }

    /// Returns signed 64-bit integer when representable.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(i) => Some(i),
            Self::Uint(u) => i64::try_from(u).ok(),
            _ => None,
        }
    }

    /// Returns floating-point value for numeric variants.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Float(f) if f.is_finite() => Some(f),
            Self::Uint(u) => Some(u as f64),
            Self::Int(i) => Some(i as f64),
            _ => None,
        }
    }

    /// Returns slice when this value is `Array`.
    pub fn as_array(&self) -> Option<&[MsgpackValue]> {
        match self {
            Self::Array(arr) => Some(arr.as_slice()),
            _ => None,
        }
    }

    /// Returns map entry slice when this value is `Map`.
    pub fn as_map(&self) -> Option<&[(MsgpackValue, MsgpackValue)]> {
        match self {
            Self::Map(entries) => Some(entries.as_slice()),
            _ => None,
        }
    }

    /// Looks up a string key in a `Map` variant, the last one of that name.
    pub fn get_str_key(&self, key: &str) -> Option<&MsgpackValue> {
        self.as_map()?
            .iter()
            .rev()
            .find_map(|(k, v)| (k.as_str() == Some(key)).then_some(v))
    }
}

/// The value a tracer that writes JSON sends, as MessagePack has it.
impl From<Value> for MsgpackValue {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Nil,
            Value::Bool(flag) => Self::Bool(flag),
            Value::Number(number) => match (number.as_u64(), number.as_i64()) {
                (Some(number), _) => Self::Uint(number),
                (None, Some(number)) => Self::Int(number),
                (None, None) => number.as_f64().map_or(Self::Nil, Self::Float),
            },
            Value::String(text) => Self::Str(text),
            Value::Array(items) => Self::Array(items.into_iter().map(Self::from).collect()),
            Value::Object(fields) => Self::Map(
                fields
                    .into_iter()
                    .map(|(name, value)| (Self::Str(name), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

/// Decodes the first MessagePack value from `input` with element & depth bounds.
pub fn decode_msgpack(
    input: &[u8],
    max_elements: usize,
    max_depth: usize,
) -> Result<MsgpackValue, MsgpackError> {
    let mut decoder = Decoder {
        buf: input,
        pos: 0,
        elements: 0,
        max_elements,
        max_depth,
    };
    decoder.decode_value(0)
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
    elements: usize,
    max_elements: usize,
    max_depth: usize,
}

impl<'a> Decoder<'a> {
    fn bump_elements(&mut self) -> Result<(), MsgpackError> {
        self.elements = self.elements.saturating_add(1);
        if self.elements > self.max_elements {
            return Err(MsgpackError::ElementLimitExceeded(self.max_elements));
        }
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8, MsgpackError> {
        let Some(&b) = self.buf.get(self.pos) else {
            return Err(MsgpackError::Malformed("unexpected EOF".to_string()));
        };
        self.pos += 1;
        Ok(b)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], MsgpackError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| MsgpackError::Malformed("length overflow".to_string()))?;
        if end > self.buf.len() {
            return Err(MsgpackError::Malformed("truncated payload".to_string()));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_be_u16(&mut self) -> Result<u16, MsgpackError> {
        let s = self.read_slice(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    fn read_be_u32(&mut self) -> Result<u32, MsgpackError> {
        let s = self.read_slice(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_be_u64(&mut self) -> Result<u64, MsgpackError> {
        let s = self.read_slice(8)?;
        Ok(u64::from_be_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn decode_str(&mut self, len: usize) -> Result<MsgpackValue, MsgpackError> {
        let bytes = self.read_slice(len)?;
        Ok(MsgpackValue::Str(
            String::from_utf8_lossy(bytes).into_owned(),
        ))
    }

    fn decode_bin(&mut self, len: usize) -> Result<MsgpackValue, MsgpackError> {
        let bytes = self.read_slice(len)?;
        Ok(MsgpackValue::Bin(bytes.to_vec()))
    }

    fn decode_array(&mut self, len: usize, depth: usize) -> Result<MsgpackValue, MsgpackError> {
        if depth >= self.max_depth {
            return Err(MsgpackError::DepthExceeded(self.max_depth));
        }
        let remaining_bytes = self.buf.len().saturating_sub(self.pos);
        if len > remaining_bytes {
            return Err(MsgpackError::Malformed(
                "array length exceeds remaining bytes".to_string(),
            ));
        }
        let mut out = Vec::with_capacity(len.min(1024));
        for _ in 0..len {
            out.push(self.decode_value(depth + 1)?);
        }
        Ok(MsgpackValue::Array(out))
    }

    fn decode_map(&mut self, len: usize, depth: usize) -> Result<MsgpackValue, MsgpackError> {
        if depth >= self.max_depth {
            return Err(MsgpackError::DepthExceeded(self.max_depth));
        }
        let remaining_bytes = self.buf.len().saturating_sub(self.pos);
        if len.saturating_mul(2) > remaining_bytes {
            return Err(MsgpackError::Malformed(
                "map length exceeds remaining bytes".to_string(),
            ));
        }
        let mut out = Vec::with_capacity(len.min(1024));
        for _ in 0..len {
            let k = self.decode_value(depth + 1)?;
            let v = self.decode_value(depth + 1)?;
            out.push((k, v));
        }
        Ok(MsgpackValue::Map(out))
    }

    fn decode_value(&mut self, depth: usize) -> Result<MsgpackValue, MsgpackError> {
        self.bump_elements()?;
        let head = self.read_u8()?;
        match head {
            0x00..=0x7f => Ok(MsgpackValue::Uint(u64::from(head))),
            0x80..=0x8f => self.decode_map(usize::from(head & 0x0f), depth),
            0x90..=0x9f => self.decode_array(usize::from(head & 0x0f), depth),
            0xa0..=0xbf => self.decode_str(usize::from(head & 0x1f)),
            0xc0 => Ok(MsgpackValue::Nil),
            0xc1 => Err(MsgpackError::Malformed(
                "reserved 0xc1 msgpack tag".to_string(),
            )),
            0xc2 => Ok(MsgpackValue::Bool(false)),
            0xc3 => Ok(MsgpackValue::Bool(true)),
            0xc4 => {
                let len = usize::from(self.read_u8()?);
                self.decode_bin(len)
            }
            0xc5 => {
                let len = usize::from(self.read_be_u16()?);
                self.decode_bin(len)
            }
            0xc6 => {
                let len = usize::try_from(self.read_be_u32()?)
                    .map_err(|_| MsgpackError::Malformed("bin32 length overflow".to_string()))?;
                self.decode_bin(len)
            }
            0xc7 => {
                let len = usize::from(self.read_u8()?);
                let _ext_type = self.read_u8()?;
                let _ = self.read_slice(len)?;
                Ok(MsgpackValue::Nil)
            }
            0xc8 => {
                let len = usize::from(self.read_be_u16()?);
                let _ext_type = self.read_u8()?;
                let _ = self.read_slice(len)?;
                Ok(MsgpackValue::Nil)
            }
            0xc9 => {
                let len = usize::try_from(self.read_be_u32()?)
                    .map_err(|_| MsgpackError::Malformed("ext32 length overflow".to_string()))?;
                let _ext_type = self.read_u8()?;
                let _ = self.read_slice(len)?;
                Ok(MsgpackValue::Nil)
            }
            0xca => {
                let s = self.read_slice(4)?;
                Ok(MsgpackValue::Float(f64::from(f32::from_be_bytes([
                    s[0], s[1], s[2], s[3],
                ]))))
            }
            0xcb => {
                let s = self.read_slice(8)?;
                Ok(MsgpackValue::Float(f64::from_be_bytes([
                    s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                ])))
            }
            0xcc => Ok(MsgpackValue::Uint(u64::from(self.read_u8()?))),
            0xcd => Ok(MsgpackValue::Uint(u64::from(self.read_be_u16()?))),
            0xce => Ok(MsgpackValue::Uint(u64::from(self.read_be_u32()?))),
            0xcf => Ok(MsgpackValue::Uint(self.read_be_u64()?)),
            0xd0 => Ok(MsgpackValue::Int(i64::from(self.read_u8()? as i8))),
            0xd1 => Ok(MsgpackValue::Int(i64::from(self.read_be_u16()? as i16))),
            0xd2 => Ok(MsgpackValue::Int(i64::from(self.read_be_u32()? as i32))),
            0xd3 => Ok(MsgpackValue::Int(self.read_be_u64()? as i64)),
            0xd4 => {
                let _ = self.read_slice(2)?;
                Ok(MsgpackValue::Nil)
            }
            0xd5 => {
                let _ = self.read_slice(3)?;
                Ok(MsgpackValue::Nil)
            }
            0xd6 => {
                let _ = self.read_slice(5)?;
                Ok(MsgpackValue::Nil)
            }
            0xd7 => {
                let _ = self.read_slice(9)?;
                Ok(MsgpackValue::Nil)
            }
            0xd8 => {
                let _ = self.read_slice(17)?;
                Ok(MsgpackValue::Nil)
            }
            0xd9 => {
                let len = usize::from(self.read_u8()?);
                self.decode_str(len)
            }
            0xda => {
                let len = usize::from(self.read_be_u16()?);
                self.decode_str(len)
            }
            0xdb => {
                let len = usize::try_from(self.read_be_u32()?)
                    .map_err(|_| MsgpackError::Malformed("str32 length overflow".to_string()))?;
                self.decode_str(len)
            }
            0xdc => {
                let len = usize::from(self.read_be_u16()?);
                self.decode_array(len, depth)
            }
            0xdd => {
                let len = usize::try_from(self.read_be_u32()?)
                    .map_err(|_| MsgpackError::Malformed("array32 length overflow".to_string()))?;
                self.decode_array(len, depth)
            }
            0xde => {
                let len = usize::from(self.read_be_u16()?);
                self.decode_map(len, depth)
            }
            0xdf => {
                let len = usize::try_from(self.read_be_u32()?)
                    .map_err(|_| MsgpackError::Malformed("map32 length overflow".to_string()))?;
                self.decode_map(len, depth)
            }
            0xe0..=0xff => Ok(MsgpackValue::Int(i64::from(head as i8))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_nested_datadog_span_with_64bit_ids() {
        // [ [ { "service": "api", "trace_id": 0x1122334455667788u64, "span_id": 42 } ] ]
        let mut buf = vec![
            0x91, // outer array len 1
            0x91, // trace array len 1
            0x83, // map len 3
            0xa7, // "service": "api"
        ];
        buf.extend_from_slice(b"service");
        buf.push(0xa3);
        buf.extend_from_slice(b"api");
        // "trace_id": u64
        buf.push(0xa8);
        buf.extend_from_slice(b"trace_id");
        buf.push(0xcf);
        buf.extend_from_slice(&0x1122_3344_5566_7788_u64.to_be_bytes());
        // "span_id": 42
        buf.push(0xa7);
        buf.extend_from_slice(b"span_id");
        buf.push(42);

        let val = decode_msgpack(&buf, 1000, 16);
        assert!(val.is_ok());
        if let Ok(v) = val {
            let span = &v
                .as_array()
                .and_then(|a| a.first())
                .and_then(|t| t.as_array())
                .and_then(|s| s.first());
            assert!(span.is_some());
            if let Some(sp) = span {
                assert_eq!(
                    sp.get_str_key("service").and_then(MsgpackValue::as_str),
                    Some("api")
                );
                assert_eq!(
                    sp.get_str_key("trace_id").and_then(MsgpackValue::as_u64),
                    Some(0x1122_3344_5566_7788)
                );
                assert_eq!(
                    sp.get_str_key("span_id").and_then(MsgpackValue::as_u64),
                    Some(42)
                );
            }
        }
    }

    #[test]
    fn enforces_element_and_depth_bounds() {
        // 20 nested 1-element arrays exceeds depth 8
        let nested: Vec<u8> = std::iter::repeat_n(0x91, 20)
            .chain(std::iter::once(0xc0))
            .collect();
        assert_eq!(
            decode_msgpack(&nested, 1000, 8),
            Err(MsgpackError::DepthExceeded(8))
        );

        // Element limit exceeded
        let flat: Vec<u8> = std::iter::once(0x9f)
            .chain(std::iter::repeat_n(0x01, 15))
            .collect();
        assert_eq!(
            decode_msgpack(&flat, 5, 16),
            Err(MsgpackError::ElementLimitExceeded(5))
        );
    }

    #[test]
    fn decodes_all_msgpack_scalar_container_bin_and_ext_tags_and_rejects_malformed() {
        // Accessor mismatches & conversions
        assert_eq!(MsgpackValue::Nil.as_str(), None);
        assert_eq!(MsgpackValue::Int(-1).as_u64(), None);
        assert_eq!(MsgpackValue::Int(9).as_u64(), Some(9));
        assert_eq!(MsgpackValue::Uint(u64::MAX).as_i64(), None);
        assert_eq!(MsgpackValue::Uint(10).as_i64(), Some(10));
        assert_eq!(MsgpackValue::Int(-4).as_i64(), Some(-4));
        assert_eq!(MsgpackValue::Nil.as_i64(), None);
        assert_eq!(MsgpackValue::Float(1.5).as_f64(), Some(1.5));
        assert_eq!(MsgpackValue::Float(f64::NAN).as_f64(), None);
        assert_eq!(MsgpackValue::Uint(3).as_f64(), Some(3.0));
        assert_eq!(MsgpackValue::Int(-2).as_f64(), Some(-2.0));
        assert_eq!(MsgpackValue::Bool(true).as_f64(), None);
        assert_eq!(MsgpackValue::Nil.as_array(), None);
        assert_eq!(MsgpackValue::Nil.as_map(), None);

        // Simple scalars: nil, bools, neg fixint, uint8/16/32/64, int8/16/32/64, f32, f64
        assert_eq!(decode_msgpack(&[0xc0], 10, 4), Ok(MsgpackValue::Nil));
        assert_eq!(
            decode_msgpack(&[0xc2], 10, 4),
            Ok(MsgpackValue::Bool(false))
        );
        assert_eq!(decode_msgpack(&[0xc3], 10, 4), Ok(MsgpackValue::Bool(true)));
        assert_eq!(decode_msgpack(&[0xff], 10, 4), Ok(MsgpackValue::Int(-1)));
        assert_eq!(
            decode_msgpack(&[0xcc, 200], 10, 4),
            Ok(MsgpackValue::Uint(200))
        );
        assert_eq!(
            decode_msgpack(&[0xcd, 0x01, 0x02], 10, 4),
            Ok(MsgpackValue::Uint(258))
        );
        assert_eq!(
            decode_msgpack(&[0xce, 0, 0, 0x01, 0x00], 10, 4),
            Ok(MsgpackValue::Uint(256))
        );
        assert_eq!(
            decode_msgpack(&[0xd0, (-5i8) as u8], 10, 4),
            Ok(MsgpackValue::Int(-5))
        );
        assert_eq!(
            decode_msgpack(&[0xd1, 0xff, 0xfe], 10, 4),
            Ok(MsgpackValue::Int(-2))
        );
        assert_eq!(
            decode_msgpack(&[0xd2, 0xff, 0xff, 0xff, 0xf6], 10, 4),
            Ok(MsgpackValue::Int(-10))
        );
        assert_eq!(
            decode_msgpack(
                &[0xd3, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x9c],
                10,
                4
            ),
            Ok(MsgpackValue::Int(-100))
        );
        let mut f32_buf = vec![0xca];
        f32_buf.extend_from_slice(&2.5f32.to_be_bytes());
        assert_eq!(
            decode_msgpack(&f32_buf, 10, 4),
            Ok(MsgpackValue::Float(2.5))
        );
        let mut f64_buf = vec![0xcb];
        f64_buf.extend_from_slice(&(-7.25f64).to_be_bytes());
        assert_eq!(
            decode_msgpack(&f64_buf, 10, 4),
            Ok(MsgpackValue::Float(-7.25))
        );

        // bin8, bin16, bin32
        assert_eq!(
            decode_msgpack(&[0xc4, 2, b'a', b'b'], 10, 4),
            Ok(MsgpackValue::Bin(vec![b'a', b'b']))
        );
        assert_eq!(
            decode_msgpack(&[0xc5, 0, 1, 0xaa], 10, 4),
            Ok(MsgpackValue::Bin(vec![0xaa]))
        );
        assert_eq!(
            decode_msgpack(&[0xc6, 0, 0, 0, 1, 0xbb], 10, 4),
            Ok(MsgpackValue::Bin(vec![0xbb]))
        );

        // ext8/16/32 and fixext1/2/4/8/16 all decode as Nil
        assert_eq!(
            decode_msgpack(&[0xc7, 1, 7, 0x01], 10, 4),
            Ok(MsgpackValue::Nil)
        );
        assert_eq!(
            decode_msgpack(&[0xc8, 0, 1, 7, 0x02], 10, 4),
            Ok(MsgpackValue::Nil)
        );
        assert_eq!(
            decode_msgpack(&[0xc9, 0, 0, 0, 1, 7, 0x03], 10, 4),
            Ok(MsgpackValue::Nil)
        );
        assert_eq!(decode_msgpack(&[0xd4, 1, 2], 10, 4), Ok(MsgpackValue::Nil));
        assert_eq!(
            decode_msgpack(&[0xd5, 1, 2, 3], 10, 4),
            Ok(MsgpackValue::Nil)
        );
        assert_eq!(
            decode_msgpack(&[0xd6, 1, 2, 3, 4, 5], 10, 4),
            Ok(MsgpackValue::Nil)
        );
        assert_eq!(
            decode_msgpack(&[0xd7, 1, 2, 3, 4, 5, 6, 7, 8, 9], 10, 4),
            Ok(MsgpackValue::Nil)
        );
        let mut fixext16 = vec![0xd8];
        fixext16.extend_from_slice(&[0u8; 17]);
        assert_eq!(decode_msgpack(&fixext16, 10, 4), Ok(MsgpackValue::Nil));

        // str8/16/32, array16/32, map16/32
        assert_eq!(
            decode_msgpack(&[0xd9, 2, b'h', b'i'], 10, 4),
            Ok(MsgpackValue::Str("hi".to_string()))
        );
        assert_eq!(
            decode_msgpack(&[0xda, 0, 2, b'o', b'k'], 10, 4),
            Ok(MsgpackValue::Str("ok".to_string()))
        );
        assert_eq!(
            decode_msgpack(&[0xdb, 0, 0, 0, 1, b'z'], 10, 4),
            Ok(MsgpackValue::Str("z".to_string()))
        );
        assert_eq!(
            decode_msgpack(&[0xdc, 0, 1, 7], 10, 4),
            Ok(MsgpackValue::Array(vec![MsgpackValue::Uint(7)]))
        );
        assert_eq!(
            decode_msgpack(&[0xdd, 0, 0, 0, 1, 8], 10, 4),
            Ok(MsgpackValue::Array(vec![MsgpackValue::Uint(8)]))
        );
        assert_eq!(
            decode_msgpack(&[0xde, 0, 1, 1, 2], 10, 4),
            Ok(MsgpackValue::Map(vec![(
                MsgpackValue::Uint(1),
                MsgpackValue::Uint(2)
            )]))
        );
        assert_eq!(
            decode_msgpack(&[0xdf, 0, 0, 0, 1, 3, 4], 10, 4),
            Ok(MsgpackValue::Map(vec![(
                MsgpackValue::Uint(3),
                MsgpackValue::Uint(4)
            )]))
        );

        // Error branches: empty EOF, reserved 0xc1, truncated slice, array/map length > remaining, map depth
        assert!(matches!(
            decode_msgpack(&[], 10, 4),
            Err(MsgpackError::Malformed(_))
        ));
        assert!(matches!(
            decode_msgpack(&[0xc1], 10, 4),
            Err(MsgpackError::Malformed(_))
        ));
        assert!(matches!(
            decode_msgpack(&[0xa5, b'a'], 10, 4),
            Err(MsgpackError::Malformed(_))
        ));
        assert!(matches!(
            decode_msgpack(&[0x95, 1], 10, 4),
            Err(MsgpackError::Malformed(_))
        ));
        assert!(matches!(
            decode_msgpack(&[0x85, 1, 2], 10, 4),
            Err(MsgpackError::Malformed(_))
        ));
        assert_eq!(
            decode_msgpack(&[0x81, 1, 0x81, 2, 3], 10, 1),
            Err(MsgpackError::DepthExceeded(1))
        );
    }
}
