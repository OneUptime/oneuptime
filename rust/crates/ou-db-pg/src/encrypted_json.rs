//! THE ENCRYPTED VALUES OF A JSON COLUMN, AS THEY ARE STORED AND AS THEY ARE READ (Node's
//! `EncryptedColumnValue`).
//!
//! A text column kept encrypted at rest is encrypted whole. A JSON column keeps its shape, and
//! only texts in it are encrypted:
//!
//! - Where its model names fields ([`ENCRYPTED_FIELDS`]): those fields of its object, or of each
//!   object of its list. A discovery scan's SNMP credential sets keep their names, versions and
//!   ports readable, in the shape every reader of the list knows. Text where an object belongs
//!   is encrypted whole, so no text in such a column is stored as written.
//! - Otherwise: each top-level value of its object, or of its list - a data source's custom
//!   headers keep their names.
//!
//! A text that is not our ciphertext reads as it is: it was written before its column was kept
//! encrypted, and `CredentialsAtRest:EncryptInPlace` has not reached it yet. A text that is our
//! ciphertext is never encrypted again, so a list read as it is stored can be written back.

use ou_crypto::{encrypt, read_stored_value, ENCRYPTED_VALUE_PREFIX};
use ou_schema_ir::PgColumnDescriptor;
use serde_json::{Map, Value};

/// `(table, column, fields)`: the fields each JSON column keeps encrypted, as Node's models
/// declare them (`@TableColumn({ encryptedFields })`).
pub const ENCRYPTED_FIELDS: &[(&str, &str, &[&str])] = &[
    ("NetworkDevice", "snmpV3Auth", &["authKey", "privKey"]),
    (
        "NetworkDeviceDiscoveryScan",
        "snmpConfigs",
        &["snmpCommunityString", "snmpV3AuthKey", "snmpV3PrivKey"],
    ),
    (
        "UserSession",
        "identityProviderSignOut",
        &["idToken", "nameId", "sessionIndex"],
    ),
];

/// The fields `column` of `table` keeps encrypted, or `None` where every top-level value is.
pub fn encrypted_fields(table: &str, column: &str) -> Option<&'static [&'static str]> {
    ENCRYPTED_FIELDS
        .iter()
        .find(|(in_table, name, _)| *in_table == table && *name == column)
        .map(|(_, _, fields)| *fields)
}

/// Whether `column` is kept encrypted inside its JSON, not whole.
pub fn is_encrypted_json(column: &PgColumnDescriptor) -> bool {
    column.encrypted && matches!(column.sql_type, "jsonb" | "json")
}

/// Whether `text` is our ciphertext (`Encryption.looksEncrypted`).
pub fn looks_encrypted(text: &str) -> bool {
    text.starts_with(ENCRYPTED_VALUE_PREFIX)
}

/// `value` with each text its column keeps encrypted ([`encrypted_fields`]) handed to `map`,
/// and kept as it is where `map` answers `None`. Everything else - the other fields, numbers,
/// nulls, objects inside the object - is as it was.
pub fn map_encrypted_texts(
    value: &Value,
    fields: Option<&[&str]>,
    map: &dyn Fn(&str) -> Option<String>,
) -> Value {
    let text = |value: &Value| match value {
        Value::String(text) => map(text).map_or_else(|| value.clone(), Value::String),
        other => other.clone(),
    };
    let object = |object: &Map<String, Value>| {
        object
            .iter()
            .map(|(name, value)| {
                let is_encrypted = fields.is_none_or(|fields| fields.contains(&name.as_str()));
                let value = if is_encrypted {
                    text(value)
                } else {
                    value.clone()
                };
                (name.clone(), value)
            })
            .collect::<Map<String, Value>>()
    };
    match (value, fields) {
        (Value::Array(entries), Some(_)) => Value::Array(
            entries
                .iter()
                .map(|entry| match entry {
                    Value::Object(entry) => Value::Object(object(entry)),
                    other => text(other),
                })
                .collect(),
        ),
        (Value::Array(entries), None) => Value::Array(entries.iter().map(text).collect()),
        (Value::Object(whole), _) => Value::Object(object(whole)),
        (other, _) => text(other),
    }
}

/// `value` as its column stores it: each text it keeps encrypted, encrypted with `secret`. An
/// empty text is kept as it is. When `skip_already_encrypted` is true (root / internal writes and
/// in-place encryption jobs), a text that is already our ciphertext is kept as it is; otherwise
/// every non-empty text is encrypted unconditionally.
pub fn encrypt_json_for_write(
    value: &Value,
    fields: Option<&[&str]>,
    secret: &str,
    skip_already_encrypted: bool,
) -> Value {
    map_encrypted_texts(value, fields, &|text| {
        (!text.is_empty() && !(skip_already_encrypted && looks_encrypted(text)))
            .then(|| encrypt(text, secret))
    })
}

/// `value` as its column stores it: each text it keeps encrypted, encrypted with `secret`. An
/// empty text, and one that is our ciphertext already, are as they are.
pub fn encrypt_json(value: &Value, fields: Option<&[&str]>, secret: &str) -> Value {
    encrypt_json_for_write(value, fields, secret, true)
}

/// `stored` as its readers see it: each ciphertext read with `secret`, or with `previous` while
/// the secret is rotated. One that neither reads is handed back as it is stored.
pub fn decrypt_json(
    stored: &Value,
    fields: Option<&[&str]>,
    secret: &str,
    previous: Option<&str>,
) -> Value {
    map_encrypted_texts(stored, fields, &|text| {
        read_stored_value(text, secret, previous)
    })
}

/// The texts `stored` should keep encrypted that are set and still as written
/// (`EncryptColumnInPlace.getPlaintextFields`): what is left to encrypt.
pub fn plaintexts_of(stored: &Value, fields: Option<&[&str]>) -> Vec<String> {
    let found = std::cell::RefCell::new(Vec::new());
    map_encrypted_texts(stored, fields, &|text| {
        if !text.is_empty() && !looks_encrypted(text) {
            found.borrow_mut().push(text.to_string());
        }
        None
    });
    found.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{find_column, find_table};
    use serde_json::json;

    const SECRET: &str = "test-secret";

    #[test]
    fn every_column_with_encrypted_fields_is_an_encrypted_json_column() {
        for (table, column, fields) in ENCRYPTED_FIELDS {
            let descriptor = find_table(table).and_then(|table| find_column(table, column));
            assert!(
                descriptor.is_some_and(is_encrypted_json),
                "{table}.{column}"
            );
            assert!(!fields.is_empty(), "{table}.{column}");
        }
        assert_eq!(encrypted_fields("DataSource", "customHeaders"), None);
    }

    #[test]
    fn the_named_fields_of_an_object_or_of_each_object_of_a_list_are_encrypted() {
        let fields = encrypted_fields("NetworkDeviceDiscoveryScan", "snmpConfigs");
        let sets = json!([
            { "name": "Core", "snmpVersion": "V2c", "snmpPort": 161, "snmpCommunityString": "core-ro" },
            { "name": "v3", "snmpV3AuthKey": "auth", "snmpV3PrivKey": "", "nested": { "snmpV3AuthKey": "kept" } },
            "left over",
            7,
        ]);
        let stored = encrypt_json(&sets, fields, SECRET);
        assert_eq!(stored[0]["name"], "Core");
        assert_eq!(stored[0]["snmpPort"], 161);
        assert!(stored[0]["snmpCommunityString"]
            .as_str()
            .is_some_and(looks_encrypted));
        assert!(stored[1]["snmpV3AuthKey"]
            .as_str()
            .is_some_and(looks_encrypted));
        // An empty field has nothing to keep secret, and an object inside is as it was.
        assert_eq!(stored[1]["snmpV3PrivKey"], "");
        assert_eq!(stored[1]["nested"], json!({ "snmpV3AuthKey": "kept" }));
        assert!(stored[2].as_str().is_some_and(looks_encrypted));
        assert_eq!(stored[3], 7);
        assert_eq!(decrypt_json(&stored, fields, SECRET, None), sets);
        // Written back as it was read from the table, nothing is encrypted twice.
        assert_eq!(encrypt_json(&stored, fields, SECRET), stored);
        assert!(plaintexts_of(&stored, fields).is_empty());
        assert_eq!(
            plaintexts_of(&sets, fields),
            ["core-ro", "auth", "left over"]
        );

        let device = json!({ "username": "netops", "authKey": "a", "privKey": "p" });
        let fields = encrypted_fields("NetworkDevice", "snmpV3Auth");
        let stored = encrypt_json(&device, fields, SECRET);
        assert_eq!(stored["username"], "netops");
        assert!(stored["privKey"].as_str().is_some_and(looks_encrypted));
        assert_eq!(decrypt_json(&stored, fields, SECRET, None), device);
    }

    #[test]
    fn with_no_fields_named_each_top_level_value_is_encrypted() {
        let headers =
            json!({ "X-API-Key": "k", "value": "v", "proxy": { "runnerId": "r" }, "n": 1 });
        let stored = encrypt_json(&headers, None, SECRET);
        assert!(stored["X-API-Key"].as_str().is_some_and(looks_encrypted));
        assert!(stored["value"].as_str().is_some_and(looks_encrypted));
        assert_eq!(stored["proxy"], json!({ "runnerId": "r" }));
        assert_eq!(stored["n"], 1);
        assert_eq!(decrypt_json(&stored, None, SECRET, None), headers);
        assert_eq!(
            decrypt_json(
                &encrypt_json(&json!(["a", 2]), None, SECRET),
                None,
                SECRET,
                None
            ),
            json!(["a", 2])
        );
    }

    #[test]
    fn a_value_of_the_previous_secret_is_read_and_an_unreadable_one_is_as_stored() {
        // A salt of the test's own: reading it with another secret goes the same way each run.
        let key = ou_crypto::encrypt_with_salt("auth-key", "before", b"a-salt-1");
        let stored = json!({ "authKey": key });
        let fields = Some(&["authKey"][..]);
        assert_eq!(
            decrypt_json(&stored, fields, SECRET, Some("before")),
            json!({ "authKey": "auth-key" })
        );
        assert_eq!(decrypt_json(&stored, fields, SECRET, None), stored);
        assert_eq!(decrypt_json(&Value::Null, None, SECRET, None), Value::Null);
    }

    #[test]
    fn non_root_write_re_encrypts_ciphertext_prefixed_json_values() {
        let original_cipher = ou_crypto::encrypt("inner-secret", SECRET);
        assert!(looks_encrypted(&original_cipher));

        let fields = encrypted_fields("NetworkDevice", "snmpV3Auth");
        let payload = json!({ "username": "netops", "authKey": original_cipher, "privKey": "" });

        // Non-root write (`skip_already_encrypted = false`) encrypts the ciphertext-prefixed value
        // again so decrypting returns the literal submitted string, never the inner plaintext.
        let stored_non_root = encrypt_json_for_write(&payload, fields, SECRET, false);
        assert_ne!(stored_non_root["authKey"], payload["authKey"]);
        assert!(stored_non_root["authKey"]
            .as_str()
            .is_some_and(looks_encrypted));
        assert_eq!(stored_non_root["privKey"], "");
        assert_eq!(
            decrypt_json(&stored_non_root, fields, SECRET, None),
            payload
        );

        // Root write (`skip_already_encrypted = true`) keeps already-encrypted values intact.
        let stored_root = encrypt_json_for_write(&payload, fields, SECRET, true);
        assert_eq!(stored_root["authKey"], payload["authKey"]);
    }
}
