//! Secrets and credentials: what unlocks another system (Node's `SecretDetectors.ts`).
//!
//! A leaked key is the one finding that is an incident on its own: whoever reads it can spend the
//! account, read the bucket, push to the repository. Most providers now mint keys with a fixed
//! prefix so that scanners can find them, and the prefix with the provider's length and alphabet
//! is proof enough on its own. A key without one - an AWS secret, a Datadog key, 32 hex
//! characters - counts only next to words that say whose it is. A value assigned to a field
//! called "password" or "api_key" counts when it is random enough to be real and is none of the
//! placeholders documentation is full of.
//!
//! Documented examples, test-mode keys and placeholders are test values: counted apart, never
//! findings.
//!
//! Every one is read however a value is written (#11340), its "+" its own, a base64 key's.

use crate::data_confidence::DataConfidence;
use crate::detector::{
    digits_only, is_placeholder_digits, DetectorDefinition, QuickCheck, TestValues, Validate,
};
use crate::js::{JsStr, JsString};
use crate::json::JsonValue;
use crate::percent_decoded_text::decode_uri_component;
use crate::text_readings::ReadingNeeds;
use crate::validators::{
    base58_check, base58_decode, is_ascii_digit, is_real_date, number_of, shannon_entropy,
};

/// What follows a key's prefix is filler, not a key, when it is this predictable (bits per
/// character) or repeats one character this many times in a row: "xxxxxxxx", "00000000". A real
/// key's random part sits near 4 to 6 bits per character and never runs one character eight
/// times.
const FILLER_ENTROPY: f64 = 2.0;
const FILLER_RUN: usize = 8;

/// The longest run of one character repeated: 5 in "abxxxxxc".
fn longest_run(value: JsStr<'_>) -> usize {
    let (mut longest, mut run, mut previous) = (0, 0, None);
    for unit in value.units() {
        run = if previous == Some(*unit) { run + 1 } else { 1 };
        previous = Some(*unit);
        longest = longest.max(run);
    }
    longest
}

/// Whether a key is a documented example or a placeholder rather than one someone holds: it says
/// EXAMPLE, as AWS's do, or what follows its prefix is filler.
pub fn is_example_token(value: JsStr<'_>, prefixes: &[&str]) -> bool {
    if value.includes("EXAMPLE") {
        return true;
    }
    let mut body = value;
    for prefix in prefixes {
        let after = value.slice_from(prefix.len());
        if value.starts_with(prefix) && after.len() < body.len() {
            body = after;
        }
    }
    body.is_empty() || shannon_entropy(body) < FILLER_ENTROPY || longest_run(body) >= FILLER_RUN
}

/// The kinds of characters a value is made of.
struct CharacterKinds {
    upper: bool,
    lower: bool,
    digit: bool,
    /// Anything but a letter, a digit and the separators of names (. _ -).
    symbol: bool,
}

fn character_kinds(value: JsStr<'_>) -> CharacterKinds {
    let holds = |is: fn(&u16) -> bool| value.units().iter().any(is);
    CharacterKinds {
        upper: holds(|unit| matches!(unit, 0x41..=0x5a)),
        lower: holds(|unit| matches!(unit, 0x61..=0x7a)),
        digit: holds(|unit| matches!(unit, 0x30..=0x39)),
        symbol: holds(|unit| {
            !matches!(
                unit,
                0x41..=0x5a | 0x61..=0x7a | 0x30..=0x39 | 0x2e | 0x5f | 0x2d
            )
        }),
    }
}

/// The value of one base64 digit, standard (+ /) or URL-safe (- _).
fn base64_digit(unit: u16) -> Option<u32> {
    match unit {
        0x41..=0x5a => Some(u32::from(unit) - 65),
        0x61..=0x7a => Some(u32::from(unit) - 71),
        0x30..=0x39 => Some(u32::from(unit) + 4),
        0x2b | 0x2d => Some(62),
        0x2f | 0x5f => Some(63),
        _ => None,
    }
}

/// Decodes base64 in either alphabet, with or without its "=" padding, or none when the text is
/// not base64.
pub fn decode_base64(value: JsStr<'_>) -> Option<Vec<u8>> {
    const EQUALS: u16 = 0x3d;
    let end = value
        .units()
        .iter()
        .rposition(|unit| *unit != EQUALS)
        .map_or(0, |last| last + 1);
    let padding = value.len() - end;
    if padding > 2 || end % 4 == 1 || (padding > 0 && !value.len().is_multiple_of(4)) {
        return None;
    }
    let mut bytes = Vec::with_capacity(end * 3 / 4);
    // At most 14 bits are ever pending.
    let (mut buffer, mut bits) = (0u32, 0u32);
    for unit in value.slice_to(end).units() {
        buffer = ((buffer << 6) | base64_digit(*unit)?) & 0xff_ffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(bytes)
}

/// Bytes as text, one character per byte: enough for JSON and "user:pass".
fn bytes_to_text(bytes: &[u8]) -> JsString {
    JsString::from(
        bytes
            .iter()
            .map(|byte| u16::from(*byte))
            .collect::<Vec<_>>(),
    )
}

/// Words a placeholder is made of, compared after the digits and marks a placeholder is dressed
/// in are taken off ("password123!", "_secret_").
const PLACEHOLDER_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passw0rd",
    "p@ssw0rd",
    "p@ssword",
    "pass",
    "pwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "key",
    "changeme",
    "change_me",
    "change-me",
    "changeit",
    "example",
    "sample",
    "test",
    "testing",
    "dummy",
    "fake",
    "placeholder",
    "redacted",
    "removed",
    "hidden",
    "masked",
    "null",
    "nil",
    "none",
    "undefined",
    "true",
    "false",
    "empty",
    "default",
    "unknown",
    "todo",
    "tbd",
    "fixme",
    "foo",
    "bar",
    "foobar",
    "qwerty",
    "letmein",
    "admin",
    "root",
    "guest",
    "user",
    "username",
    "value",
    "string",
    "required",
    "notset",
    "not_set",
    "unset",
    "xxx",
    "pw",
    "pa$$w0rd",
    "pa55word",
    "hunter2",
    "demo",
    "mock",
];

/// Words a placeholder holds between its separators: "sk-smoke-test-0123".
const PLACEHOLDER_SEGMENTS: &[&str] = &[
    "test",
    "testing",
    "example",
    "sample",
    "dummy",
    "fake",
    "placeholder",
    "changeme",
    "mock",
    "fixture",
];

/// How a placeholder starts: "your-api-key", "test_secret", "changeme123".
const PLACEHOLDER_STARTS: &[&str] = &[
    "your",
    "test",
    "example",
    "sample",
    "dummy",
    "fake",
    "placeholder",
    "changeme",
    "change-me",
    "change_me",
    "redacted",
    "replace",
    "insert",
    "enter",
];

/// What a template, a masked value or a placeholder holds anywhere: "${DB_PASSWORD}",
/// "{{ secret }}", "#{token}", "$(cat key)", "%(pw)s", "********", "<your key>", "abc...", and
/// the straight runs people type for a value that does not matter.
const PLACEHOLDER_MARKERS: &[&str] = &[
    "${", "{{", "#{", "$(", "%(", "***", "xxxx", "...", "\u{2026}", "<", ">", "123456", "654321",
    "987654", "abcdef",
];

/// How a value made of a placeholder's words is split: "sk-smoke-test-0123".
fn is_segment_separator(unit: u16) -> bool {
    matches!(unit, 0x2d | 0x5f | 0x2e | 0x3a | 0x2f | 0x20)
}

/// Marks a placeholder ends in: "password123!", "secret_".
const TRAILING_MARKS: &str = "0123456789!@#$%^&*._-?";

fn is_one_of(value: JsStr<'_>, words: &[&str]) -> bool {
    words.iter().any(|word| value == *word)
}

fn has_placeholder_segment(lower: JsStr<'_>) -> bool {
    lower
        .units()
        .split(|unit| is_segment_separator(*unit))
        .any(|segment| is_one_of(JsStr::from(segment), PLACEHOLDER_SEGMENTS))
}

/// Letters, digits and "_" alone, and at least one.
fn is_identifier_text(value: JsStr<'_>) -> bool {
    !value.is_empty()
        && value
            .units()
            .iter()
            .all(|unit| matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f))
}

fn is_ascii_letter(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| matches!(unit, 0x41..=0x5a | 0x61..=0x7a))
}

/// A lower-cased value without the marks it is dressed in.
fn placeholder_core(lower: JsStr<'_>) -> JsStr<'_> {
    let units = lower.units();
    let start = units
        .iter()
        .position(|unit| !matches!(unit, 0x5f | 0x2e | 0x2d))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !TRAILING_MARKS.encode_utf16().any(|mark| mark == *unit))
        .map_or(0, |last| last + 1);
    lower.slice(start, end.max(start))
}

/// Whether a secret is a placeholder rather than one: a word documentation and templates write
/// ("changeme", "your-password", "<password>"), a template or a variable that holds it
/// ("${DB_PASSWORD}", "$PASSWORD", "%DB_PASS%"), or a masked value ("********"). A value that
/// says EXAMPLE is a documented example, counted as a test value, so it is not refused here.
pub fn is_placeholder_secret(value: JsStr<'_>) -> bool {
    if value.includes("EXAMPLE") {
        return false;
    }
    let lower = value.to_lower_case();
    let lower = lower.as_js();
    if lower.is_empty() || longest_run(lower) == lower.len() {
        return true;
    }
    if PLACEHOLDER_MARKERS
        .iter()
        .any(|marker| lower.includes(marker))
    {
        return true;
    }
    let is_wrapped = |open: &str, close: &str| lower.starts_with(open) && lower.ends_with(close);
    if lower.starts_with("%")
        || is_wrapped("[", "]")
        || is_wrapped("(", ")")
        || is_wrapped("{", "}")
        || is_wrapped("__", "__")
        || (lower.starts_with("$") && is_identifier_text(value.slice_from(1)))
    {
        return true;
    }
    let core = placeholder_core(lower);
    if is_one_of(lower, PLACEHOLDER_WORDS) || is_one_of(core, PLACEHOLDER_WORDS) {
        return true;
    }
    if lower.starts_with("my") && is_one_of(placeholder_core(core.slice_from(2)), PLACEHOLDER_WORDS)
    {
        return true;
    }
    PLACEHOLDER_STARTS
        .iter()
        .any(|start| lower.starts_with(start))
        || has_placeholder_segment(lower)
        || lower.ends_with("_here")
        || lower.ends_with("-here")
        || lower.ends_with(".here")
}

/// Code that reads a secret, not the secret: a property path ("options.password", TypeScript's
/// "monitor.id!"), optional chaining ("req.body?."), a pointer or a scope ("$this->pw",
/// "Config::KEY"), a member access cut short ("settings.").
fn is_code_reference(value: JsStr<'_>) -> bool {
    if value.ends_with(".") || value.includes("?.") || value.includes("->") || value.includes("::")
    {
        return true;
    }
    let mut path = value;
    while path.ends_with("!") {
        path = path.without_last(1);
    }
    path.includes(".")
        && path.split(".").into_iter().all(|segment| {
            is_identifier_text(segment)
                && (is_ascii_letter(segment.at(0)) || segment.at(0) == Some(0x5f))
        })
}

/// A mark a password is made with: anything but letters, digits and . _ - /.
fn has_password_mark(value: JsStr<'_>) -> bool {
    !value.units().iter().all(|unit| {
        matches!(
            unit,
            0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x2e | 0x5f | 0x2d | 0x2f
        )
    })
}

/// A path on disk: what PWD= holds in a shell's environment.
fn is_path_like(value: JsStr<'_>) -> bool {
    if value.includes("+") || value.includes("=") {
        return false;
    }
    if ["/", "./", "../", "~/"]
        .iter()
        .any(|start| value.starts_with(start))
    {
        return true;
    }
    value.len() > 2
        && is_ascii_letter(value.at(0))
        && value.at(1) == Some(0x3a)
        && matches!(value.at(2), Some(0x5c | 0x2f))
}

/// What a config holds in place of a secret: where to read it (an environment variable, a vault
/// path, an ARN), or code that reads it.
const SECRET_REFERENCE_STARTS: &[&str] = &[
    "process.env",
    "os.environ",
    "os.getenv",
    "getenv",
    "system.getenv",
    "env.",
    "env:",
    "this.",
    "self.",
    "config.",
    "settings.",
    "secrets.",
    "vault:",
    "arn:",
    "projects/",
    "op://",
    "ref+",
    "file:",
    "keyvault:",
    "@microsoft.keyvault",
];

/// How a password hash starts: bcrypt, argon2, scrypt, crypt(3), Django, LDAP.
const PASSWORD_HASH_STARTS: &[&str] = &[
    "$2a$",
    "$2b$",
    "$2x$",
    "$2y$",
    "$argon2",
    "$scrypt$",
    "$7$",
    "$1$",
    "$5$",
    "$6$",
    "$apr1$",
    "$pbkdf2",
    "$sha1$",
    "pbkdf2_",
    "pbkdf2:",
    "scrypt:",
    "argon2$",
    "bcrypt$",
    "bcrypt_sha256$",
    "sha1$",
    "md5$",
    "{ssha}",
    "{sha}",
    "{ssha256}",
    "{ssha512}",
    "{bcrypt}",
    "{crypt}",
    "{md5}",
    "{pbkdf2}",
];

/// Words that make a value the name of a secret, not the secret: "db-password".
const SECRET_NAME_WORDS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "credential",
];

fn has_secret_name_word(lower: JsStr<'_>) -> bool {
    SECRET_NAME_WORDS.iter().any(|word| lower.includes(word))
}

/// A date or a timestamp: 2024-03-15, 2024-03-15T14:27:39Z.
fn starts_with_iso_date(value: JsStr<'_>) -> bool {
    (0..10).all(|index| match index {
        4 | 7 => value.at(index) == Some(0x2d),
        _ => value.at(index).is_some_and(is_ascii_digit),
    })
}

const GENERIC_SECRET_MIN_LENGTH: usize = 8;
const GENERIC_SECRET_MAX_LENGTH: usize = 128;
const GENERIC_SECRET_ENTROPY: f64 = 3.0;

/// What a value of lower-case letters, digits and separators needs, since it reads like a name.
const GENERIC_NAME_LIKE_ENTROPY: f64 = 3.5;

/// Whether a value assigned to a password, secret or API key is one: long enough, random enough
/// (3 bits per character), and none of the things that stand in for one - a placeholder, a
/// reference, a path, a URL, a password hash, a date, code that reads it ("config.password"), the
/// secret's name ("db-password").
pub fn is_generic_secret_value(value: JsStr<'_>) -> bool {
    if value.len() < GENERIC_SECRET_MIN_LENGTH
        || value.len() > GENERIC_SECRET_MAX_LENGTH
        || is_placeholder_secret(value)
        || is_path_like(value)
        || starts_with_iso_date(value)
    {
        return false;
    }
    let lower = value.to_lower_case();
    let lower = lower.as_js();
    let is_reference = SECRET_REFERENCE_STARTS
        .iter()
        .chain(PASSWORD_HASH_STARTS)
        .any(|start| lower.starts_with(start));
    if lower.includes("://")
        || is_reference
        || has_secret_name_word(lower)
        || is_code_reference(value)
    {
        return false;
    }
    let kinds = character_kinds(value);
    // Letters and separators only: a word, an identifier, "Username/Passwort".
    if !kinds.digit && !has_password_mark(value) {
        return false;
    }
    if !kinds.upper && !kinds.lower && !kinds.symbol && is_placeholder_digits(value) {
        return false;
    }
    // A path of names: "prod/db/postgres".
    if !kinds.upper && value.includes("/") {
        return false;
    }
    let least = if !kinds.upper && !kinds.symbol {
        GENERIC_NAME_LIKE_ENTROPY
    } else {
        GENERIC_SECRET_ENTROPY
    };
    shannon_entropy(value) >= least
}

/// Documentation's own domains (RFC 2606, RFC 6761).
const RESERVED_HOSTS: &[&str] = &["example.com", "example.org", "example.net", "example.edu"];

const RESERVED_HOST_SUFFIXES: &[&str] = &[
    ".example",
    ".test",
    ".invalid",
    ".example.com",
    ".example.org",
    ".example.net",
];

fn is_reserved_host(host: JsStr<'_>) -> bool {
    let lower = host.to_lower_case();
    let lower = lower.as_js();
    is_one_of(lower, RESERVED_HOSTS)
        || RESERVED_HOST_SUFFIXES
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

/// How every secret is read: however a value is written, its "+" its own.
const NEEDS: ReadingNeeds = ReadingNeeds {
    plus_as_its_own: true,
    ..ReadingNeeds::EVERY
};

/// A secret that is an example or a placeholder by itself, with no prefix to set aside.
const EXAMPLE: Option<TestValues> = Some(TestValues::Tokens {
    prefixes: &[],
    other: None,
});

/// A token with a provider's fixed prefix (`prefixedToken`): the prefix, the provider's length
/// and alphabet are the proof, so it is High on its own. The prefixes are the quick check, and
/// what a placeholder's filler follows.
const fn prefixed_token(
    data_type_id: &'static str,
    prefixes: &'static [&'static str],
    keywords: &'static [&'static str],
    pattern: &'static str,
) -> DetectorDefinition {
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(prefixes)),
        keywords,
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Tokens {
            prefixes,
            other: None,
        }),
        needs: NEEDS,
        ..DetectorDefinition::of(data_type_id, pattern)
    }
}

/// A secret whose shape any random value could have: it counts only next to words that name it.
const fn named_secret(
    data_type_id: &'static str,
    keywords: &'static [&'static str],
    pattern: &'static str,
) -> DetectorDefinition {
    DetectorDefinition {
        keywords,
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: EXAMPLE,
        needs: NEEDS,
        ..DetectorDefinition::of(data_type_id, pattern)
    }
}

const AWS_SECRET_ENTROPY: f64 = 3.5;

/// Upper and lower case with a digit or a mark, as 30 random bytes do: a SHA-1's 40 hex
/// characters never have upper case.
fn is_aws_secret_access_key(normalized: JsStr<'_>) -> bool {
    let kinds = character_kinds(normalized);
    kinds.upper
        && kinds.lower
        && (kinds.digit || kinds.symbol)
        && shannon_entropy(normalized) >= AWS_SECRET_ENTROPY
}

const AZURE_STORAGE_KEY_BYTES: usize = 64;

fn is_azure_storage_account_key(normalized: JsStr<'_>) -> bool {
    decode_base64(normalized).is_some_and(|bytes| bytes.len() == AZURE_STORAGE_KEY_BYTES)
}

const SAS_SIGNATURE_BYTES: usize = 32;
const SAS_FIRST_YEAR: i64 = 2012;

/// URL-encoded base64 as base64: "%2B" is "+", "%2F" "/", "%3D" "=". None for any other escape.
fn percent_decoded_base64(value: JsStr<'_>) -> Option<JsString> {
    let mut decoded = JsString::with_capacity(value.len());
    let mut index = 0;
    while let Some(unit) = value.at(index) {
        if unit != 0x25 {
            decoded.push_unit(unit);
            index += 1;
            continue;
        }
        let code = value.slice(index + 1, index + 3).to_upper_case();
        decoded.push_str(match code.as_js() {
            code if code == "2B" => "+",
            code if code == "2F" => "/",
            code if code == "3D" => "=",
            _ => return None,
        });
        index += 3;
    }
    Some(decoded)
}

fn sas_signature(token: JsStr<'_>) -> Option<JsString> {
    let at = token.last_index_of("&sig=")?;
    percent_decoded_base64(token.slice_from(at + 5))
}

/// Whether an Azure shared access signature is one: a signed version that is a real date
/// (sv=2022-11-02), and a signature that is an HMAC-SHA256 - 32 bytes - in URL-encoded base64.
pub fn is_azure_sas_token(token: JsStr<'_>) -> bool {
    let year = number_of(token.slice(3, 7));
    let month = number_of(token.slice(8, 10));
    let day = number_of(token.slice(11, 13));
    year >= SAS_FIRST_YEAR
        && is_real_date(year, month, day)
        && sas_signature(token)
            .filter(|signature| !signature.as_js().is_empty())
            .and_then(|signature| decode_base64(signature.as_js()))
            .is_some_and(|bytes| bytes.len() == SAS_SIGNATURE_BYTES)
}

fn is_test_azure_sas_token(normalized: JsStr<'_>) -> bool {
    let signature = sas_signature(normalized).unwrap_or_default();
    normalized.includes("EXAMPLE") || is_example_token(signature.as_js(), &[])
}

const AZURE_CLIENT_SECRET_ENTROPY: f64 = 3.5;

fn is_azure_client_secret(normalized: JsStr<'_>) -> bool {
    shannon_entropy(normalized) >= AZURE_CLIENT_SECRET_ENTROPY
}

/// Slack's own example: T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX.
fn is_test_slack_webhook(normalized: JsStr<'_>) -> bool {
    let services = normalized.index_of("/T", 0).map_or(0, |at| at + 1);
    is_example_token(normalized.slice_from(services), &[])
}

/// A test-mode key moves no money.
fn is_stripe_test_key(normalized: JsStr<'_>) -> bool {
    normalized.starts_with("sk_test_") || normalized.starts_with("rk_test_")
}

fn is_twilio_api_key(normalized: JsStr<'_>) -> bool {
    let kinds = character_kinds(normalized.slice_from(2));
    kinds.digit && (kinds.lower || kinds.upper)
}

fn is_mailgun_api_key(normalized: JsStr<'_>) -> bool {
    let body = if normalized.starts_with("key-") {
        normalized.slice_from(4)
    } else {
        normalized
    };
    let kinds = character_kinds(body);
    kinds.digit && kinds.lower
}

/// "OpenAI" in base64, which every user and project key carries.
const OPENAI_KEY_MARKER: &str = "T3BlbkFJ";
const OPENAI_PREFIXED_KEY_MIN_LENGTH: usize = 40;

/// The marker, and a project, service account or admin key's own prefix.
const OPENAI_KEY_STARTS: &[&str] = &[OPENAI_KEY_MARKER, "sk-proj-", "sk-svcacct-", "sk-admin-"];

fn is_openai_api_key(normalized: JsStr<'_>) -> bool {
    !normalized.starts_with("sk-ant-")
        && (normalized.includes(OPENAI_KEY_MARKER)
            || (normalized.len() >= OPENAI_PREFIXED_KEY_MIN_LENGTH
                && OPENAI_KEY_STARTS
                    .iter()
                    .skip(1)
                    .any(|prefix| normalized.starts_with(prefix))))
}

fn is_huggingface_token(normalized: JsStr<'_>) -> bool {
    let kinds = character_kinds(normalized);
    kinds.upper && kinds.lower
}

/// The macaroon of a token for test.pypi.org, which uploads to the test index only.
const TEST_PYPI_TOKEN_PREFIX: &str = "pypi-AgENdGVzdC5weXBpLm9yZw";

fn is_test_pypi_token(normalized: JsStr<'_>) -> bool {
    normalized.starts_with(TEST_PYPI_TOKEN_PREFIX)
}

/// "EAAA" is also what base64 of binary data is full of, so that form must mix both cases with
/// digits.
fn is_square_token(normalized: JsStr<'_>) -> bool {
    if !normalized.starts_with("EAAA") {
        return true;
    }
    let kinds = character_kinds(normalized.slice_from(4));
    kinds.upper && kinds.lower && kinds.digit
}

fn is_braintree_sandbox_token(normalized: JsStr<'_>) -> bool {
    normalized.includes("$sandbox$")
}

fn is_datadog_api_key(normalized: JsStr<'_>) -> bool {
    let kinds = character_kinds(normalized);
    kinds.digit && kinds.lower
}

const VAULT_TOKEN_ENTROPY: f64 = 3.0;

fn is_vault_token(normalized: JsStr<'_>) -> bool {
    let body = normalized.slice_from(4);
    let kinds = character_kinds(body);
    (kinds.digit || (kinds.upper && kinds.lower)) && shannon_entropy(body) >= VAULT_TOKEN_ENTROPY
}

fn decoded_jwt_part(token: JsStr<'_>, part: usize) -> Option<JsString> {
    let parts = token.split(".");
    let bytes = decode_base64(*parts.get(part)?)?;
    Some(bytes_to_text(&bytes))
}

/// Whether a token's first part is a JSON header that names its signing algorithm
/// ({"alg": ...}).
pub fn is_jwt_with_header(token: JsStr<'_>) -> bool {
    decoded_jwt_part(token, 0)
        .and_then(|header| JsonValue::parse(header.as_js()))
        .is_some_and(|header| matches!(header.get("alg"), Some(JsonValue::String(_))))
}

/// The sample jwt.io and every tutorial sign: John Doe, subject "1234567890".
pub fn is_sample_jwt(token: JsStr<'_>) -> bool {
    decoded_jwt_part(token, 1).is_some_and(|payload| {
        payload.as_js().includes("1234567890") && payload.as_js().includes("John Doe")
    })
}

fn is_test_jwt(normalized: JsStr<'_>) -> bool {
    normalized.includes("EXAMPLE") || is_sample_jwt(normalized)
}

/// What a key made for a test or a document calls itself: "BEGIN FAKE RSA PRIVATE KEY".
const TEST_KEY_LABELS: &[&str] = &["EXAMPLE", "FAKE", "TEST", "DUMMY", "SAMPLE"];

const PEM_BEGIN: &str = "-----BEGIN ";

/// The words between "BEGIN " and "PRIVATE KEY": "RSA", "OPENSSH", "". None for a header of
/// another format.
fn pem_label(header: JsStr<'_>) -> Option<JsStr<'_>> {
    header.starts_with(PEM_BEGIN).then(|| {
        let end = header.index_of("PRIVATE KEY", 0).unwrap_or(0);
        header.slice(PEM_BEGIN.len(), end)
    })
}

/// A PEM label is words of capitals and digits, one space apart.
fn is_private_key_header(normalized: JsStr<'_>) -> bool {
    pem_label(normalized).is_none_or(|label| {
        label.is_empty()
            || (!label.starts_with(" ") && !label.includes("  ") && label.ends_with(" "))
    })
}

fn is_test_private_key(normalized: JsStr<'_>) -> bool {
    pem_label(normalized)
        .unwrap_or_default()
        .split(" ")
        .into_iter()
        .any(|word| is_one_of(word, TEST_KEY_LABELS))
}

/// The parts of `scheme://user:password@host`.
struct UrlCredentials<'a> {
    user: JsStr<'a>,
    password: JsStr<'a>,
    host: JsStr<'a>,
}

fn url_credentials(url: JsStr<'_>) -> Option<UrlCredentials<'_>> {
    let scheme = url.index_of("://", 0)?;
    let at = url.last_index_of("@").filter(|at| *at >= scheme)?;
    let user_info = url.slice(scheme + 3, at);
    let colon = user_info.index_of(":", 0)?;
    Some(UrlCredentials {
        user: user_info.slice_to(colon),
        password: user_info.slice_from(colon + 1),
        host: url.slice_from(at + 1),
    })
}

/// The most digits a port has: "host.example:8080@" is a host and its port.
const MAX_PORT_DIGITS: usize = 5;

fn is_password_in_url(normalized: JsStr<'_>) -> bool {
    let Some(credentials) =
        url_credentials(normalized).filter(|credentials| !credentials.password.is_empty())
    else {
        return false;
    };
    let password = decode_uri_component(credentials.password)
        .unwrap_or_else(|| JsString::from(credentials.password));
    let password = password.as_js();
    let is_port = credentials.user.includes(".")
        && password.len() <= MAX_PORT_DIGITS
        && digits_only(password).as_js() == password;
    !is_port && !is_placeholder_secret(password)
}

/// A host of documentation's own domains makes it a test value.
fn is_test_password_in_url(normalized: JsStr<'_>) -> bool {
    normalized.includes("EXAMPLE")
        || url_credentials(normalized).is_some_and(|credentials| is_reserved_host(credentials.host))
}

/// The value without the quotes or braces it is written in.
fn without_wrapping(value: JsStr<'_>) -> JsString {
    let is_wrapped = value.len() >= 2
        && matches!(
            (value.at(0), value.last()),
            (Some(0x7b), Some(0x7d)) | (Some(0x22), Some(0x22)) | (Some(0x27), Some(0x27))
        );
    let value = if is_wrapped {
        value.slice(1, value.len() - 1)
    } else {
        value
    };
    JsString::from(value.trim())
}

/// No placeholder, no path, no code, and not the secret's name.
fn is_connection_string_password(normalized: JsStr<'_>) -> bool {
    !normalized.is_empty()
        && !is_placeholder_secret(normalized)
        && !is_path_like(normalized)
        && !is_code_reference(normalized)
        && !has_secret_name_word(normalized.to_lower_case().as_js())
}

fn says_example(normalized: JsStr<'_>) -> bool {
    normalized.includes("EXAMPLE")
}

/// The credentials of the RFCs and documentation.
const DOCUMENTED_BASIC_CREDENTIALS: &[&str] = &[
    "aladdin:open sesame",
    "aladdin:opensesame",
    "user:pass",
    "user:password",
    "username:password",
    "admin:admin",
    "admin:password",
    "test:test",
    "foo:bar",
    "demo:demo",
];

/// The "user:password" a Basic credential holds, or none: valid base64 of printable text with a
/// password.
pub fn basic_credentials(value: JsStr<'_>) -> Option<JsString> {
    let bytes = decode_base64(value)?;
    if bytes.iter().any(|byte| *byte < 32 || *byte == 127) {
        return None;
    }
    let colon = bytes.iter().position(|byte| *byte == b':')?;
    (colon + 1 < bytes.len()).then(|| bytes_to_text(&bytes))
}

fn is_authorization_basic(normalized: JsStr<'_>) -> bool {
    basic_credentials(normalized).is_some_and(|credentials| {
        let credentials = credentials.as_js();
        let password = credentials.index_of(":", 0).map_or(0, |colon| colon + 1);
        !is_placeholder_secret(credentials.slice_from(password))
    })
}

fn is_test_authorization_basic(normalized: JsStr<'_>) -> bool {
    let credentials = basic_credentials(normalized).unwrap_or_default();
    let credentials = credentials.as_js();
    credentials.includes("EXAMPLE")
        || is_one_of(
            credentials.to_lower_case().as_js(),
            DOCUMENTED_BASIC_CREDENTIALS,
        )
}

const BEARER_TOKEN_ENTROPY: f64 = 3.0;

fn is_authorization_bearer(normalized: JsStr<'_>) -> bool {
    !is_placeholder_secret(normalized) && shannon_entropy(normalized) >= BEARER_TOKEN_ENTROPY
}

/// Says EXAMPLE, repeats one character, or is Google Authenticator's sample TOTP seed.
fn is_test_generic_secret(normalized: JsStr<'_>) -> bool {
    normalized.includes("EXAMPLE")
        || longest_run(normalized) >= FILLER_RUN
        || normalized == "JBSWY3DPEHPK3PXP"
}

const WIF_MAINNET_VERSION: u8 = 0x80;
const WIF_TESTNET_VERSION: u8 = 0xef;

/// The key the Bitcoin wiki's "Wallet import format" page converts.
const WIF_WIKI_EXAMPLE_KEY: [u8; 32] = [
    0x0c, 0x28, 0xfc, 0xa3, 0x86, 0xc7, 0xa2, 0x27, 0x60, 0x0b, 0x2f, 0xe5, 0x0b, 0x7c, 0xae, 0x11,
    0xec, 0x86, 0xd3, 0xbf, 0x1f, 0xbe, 0x47, 0x1b, 0xe8, 0x98, 0x27, 0xe1, 0x9d, 0x72, 0xaa, 0x1d,
];

/// The decoded key with its version byte and checksum, or none.
fn wallet_import_bytes(value: JsStr<'_>) -> Option<Vec<u8>> {
    base58_decode(value)
        .filter(|bytes| bytes.len() == 37 || (bytes.len() == 38 && bytes.get(33) == Some(&0x01)))
}

fn is_bitcoin_private_key(normalized: JsStr<'_>) -> bool {
    wallet_import_bytes(normalized).is_some_and(|bytes| {
        matches!(
            bytes.first(),
            Some(&(WIF_MAINNET_VERSION | WIF_TESTNET_VERSION))
        )
    }) && base58_check(normalized)
}

fn is_test_bitcoin_private_key(normalized: JsStr<'_>) -> bool {
    wallet_import_bytes(normalized).is_some_and(|bytes| {
        bytes.first() == Some(&WIF_TESTNET_VERSION)
            || bytes.get(1..33) == Some(WIF_WIKI_EXAMPLE_KEY.as_slice())
    })
}

const STRIPE_KEY_PREFIXES: &[&str] = &["sk_live_", "rk_live_", "sk_test_", "rk_test_"];
const PYPI_TOKEN_PREFIXES: &[&str] = &["pypi-AgEIcHlwaS5vcmc", TEST_PYPI_TOKEN_PREFIX];
const BRAINTREE_TOKEN_PREFIXES: &[&str] = &["access_token$production$", "access_token$sandbox$"];

/// A credential in an HTTP Authorization header.
const fn authorization_header(pattern: &'static str) -> DetectorDefinition {
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["authorization"]).in_lower_case()),
        flags: "gi",
        value_group: 1,
        confidence_without_context: DataConfidence::High,
        specificity: 2,
        needs: NEEDS,
        ..DetectorDefinition::of("authorization-header", pattern)
    }
}

/// Every secret detector, in the order the scanner runs them.
pub(super) const SECRET_DETECTORS: &[DetectorDefinition] = &[
    // AWS access key ID: one of the four prefixes AWS mints keys with - AKIA (a user's long-term
    // key), ASIA (a temporary STS key), ABIA (an STS bearer token), ACCA (a context-specific
    // credential) - and sixteen base-32 characters.
    prefixed_token(
        "aws-access-key-id",
        &["AKIA", "ASIA", "ABIA", "ACCA"],
        &["aws", "access key", "access_key", "accesskeyid", "key id"],
        "(?<![A-Za-z0-9])(?:AKIA|ASIA|ABIA|ACCA)[A-Z2-7]{16}(?![A-Za-z0-9])",
    ),
    // AWS secret access key: 40 base64 characters, exactly - not part of a longer run, nor a part
    // of a dotted token.
    DetectorDefinition {
        validate: Some(Validate::Value(is_aws_secret_access_key)),
        ..named_secret(
            "aws-secret-access-key",
            &[
                "aws",
                "secret_access_key",
                "secret-access-key",
                "secret access key",
                "secretaccesskey",
                "awssecretaccesskey",
                "aws_secret",
                "secret_key",
                "secretkey",
                "awssecretkey",
            ],
            r"(?<![A-Za-z0-9+/_-]|[A-Za-z0-9_-]\.)[A-Za-z0-9+/]{40}(?![A-Za-z0-9+/=_-]|\.[A-Za-z0-9_-])",
        )
    },
    // Google API key: "AIza" and 35 URL-safe base64 characters.
    prefixed_token(
        "google-api-key",
        &["AIza"],
        &["google", "api key", "api_key", "apikey", "gcp", "firebase", "maps"],
        "(?<![A-Za-z0-9_-])AIza[A-Za-z0-9_-]{35}(?![A-Za-z0-9_-])",
    ),
    // Google service account key file: its "private_key_id" field, 40 hex characters - the JSON
    // Google hands out with the private key beside it. The field's name is only Google's, so the
    // key ID is the finding, also when the JSON is escaped inside a string.
    DetectorDefinition {
        value_group: 1,
        is_test_value: EXAMPLE,
        ..prefixed_token(
            "google-service-account-key",
            &["private_key_id"],
            &[
                "service_account",
                "service account",
                "gserviceaccount.com",
                "client_email",
                "private_key",
            ],
            r#"(?<![A-Za-z0-9_])private_key_id\\?["']?\s{0,4}[:=]\s{0,4}\\?["']?([0-9a-f]{40})(?![A-Za-z0-9])"#,
        )
    },
    // Google OAuth client secret: "GOCSPX-" and 28 URL-safe characters.
    prefixed_token(
        "google-oauth-client-secret",
        &["GOCSPX-"],
        &["google", "client_secret", "client secret", "oauth"],
        "(?<![A-Za-z0-9_-])GOCSPX-[A-Za-z0-9_-]{28}(?![A-Za-z0-9_-])",
    ),
    // Azure storage account key: 64 bytes in base64 - 86 characters and "==" - next to words that
    // name it, as a connection string, the portal, the CLI and Terraform state do.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["=="])),
        validate: Some(Validate::Value(is_azure_storage_account_key)),
        ..named_secret(
            "azure-storage-account-key",
            &[
                "accountkey",
                "account_key",
                "account-key",
                "account key",
                "storageaccountkey",
                "storage_key",
                "storagekey",
                "storage key",
                "primary_access_key",
                "secondary_access_key",
                "defaultendpointsprotocol",
                "azure",
                "windows.net",
            ],
            "(?<![A-Za-z0-9+/])[A-Za-z0-9+/]{86}==(?![A-Za-z0-9+/=])",
        )
    },
    // Azure shared access signature: a signed version, the token's other fields, and a signature
    // (sig=), always written last. The whole query is the value.
    DetectorDefinition {
        quick_check: Some(QuickCheck::both(&["sv="], &["&sig="])),
        validate: Some(Validate::Value(is_azure_sas_token)),
        keywords: &[
            "sas",
            "sastoken",
            "sas_token",
            "sharedaccesssignature",
            "windows.net",
        ],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Check(is_test_azure_sas_token)),
        needs: NEEDS,
        ..DetectorDefinition::of(
            "azure-sas-token",
            "(?<![A-Za-z0-9_])sv=20[1-9][0-9]-[01][0-9]-[0-3][0-9][A-Za-z0-9%&=:._~-]{0,400}?&sig=[A-Za-z0-9%+/]{30,128}={0,2}(?![A-Za-z0-9%+/=])",
        )
    },
    // Microsoft Entra ID client secret, as the portal mints them since 2021: three characters, a
    // digit, "Q~", and 31 to 34 more. The "Q~" is all that is fixed, so it counts next to words
    // that name it.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["Q~"])),
        validate: Some(Validate::Value(is_azure_client_secret)),
        ..named_secret(
            "azure-client-secret",
            &[
                "azure",
                "azurerm",
                "client_secret",
                "client-secret",
                "clientsecret",
                "client secret",
                "aad",
                "entra",
                "tenant",
                "tenant_id",
                "msal",
                "app_secret",
            ],
            "(?<![A-Za-z0-9_~.-])[A-Za-z0-9_~.-]{3}[0-9]Q~[A-Za-z0-9_~.-]{31,34}(?![A-Za-z0-9_~.-])",
        )
    },
    // GitHub token: ghp_ (personal), gho_ (OAuth), ghu_ (app user), ghs_ (app installation), ghr_
    // (refresh) and 36 characters, or a fine-grained github_pat_ and 82.
    prefixed_token(
        "github-token",
        &["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"],
        &["github", "gh_token", "github_token", "personal access token"],
        "(?<![A-Za-z0-9_])(?:gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{82})(?![A-Za-z0-9_])",
    ),
    // GitLab token: glpat- and 20 characters (or a longer routable token ending in its version and
    // checksum), and the deploy (gldt-), runner (glrt-), feed (glft-), SCIM (glsoat-), pipeline
    // trigger (glptt-) and OAuth application (gloas-) tokens.
    prefixed_token(
        "gitlab-token",
        &[
            "glpat-", "gldt-", "glrt-", "glft-", "glsoat-", "glptt-", "gloas-",
        ],
        &["gitlab", "private-token", "private_token", "gitlab_token"],
        r"(?<![A-Za-z0-9_-])(?:glpat-[A-Za-z0-9_-]{20}|glpat-[A-Za-z0-9_-]{27,300}\.[0-9a-z]{2}\.?[0-9a-z]{7}|gl(?:dt|rt|ft|soat)-[A-Za-z0-9_-]{20,64}|glptt-[0-9a-f]{40}|gloas-[A-Za-z0-9_-]{64})(?![A-Za-z0-9_-])",
    ),
    // Slack token: xoxb- (bot), xoxp- (user), xoxa- and xoxo- (legacy workspace), xoxr- and xoxe-
    // (refresh), xoxs- (session), xoxc- (client): the team's number and the token's other parts;
    // or an app-level token, xapp-.
    prefixed_token(
        "slack-token",
        &[
            "xoxa-", "xoxb-", "xoxc-", "xoxe-", "xoxo-", "xoxp-", "xoxr-", "xoxs-", "xapp-",
        ],
        &["slack", "slack_token", "slack_bot_token", "bot token"],
        "(?<![A-Za-z0-9_-])(?:xox[abceoprs]-[0-9]{1,13}-[A-Za-z0-9-]{10,250}|xapp-[0-9]-[A-Z0-9]{8,14}-[0-9]{8,16}-[A-Za-z0-9]{32,80})(?![A-Za-z0-9_-])",
    ),
    // Slack incoming webhook: hooks.slack.com/services/ with the team's ID (T...), the hook's
    // (B...) and its 24-character secret, or a workflow or trigger webhook. Anyone who has it can
    // post to the channel.
    DetectorDefinition {
        is_test_value: Some(TestValues::Check(is_test_slack_webhook)),
        ..prefixed_token(
            "slack-webhook-url",
            &["hooks.slack.com/"],
            &["slack", "webhook", "incoming webhook"],
            r"(?<![A-Za-z0-9.-])(?:https:\/\/|http:\/\/)?hooks\.slack\.com\/(?:services\/T[A-Z0-9]{6,12}\/B[A-Z0-9]{6,12}\/[A-Za-z0-9]{20,32}|(?:workflows|triggers)\/T[A-Z0-9]{6,12}\/[A-Za-z0-9/]{20,120})(?![A-Za-z0-9])",
        )
    },
    // Stripe secret or restricted key: sk_ or rk_, live_ or test_, and the key.
    DetectorDefinition {
        is_test_value: Some(TestValues::Tokens {
            prefixes: STRIPE_KEY_PREFIXES,
            other: Some(is_stripe_test_key),
        }),
        ..prefixed_token(
            "stripe-secret-key",
            STRIPE_KEY_PREFIXES,
            &["stripe", "secret key", "secret_key", "restricted key"],
            "(?<![A-Za-z0-9_])(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{20,247}(?![A-Za-z0-9_])",
        )
    },
    // Twilio API key SID: "SK" and 32 hex characters. Any hex digest could follow an "SK", so it
    // counts next to words that say it is Twilio's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["SK"])),
        validate: Some(Validate::Value(is_twilio_api_key)),
        is_test_value: Some(TestValues::Tokens {
            prefixes: &["SK"],
            other: None,
        }),
        ..named_secret(
            "twilio-api-key",
            &[
                "twilio",
                "api_key_sid",
                "apikeysid",
                "api key sid",
                "key_sid",
                "keysid",
                "account_sid",
                "accountsid",
                "api_key",
                "apikey",
                "api key",
            ],
            "(?<![A-Za-z0-9])SK[0-9a-fA-F]{32}(?![A-Za-z0-9])",
        )
    },
    // SendGrid API key: "SG.", a 22-character ID, ".", a 43-character secret.
    prefixed_token(
        "sendgrid-api-key",
        &["SG."],
        &["sendgrid", "api key", "api_key", "smtp"],
        r"(?<![A-Za-z0-9_-])SG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}(?![A-Za-z0-9_-])",
    ),
    // Mailgun API key: "key-" and 32 lower-case letters and digits (the original form), or 32 hex
    // characters, "-", 8 and 8 more (the private key of today). "key-" is a prefix many things
    // have, so on its own it is Medium.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["-"])),
        validate: Some(Validate::Value(is_mailgun_api_key)),
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..prefixed_token(
            "mailgun-api-key",
            &["key-"],
            &["mailgun", "mailgun_api_key", "mg_api_key", "api.mailgun.net"],
            "(?<![A-Za-z0-9_-])(?:key-[0-9a-z]{32}|[0-9a-f]{32}-[0-9a-f]{8}-[0-9a-f]{8})(?![A-Za-z0-9_-])",
        )
    },
    // Mailchimp API key: 32 hex characters and the data centre, "-us" and 1-2 digits.
    prefixed_token(
        "mailchimp-api-key",
        &["-us"],
        &["mailchimp", "api key", "api_key", "apikey"],
        "(?<![A-Za-z0-9_-])[0-9a-f]{32}-us[0-9]{1,2}(?![A-Za-z0-9_-])",
    ),
    // OpenAI API key: "sk-" with the marker inside it, or a project, service account or admin
    // key's own prefix.
    DetectorDefinition {
        validate: Some(Validate::Value(is_openai_api_key)),
        ..prefixed_token(
            "openai-api-key",
            OPENAI_KEY_STARTS,
            &["openai", "openai_api_key", "chatgpt", "gpt"],
            "(?<![A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,250}(?![A-Za-z0-9_-])",
        )
    },
    // Anthropic API key: "sk-ant-", the key's kind and version (api03, admin01, oat01) and the
    // key.
    prefixed_token(
        "anthropic-api-key",
        &["sk-ant-"],
        &["anthropic", "anthropic_api_key", "claude"],
        "(?<![A-Za-z0-9_-])sk-ant-[a-z]{3,6}[0-9]{2}-[A-Za-z0-9_-]{32,200}(?![A-Za-z0-9_-])",
    ),
    // Hugging Face token: hf_ (a user's) or api_org_ (an organization's) and 34 characters of both
    // cases.
    DetectorDefinition {
        validate: Some(Validate::Value(is_huggingface_token)),
        ..prefixed_token(
            "huggingface-token",
            &["hf_", "api_org_"],
            &[
                "hugging face",
                "huggingface",
                "hf_token",
                "hugging_face_hub_token",
            ],
            "(?<![A-Za-z0-9_])(?:hf|api_org)_[A-Za-z0-9]{34}(?![A-Za-z0-9_])",
        )
    },
    // npm access token: "npm_" and 36 characters.
    prefixed_token(
        "npm-token",
        &["npm_"],
        &[
            "npm",
            "npmrc",
            "npm_token",
            "_authtoken",
            "registry.npmjs.org",
        ],
        "(?<![A-Za-z0-9_])npm_[A-Za-z0-9]{36}(?![A-Za-z0-9_])",
    ),
    // PyPI upload token: "pypi-" and a macaroon whose first field names the index it is for -
    // pypi.org, or test.pypi.org.
    DetectorDefinition {
        is_test_value: Some(TestValues::Tokens {
            prefixes: PYPI_TOKEN_PREFIXES,
            other: Some(is_test_pypi_token),
        }),
        ..prefixed_token(
            "pypi-token",
            PYPI_TOKEN_PREFIXES,
            &["pypi", "twine", "pypirc", "upload"],
            "(?<![A-Za-z0-9_-])pypi-AgE(?:IcHlwaS5vcmc|NdGVzdC5weXBpLm9yZw)[A-Za-z0-9_-]{50,1000}(?![A-Za-z0-9_-])",
        )
    },
    // Docker Hub access token: dckr_pat_ (personal) or dckr_oat_ (organization).
    prefixed_token(
        "docker-hub-token",
        &["dckr_pat_", "dckr_oat_"],
        &["docker", "docker hub", "dockerhub", "docker_password"],
        "(?<![A-Za-z0-9_-])dckr_(?:pat|oat)_[A-Za-z0-9_-]{24,64}(?![A-Za-z0-9_-])",
    ),
    // Shopify token: shpat_ (admin API), shpca_ (custom app), shppa_ (private app), shpss_ (shared
    // secret) and 32 hex characters.
    prefixed_token(
        "shopify-token",
        &["shpat_", "shpca_", "shppa_", "shpss_"],
        &["shopify", "x-shopify-access-token", "access token"],
        "(?<![A-Za-z0-9_])shp(?:at|ca|pa|ss)_[a-fA-F0-9]{32}(?![A-Za-z0-9_])",
    ),
    // Square token: an OAuth access token (sq0atp-), an application secret (sq0csp-), or a
    // 64-character access token starting "EAAA", which must stand apart from any base64 around it.
    DetectorDefinition {
        validate: Some(Validate::Value(is_square_token)),
        ..prefixed_token(
            "square-token",
            &["sq0atp-", "sq0csp-", "EAAA"],
            &["square", "squareup", "square_access_token", "access token"],
            "(?<![A-Za-z0-9_+/-])(?:sq0atp-[A-Za-z0-9_-]{22}|sq0csp-[A-Za-z0-9_-]{43}|EAAA[A-Za-z0-9_-]{60})(?![A-Za-z0-9_+/=-])",
        )
    },
    // Braintree access token: access_token$production$, the merchant's ID and 32 hex characters. A
    // sandbox token reaches the sandbox only: a test value.
    DetectorDefinition {
        is_test_value: Some(TestValues::Tokens {
            prefixes: BRAINTREE_TOKEN_PREFIXES,
            other: Some(is_braintree_sandbox_token),
        }),
        ..prefixed_token(
            "braintree-access-token",
            BRAINTREE_TOKEN_PREFIXES,
            &["braintree", "paypal", "access token"],
            r"(?<![A-Za-z0-9_])access_token\$(?:production|sandbox)\$[0-9a-z]{16}\$[0-9a-f]{32}(?![A-Za-z0-9])",
        )
    },
    // DigitalOcean token: dop_v1_ (personal), doo_v1_ (OAuth) or dor_v1_ (refresh) and 64 hex
    // characters.
    prefixed_token(
        "digitalocean-token",
        &["dop_v1_", "doo_v1_", "dor_v1_"],
        &["digitalocean", "digital ocean", "doctl", "do_token"],
        "(?<![A-Za-z0-9_])do[opr]_v1_[a-f0-9]{64}(?![A-Za-z0-9_])",
    ),
    // New Relic key: a user API key (NRAK- and 27 characters) or an insert key (NRII- and 32).
    prefixed_token(
        "new-relic-api-key",
        &["NRAK-", "NRII-"],
        &["new relic", "newrelic", "new_relic", "api-key"],
        "(?<![A-Za-z0-9_-])(?:NRAK-[A-Z0-9]{27}|NRII-[A-Za-z0-9_-]{32})(?![A-Za-z0-9_-])",
    ),
    // Datadog key: an API key (32 hex characters) or an application key (40). Every MD5 and SHA-1
    // has that shape, so it counts only next to words that name Datadog's keys, and drops a level
    // next to words that say it is a digest.
    DetectorDefinition {
        validate: Some(Validate::Value(is_datadog_api_key)),
        negative_keywords: &[
            "md5", "sha1", "sha256", "checksum", "digest", "hash", "etag", "commit",
        ],
        ..named_secret(
            "datadog-api-key",
            &[
                "datadog",
                "datadoghq",
                "datadoghq.com",
                "dd_api_key",
                "dd-api-key",
                "dd_app_key",
                "dd-application-key",
                "dd_application_key",
                "ddapikey",
                "ddappkey",
                "datadog_api_key",
                "datadog_app_key",
            ],
            r"(?<![A-Za-z0-9_-]|[A-Za-z0-9]\.)(?:[a-f0-9]{32}|[a-f0-9]{40})(?![A-Za-z0-9_-]|\.[A-Za-z0-9])",
        )
    },
    // HashiCorp Vault token: hvs. (service), hvb. (batch) or hvr. (recovery) and the token - at
    // least 24 characters, mixing cases or digits.
    DetectorDefinition {
        validate: Some(Validate::Value(is_vault_token)),
        ..prefixed_token(
            "vault-token",
            &["hvs.", "hvb.", "hvr."],
            &["vault", "vault_token", "x-vault-token", "hashicorp"],
            r"(?<![A-Za-z0-9_.-])hv[sbr]\.[A-Za-z0-9_-]{24,400}(?![A-Za-z0-9_-])",
        )
    },
    // Terraform Cloud / Enterprise API token: 14 characters, ".atlasv1." and 60 to 70 more.
    prefixed_token(
        "terraform-cloud-token",
        &[".atlasv1."],
        &[
            "terraform",
            "tfe_token",
            "tf_token",
            "credentials",
            "app.terraform.io",
        ],
        r"(?<![A-Za-z0-9_-])[A-Za-z0-9]{14}\.atlasv1\.[A-Za-z0-9_=-]{60,70}(?![A-Za-z0-9_=-])",
    ),
    // Atlassian API token: "ATATT3" and the token (about 186 characters).
    prefixed_token(
        "atlassian-api-token",
        &["ATATT3"],
        &["atlassian", "jira", "confluence", "bitbucket", "api token"],
        "(?<![A-Za-z0-9_-])ATATT3[A-Za-z0-9_=-]{150,250}(?![A-Za-z0-9_=-])",
    ),
    // Linear API key: lin_api_ and 40 characters, or an OAuth token, lin_oauth_.
    prefixed_token(
        "linear-api-key",
        &["lin_api_", "lin_oauth_"],
        &["linear", "linear_api_key"],
        "(?<![A-Za-z0-9_])lin_(?:api_[A-Za-z0-9]{40}|oauth_[a-f0-9]{64})(?![A-Za-z0-9_])",
    ),
    // JSON web token: three base64url parts, the first a JSON header that names its signing
    // algorithm and the last a signature.
    DetectorDefinition {
        validate: Some(Validate::Value(is_jwt_with_header)),
        is_test_value: Some(TestValues::Check(is_test_jwt)),
        ..prefixed_token(
            "json-web-token",
            &["eyJ"],
            &[
                "jwt",
                "bearer",
                "token",
                "id_token",
                "access_token",
                "authorization",
            ],
            r"(?<![A-Za-z0-9_-])eyJ[A-Za-z0-9_-]{5,1000}\.[A-Za-z0-9_-]{2,8000}\.[A-Za-z0-9_-]{16,1024}(?![A-Za-z0-9_-])",
        )
    },
    // Private key: the header line of a PEM private key - RSA, EC, DSA, OpenSSH, encrypted PKCS #8
    // or plain - of a PGP private key block, of an SSH.com key or of a PuTTY key file, with the
    // key's own text after it. A header with nothing after it, in the code that reads one, is the
    // name of a key, not a key. Only the header is matched, so the pattern never reads the block.
    DetectorDefinition {
        validate: Some(Validate::Value(is_private_key_header)),
        is_test_value: Some(TestValues::Check(is_test_private_key)),
        ..prefixed_token(
            "private-key",
            &["PRIVATE KEY", "PuTTY-User-Key-File-"],
            &[
                "private key",
                "private_key",
                "privatekey",
                "pem",
                "ssh",
                "pgp",
            ],
            r#"(?<![A-Za-z0-9-])(?:-----BEGIN [A-Z0-9 ]{0,40}PRIVATE KEY(?: BLOCK)?-----|---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----|PuTTY-User-Key-File-[1-3]: [a-z0-9-]{3,40})(?=(?:\\r|\\n|[\s"',]){0,8}(?:[A-Za-z0-9+/]{16}|Proc-Type:|Version:|Comment:|Subject:|Encryption:))"#,
        )
    },
    // A URL with a password in it: scheme://user:password@host - a database connection string, a
    // git remote with a token, a proxy. The password may hold ":" and "@" (taken up to the last
    // "@" before the host), must not be empty, and must not be a placeholder. The URL up to the
    // host is the value.
    DetectorDefinition {
        quick_check: Some(QuickCheck::both(&["://"], &["@"])),
        validate: Some(Validate::Value(is_password_in_url)),
        keywords: &[
            "url",
            "uri",
            "dsn",
            "connection",
            "database_url",
            "jdbc",
            "postgres",
            "mysql",
            "mongodb",
            "redis",
            "amqp",
        ],
        confidence_without_context: DataConfidence::High,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_test_password_in_url)),
        needs: NEEDS,
        ..DetectorDefinition::of(
            "password-in-url",
            r#"(?<![A-Za-z0-9+.-])[A-Za-z][A-Za-z0-9+.-]{1,20}:\/\/[^\s:@/?#'"<>]{0,128}:[^\s/?#'"<>]{1,256}@(?:[A-Za-z0-9._~-]{1,253}|\[[0-9A-Fa-f:.]{2,45}\])(?![A-Za-z0-9._~-])"#,
        )
    },
    // A Password= or Pwd= value in a connection string: ADO.NET, ODBC, JDBC for SQL Server, OLE
    // DB. It counts among the string's other Key=Value pairs only - one ending in ";" just before
    // the key, or one starting just after the value's ";", on the same line - so a statement of
    // code is no connection string. The value may be bare, in quotes or in ODBC's braces.
    DetectorDefinition {
        quick_check: Some(QuickCheck::both(&[";"], &["password", "pwd"]).in_lower_case()),
        flags: "gi",
        value_group: 1,
        normalize: Some(without_wrapping),
        validate: Some(Validate::Value(is_connection_string_password)),
        keywords: &[
            "server",
            "data source",
            "database",
            "initial catalog",
            "user id",
            "userid",
            "uid",
            "user",
            "host",
            "driver",
            "provider",
            "dsn",
            "connectionstring",
            "connection string",
        ],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(says_example)),
        needs: NEEDS,
        ..DetectorDefinition::of(
            "connection-string-password",
            r#"(?<![A-Za-z0-9_.$>-])(?:password|pwd)(?:(?<=;[ \t]{0,4}(?:password|pwd))|(?=[ \t]{0,2}=[^;\r\n]{1,160};[ \t]{0,4}[A-Za-z][A-Za-z0-9 _.-]{0,40}=))[ \t]{0,2}=[ \t]{0,2}(\{[^}\r\n]{1,128}\}|"[^"\r\n]{1,128}"|'[^'\r\n]{1,128}'|[^\s;"'{}][^\s;"']{0,127})(?![^\s;"'])"#,
        )
    },
    // An HTTP Authorization header's credential, as a request dump, a curl command, a HAR file or
    // a JSON log writes it. Basic: valid base64 of "user:password", with a password.
    DetectorDefinition {
        validate: Some(Validate::Value(is_authorization_basic)),
        keywords: &["authorization", "basic"],
        is_test_value: Some(TestValues::Check(is_test_authorization_basic)),
        ..authorization_header(
            r#"(?<![A-Za-z0-9_])authorization\\?["']?\s{0,4}[:=,]\s{0,4}\\?["']?\s{0,4}basic\s{1,4}([A-Za-z0-9+/]{4,1024}={0,2})(?![A-Za-z0-9+/=])"#,
        )
    },
    // Bearer (and "Token", as GitHub and Django REST Framework write it): a token of at least 16
    // characters that is no placeholder and is random enough to be one. A JWT or a provider's
    // token here is also found by its own, more specific detector, which wins.
    DetectorDefinition {
        validate: Some(Validate::Value(is_authorization_bearer)),
        keywords: &["authorization", "bearer"],
        is_test_value: Some(TestValues::Tokens {
            prefixes: &[],
            other: Some(is_sample_jwt),
        }),
        ..authorization_header(
            r#"(?<![A-Za-z0-9_])authorization\\?["']?\s{0,4}[:=,]\s{0,4}\\?["']?\s{0,4}(?:bearer|token)\s{1,4}([A-Za-z0-9._~+/-]{16,4096}={0,2})(?![A-Za-z0-9._~+/=-])"#,
        )
    },
    // A value assigned to a password, a secret, an API key or an access, auth, refresh or private
    // token, in any of the ways configs and code write one. The key may be part of a longer name
    // (DB_PASSWORD, stripeApiKey, SECRET_KEY) but not of a word (secretary, passwordless). The
    // value sits on the key's own line, is printable ASCII up to a quote, a space or a delimiter,
    // and is not followed by "(" or "[" (code that reads it) nor by " =" (a type, not a value).
    // Medium on its own: the key's name is all the context it has, and it says "a secret" without
    // saying whose.
    DetectorDefinition {
        quick_check: Some(
            QuickCheck::any_of(&["pass", "pwd", "secret", "api", "token"]).in_lower_case(),
        ),
        flags: "gi",
        value_group: 1,
        validate: Some(Validate::Value(is_generic_secret_value)),
        negative_keywords: &["example", "sample", "placeholder", "dummy", "fake", "mock"],
        confidence_without_context: DataConfidence::Medium,
        is_test_value: Some(TestValues::Check(is_test_generic_secret)),
        // A field named password, secret or api_key holding the value alone.
        field_value_pattern: Some((r"^\S{8,128}$", "")),
        needs: NEEDS,
        ..DetectorDefinition::of(
            "generic-secret",
            r#"(?<![A-Za-z0-9])[A-Za-z0-9_.-]{0,32}?(?:pass(?:word|wd|phrase)|pwd|secret|api[_.-]?key|(?:access|auth|refresh|private)[_.-]?token)(?:[_.-](?:key|token|value|string|[0-9])|key|token|value|[0-9])?\\?["']?[ \t]{0,4}(?:=>|:=|=|:)[ \t]{0,4}\\?["']?([!#$%*+./0-9:=?@A-Z^_a-z|~-]{8,128})(?![!#$%*+./0-9:=?@A-Z^_a-z|~([\u00a0-\uffff-]|[ \t]{1,4}=)"#,
        )
    },
    // Bitcoin private key in wallet import format: Base58Check of version byte 0x80, the 32-byte
    // key and - for a compressed key - 0x01: 51 characters starting "5", or 52 starting "K" or
    // "L". A testnet key (version 0xEF, "9" or "c") holds no money: a test value, as is the
    // Bitcoin wiki's example key.
    DetectorDefinition {
        validate: Some(Validate::Value(is_bitcoin_private_key)),
        keywords: &["bitcoin", "btc", "wif", "private key", "wallet"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Check(is_test_bitcoin_private_key)),
        needs: NEEDS,
        ..DetectorDefinition::of(
            "bitcoin-private-key",
            "(?<![A-Za-z0-9])(?:[59][1-9A-HJ-NP-Za-km-z]{50}|[KLc][1-9A-HJ-NP-Za-km-z]{51})(?![A-Za-z0-9])",
        )
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn js(text: &str) -> JsString {
        JsString::from(text)
    }

    #[test]
    fn a_placeholder_is_no_secret() {
        for placeholder in [
            "",
            "aaaa",
            "********",
            "${DB_PASSWORD}",
            "$PASSWORD",
            "%DB_PASS%",
            "<password>",
            "changeme123",
            "_secret_",
            "my-password1",
            "your-key-goes",
            "put-it-here",
            "sk-smoke-test-0123",
            "[hidden]",
            "__SECRET__",
            "Pa$$w0rd!",
        ] {
            assert!(
                is_placeholder_secret(js(placeholder).as_js()),
                "{placeholder}"
            );
        }
        for secret in [
            "Tr0ub4dor&3",
            "AKIAIOSFODNN7EXAMPLE",
            "$a b",
            "mylongpass-phrase",
        ] {
            assert!(!is_placeholder_secret(js(secret).as_js()), "{secret}");
        }
    }

    #[test]
    fn a_secrets_stand_in_is_no_generic_secret() {
        for secret in ["Tr0ub4dor&3", "q8Zk2Lw9Vx4T", "h4x0r-9f27c-kq81z"] {
            assert!(is_generic_secret_value(js(secret).as_js()), "{secret}");
        }
        for other in [
            "short1!",
            "config.db.value",
            "process.env.KEY1",
            "/var/lib/data1",
            "C:\\data\\x1",
            "2024-03-15T14:27:39Z",
            "https://h.io/x1",
            "$2b$12$abcdefghijk",
            "db-password-1",
            "justletters",
            "12345678",
            "prod/db/pg-14",
            "req.body?.pw1",
            "Config::KEY12",
        ] {
            assert!(!is_generic_secret_value(js(other).as_js()), "{other}");
        }
    }

    #[test]
    fn base64_is_decoded_in_either_alphabet() {
        assert_eq!(decode_base64(js("aGk=").as_js()), Some(b"hi".to_vec()));
        assert_eq!(decode_base64(js("aGk").as_js()), Some(b"hi".to_vec()));
        assert_eq!(
            decode_base64(js("-_+/").as_js()),
            Some(vec![0xfb, 0xff, 0xbf])
        );
        assert_eq!(decode_base64(js("").as_js()), Some(Vec::new()));
        for text in ["a", "aGk==", "a===", "a b=", "é"] {
            assert_eq!(decode_base64(js(text).as_js()), None, "{text}");
        }
    }

    #[test]
    fn a_basic_credential_holds_a_user_and_a_password() {
        let read = |text: &str| basic_credentials(js(text).as_js()).map(|text| text.to_string());
        assert_eq!(read("YTpi"), Some("a:b".to_string()));
        // No colon, nothing after it, and a control character.
        assert_eq!(read("YWJj"), None);
        assert_eq!(read("YWI6"), None);
        assert_eq!(read("YToK"), None);
    }

    #[test]
    fn detector_builder_helpers_set_expected_metadata() {
        let token = prefixed_token("tok", &["TOK_"], &["token"], "TOK_[A-Z0-9]{10}");
        assert_eq!(token.data_type_id, "tok");
        assert_eq!(token.specificity, 3);
        assert!(token.quick_check.is_some());
        let named = named_secret("sec", &["secret"], "[A-Za-z0-9]{16}");
        assert!(named.requires_context);
        assert_eq!(named.specificity, 2);
        let auth = authorization_header("authorization:\\s*bearer\\s+([A-Za-z0-9._-]+)");
        assert_eq!(auth.data_type_id, "authorization-header");
        assert_eq!(auth.value_group, 1);
        assert!(is_code_reference(js("monitor.id!").as_js()));
        assert!(!is_generic_secret_value(js("123456789012").as_js()));
    }
}
