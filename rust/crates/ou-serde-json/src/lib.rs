//! serde_json as OneUptime's crates use it: under its own name, and with every key read as a key.
//!
//! serde_json keeps one key for itself, [`RAW_VALUE_KEY`]. Where an object begins with it, a
//! [`Value`] is not that object but the document in the text under the key. Whoever counted the
//! values around that text knows none of its own, its levels are counted from none again, and
//! where it is no JSON, all that stands around it is not read either. The key can be in any JSON
//! that others write, and in what OneUptime wrote of names that others chose, such as those of the
//! attributes in telemetry. [`from_str`], [`from_slice`] and [`from_value`] read it as any other
//! key, by the name [`ordinary_key`] gives it. [`with_ordinary_keys`] does so for a
//! [`Deserializer`] made by hand.
//!
//! Not so what serde_json reads for others: axum's `Json`, which ou-security's count of a body
//! stands before, sqlx, before which `ou_wire::storable_json` stands, reqwest's `json()`, and
//! [`from_reader`], with which we read files of our own.

mod raw_value_key;

pub use raw_value_key::{
    ordinary_key, spells_raw_value_key, with_ordinary_keys, LONGEST_RAW_VALUE_KEY, RAW_VALUE_KEY,
};
pub use serde_json_itself::{
    from_reader, json, map, ser, to_string, to_string_pretty, to_value, to_vec, to_vec_pretty,
    to_writer, to_writer_pretty, value, Deserializer, Error, Map, Number, Result, Serializer,
    Value,
};
/// serde_json's own readers, for what borrows from its text, such as a `&RawValue`. No [`Value`]
/// may be read with them.
pub use serde_json_itself::{from_slice as borrowed_from_slice, from_str as borrowed_from_str};

use raw_value_key::{give_ordinary_keys, parts_to_read};
use serde::de::DeserializeOwned;

/// serde_json's `from_slice`, with [`RAW_VALUE_KEY`] as any other key.
pub fn from_slice<T: DeserializeOwned>(json: &[u8]) -> Result<T> {
    serde_json_itself::from_slice(&with_ordinary_keys(json))
}

/// serde_json's `from_str`, with [`RAW_VALUE_KEY`] as any other key.
pub fn from_str<T: DeserializeOwned>(json: &str) -> Result<T> {
    match parts_to_read(json.as_bytes()) {
        None => serde_json_itself::from_str(json),
        Some(parts) => {
            let parts: Vec<&str> = parts.into_iter().map(|part| &json[part]).collect();
            serde_json_itself::from_str(&parts.concat())
        }
    }
}

/// serde_json's `from_value`, with [`RAW_VALUE_KEY`] as any other key.
pub fn from_value<T: DeserializeOwned>(mut value: Value) -> Result<T> {
    give_ordinary_keys(&mut value);
    serde_json_itself::from_value(value)
}
