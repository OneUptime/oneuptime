//! The secrets `npm start` gives config.env before OneUptime first starts:
//! ReplacePlaceholderSecrets.js (each public placeholder replaced with a
//! random value of its own) and VapidKeys.js (a browser push key pair).

use aws_lc_rs::encoding::{AsBigEndian, EcPrivateKeyBin};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::RngCore;

use crate::console::{line, listed, OK, WARN};
use crate::settings::{
    assigned_key_of, is_placeholder_value, split_line_ending, unquoted_value_of, with_new_value,
    Settings,
};

/// The secrets every start gives a value of their own when they hold a placeholder.
pub const GENERATED_SECRETS: [&str; 6] = [
    "ONEUPTIME_SECRET",
    "REGISTER_PROBE_KEY",
    "GLOBAL_PROBE_1_KEY",
    "GLOBAL_PROBE_2_KEY",
    "GLOBAL_RUNNER_KEY",
    "ONEUPTIME_SETUP_TOKEN",
];

/// The Let's Encrypt account key, cleared when it holds the placeholder.
pub const LETS_ENCRYPT_ACCOUNT_KEY_SETTING: &str = "LETS_ENCRYPT_ACCOUNT_KEY";
/// The browser push key pair's public half.
pub const VAPID_PUBLIC_KEY_SETTING: &str = "VAPID_PUBLIC_KEY";
/// The browser push key pair's private half.
pub const VAPID_PRIVATE_KEY_SETTING: &str = "VAPID_PRIVATE_KEY";
/// The file the private half may be read from instead.
pub const VAPID_PRIVATE_KEY_FILE_SETTING: &str = "VAPID_PRIVATE_KEY_FILE";

/// A datastore Docker Compose runs, and the settings of its password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledDatastore {
    /// Its name, as messages say it.
    pub datastore: &'static str,
    /// Its password's settings, which take one value.
    pub password_settings: &'static [&'static str],
    /// The settings naming its host.
    pub host_settings: &'static [&'static str],
    /// The hosts that are Compose's own.
    pub bundled_hosts: &'static [&'static str],
    /// Whether an empty host (single-node in-process cache without Valkey)
    /// still replaces the placeholder password in case `--profile ha` is enabled later.
    pub allow_empty_host: bool,
}

/// ClickHouse and Valkey, as ReplacePlaceholderSecrets.js lists them.
pub const BUNDLED_DATASTORE_PASSWORDS: [BundledDatastore; 2] = [
    BundledDatastore {
        datastore: "ClickHouse",
        password_settings: &["CLICKHOUSE_PASSWORD"],
        host_settings: &["CLICKHOUSE_HOST"],
        bundled_hosts: &["clickhouse"],
        allow_empty_host: false,
    },
    BundledDatastore {
        datastore: "Valkey",
        password_settings: &["VALKEY_PASSWORD", "REDIS_PASSWORD"],
        host_settings: &["VALKEY_HOST", "REDIS_HOST"],
        bundled_hosts: &["valkey", "redis"],
        allow_empty_host: true,
    },
];

/// What to do with a datastore's password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// It is no placeholder.
    Nothing,
    /// A placeholder of a datastore Compose runs: give it a value.
    Generate,
    /// A placeholder of a datastore elsewhere: say so, leave it.
    External,
}

fn effective_value(settings: &Settings, names: &[&str]) -> String {
    names
        .iter()
        .find_map(|name| settings.get(name).filter(|value| !value.is_empty()))
        .unwrap_or_default()
        .to_string()
}

/// ReplacePlaceholderSecrets.js's `datastorePasswordDecisions`.
pub fn datastore_password_decisions(settings: &Settings) -> Vec<(BundledDatastore, Decision)> {
    BUNDLED_DATASTORE_PASSWORDS
        .iter()
        .map(|entry| {
            let password = effective_value(settings, entry.password_settings);
            let host = effective_value(settings, entry.host_settings);
            let decision = if password.is_empty() || !is_placeholder_value(&password) {
                Decision::Nothing
            } else if (entry.allow_empty_host && host.is_empty())
                || entry.bundled_hosts.contains(&host.to_lowercase().as_str())
            {
                Decision::Generate
            } else {
                Decision::External
            };
            (*entry, decision)
        })
        .collect()
}

/// 32 random bytes as 64 lowercase hex digits, as `crypto.randomBytes(32).toString("hex")`.
pub fn generate_secret() -> String {
    let mut bytes = [0_u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// What `replace_placeholder_secrets` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    /// config.env with them replaced.
    pub contents: String,
    /// The settings given values, in the order they appear.
    pub replaced: Vec<String>,
    /// The settings cleared (LETS_ENCRYPT_ACCOUNT_KEY).
    pub cleared: Vec<String>,
    /// Datastores whose placeholder password is the operator's to change.
    pub left_for_operator: Vec<BundledDatastore>,
}

/// ReplacePlaceholderSecrets.js's `replacePlaceholderSecrets`: each
/// placeholder in GENERATED_SECRETS and in a bundled datastore's password
/// given a value of its own (one per datastore, shared by its settings),
/// and the Let's Encrypt account key's placeholder cleared, every other
/// byte of config.env kept.
pub fn replace_placeholder_secrets(
    contents: &str,
    make_secret: &mut dyn FnMut() -> String,
) -> Replaced {
    let settings = Settings::parse(contents);
    let decisions = datastore_password_decisions(&settings);
    let acme_key_in_config = !settings.is_value_unused(LETS_ENCRYPT_ACCOUNT_KEY_SETTING);
    let group_of = |key: &str| -> Option<String> {
        if GENERATED_SECRETS.contains(&key) {
            return Some(key.to_string());
        }
        decisions
            .iter()
            .find(|(entry, decision)| {
                *decision == Decision::Generate && entry.password_settings.contains(&key)
            })
            .map(|(entry, _)| entry.datastore.to_string())
    };
    let mut values: Vec<(String, String)> = Vec::new();
    let mut replaced: Vec<String> = Vec::new();
    let mut cleared: Vec<String> = Vec::new();
    let lines: Vec<String> = contents
        .split('\n')
        .map(|line| {
            let Some(key) = assigned_key_of(line) else {
                return line.to_string();
            };
            let (body, _) = split_line_ending(line);
            if key == LETS_ENCRYPT_ACCOUNT_KEY_SETTING {
                if !acme_key_in_config || !is_placeholder_value(&unquoted_value_of(body)) {
                    return line.to_string();
                }
                push_once(&mut cleared, &key);
                return with_new_value(line, "");
            }
            let Some(group) = group_of(&key) else {
                return line.to_string();
            };
            if !is_placeholder_value(&unquoted_value_of(body)) {
                return line.to_string();
            }
            let value = match values.iter().find(|(name, _)| *name == group) {
                Some((_, value)) => value.clone(),
                None => {
                    let value = make_secret();
                    values.push((group, value.clone()));
                    value
                }
            };
            push_once(&mut replaced, &key);
            with_new_value(line, &value)
        })
        .collect();
    Replaced {
        contents: lines.join("\n"),
        replaced,
        cleared,
        left_for_operator: decisions
            .iter()
            .filter(|(_, decision)| *decision == Decision::External)
            .map(|(entry, _)| *entry)
            .collect(),
    }
}

fn push_once(list: &mut Vec<String>, key: &str) {
    if !list.iter().any(|name| name == key) {
        list.push(key.to_string());
    }
}

/// A browser push key pair: (public, private), base64url without padding.
pub type VapidKeys = (String, String);

/// VapidKeys.js's `generateVapidKeys`: a P-256 pair, the public half as an
/// uncompressed point (65 bytes), the private half as its 32-byte scalar.
pub fn generate_vapid_keys() -> Result<VapidKeys, String> {
    let random = SystemRandom::new();
    let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random)
        .map_err(no_key_pair)?;
    vapid_keys_of(document.as_ref())
}

/// The pair in a PKCS#8 document, as VAPID writes it.
pub fn vapid_keys_of(pkcs8: &[u8]) -> Result<VapidKeys, String> {
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8).map_err(no_key_pair)?;
    let private: EcPrivateKeyBin<'static> =
        pair.private_key().as_be_bytes().map_err(no_key_pair)?;
    Ok((
        URL_SAFE_NO_PAD.encode(pair.public_key().as_ref()),
        URL_SAFE_NO_PAD.encode(private.as_ref()),
    ))
}

/// Why there is no key pair, whatever aws-lc said.
fn no_key_pair<E>(_: E) -> String {
    "no key pair could be made".to_string()
}

/// Whether config.env needs a pair: no half set, and no private key file.
pub fn needs_vapid_keys(settings: &Settings) -> bool {
    [
        VAPID_PUBLIC_KEY_SETTING,
        VAPID_PRIVATE_KEY_SETTING,
        VAPID_PRIVATE_KEY_FILE_SETTING,
    ]
    .iter()
    .all(|name| settings.trimmed(name).is_empty())
}

/// ReplacePlaceholderSecrets.js's `addVapidKeys`: a pair written into the
/// two lines config.example.env ships for it, when both are there and none
/// is set. `Ok(None)` when nothing was needed.
pub fn add_vapid_keys(
    contents: &str,
    make: &mut dyn FnMut() -> Result<VapidKeys, String>,
) -> Result<Option<String>, String> {
    let keys = [VAPID_PUBLIC_KEY_SETTING, VAPID_PRIVATE_KEY_SETTING];
    let has_line = |key: &str| {
        contents
            .split('\n')
            .any(|line| assigned_key_of(line).as_deref() == Some(key))
    };
    if !needs_vapid_keys(&Settings::parse(contents)) || !keys.iter().all(|key| has_line(key)) {
        return Ok(None);
    }
    let (public, private) = make()?;
    let written: Vec<String> = contents
        .split('\n')
        .map(|line| match assigned_key_of(line).as_deref() {
            Some(VAPID_PUBLIC_KEY_SETTING) => with_new_value(line, &public),
            Some(VAPID_PRIVATE_KEY_SETTING) => with_new_value(line, &private),
            _ => line.to_string(),
        })
        .collect();
    Ok(Some(written.join("\n")))
}

/// What `npm start` says of the secrets it gave values.
pub fn describe_replaced_secrets(replaced: &[String]) -> String {
    let mut datastores: Vec<&str> = Vec::new();
    for name in replaced {
        let datastore = BUNDLED_DATASTORE_PASSWORDS
            .iter()
            .find(|entry| entry.password_settings.contains(&name.as_str()))
            .map(|entry| entry.datastore);
        if let Some(datastore) = datastore.filter(|datastore| !datastores.contains(datastore)) {
            datastores.push(datastore);
        }
    }
    let mut message =
        format!(
        "Gave {} {} in config.env, in place of the public placeholders from config.example.env.",
        listed(replaced),
        if replaced.len() == 1 { "its own random value" } else { "their own random values" }
    );
    if !datastores.is_empty() {
        let one = datastores.len() == 1;
        message.push_str(&format!(
            " The bundled {} {} as this start recreates {}; anything else that signs in to {} needs the new value from config.env.",
            listed(&datastores),
            if one { "takes its new password" } else { "take their new passwords" },
            if one { "it" } else { "them" },
            if one { "it" } else { "them" }
        ));
    }
    line(OK, &message)
}

/// What `npm start` says when it cleared the Let's Encrypt key's placeholder.
pub fn describe_cleared_acme_key() -> String {
    line(OK, &format!("Cleared {LETS_ENCRYPT_ACCOUNT_KEY_SETTING} in config.env, which held the public placeholder from config.example.env: OneUptime makes its own Let's Encrypt account key and keeps it in its database."))
}

/// What `npm start` says when it gave config.env a push key pair.
pub fn describe_made_vapid_keys() -> String {
    line(OK, &format!("Gave config.env a browser push key pair of its own ({VAPID_PUBLIC_KEY_SETTING} and {VAPID_PRIVATE_KEY_SETTING}), so people can get alerts and on-call pages as browser notifications. Keep the pair: a browser registered for notifications with it gets none once it changes."))
}

/// What `npm start` says when no push key pair could be made.
pub fn describe_no_vapid_keys(reason: &str) -> String {
    line(WARN, &format!("config.env was not given a browser push key pair: {reason}. OneUptime makes a pair of its own as it starts, and keeps it in its database."))
}

/// What `npm start` says of a placeholder password of a datastore elsewhere.
pub fn describe_external_datastore_password(entry: &BundledDatastore) -> String {
    let setting = entry.password_settings[0];
    let host = entry.host_settings[0];
    let datastore = entry.datastore;
    line(WARN, &format!("{setting} in config.env is still the placeholder from config.example.env, which is public, and {host} points at a {datastore} that Docker Compose does not run, so it was left as it is. Give that {datastore} a long random password, and set {setting} to it."))
}

/// What `npm start` says when config.env could not be read or written.
pub fn describe_unchanged_config(action: &str, reason: &str) -> String {
    line(WARN, &format!("config.env could not be {action} ({reason}), so its placeholder secrets were not given random values. OneUptime starts anyway, but the bundled probes and global Runner do not register while REGISTER_PROBE_KEY, GLOBAL_PROBE_1_KEY, GLOBAL_PROBE_2_KEY or GLOBAL_RUNNER_KEY still holds the placeholder from config.example.env: set each to a long random value (openssl rand -hex 32 makes one)."))
}

/// What `npm start` says when the cleared key could not be written.
pub fn describe_uncleared_acme_key(reason: &str) -> String {
    line(WARN, &format!("config.env could not be written ({reason}), so {LETS_ENCRYPT_ACCOUNT_KEY_SETTING} still holds the public placeholder from config.example.env, which OneUptime would use as its Let's Encrypt account key. Clear it ({LETS_ENCRYPT_ACCOUNT_KEY_SETTING}=): OneUptime then makes its own."))
}
