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
    /// Total number of permanently rejected records/chunks moved to the dead-letter log
    /// (`storage_refused_records + row_data_rejected_records`).
    pub dead_lettered_records: usize,
    /// Number of dead-lettered chunks refused by storage/schema/partition failures rather than
    /// unreadable row values. Only these represent server-side ingestion loss.
    pub storage_refused_records: usize,
    /// Number of dead-lettered chunks refused because of unreadable or out-of-range row values
    /// supplied by a sender.
    pub row_data_rejected_records: usize,
    /// When the earliest of the segments containing dead-lettered chunks was begun: about when
    /// the first of them was received (`None` when none was dead-lettered).
    pub dead_lettered_since: Option<SystemTime>,
    /// When the earliest of the segments containing storage-refused chunks was begun (`None` when
    /// no chunk was refused by storage).
    pub storage_refused_since: Option<SystemTime>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::IgnoredAny;
    use serde_json::json;
    use std::collections::BTreeMap;

    /// Serde helper that accepts either a JSON number or a quoted decimal string as `i64`
    /// (ClickHouse versions prior to 25.8 quote `Int64` in `JSONEachRow` by default).
    fn de_i64_from_str_or_num<'de, D>(deserializer: D) -> Result<i64, D::Error>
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

    #[derive(Debug, Deserialize, PartialEq)]
    struct NumAdapters {
        #[serde(deserialize_with = "de_u64_from_str_or_num")]
        u: u64,
        #[serde(deserialize_with = "de_i64_from_str_or_num")]
        i: i64,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct NewtypeU64(u64);

    #[derive(Debug, Deserialize, PartialEq)]
    struct UnitMarker;

    #[derive(Debug, Deserialize, PartialEq)]
    struct PairStruct(i32, u64);

    #[derive(Debug, Deserialize, PartialEq)]
    enum StatusEnum {
        Active,
        Code(u32),
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct AllPrimitives {
        flag: bool,
        a: i8,
        b: i16,
        c: i32,
        d: i64,
        e: i128,
        f: u8,
        g: u16,
        h: u32,
        i: u64,
        j: u128,
        k: f32,
        l: f64,
        ch: char,
        text: String,
        opt_some: Option<i64>,
        opt_none: Option<i64>,
        unit: (),
        unit_s: UnitMarker,
        newtype: NewtypeU64,
        seq: Vec<u64>,
        tuple: (i32, u64),
        pair: PairStruct,
        map: BTreeMap<String, u64>,
        status: StatusEnum,
        any_val: Value,
    }

    struct RawBytes(Vec<u8>);

    impl<'de> Deserialize<'de> for RawBytes {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct BytesVisitor;
            impl Visitor<'_> for BytesVisitor {
                type Value = RawBytes;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("byte slice")
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(RawBytes(v.as_bytes().to_vec()))
                }
            }
            deserializer.deserialize_bytes(BytesVisitor)
        }
    }

    struct RawByteBuf(Vec<u8>);

    impl<'de> Deserialize<'de> for RawByteBuf {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct ByteBufVisitor;
            impl Visitor<'_> for ByteBufVisitor {
                type Value = RawByteBuf;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("byte buffer")
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(RawByteBuf(v.as_bytes().to_vec()))
                }
            }
            deserializer.deserialize_byte_buf(ByteBufVisitor)
        }
    }

    struct BorrowedStrHolder(String);

    impl<'de> Deserialize<'de> for BorrowedStrHolder {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct StrVisitor;
            impl Visitor<'_> for StrVisitor {
                type Value = BorrowedStrHolder;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a string")
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(BorrowedStrHolder(v.to_string()))
                }
            }
            deserializer.deserialize_str(StrVisitor)
        }
    }

    struct IdentHolder(String);

    impl<'de> Deserialize<'de> for IdentHolder {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct IdentVisitor;
            impl Visitor<'_> for IdentVisitor {
                type Value = IdentHolder;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("an identifier")
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(IdentHolder(v.to_string()))
                }
            }
            deserializer.deserialize_identifier(IdentVisitor)
        }
    }

    /// A row holds what somebody's telemetry says, and serde_json would read the text under this
    /// key as JSON of its own.
    #[test]
    fn a_text_in_a_row_is_not_read_as_json() -> Result<(), Box<dyn std::error::Error>> {
        const KEY: &str = "$serde_json::private::RawValue";
        let line = json!({ "attributes": { KEY: "[1,2]" } }).to_string();
        let row: Value = deserialize_clickhouse_json_row(&line)?;
        let attributes = row["attributes"].as_object().ok_or("no attributes")?;
        assert!(attributes.values().eq([&json!("[1,2]")]), "{row}");
        Ok(())
    }

    #[test]
    fn de_u64_and_i64_accept_numbers_and_quoted_strings_and_reject_out_of_range(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let from_nums: NumAdapters = serde_json::from_str(r#"{"u": 42, "i": -7}"#)?;
        assert_eq!(from_nums, NumAdapters { u: 42, i: -7 });

        let from_strs: NumAdapters = serde_json::from_str(
            r#"{"u": " 18446744073709551615 ", "i": " -9223372036854775808 "}"#,
        )?;
        assert_eq!(
            from_strs,
            NumAdapters {
                u: u64::MAX,
                i: i64::MIN,
            }
        );

        // Negative number hits StrOrU64::Signed -> try_from error.
        assert!(serde_json::from_str::<NumAdapters>(r#"{"u": -1, "i": 0}"#).is_err());
        // Out-of-i64-range u64 hits StrOrI64::Unsigned -> try_from error.
        let huge_u64 = format!(r#"{{"u": 1, "i": {}}}"#, u64::MAX);
        assert!(serde_json::from_str::<NumAdapters>(&huge_u64).is_err());
        // Invalid decimal strings fail cleanly.
        assert!(serde_json::from_str::<NumAdapters>(r#"{"u": "abc", "i": 0}"#).is_err());
        assert!(serde_json::from_str::<NumAdapters>(r#"{"u": 0, "i": "abc"}"#).is_err());
        Ok(())
    }

    #[test]
    fn clickhouse_value_deserializer_handles_quoted_primitives_and_complex_types(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Quoted integers and floats + extra ignored field force fallback to ClickHouseValueDeserializer.
        let line = json!({
            "flag": true,
            "a": "-8",
            "b": "-16",
            "c": "-32",
            "d": "-64",
            "e": "-128",
            "f": "8",
            "g": "16",
            "h": "32",
            "i": "64",
            "j": "128",
            "k": "1.5",
            "l": "2.25",
            "ch": "Z",
            "text": "hello",
            "opt_some": "99",
            "opt_none": null,
            "unit": null,
            "unit_s": null,
            "newtype": "777",
            "seq": ["1", "2", 3],
            "tuple": ["-5", "10"],
            "pair": ["-9", "20"],
            "map": { "x": "11", "y": 22 },
            "status": "Active",
            "any_val": { "nested": [1, "two"] },
            "unknown_extra": { "drop": [1, 2, 3] }
        })
        .to_string();

        let decoded: AllPrimitives = deserialize_clickhouse_json_row(&line)?;
        assert!(decoded.flag);
        assert_eq!(decoded.a, -8);
        assert_eq!(decoded.b, -16);
        assert_eq!(decoded.c, -32);
        assert_eq!(decoded.d, -64);
        assert_eq!(decoded.e, -128);
        assert_eq!(decoded.f, 8);
        assert_eq!(decoded.g, 16);
        assert_eq!(decoded.h, 32);
        assert_eq!(decoded.i, 64);
        assert_eq!(decoded.j, 128);
        assert!((decoded.k - 1.5).abs() < f32::EPSILON);
        assert!((decoded.l - 2.25).abs() < f64::EPSILON);
        assert_eq!(decoded.ch, 'Z');
        assert_eq!(decoded.text, "hello");
        assert_eq!(decoded.opt_some, Some(99));
        assert_eq!(decoded.opt_none, None);
        assert_eq!(decoded.newtype, NewtypeU64(777));
        assert_eq!(decoded.seq, vec![1, 2, 3]);
        assert_eq!(decoded.tuple, (-5, 10));
        assert_eq!(decoded.pair, PairStruct(-9, 20));
        assert_eq!(decoded.map.get("x"), Some(&11));
        assert_eq!(decoded.map.get("y"), Some(&22));
        assert_eq!(decoded.status, StatusEnum::Active);
        assert_eq!(decoded.any_val["nested"][0], 1);

        // Numeric (unquoted) fallback paths on ClickHouseValueDeserializer directly.
        let unquoted = json!({
            "flag": false,
            "a": -1,
            "b": -2,
            "c": -3,
            "d": -4,
            "e": -5,
            "f": 1,
            "g": 2,
            "h": 3,
            "i": 4,
            "j": 5,
            "k": 0.5,
            "l": 0.25,
            "ch": "A",
            "text": "ok",
            "opt_some": 7,
            "opt_none": null,
            "unit": null,
            "unit_s": null,
            "newtype": 9,
            "seq": [4],
            "tuple": [1, 2],
            "pair": [3, 4],
            "map": { "k": 5 },
            "status": { "Code": 200 },
            "any_val": "raw"
        });
        let direct = AllPrimitives::deserialize(ClickHouseValueDeserializer(&unquoted))?;
        assert!(!direct.flag);
        assert_eq!(direct.status, StatusEnum::Code(200));
        assert_eq!(direct.e, -5);
        assert_eq!(direct.j, 5);

        // Exercise str, bytes, byte_buf, identifier, and ignored_any methods directly.
        let str_val = json!("hello-bytes");
        assert_eq!(
            BorrowedStrHolder::deserialize(ClickHouseValueDeserializer(&str_val))?.0,
            "hello-bytes"
        );
        assert_eq!(
            RawBytes::deserialize(ClickHouseValueDeserializer(&str_val))?.0,
            b"hello-bytes"
        );
        assert_eq!(
            RawByteBuf::deserialize(ClickHouseValueDeserializer(&str_val))?.0,
            b"hello-bytes"
        );
        assert_eq!(
            IdentHolder::deserialize(ClickHouseValueDeserializer(&str_val))?.0,
            "hello-bytes"
        );
        let _ignored = IgnoredAny::deserialize(ClickHouseValueDeserializer(&str_val))?;
        let mapped: serde_json::Error = ClickHouseValueDeserializer::map_err(
            serde_json::from_str::<Value>("{").err().ok_or("err")?,
        );
        assert!(!mapped.to_string().is_empty());
        // Exercise expecting() on error paths for the test visitors too.
        let num_val = json!(123);
        assert!(RawBytes::deserialize(ClickHouseValueDeserializer(&num_val)).is_err());
        assert!(RawByteBuf::deserialize(ClickHouseValueDeserializer(&num_val)).is_err());
        assert!(BorrowedStrHolder::deserialize(ClickHouseValueDeserializer(&num_val)).is_err());
        assert!(IdentHolder::deserialize(ClickHouseValueDeserializer(&num_val)).is_err());

        // Non-array for seq and non-object for map delegate cleanly to error.
        let scalar = json!("not-a-container");
        assert!(Vec::<u64>::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(
            BTreeMap::<String, u64>::deserialize(ClickHouseValueDeserializer(&scalar)).is_err()
        );
        // Invalid numeric strings delegate cleanly to error.
        assert!(i8::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(i16::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(i32::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(i64::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(i128::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(u8::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(u16::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(u32::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(u64::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(u128::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(f32::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());
        assert!(f64::deserialize(ClickHouseValueDeserializer(&scalar)).is_err());

        // MapAccess requesting value before key returns an explicit error.
        let obj = serde_json::Map::new();
        let mut access = ClickHouseMapAccess {
            iter: obj.iter(),
            value: None,
        };
        let err = access
            .next_value::<Value>()
            .err()
            .ok_or("expected missing-key error")?;
        assert!(err.to_string().contains("before key"));

        // Malformed JSON and direct-deserialize happy path on deserialize_clickhouse_json_row.
        assert!(deserialize_clickhouse_json_row::<Value>("{not json").is_err());
        let ok_row: Value = deserialize_clickhouse_json_row(r#"{"n": 1}"#)?;
        assert_eq!(ok_row["n"], 1);
        Ok(())
    }
}
