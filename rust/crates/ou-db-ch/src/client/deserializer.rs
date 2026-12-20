//! ClickHouse JSONEachRow serde deserializer and string/number adapters.

use super::*;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use std::time::SystemTime;

/// Summary of a single WAL-to-ClickHouse flush pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalFlushReport {
    /// Number of WAL records successfully inserted into ClickHouse.
    pub flushed_records: usize,
    /// Number of coalesced ClickHouse HTTP `INSERT` requests executed.
    pub merged_inserts: usize,
    /// Number of permanently rejected poison records/chunks moved to the dead-letter log.
    pub dead_lettered_records: usize,
    /// When the earliest of the segments those were in was begun: about when the first of
    /// them was received (`None` when none was dead-lettered).
    pub dead_lettered_since: Option<SystemTime>,
    /// Number of sealed WAL segments compacted (deleted) after completion.
    pub compacted_segments: usize,
}

/// Serde helper that accepts either a JSON number or a quoted decimal string as `u64`
/// (ClickHouse versions prior to 25.8 quote `UInt64` in `JSONEachRow` by default).
pub fn de_u64_from_str_or_num<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StrOrU64 {
        Num(u64),
        Signed(i64),
        Str(String),
    }
    match StrOrU64::deserialize(deserializer)? {
        StrOrU64::Num(n) => Ok(n),
        StrOrU64::Signed(n) => u64::try_from(n).map_err(de::Error::custom),
        StrOrU64::Str(s) => s.trim().parse::<u64>().map_err(de::Error::custom),
    }
}

/// Serde helper that accepts either a JSON number or a quoted decimal string as `i64`
/// (ClickHouse versions prior to 25.8 quote `Int64` in `JSONEachRow` by default).
pub fn de_i64_from_str_or_num<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StrOrI64 {
        Num(i64),
        Unsigned(u64),
        Str(String),
    }
    match StrOrI64::deserialize(deserializer)? {
        StrOrI64::Num(n) => Ok(n),
        StrOrI64::Unsigned(n) => i64::try_from(n).map_err(de::Error::custom),
        StrOrI64::Str(s) => s.trim().parse::<i64>().map_err(de::Error::custom),
    }
}

/// Deserializer wrapper over `&serde_json::Value` that transparently parses
/// ClickHouse-quoted integer strings (e.g. `"12345"`) when the Rust target type
/// expects a numeric primitive, while leaving `String` and `Value` fields untouched.
pub(super) struct ClickHouseValueDeserializer<'de>(&'de Value);

impl<'de> ClickHouseValueDeserializer<'de> {
    pub(super) fn map_err<E: de::Error>(err: serde_json::Error) -> E {
        de::Error::custom(err)
    }
}

pub(super) struct ClickHouseSeqAccess<'de> {
    pub(super) iter: std::slice::Iter<'de, Value>,
}

impl<'de> SeqAccess<'de> for ClickHouseSeqAccess<'de> {
    type Error = serde_json::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some(v) => seed.deserialize(ClickHouseValueDeserializer(v)).map(Some),
            None => Ok(None),
        }
    }
}

pub(super) struct ClickHouseMapAccess<'de> {
    pub(super) iter: serde_json::map::Iter<'de>,
    pub(super) value: Option<&'de Value>,
}

impl<'de> MapAccess<'de> for ClickHouseMapAccess<'de> {
    type Error = serde_json::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some((k, v)) => {
                self.value = Some(v);
                seed.deserialize(de::value::StrDeserializer::<serde_json::Error>::new(
                    k.as_str(),
                ))
                .map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: de::DeserializeSeed<'de>,
    {
        let Some(v) = self.value.take() else {
            return Err(de::Error::custom("map value requested before key"));
        };
        seed.deserialize(ClickHouseValueDeserializer(v))
    }
}

impl<'de> Deserializer<'de> for ClickHouseValueDeserializer<'de> {
    type Error = serde_json::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_any(visitor)
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_bool(visitor)
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i8>() {
                return visitor.visit_i8(n);
            }
        }
        self.0.deserialize_i8(visitor)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i16>() {
                return visitor.visit_i16(n);
            }
        }
        self.0.deserialize_i16(visitor)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i32>() {
                return visitor.visit_i32(n);
            }
        }
        self.0.deserialize_i32(visitor)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i64>() {
                return visitor.visit_i64(n);
            }
        }
        self.0.deserialize_i64(visitor)
    }

    fn deserialize_i128<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i128>() {
                return visitor.visit_i128(n);
            }
        }
        self.0.deserialize_i128(visitor)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u8>() {
                return visitor.visit_u8(n);
            }
        }
        self.0.deserialize_u8(visitor)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u16>() {
                return visitor.visit_u16(n);
            }
        }
        self.0.deserialize_u16(visitor)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u32>() {
                return visitor.visit_u32(n);
            }
        }
        self.0.deserialize_u32(visitor)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u64>() {
                return visitor.visit_u64(n);
            }
        }
        self.0.deserialize_u64(visitor)
    }

    fn deserialize_u128<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u128>() {
                return visitor.visit_u128(n);
            }
        }
        self.0.deserialize_u128(visitor)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<f32>() {
                return visitor.visit_f32(n);
            }
        }
        self.0.deserialize_f32(visitor)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<f64>() {
                return visitor.visit_f64(n);
            }
        }
        self.0.deserialize_f64(visitor)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_char(visitor)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_str(visitor)
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_string(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_bytes(visitor)
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_byte_buf(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_unit(visitor)
    }

    fn deserialize_unit_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_unit_struct(name, visitor)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Value::Array(arr) => visitor.visit_seq(ClickHouseSeqAccess { iter: arr.iter() }),
            _ => self.0.deserialize_seq(visitor),
        }
    }

    fn deserialize_tuple<V>(self, _len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Value::Object(obj) => visitor.visit_map(ClickHouseMapAccess {
                iter: obj.iter(),
                value: None,
            }),
            _ => self.0.deserialize_map(visitor),
        }
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_identifier(visitor)
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0
            .deserialize_ignored_any(visitor)
            .map_err(Self::map_err)
    }
}

/// Deserializes a single `JSONEachRow` line returned by ClickHouse, transparently
/// unquoting 64-bit integer strings emitted by ClickHouse `< 25.8` (or default
/// `output_format_json_quote_64bit_integers=1`) when the target field is numeric.
pub fn deserialize_clickhouse_json_row<T: for<'de> Deserialize<'de>>(
    line: &str,
) -> Result<T, ClickHouseError> {
    match serde_json::from_str::<T>(line) {
        Ok(item) => Ok(item),
        Err(direct_err) => {
            let value: Value = serde_json::from_str(line).map_err(|_| protocol_err(direct_err))?;
            T::deserialize(ClickHouseValueDeserializer(&value)).map_err(protocol_err)
        }
    }
}
