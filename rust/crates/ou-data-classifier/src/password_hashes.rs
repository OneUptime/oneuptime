//! Passwords kept as passwords (Node's `Server/Utils/DataSecurity/PasswordHashes.ts`).
//!
//! A column or key named for a password should hold a hash - bcrypt, argon2, scrypt, PBKDF2, a
//! crypt(3) string, at worst a bare digest. One that holds anything else holds the passwords
//! themselves, which no detector can see: a short password looks like nothing. So a scan reads the
//! values of every field whose name says password, sets aside the empty, the placeholders
//! ("********", "!", a ${VAR} reference) and the encrypted, and reports the field when most of what
//! is left is not a hash.

use crate::field_collector::CollectedField;
use crate::field_name_hints::field_name_words;
use crate::field_value::FieldValue;
use crate::js::{JsStr, JsString};
use crate::regexp::Regex;
use std::sync::LazyLock;

/// The longest a password hash is, in UTF-16 code units; anything longer is not one.
const MAX_HASH_LENGTH: usize = 1_024;

/// The most values of one field read.
const MAX_VALUES_PER_FIELD: usize = 1_000;

/// The most password fields kept of a store.
pub const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;

/// The patterns a hash and its parts are told by, each anchored and bounded.
struct Patterns {
    bcrypt: Regex,
    crypt64: Regex,
    base64ish: Regex,
    hex: Regex,
    digits: Regex,
    sha_crypt_rounds: Regex,
    argon2_parameters: Regex,
    argon2_version: Regex,
    scrypt_parameters: Regex,
    phpass: Regex,
    mysql_native: Regex,
    postgres_md5: Regex,
    postgres_scram: Regex,
    sql_server_hash: Regex,
    ldap_scheme: Regex,
    werkzeug_method: Regex,
    variable_reference: Regex,
    jasypt: Regex,
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| {
    let pattern = |source: &str| Regex::built_in(source, "");
    Patterns {
        bcrypt: pattern(r"^\$2[abxy]?\$[0-9]{2}\$[./A-Za-z0-9]{53}$"),
        crypt64: pattern("^[./A-Za-z0-9]{1,1024}$"),
        base64ish: pattern("^[A-Za-z0-9+/._=-]{1,1024}$"),
        hex: pattern("^[0-9a-fA-F]{1,1024}$"),
        digits: pattern("^[0-9]{1,12}$"),
        sha_crypt_rounds: pattern("^rounds=[0-9]{1,10}$"),
        argon2_parameters: pattern("^m=[0-9]{1,10},t=[0-9]{1,10},p=[0-9]{1,3}"),
        argon2_version: pattern("^v=[0-9]{1,3}$"),
        scrypt_parameters: pattern("^ln=[0-9]{1,3},r=[0-9]{1,3},p=[0-9]{1,3}$"),
        phpass: pattern(r"^\$[PH]\$[./A-Za-z0-9]{31}$"),
        mysql_native: pattern(r"^\*[0-9A-Fa-f]{40}$"),
        postgres_md5: pattern("^md5[0-9a-f]{32}$"),
        postgres_scram: pattern(
            r"^SCRAM-SHA-256\$[0-9]{1,10}:[A-Za-z0-9+/=]{4,256}\$[A-Za-z0-9+/=]{4,256}:[A-Za-z0-9+/=]{4,256}$",
        ),
        sql_server_hash: pattern("^0x0[12]00[0-9A-Fa-f]{40,256}$"),
        ldap_scheme: pattern(r"^\{([A-Za-z0-9-]{2,24})\}"),
        werkzeug_method: pattern(
            "^(?:pbkdf2:[a-z0-9]{1,12}(?::[0-9]{1,10})?|scrypt(?::[0-9]{1,10}){0,3}|sha1|sha224|sha256|sha384|sha512|md5)$",
        ),
        variable_reference: pattern(r"^\$[A-Za-z_][A-Za-z0-9_]{0,127}$"),
        jasypt: pattern(r"^ENC\(.{1,1000}\)$"),
    }
});

/// A digest's length in hex: MD5 or NTLM, SHA-1, SHA-256, SHA-512.
const HEX_DIGEST_LENGTHS: [usize; 4] = [32, 40, 64, 128];

/// A digest's length in base64, and how many of its characters are padding: padded MD5, SHA-1,
/// SHA-256 and SHA-512, and the unpadded SHA-256 and SHA-512 (shorter unpadded ones are as likely
/// to be a generated password).
const BASE64_DIGEST_LENGTHS: [(usize, usize); 6] =
    [(24, 2), (28, 1), (44, 1), (88, 2), (43, 0), (86, 0)];

/// Django's hashers, named before the first "$".
const DJANGO_ALGORITHMS: &[&str] = &[
    "pbkdf2_sha256",
    "pbkdf2_sha1",
    "argon2",
    "bcrypt_sha256",
    "bcrypt",
    "scrypt",
    "sha1",
    "md5",
    "unsalted_sha1",
    "crypt",
];

/// LDAP userPassword schemes that keep the password as it is.
const LDAP_PLAINTEXT_SCHEMES: &[&str] = &["CLEARTEXT", "CLEAR", "PLAIN", "PLAINTEXT"];

/// Values that stand in for a password rather than being one: shadow's locked and empty markers,
/// masks, the words exports write instead, and a flag's value read as text.
const PLACEHOLDER_WORDS: &[&str] = &[
    "x",
    "*lk*",
    "np",
    "locked",
    "null",
    "none",
    "nil",
    "n/a",
    "na",
    "undefined",
    "redacted",
    "[redacted]",
    "<redacted>",
    "filtered",
    "[filtered]",
    "hidden",
    "masked",
    "[hidden]",
    "[masked]",
    "true",
    "false",
    "yes",
    "no",
    "on",
    "off",
];

/// Prefixes of a value held somewhere else: a secret manager, a vault.
const REFERENCE_PREFIXES: &[&str] = &[
    "vault:",
    "arn:aws:secretsmanager:",
    "arn:aws:ssm:",
    "secretsmanager:",
    "sm://",
    "op://",
    "keyvault:",
    "azurekeyvault:",
];

fn is_base64_digest(value: JsStr<'_>) -> bool {
    BASE64_DIGEST_LENGTHS
        .iter()
        .find(|(length, _)| *length == value.len())
        .is_some_and(|(length, padding)| {
            let (digest, end) = value.units().split_at(length - padding);
            end.iter().all(|unit| *unit == 0x3d)
                && digest.iter().all(|unit| {
                    matches!(
                        unit,
                        0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x2b | 0x2f | 0x2d | 0x5f
                    )
                })
        })
}

/// A crypt(3) string: `$id$[parameters$]salt$hash`.
fn is_modular_crypt(value: JsStr<'_>) -> bool {
    let patterns = &*PATTERNS;
    if patterns.bcrypt.is_match(value) || patterns.phpass.is_match(value) {
        return true;
    }
    let parts = value.split("$");
    let part = |index: usize| parts.get(index).copied().unwrap_or_default();
    let last = parts.last().copied().unwrap_or_default();
    match part(1).to_string().as_str() {
        // MD5-crypt: $1$salt$22 characters.
        "1" | "apr1" => parts.len() == 4 && last.len() == 22 && patterns.crypt64.is_match(last),
        // SHA-crypt: $5$[rounds=N$]salt$43 or 86 characters.
        id @ ("5" | "6") => {
            let expected = if id == "5" { 43 } else { 86 };
            let has_rounds = patterns.sha_crypt_rounds.is_match(part(2));
            parts.len() == if has_rounds { 5 } else { 4 }
                && last.len() == expected
                && patterns.crypt64.is_match(last)
        }
        // $argon2id$[v=19$]m=..,t=..,p=..$salt$hash
        "argon2id" | "argon2i" | "argon2d" => {
            let has_version = patterns.argon2_version.is_match(part(2));
            parts.len() == if has_version { 6 } else { 5 }
                && patterns
                    .argon2_parameters
                    .is_match(part(if has_version { 3 } else { 2 }))
                && last.len() >= 16
                && patterns.base64ish.is_match(last)
                && patterns.base64ish.is_match(part(parts.len() - 2))
        }
        // passlib: $scrypt$ln=16,r=8,p=1$salt$hash
        "scrypt" => {
            parts.len() == 5
                && patterns.scrypt_parameters.is_match(part(2))
                && last.len() >= 16
                && patterns.base64ish.is_match(last)
        }
        // scrypt in crypt(3): $7$parameters-and-salt$hash
        "7" => {
            parts.len() == 4
                && part(2).len() >= 14
                && patterns.crypt64.is_match(part(2))
                && last.len() >= 43
                && patterns.crypt64.is_match(last)
        }
        // yescrypt, Linux's default: $y$parameters$salt$hash
        "y" | "gy" => {
            parts.len() == 5
                && last.len() >= 43
                && patterns.crypt64.is_match(last)
                && patterns.crypt64.is_match(part(2))
        }
        // passlib: $pbkdf2-sha256$rounds$salt$hash
        "pbkdf2" | "pbkdf2-sha1" | "pbkdf2-sha256" | "pbkdf2-sha512" => {
            parts.len() == 5
                && patterns.digits.is_match(part(2))
                && last.len() >= 16
                && patterns.base64ish.is_match(last)
        }
        "bcrypt-sha256" | "sha1" => {
            parts.len() >= 5 && last.len() >= 16 && patterns.base64ish.is_match(last)
        }
        // MySQL caching_sha2_password: $A$005$salt-and-hash
        "A" => parts.len() >= 4 && value.len() >= 20,
        _ => false,
    }
}

/// Django's `algorithm$...$hash`.
fn is_django_hash(value: JsStr<'_>) -> bool {
    let Some(separator) = value.index_of("$", 0).filter(|separator| *separator > 0) else {
        return false;
    };
    let algorithm = value.slice_to(separator).to_string();
    let rest = value.slice_from(separator + 1);
    if !DJANGO_ALGORITHMS.contains(&algorithm.as_str()) {
        return false;
    }
    match algorithm.as_str() {
        // bcrypt and bcrypt_sha256 wrap a bcrypt string: bcrypt$$2b$12$...
        "bcrypt" | "bcrypt_sha256" => PATTERNS.bcrypt.is_match(rest),
        // argon2 wraps an argon2 string without its leading "$".
        "argon2" => is_modular_crypt(value.slice_from(separator)),
        _ => {
            let parts = rest.split("$");
            let last = parts.last().copied().unwrap_or_default();
            parts.len() >= 2 && last.len() >= 16 && PATTERNS.base64ish.is_match(last)
        }
    }
}

/// Werkzeug's `method$salt$hexhash`; its "plain" method keeps the password.
fn is_werkzeug_hash(value: JsStr<'_>) -> bool {
    let parts = value.split("$");
    let [method, salt, hash] = parts.as_slice() else {
        return false;
    };
    PATTERNS.werkzeug_method.is_match(*method)
        && !salt.is_empty()
        && hash.len() >= 32
        && PATTERNS.hex.is_match(*hash)
}

/// An LDAP userPassword value: `{SSHA}...`, `{CRYPT}$6$...`, never `{CLEARTEXT}`.
fn is_ldap_hash(value: JsStr<'_>) -> bool {
    let Some(scheme) = PATTERNS.ldap_scheme.find(value) else {
        return false;
    };
    let (start, end) = scheme.group(1).unwrap_or_default();
    let name = value.slice(start, end).to_upper_case().to_string();
    let rest = value.slice_from(scheme.end);
    if LDAP_PLAINTEXT_SCHEMES.contains(&name.as_str()) {
        return false;
    }
    if name == "CRYPT" {
        return is_modular_crypt(rest);
    }
    let without_dollars: Vec<u16> = rest
        .units()
        .iter()
        .copied()
        .filter(|unit| *unit != 0x24)
        .collect();
    rest.len() >= 16
        && PATTERNS
            .base64ish
            .is_match(JsStr::from(without_dollars.as_slice()))
}

/// Whether a trimmed value is a password hash.
fn is_hash(value: JsStr<'_>) -> bool {
    if value.is_empty() || value.len() > MAX_HASH_LENGTH {
        return false;
    }
    // A hash behind a locked-account marker ("!$6$...") is still a hash.
    let hash = if value.starts_with("!!") {
        value.slice_from(2)
    } else if value.starts_with("!") {
        value.slice_from(1)
    } else {
        value
    };
    if hash.starts_with("$") {
        return is_modular_crypt(hash);
    }
    if hash.starts_with("{") {
        return is_ldap_hash(hash);
    }
    let patterns = &*PATTERNS;
    if patterns.mysql_native.is_match(hash)
        || patterns.postgres_md5.is_match(hash)
        || patterns.postgres_scram.is_match(hash)
        || patterns.sql_server_hash.is_match(hash)
    {
        return true;
    }
    if hash.includes("$") {
        return is_django_hash(hash) || is_werkzeug_hash(hash);
    }
    (HEX_DIGEST_LENGTHS.contains(&hash.len()) && patterns.hex.is_match(hash))
        || is_base64_digest(hash)
}

/// Whether a value is a password hash - of any scheme a store is likely to hold - rather than a
/// password (`isPasswordHash`).
pub fn is_password_hash(value: &str) -> bool {
    is_hash(JsString::from(value).as_js().trim())
}

fn is_wrapped(value: JsStr<'_>, open: &str, close: &str) -> bool {
    value.len() > open.len() + close.len() && value.starts_with(open) && value.ends_with(close)
}

/// A value that is not the password itself: a mask, a marker, a word an export writes instead, or a
/// reference to where the secret is kept (${DB_PASSWORD}, {{ vault }}, %PASSWORD%, ENC(...),
/// vault:...).
fn is_placeholder(value: JsStr<'_>) -> bool {
    let is_one_character_repeated = value
        .units()
        .iter()
        .all(|unit| Some(unit) == value.units().first());
    let lower = value.to_lower_case();
    let lower = lower.as_js();
    is_one_character_repeated
        || PLACEHOLDER_WORDS.iter().any(|word| lower == *word)
        || is_wrapped(value, "${", "}")
        || is_wrapped(value, "{{", "}}")
        || is_wrapped(value, "$(", ")")
        || is_wrapped(value, "%", "%")
        || is_wrapped(value, "<", ">")
        || PATTERNS.variable_reference.is_match(value)
        || (value.len() <= MAX_HASH_LENGTH && PATTERNS.jasypt.is_match(value))
        || REFERENCE_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
}

/// A long opaque token - encrypted, not hashed, but no more a password a person chose: 44 or more
/// base64 characters with digits and both cases.
fn is_encrypted_looking(value: JsStr<'_>) -> bool {
    let holds = |range: std::ops::RangeInclusive<u16>| {
        value.units().iter().any(|unit| range.contains(unit))
    };
    (44..=MAX_HASH_LENGTH).contains(&value.len())
        && PATTERNS.base64ish.is_match(value)
        && holds(0x30..=0x39)
        && holds(0x41..=0x5a)
        && holds(0x61..=0x7a)
}

/// Words that name a password, wherever they sit in a field's name.
const PASSWORD_WORDS: &[&str] = &[
    "password",
    "passwort",
    "passwd",
    "passphrase",
    "passcode",
    "pswd",
    "pword",
    "pwd",
];

/// Short words that name a password only alone or before one of [`AFTER_WORDS`].
const SHORT_PASSWORD_WORDS: &[&str] = &["pass", "pw"];

/// What may follow the password word in a name that still holds the password, or its hash:
/// password_hash, hashed_password, password2, password_confirmation. Anything else -
/// password_changed_at, password_reset_token, password_hint - is about the password, not it.
const AFTER_WORDS: &[&str] = &[
    "hash",
    "hashed",
    "digest",
    "crypt",
    "crypted",
    "encrypted",
    "enc",
    "value",
    "val",
    "text",
    "plain",
    "plaintext",
    "clear",
    "cleartext",
    "raw",
    "str",
    "string",
    "md5",
    "sha1",
    "sha256",
    "sha512",
    "bcrypt",
    "argon2",
    "scrypt",
    "pbkdf2",
    "b64",
    "base64",
    "hex",
    "old",
    "new",
    "current",
    "prev",
    "previous",
    "confirm",
    "confirmation",
    "repeat",
    "again",
    "word",
    "phrase",
];

fn is_after_word(word: &str) -> bool {
    AFTER_WORDS.contains(&word)
        || ((1..=12).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Whether a field's name says it holds a password (`isPasswordFieldName`): `password`,
/// `user_password`, `passwordHash`, `hashed_password`, `pwd`, `DB_PASSWORD`, `pass_hash` - and not
/// `password_changed_at` or `boarding_pass`.
pub fn is_password_field_name(field_path: &str) -> bool {
    is_password_name(JsString::from(field_path).as_js())
}

fn is_password_name(field_path: JsStr<'_>) -> bool {
    let words = field_name_words(field_path);
    words.iter().enumerate().any(|(index, word)| {
        let following = words.get(index + 1..).unwrap_or_default();
        if !following.iter().all(|word| is_after_word(word)) {
            return false;
        }
        if SHORT_PASSWORD_WORDS.contains(&word.as_str()) {
            // `pass` alone or `pass_hash`, never `boarding_pass`.
            return words.len() == 1 || !following.is_empty();
        }
        // "passwordhash", "hashedpassword": the rest of the word counts too.
        PASSWORD_WORDS.iter().any(|password_word| {
            word.split_once(password_word)
                .is_some_and(|(_, suffix)| suffix.is_empty() || is_after_word(suffix))
        })
    })
}

/// What one value of a password field is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordValueKind {
    /// Nothing.
    Empty,
    /// What stands in for a password, or is about one: a mask, a reference, a flag, a number.
    Placeholder,
    /// A hash.
    Hash,
    /// Encrypted, by its looks.
    Encrypted,
    /// The password itself.
    Plaintext,
}

/// What one value of a password field is (`getPasswordValueKind`).
pub fn password_value_kind(value: &FieldValue) -> PasswordValueKind {
    let text = match value {
        FieldValue::Null => return PasswordValueKind::Empty,
        // A digest stored as bytes.
        FieldValue::Bytes(bytes) if bytes.is_empty() => return PasswordValueKind::Empty,
        FieldValue::Bytes(_) => return PasswordValueKind::Hash,
        FieldValue::Text(text) => text.as_js().trim(),
        // About a password, not one.
        _ => return PasswordValueKind::Placeholder,
    };
    if text.is_empty() {
        PasswordValueKind::Empty
    } else if is_hash(text) {
        PasswordValueKind::Hash
    } else if is_placeholder(text) {
        PasswordValueKind::Placeholder
    } else if is_encrypted_looking(text) {
        PasswordValueKind::Encrypted
    } else {
        PasswordValueKind::Plaintext
    }
}

/// The fields, of those given, whose name says password and whose values are mostly not hashes: the
/// passwords themselves (`findPlaintextPasswordFields`).
pub fn find_plaintext_password_fields(fields: &[CollectedField]) -> Vec<JsString> {
    fields
        .iter()
        .filter(|field| {
            if !is_password_name(field.path.as_js()) {
                return false;
            }
            let (mut plaintext, mut protected) = (0, 0);
            for value in field.values.iter().take(MAX_VALUES_PER_FIELD) {
                match password_value_kind(value) {
                    PasswordValueKind::Plaintext => plaintext += 1,
                    PasswordValueKind::Hash | PasswordValueKind::Encrypted => protected += 1,
                    _ => {}
                }
            }
            plaintext > protected
        })
        .map(|field| field.path.clone())
        .collect()
}

/// Adds to the password fields that a scan `found` those of the scans before it, `known`, that are
/// in what this one has not read: the passwords are still in them.
pub fn keep_unread_password_fields(
    found: &mut Vec<String>,
    known: &[String],
    is_unread: impl Fn(&str) -> bool,
) {
    for field in known {
        if found.len() < MAX_PLAINTEXT_PASSWORD_FIELDS && !found.contains(field) && is_unread(field)
        {
            found.push(field.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        let Patterns {
            bcrypt,
            crypt64,
            base64ish,
            hex,
            digits,
            sha_crypt_rounds,
            argon2_parameters,
            argon2_version,
            scrypt_parameters,
            phpass,
            mysql_native,
            postgres_md5,
            postgres_scram,
            sql_server_hash,
            ldap_scheme,
            werkzeug_method,
            variable_reference,
            jasypt,
        } = &*PATTERNS;
        for pattern in [
            bcrypt,
            crypt64,
            base64ish,
            hex,
            digits,
            sha_crypt_rounds,
            argon2_parameters,
            argon2_version,
            scrypt_parameters,
            phpass,
            mysql_native,
            postgres_md5,
            postgres_scram,
            sql_server_hash,
            ldap_scheme,
            werkzeug_method,
            variable_reference,
            jasypt,
        ] {
            assert!(pattern.is_compiled(), "{}", pattern.source());
        }
    }

    #[test]
    fn a_field_is_named_for_a_password_or_for_something_about_one() {
        for name in [
            "password",
            "user.password",
            "passwordHash",
            "hashed_password",
            "DB_PASSWORD",
            "pass_hash",
            "pass",
            "password2",
            "hashedpassword",
            "mypwdhash",
        ] {
            assert!(is_password_field_name(name), "{name}");
        }
        for name in [
            "password_changed_at",
            "boarding_pass",
            "password_hint",
            "compass",
            "",
        ] {
            assert!(!is_password_field_name(name), "{name}");
        }
    }

    #[test]
    fn a_password_is_told_from_what_stands_in_for_one() {
        use PasswordValueKind::{Empty, Encrypted, Hash, Placeholder, Plaintext};
        let hex = "0123456789abcdef".repeat(2);
        let sealed = format!("{}Zz9", "aB3dE6gH".repeat(6));
        for (value, kind) in [
            (FieldValue::Null, Empty),
            (FieldValue::from(" "), Empty),
            (FieldValue::Bytes(Vec::new()), Empty),
            (FieldValue::Bytes(vec![1]), Hash),
            (FieldValue::Bool(true), Placeholder),
            (FieldValue::Number(1234.0), Placeholder),
            (FieldValue::from("********"), Placeholder),
            (FieldValue::from("${DB_PASSWORD}"), Placeholder),
            (FieldValue::from("[REDACTED]"), Placeholder),
            (FieldValue::from(hex), Hash),
            (FieldValue::from(sealed), Encrypted),
            (FieldValue::from("sunflower 7"), Plaintext),
        ] {
            assert_eq!(password_value_kind(&value), kind, "{kind:?}");
        }
    }

    #[test]
    fn a_field_is_reported_when_most_of_its_values_are_passwords() {
        let hash = "0123456789abcdef".repeat(2);
        let field = |path: &str, values: &[&str]| CollectedField {
            path: JsString::from(path),
            values: values
                .iter()
                .map(|value| FieldValue::from(*value))
                .collect(),
        };
        let found = find_plaintext_password_fields(&[
            field("password", &["sunflower 7", "", &hash, "tulip 8"]),
            field("old_password", &["sunflower 7", &hash]),
            field("password_hint", &["the flower"]),
        ]);
        assert_eq!(found, ["password"]);
    }

    #[test]
    fn password_fields_of_what_a_scan_did_not_read_are_kept() {
        let fields =
            |all: &[&str]| -> Vec<String> { all.iter().map(ToString::to_string).collect() };
        let known = fields(&["users.password", "staff.pin", "users.secret"]);
        let mut found = fields(&["users.password"]);
        keep_unread_password_fields(&mut found, &known, |field| field.starts_with("staff."));
        assert_eq!(found, ["users.password", "staff.pin"]);

        let mut found = fields(&["a"; MAX_PLAINTEXT_PASSWORD_FIELDS]);
        keep_unread_password_fields(&mut found, &known, |_| true);
        assert_eq!(found.len(), MAX_PLAINTEXT_PASSWORD_FIELDS);
    }
}
