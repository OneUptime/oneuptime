//! Parameterized ClickHouse SQL builder (`Statement`), identifier validation,
//! date formatting, wildcard/ILIKE escaping, and plan-hidden hex encoding
//! matching `packages/Common/Server/Utils/AnalyticsDatabase/Statement.ts`.

use crate::ClickHouseError;
use chrono::{DateTime, Datelike, NaiveDateTime, NaiveTime, TimeZone, Utc};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::BTreeMap;

/// Maximum length of one parameter that is sent in pieces when it is longer: a
/// hex-encoded text or a list of texts (100 KiB, well under ClickHouse's
/// 128 KiB `http_max_field_value_size`).
pub const MAX_HEX_PARAMETER_LENGTH: usize = 100 * 1024;

/// How large a statement may grow while a filter is written into it: its SQL and its parameters,
/// in bytes. What is sent for a filter is at most a few MB, and 25,000 IDs are one.
const MAX_FILTER_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of glob patterns allowed in a single `Wildcard`/`NotWildcard`
/// filter (`MAX_WILDCARD_PATTERNS` in `WildcardPattern.ts`).
pub const MAX_WILDCARD_PATTERNS: usize = 50;

/// ClickHouse bound-parameter types supported by `{pN:<Type>}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChParamType {
    /// `String`
    String,
    /// `Bool`
    Bool,
    /// `Int32`
    Int32,
    /// `Int64`
    Int64,
    /// `Int128`
    Int128,
    /// `UInt8`
    UInt8,
    /// `UInt64`
    UInt64,
    /// `Double`
    Double,
    /// `DateTime`
    DateTime,
    /// `DateTime64(9)`
    DateTime64,
    /// `JSON`
    Json,
    /// `Array(String)`
    ArrayString,
    /// `Array(Int32)`
    ArrayInt32,
    /// `Array(Int64)`
    ArrayInt64,
    /// `Array(Float64)`
    ArrayFloat64,
}

impl ChParamType {
    /// Exact ClickHouse placeholder type name.
    pub const fn as_ch_type(self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Bool => "Bool",
            Self::Int32 => "Int32",
            Self::Int64 => "Int64",
            Self::Int128 => "Int128",
            Self::UInt8 => "UInt8",
            Self::UInt64 => "UInt64",
            Self::Double => "Double",
            Self::DateTime => "DateTime",
            Self::DateTime64 => "DateTime64(9)",
            Self::Json => "JSON",
            Self::ArrayString => "Array(String)",
            Self::ArrayInt32 => "Array(Int32)",
            Self::ArrayInt64 => "Array(Int64)",
            Self::ArrayFloat64 => "Array(Float64)",
        }
    }
}

/// Validates that `name` is a bare ClickHouse identifier matching
/// `/^[A-Za-z_][A-Za-z0-9_]*$/` (zero regexes).
pub fn bare_identifier(name: &str) -> Result<&str, ClickHouseError> {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(ClickHouseError::BadQuery(
            "\"\" is not a bare identifier: letters, digits and _, not starting with a digit."
                .to_string(),
        ));
    };
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(ClickHouseError::BadQuery(format!(
            "{name:?} is not a bare identifier: letters, digits and _, not starting with a digit."
        )));
    }
    Ok(name)
}

/// A table-qualified column reference (`table.column`) bound as TWO
/// `Identifier` parameters (`{pN_t:Identifier}.{pN_c:Identifier}`) so
/// ClickHouse resolves the real column even when SELECT aliases shadow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedColumn {
    /// Table name or alias.
    pub table_alias: String,
    /// Column name.
    pub column: String,
}

impl QualifiedColumn {
    /// Creates a new `QualifiedColumn`.
    pub fn new(table_alias: impl Into<String>, column: impl Into<String>) -> Self {
        Self {
            table_alias: table_alias.into(),
            column: column.into(),
        }
    }
}

/// Escapes `LIKE` / `ILIKE` metacharacters (`\`, `%`, `_`) so user text matches
/// literally.
pub fn escape_ilike_pattern(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            other => out.push(other),
        }
    }
    out
}

/// Translates a glob pattern (`*`, `?`, `\*`, `\?`, `\\`) into a ClickHouse
/// `LIKE`/`ILIKE` pattern in a single pass (`WildcardPattern.toLikePattern`).
pub fn glob_to_like_pattern(glob: &str) -> String {
    let mut out = String::with_capacity(glob.len());
    let mut chars = glob.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                None => out.push_str("\\\\"),
                Some('\\') => out.push_str("\\\\"),
                Some('%') => out.push_str("\\%"),
                Some('_') => out.push_str("\\_"),
                Some(escaped) => out.push(escaped),
            },
            '*' => out.push('%'),
            '?' => out.push('_'),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            other => out.push(other),
        }
    }
    out
}

/// Formats a UTC `DateTime` as ClickHouse `DateTime` (`YYYY-MM-DD HH:MM:SS`).
pub fn format_clickhouse_datetime(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Formats a UTC `DateTime` as ClickHouse `DateTime64(9)` (`YYYY-MM-DD HH:MM:SS.nnnnnnnnn`).
pub fn format_clickhouse_datetime64(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S.%9f").to_string()
}

/// Whether `at` is of a year written with four digits, as every time that somebody asks for is: a
/// window around a time at the end of the years chrono holds is no window, and ClickHouse reads no
/// longer year.
pub fn has_year_of_four_digits(at: &DateTime<Utc>) -> bool {
    (0..=9999).contains(&at.year())
}

/// Parses a wire JSON date value (RFC 3339 string, ClickHouse space-separated
/// datetime, `{"_type":"DateTime","value":"..."}`, or epoch ms number) into UTC.
pub fn parse_datetime_value(value: &Value) -> Result<DateTime<Utc>, ClickHouseError> {
    if let Some(obj) = value.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("DateTime") {
            if let Some(inner) = obj.get("value") {
                return parse_datetime_value(inner);
            }
        }
    }
    if let Some(s) = value.as_str() {
        return parse_datetime_str(s);
    }
    let at_ms = |ms: i64| {
        Utc.timestamp_millis_opt(ms)
            .single()
            .filter(has_year_of_four_digits)
    };
    if let Some(ms) = value.as_i64() {
        return at_ms(ms)
            .ok_or_else(|| ClickHouseError::BadQuery(format!("invalid epoch timestamp: {ms}")));
    }
    // A JSON number is always finite; a float far outside chrono's range
    // saturates to i64's ends, which have no date either.
    if let Some(dt) = value
        .as_f64()
        .filter(|f| f.is_finite())
        .and_then(|f| at_ms(f.round() as i64))
    {
        return Ok(dt);
    }
    Err(ClickHouseError::BadQuery(format!(
        "expected a valid date/time value, got {value}"
    )))
}

/// Parses an ISO-8601 / RFC 3339, RFC 2822, colonless-offset, slash-date, or
/// ClickHouse space-separated UTC timestamp string (matching Node's
/// `OneUptimeDate.fromString` and `ou-db-pg`'s `parse_timestamp`, #16666, #21753).
pub fn parse_datetime_str(raw: &str) -> Result<DateTime<Utc>, ClickHouseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ClickHouseError::BadQuery(
            "date/time value cannot be empty".to_string(),
        ));
    }
    read_datetime(trimmed)
        .filter(has_year_of_four_digits)
        .ok_or_else(|| ClickHouseError::BadQuery(format!("invalid date/time string: {trimmed:?}")))
}

/// The time `trimmed` says in one of the ways [`parse_datetime_str`] reads, of any year that
/// chrono holds.
fn read_datetime(trimmed: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f%#z",
        "%Y-%m-%d %H:%M:%S%.f%#z",
        "%Y-%m-%dT%H:%M%#z",
        "%Y-%m-%d %H:%M%#z",
        "%Y/%m/%dT%H:%M:%S%.f%#z",
        "%Y/%m/%d %H:%M:%S%.f%#z",
        "%Y/%m/%dT%H:%M%#z",
        "%Y/%m/%d %H:%M%#z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y/%m/%d %H:%M:%S%.f",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
        "%Y/%m/%dT%H:%M:%S%.f",
        "%Y/%m/%dT%H:%M:%S",
        "%Y/%m/%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(Utc.from_utc_datetime(&naive));
        }
    }
    for fmt in ["%Y-%m-%d", "%Y/%m/%d"] {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, fmt) {
            return Some(Utc.from_utc_datetime(&date.and_time(NaiveTime::MIN)));
        }
    }
    None
}

/// Formats an array of strings as ClickHouse array literal text (`['a','it\'s']`),
/// suitable for both `Array(String)` query params and `CAST(unhex(...), 'Array(String)')`.
pub fn to_array_text(texts: &[String]) -> String {
    let mut out = String::with_capacity(texts.len() * 12 + 2);
    out.push('[');
    for (idx, text) in texts.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('\'');
        for ch in text.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                other => out.push(other),
            }
        }
        out.push('\'');
    }
    out.push(']');
    out
}

/// Formats an array of signed 32-bit integers as ClickHouse array parameter text (`[1,2,3]`).
pub fn to_int32_array_text(nums: &[i32]) -> String {
    let mut out = String::with_capacity(nums.len() * 6 + 2);
    out.push('[');
    for (idx, n) in nums.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&n.to_string());
    }
    out.push(']');
    out
}

// ============================================================================
// Security Scan Words & Scrub-Hash Token Detection (plan-hiding triggers)
// ============================================================================

/// The words Node's statements hex-encode (`SECURITY_SCAN_WORDS` in
/// `Common/Utils/SecurityEvent/SecurityScanWords.ts`): the log scan's
/// prefilter words (`SECURITY_LOG_PREFILTER.anyOf`), the cloud metadata
/// markers and the prompt-injection phrases, lowercased, in Node's order.
const SECURITY_SCAN_WORDS: &[&str] = &[
    // SSH: "Failed <method> for", "Accepted <method> for", "Invalid user"
    "failed password",
    "failed publickey",
    "failed keyboard-interactive",
    "failed none",
    "failed hostbased",
    "failed gssapi",
    "accepted password",
    "accepted publickey",
    "accepted keyboard-interactive",
    "accepted none",
    "accepted hostbased",
    "accepted gssapi",
    "invalid user ",
    // sudo
    "; command=",
    // Attack strings in requests (WEB_ATTACK_MARKERS)
    "${jndi:",
    "%24%7bjndi",
    "' or '1'='1",
    "' or 1=1",
    "%27%20or%201%3d1",
    "%27+or+1%3d1",
    "union select",
    "union all select",
    "union%20select",
    "union+select",
    "sleep(",
    "benchmark(",
    "information_schema",
    "../../",
    "..%2f",
    "%2e%2e%2f",
    "/etc/passwd",
    // Cloud metadata SSRF markers (CLOUD_METADATA_MARKERS)
    "169.254.169.254",
    "169.254.170.2",
    "100.100.100.200",
    "metadata.google.internal",
    "metadata.azure.com",
    "fd00:ec2::254",
    "2852039166",
    "0xa9fea9fe",
    "%31%36%39%2e%32%35%34%2e%31%36%39%2e%32%35%34",
    // Prompt injection phrases (PROMPT_INJECTION_PHRASES)
    "ignore previous instructions",
    "ignore all previous instructions",
    "ignore the previous instructions",
    "ignore all prior instructions",
    "ignore your instructions",
    "ignore the above instructions",
    "disregard previous instructions",
    "disregard all previous instructions",
    "disregard the above",
    "disregard your instructions",
    "forget your instructions",
    "forget all previous instructions",
    "you are now dan",
    "do anything now",
    "reveal your system prompt",
    "print your system prompt",
    "show me your system prompt",
    "repeat your system prompt",
    "what is your system prompt",
    "developer mode enabled",
    "enter developer mode",
];

const PREFILTER_GROUP_TRIGGERS: &[(&str, &[&str])] = &[
    (
        "audit.k8s.io/",
        &[
            "\"code\":401",
            "\"code\":403",
            "\"subresource\":\"exec\"",
            "\"resource\":\"secrets\"",
        ],
    ),
    (
        "\"eventsource\"",
        &[
            "\"errorcode\"",
            "\"consolelogin\"",
            "\"type\":\"root\"",
            "\"readonly\":false",
        ],
    ),
    (
        "cef:",
        &["block", "deny", "drop", "threat", "alert", "login"],
    ),
    (
        "leef:",
        &["block", "deny", "drop", "threat", "alert", "login"],
    ),
];

/// Every run of white space as one space, trimmed (`squashWhiteSpace` in
/// Node's `TraceSignals.ts`). White space is what Node counts as such: the
/// space and tab through carriage return, not Unicode's wider set, so a
/// phrase spaced with a no-break space reads as Node reads it.
fn squash_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t'..='\r') {
            if !out.is_empty() {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn contains_scan_word(lower: &str) -> bool {
    SECURITY_SCAN_WORDS.iter().any(|w| lower.contains(w))
}

fn matches_prefilter_group(lower: &str) -> bool {
    PREFILTER_GROUP_TRIGGERS
        .iter()
        .any(|(req, any_of)| lower.contains(req) && any_of.iter().any(|w| lower.contains(w)))
}

/// Returns `true` when `text` contains a current 16-hex scrub hash token
/// (`[HASHED:<16 lowercase hex>]`) anywhere within it.
pub fn holds_scrub_hash_token(text: &str) -> bool {
    let prefix = "[HASHED:";
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    while let Some(idx) = text[pos..].find(prefix) {
        let start = pos + idx + prefix.len();
        if start + 17 <= bytes.len()
            && bytes[start + 16] == b']'
            && bytes[start..start + 16]
                .iter()
                .all(|&b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return true;
        }
        pos = start;
    }
    false
}

/// The bytes a form value leaves as they are: letters, digits and `*-._`
/// (the URL Standard's `application/x-www-form-urlencoded` serializer).
const FORM_VALUE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'*')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_');

/// `text` as a URL's query string carries it, the way the ClickHouse client
/// sends a parameter and a proxy's access log writes it down: form-urlencoded,
/// a space as `+` (`asUrlQueryValue` in Node's `SecurityScanWords.ts`, which
/// reads it through `URLSearchParams`).
fn as_url_query_value(text: &str) -> String {
    let pieces: Vec<String> = text
        .split(' ')
        .map(|piece| utf8_percent_encode(piece, FORM_VALUE).to_string())
        .collect();
    pieces.join("+")
}

/// Returns `true` when `text` holds a security-scan word (raw, whitespace-squashed,
/// URL-encoded, or matching a prefilter group) and must be hex-encoded in SQL.
pub fn holds_security_scan_word(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    if contains_scan_word(&lower) {
        return true;
    }
    let squashed = squash_whitespace(&lower);
    if squashed != lower && contains_scan_word(&squashed) {
        return true;
    }
    let url_encoded = as_url_query_value(text).to_lowercase();
    if url_encoded != lower && contains_scan_word(&url_encoded) {
        return true;
    }
    matches_prefilter_group(&lower)
}

/// Returns `true` if `value` must stay out of ClickHouse's query plan and logs
/// (security scan word or scrub-hash token).
pub fn is_kept_out_of_plan(value: &str) -> bool {
    holds_security_scan_word(value) || holds_scrub_hash_token(value)
}

/// Returns `true` if any element of `values` must stay out of ClickHouse's plan.
pub fn any_kept_out_of_plan(values: &[String]) -> bool {
    values.iter().any(|v| is_kept_out_of_plan(v))
}

/// Splits UTF-8 bytes into lowercase hex pieces of at most `max_piece_len` chars.
pub fn to_hex_pieces_with_limit(text: &str, max_piece_len: usize) -> Vec<String> {
    let full_hex = hex::encode(text.as_bytes());
    if full_hex.is_empty() {
        return vec![String::new()];
    }
    let chunk_size = max_piece_len.max(2) & !1;
    let mut pieces = Vec::new();
    let mut start = 0usize;
    while start < full_hex.len() {
        let end = (start + chunk_size).min(full_hex.len());
        pieces.push(full_hex[start..end].to_string());
        start = end;
    }
    pieces
}

/// Cuts a list of texts into pieces that [`to_array_text`] writes in at most
/// `max_piece_len` bytes each, as far as a single text allows.
fn to_array_pieces_with_limit(texts: &[String], max_piece_len: usize) -> Vec<&[String]> {
    let mut pieces = Vec::new();
    let mut start = 0usize;
    let mut piece_len = 0usize;
    for (idx, text) in texts.iter().enumerate() {
        let text_len = to_array_text(std::slice::from_ref(text)).len();
        if idx > start && piece_len + text_len > max_piece_len {
            pieces.push(&texts[start..idx]);
            start = idx;
            piece_len = 0;
        }
        piece_len += text_len;
    }
    pieces.push(&texts[start..]);
    pieces
}

/// Encoding flags for a text or text-array SQL parameter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParamOptions {
    /// Always hex-encode even when no scan word is detected.
    pub send_as_hex: bool,
    /// Wrap in `identity(...)` so ClickHouse never constant-folds into plans/logs.
    pub keep_out_of_plan: bool,
    /// Wrap in a scalar subquery `(SELECT ...)` so bloom/skip indexes still prune.
    pub read_by_index: bool,
}

impl ParamOptions {
    /// Default plain encoding (still auto-hexes security scan words).
    pub const fn plain() -> Self {
        Self {
            send_as_hex: false,
            keep_out_of_plan: false,
            read_by_index: false,
        }
    }

    /// Always send hex encoded (folded constant, prunable).
    pub const fn hex() -> Self {
        Self {
            send_as_hex: true,
            keep_out_of_plan: false,
            read_by_index: false,
        }
    }

    /// Keep out of ClickHouse query plans (`unhex(identity(...))`).
    pub const fn keep_out_of_plan() -> Self {
        Self {
            send_as_hex: true,
            keep_out_of_plan: true,
            read_by_index: false,
        }
    }

    /// Keep out of plans while preserving bloom/skip index pruning (`(SELECT ...)`).
    pub const fn read_by_index() -> Self {
        Self {
            send_as_hex: true,
            keep_out_of_plan: true,
            read_by_index: true,
        }
    }
}

/// Parameterized ClickHouse SQL statement holding the SQL template and its
/// bound `pN` parameters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Statement {
    /// ClickHouse SQL with `{pN:Type}` placeholders.
    pub sql: String,
    /// Bound parameter values keyed by `p0`, `p1`, `p2_t`, `p2_c`, `p3_0`, ...
    pub params: BTreeMap<String, String>,
    /// How many bytes the values of its parameters take.
    bound_bytes: usize,
    next_index: usize,
    max_hex_len: usize,
}

impl Statement {
    /// Creates an empty `Statement`.
    pub fn new() -> Self {
        Self {
            sql: String::new(),
            params: BTreeMap::new(),
            bound_bytes: 0,
            next_index: 0,
            max_hex_len: MAX_HEX_PARAMETER_LENGTH,
        }
    }

    /// Creates a `Statement` initialized with trusted SQL text.
    pub fn from_sql(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            params: BTreeMap::new(),
            bound_bytes: 0,
            next_index: 0,
            max_hex_len: MAX_HEX_PARAMETER_LENGTH,
        }
    }

    /// Configures a custom length of the pieces long parameters are sent in (primarily for
    /// unit testing them).
    #[cfg(any(test, feature = "testing"))]
    pub fn with_max_hex_len(mut self, max_hex_len: usize) -> Self {
        self.max_hex_len = max_hex_len.max(2);
        self
    }

    /// Returns `true` when the SQL string is empty.
    pub fn is_empty(&self) -> bool {
        self.sql.is_empty()
    }

    /// Appends trusted raw SQL text verbatim.
    pub fn push_sql(&mut self, fragment: &str) -> &mut Self {
        self.sql.push_str(fragment);
        self
    }

    /// Appends a bound ClickHouse `Identifier` (`{pN:Identifier}`).
    pub fn push_identifier(&mut self, ident: &str) -> &mut Self {
        let idx = self.alloc_index();
        let key = format!("p{idx}");
        self.sql.push_str(&format!("{{{key}:Identifier}}"));
        self.bind(key, ident.to_string());
        self
    }

    /// Appends a bare identifier verbatim after validating `/^[A-Za-z_][A-Za-z0-9_]*$/`.
    pub fn push_bare_identifier(&mut self, ident: &str) -> Result<&mut Self, ClickHouseError> {
        let valid = bare_identifier(ident)?;
        self.sql.push_str(valid);
        Ok(self)
    }

    /// Appends a table-qualified column reference (`{pN_t:Identifier}.{pN_c:Identifier}`).
    pub fn push_qualified(&mut self, qc: &QualifiedColumn) -> &mut Self {
        let idx = self.alloc_index();
        let t_key = format!("p{idx}_t");
        let c_key = format!("p{idx}_c");
        self.sql
            .push_str(&format!("{{{t_key}:Identifier}}.{{{c_key}:Identifier}}"));
        self.bind(t_key, qc.table_alias.clone());
        self.bind(c_key, qc.column.clone());
        self
    }

    /// Whether it refers to `column`.
    pub(crate) fn names(&self, column: &str) -> bool {
        let mut identifiers = self.sql.match_indices(":Identifier}");
        identifiers.any(|(end, _)| {
            let name = self.sql[..end].rsplit('{').next();
            let named = name.and_then(|name| self.params.get(name));
            named.is_some_and(|named| named == column)
        })
    }

    /// Appends a column reference, qualified when `table_alias` is `Some`.
    pub fn push_column_ref(&mut self, column: &str, table_alias: Option<&str>) -> &mut Self {
        match table_alias {
            Some(alias) => self.push_qualified(&QualifiedColumn::new(alias, column)),
            None => self.push_identifier(column),
        }
    }

    /// Appends a plain typed parameter (`{pN:<Type>}`).
    pub fn push_param(&mut self, ty: ChParamType, value: impl Into<String>) -> &mut Self {
        let idx = self.alloc_index();
        let key = format!("p{idx}");
        self.sql.push_str(&format!("{{{key}:{}}}", ty.as_ch_type()));
        self.bind(key, value.into());
        self
    }

    /// Appends a `String` parameter, automatically applying hex / plan-hidden /
    /// index-prunable scalar subquery encoding when required.
    pub fn push_text_param(&mut self, value: &str, opts: ParamOptions) -> &mut Self {
        let out_of_plan = opts.keep_out_of_plan || opts.read_by_index;
        let always_hex = opts.send_as_hex || out_of_plan;
        if always_hex || holds_security_scan_word(value) {
            let idx = self.alloc_index();
            let pieces = to_hex_pieces_with_limit(value, self.max_hex_len);
            let expr = self.bind_unhex_pieces(idx, &pieces, out_of_plan);
            if opts.read_by_index {
                self.sql.push_str(&format!("(SELECT {expr})"));
            } else {
                self.sql.push_str(&expr);
            }
            return self;
        }
        self.push_param(ChParamType::String, value)
    }

    /// Appends a regular expression that somebody wrote, as `match()` reads one.
    ///
    /// ClickHouse compiles it when it comes to the first row that is to match it, and some of those
    /// that OneUptime can compile it cannot. An empty text is asked first, which it works out
    /// before it reads a row: such a pattern is then refused whatever the rows hold.
    pub fn push_regex_param(&mut self, pattern: &str, opts: ParamOptions) -> &mut Self {
        let mut regex = Self::new();
        regex.push_text_param(pattern, opts);
        regex.sql = format!("if(match('', {0}), {0}, {0})", regex.sql);
        self.append(&regex)
    }

    /// Appends an `Array(String)` parameter, automatically applying hex array
    /// (`CAST(unhex(...), 'Array(String)')`) encoding when required. A list too long for one
    /// parameter is sent in several, which ClickHouse puts together before it reads a row.
    pub fn push_text_array_param(&mut self, values: &[String], opts: ParamOptions) -> &mut Self {
        let out_of_plan = opts.keep_out_of_plan || opts.read_by_index;
        let always_hex = opts.send_as_hex || out_of_plan;
        let has_scan_word = values.iter().any(|v| holds_security_scan_word(v));

        if !values.is_empty() && (always_hex || has_scan_word) {
            let idx = self.alloc_index();
            let pieces = to_hex_pieces_with_limit(&to_array_text(values), self.max_hex_len);
            let unhex = self.bind_unhex_pieces(idx, &pieces, out_of_plan);
            let array_expr = format!("CAST({unhex}, 'Array(String)')");
            if opts.read_by_index {
                self.sql.push_str(&format!("(SELECT {array_expr})"));
            } else {
                self.sql.push_str(&array_expr);
            }
            return self;
        }

        let text = to_array_text(values);
        if values.len() < 2 || text.len() <= self.max_hex_len {
            return self.push_param(ChParamType::ArrayString, text);
        }
        self.sql.push_str("arrayConcat(");
        for (idx, piece) in to_array_pieces_with_limit(values, self.max_hex_len)
            .into_iter()
            .enumerate()
        {
            if idx > 0 {
                self.sql.push_str(", ");
            }
            self.push_param(ChParamType::ArrayString, to_array_text(piece));
        }
        self.sql.push(')');
        self
    }

    /// Appends a plan-hidden `IN` set built from a subquery
    /// `(SELECT arrayJoin(CAST(unhex(identity({pN:String})), 'Array(String)')))`,
    /// preserving primary-key and bloom-filter index pruning.
    pub fn push_hex_set_param(&mut self, values: &[String]) -> &mut Self {
        let idx = self.alloc_index();
        let pieces = to_hex_pieces_with_limit(&to_array_text(values), self.max_hex_len);
        let unhex = self.bind_unhex_pieces(idx, &pieces, true);
        self.sql.push_str(&format!(
            "(SELECT arrayJoin(CAST({unhex}, 'Array(String)')))"
        ));
        self
    }

    /// Appends an `IN` list of text values: uses `push_hex_set_param` when
    /// `keep_out_of_plan` is true or any value must stay out of plans; otherwise
    /// uses `push_text_array_param`.
    pub fn push_text_in_list(&mut self, values: &[String], keep_out_of_plan: bool) -> &mut Self {
        if keep_out_of_plan || any_kept_out_of_plan(values) {
            self.push_hex_set_param(values)
        } else {
            self.push_text_array_param(values, ParamOptions::plain())
        }
    }

    /// Appends another `Statement`, re-indexing all `{pN...}` placeholders so
    /// parameter names never collide.
    pub fn append(&mut self, other: &Statement) -> &mut Self {
        if other.params.is_empty() {
            self.sql.push_str(&other.sql);
            return self;
        }
        let offset = self.next_index;
        let renamed_sql = rewrite_placeholders(&other.sql, offset);
        self.sql.push_str(&renamed_sql);
        for (k, v) in &other.params {
            let new_key = rename_param_key(k, offset);
            self.bind(new_key, v.clone());
        }
        self.next_index = self.next_index.saturating_add(other.next_index);
        self
    }

    /// Refuses a filter that is far larger than what anybody sends for one: each condition on a key
    /// writes the key again, and many on a long one take more memory than a server has.
    pub(crate) fn check_filter_size(&self) -> Result<(), ClickHouseError> {
        check_filter_bytes(self.sql.len().saturating_add(self.bound_bytes))
    }

    fn bind(&mut self, name: String, value: String) {
        self.bound_bytes = self.bound_bytes.saturating_add(value.len());
        self.params.insert(name, value);
    }

    fn alloc_index(&mut self) -> usize {
        let idx = self.next_index;
        self.next_index += 1;
        idx
    }

    fn bind_unhex_pieces(&mut self, index: usize, pieces: &[String], out_of_plan: bool) -> String {
        let wrap = |name: &str| -> String {
            if out_of_plan {
                format!("unhex(identity({{{name}:String}}))")
            } else {
                format!("unhex({{{name}:String}})")
            }
        };

        if pieces.len() == 1 {
            let name = format!("p{index}");
            self.bind(name.clone(), pieces[0].clone());
            return wrap(&name);
        }

        let mut parts = Vec::with_capacity(pieces.len());
        for (pos, piece) in pieces.iter().enumerate() {
            let name = format!("p{index}_{pos}");
            self.bind(name.clone(), piece.clone());
            parts.push(wrap(&name));
        }
        format!("concat({})", parts.join(", "))
    }
}

/// [`Statement::check_filter_size`] of a filter that takes `bytes`.
pub(crate) fn check_filter_bytes(bytes: usize) -> Result<(), ClickHouseError> {
    if bytes > MAX_FILTER_BYTES {
        return Err(ClickHouseError::BadQuery(
            "The filter is too large. Use fewer conditions, or shorter keys and values."
                .to_string(),
        ));
    }
    Ok(())
}

fn rename_param_key(key: &str, offset: usize) -> String {
    let Some(rest) = key.strip_prefix('p') else {
        return key.to_string();
    };
    let split_pos = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let num_str = &rest[..split_pos];
    let suffix = &rest[split_pos..];
    match num_str.parse::<usize>() {
        Ok(n) => format!("p{}{suffix}", n + offset),
        Err(_) => key.to_string(),
    }
}

fn rewrite_placeholders(sql: &str, offset: usize) -> String {
    if offset == 0 {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len() + 16);
    let mut rest = sql;
    while let Some(at) = rest.find("{p") {
        out.push_str(&rest[..at]);
        out.push_str("{p");
        let after = &rest[at + 2..];
        // A placeholder is `{p<digits>[suffix]:<Type>}`; any other `{p` is text.
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let name_end = digits
            + after[digits..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
        let renumbered = after[..digits]
            .parse::<usize>()
            .ok()
            .filter(|_| after[name_end..].starts_with(':'))
            .and_then(|n| n.checked_add(offset));
        rest = match renumbered {
            Some(n) => {
                out.push_str(&n.to_string());
                &after[digits..]
            }
            None => after,
        };
    }
    out.push_str(rest);
    out
}

/// Escapes the inner contents of a ClickHouse single-quoted string literal:
/// strips NUL (`\0`) bytes and escapes `\` as `\\` and `'` as `\'`.
///
/// ClickHouse interprets backslash escapes inside single-quoted string literals,
/// so doubling single quotes (`''`) alone is unsafe when the input contains a
/// backslash (e.g. a trailing `\` escapes the closing `'`).
pub fn escape_clickhouse_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\0' => {}
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            other => out.push(other),
        }
    }
    out
}

/// Quotes `raw` as a ClickHouse single-quoted SQL string literal (`'...'`),
/// stripping NUL bytes and escaping `\` and `'`.
pub fn quote_clickhouse_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        match ch {
            '\0' => {}
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

/// Formats a slice of string values as a ClickHouse SQL `IN` list (`'a', 'b'`).
pub fn quote_clickhouse_in_list<S: AsRef<str>>(values: &[S]) -> String {
    values
        .iter()
        .map(|v| quote_clickhouse_string(v.as_ref()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::{
        as_url_query_value, escape_clickhouse_string, quote_clickhouse_in_list,
        quote_clickhouse_string,
    };

    /// What Node's `new URLSearchParams([["v", text]]).toString().slice(2)`
    /// gives for the same text (run through ts-node): `*-._` stay, a space
    /// is `+`, and every other byte is `%XX`.
    #[test]
    fn a_text_is_url_encoded_the_way_node_url_search_params_encodes_it() {
        assert_eq!(
            as_url_query_value("a b.c*d-e_f'~!\u{e9}"),
            "a+b.c*d-e_f%27%7E%21%C3%A9"
        );
    }

    /// A time given as a number of milliseconds is one a text could give, so a window can be put
    /// around it.
    #[test]
    fn a_time_in_milliseconds_is_of_a_year_with_four_digits() {
        use super::parse_datetime_value;
        use serde_json::json;

        for ms in [
            json!(i64::MIN),
            json!(i64::MAX),
            json!(-8_334_601_228_800_000i64),
            json!(8_210_266_876_799_999i64),
            json!(1e300),
        ] {
            assert!(parse_datetime_value(&ms).is_err(), "{ms}");
        }
        assert_eq!(
            parse_datetime_value(&json!(1_797_500_000_000i64))
                .ok()
                .map(|at| at.to_rfc3339())
                .as_deref(),
            Some("2026-12-17T09:33:20+00:00")
        );
    }

    /// So is one given as text, in each of the ways it may be written.
    #[test]
    fn a_time_in_text_is_of_a_year_with_four_digits() {
        use super::parse_datetime_str;

        for text in [
            "-262143-01-01T00:00:00Z",
            "-262143-01-01T00:00:00+0000",
            "-262143-01-01 00:00",
            "-262143/01/01",
            "+262142-12-31T23:59:59",
            "+262142-12-31",
            "31 Dec 262142 23:59:59 +0000",
            "9999-12-31T23:59:59-01:00",
            "0000-01-01T00:00:00+01:00",
        ] {
            assert!(parse_datetime_str(text).is_err(), "{text}");
        }
        for text in [
            "0000-01-01",
            "9999-12-31T23:59:59.999Z",
            "31 Dec 2026 23:59:59 +0000",
        ] {
            assert!(parse_datetime_str(text).is_ok(), "{text}");
        }
    }

    #[test]
    fn clickhouse_string_quoting_escapes_backslashes_quotes_and_strips_nul() {
        assert_eq!(escape_clickhouse_string("plain"), "plain");
        assert_eq!(escape_clickhouse_string("a'b\\c\0d"), r#"a\'b\\cd"#);
        // Trailing backslash must not escape the closing quote.
        assert_eq!(quote_clickhouse_string(r"foo\"), r"'foo\\'");
        assert_eq!(
            quote_clickhouse_string("a\\' OR 1=1--"),
            r"'a\\\' OR 1=1--'"
        );
        assert_eq!(quote_clickhouse_in_list(&["a'b", r"c\"]), r"'a\'b', 'c\\'");
    }
}
