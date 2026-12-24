//! A project's checks, written down in its repository (Node's `DataCheckManifest.ts` at
//! `9d77202ce4e`).
//!
//! Checks written by hand drift from the code that changes the tables. Kept in a file, they are
//! reviewed in the same pull request, and applied from CI with `oneuptime data-checks apply`:
//!
//! ```yaml
//! checks:
//!   - name: Orders have a total
//!     table: public.orders
//!     type: Null Percent
//!     column: total
//!     every: 60
//!     alert: { when: Above, threshold: 1 }
//! ```
//!
//! The file comes from outside, so it is read strictly: a key nobody knows is an error, not a
//! check that silently does less than it says. It is read as js-yaml reads it with its JSON
//! schema: plain values only, no tags of its own, a key once per map.

use crate::data_observability::check_rules::{
    DATA_CHECK_ALERT_CONDITIONS, DATA_CHECK_FORMATS, DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES,
};
use crate::data_observability::js::js_trim;
use ou_db_pg::data_check_health::DBT_TEST_CHECK_TYPE;
use ou_sandbox::js::value::{number_to_js_string, string_to_number};
use std::collections::{HashMap, HashSet};
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::{Marker, TScalarStyle};

/// The longest file read, in UTF-16 units.
pub const MAX_MANIFEST_LENGTH: usize = 1_000_000;

/// The most checks one file holds.
pub const MAX_CHECKS_PER_MANIFEST: usize = 500;

/// How deep the file's maps and lists may nest, those an alias brings with them: far deeper than
/// any manifest. Every level is copied and freed a step of the stack deeper, and a stack that runs
/// out ends the process.
const MAX_DEPTH: usize = 64;

/// The most values the file's anchors and aliases may copy: far more than the most checks with the
/// most accepted values each. An alias inside another, again and again, would otherwise make a few
/// lines into more than memory holds.
const MAX_COPIED_VALUES: usize = 1_000_000;

/// The bytes of a text that weigh as much as a value when it is copied.
const TEXT_PER_VALUE: usize = 64;

/// The keys a check may have.
const KNOWN_KEYS: [&str; 16] = [
    "name",
    "table",
    "database",
    "type",
    "column",
    "segment",
    "accepted_values",
    "format",
    "pattern",
    "references",
    "query",
    "sample_percent",
    "every",
    "alert",
    "description",
    "enabled",
];

/// One check, as the file says it (`DataCheckManifestEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataCheckManifestEntry {
    pub name: String,
    /// As the catalog names it: `public.orders`.
    pub table: String,
    /// The database's name, when more than one has the table.
    pub database: Option<String>,
    pub check_type: String,
    pub column_name: Option<String>,
    pub segment_column: Option<String>,
    pub accepted_values: Option<Vec<String>>,
    pub format_preset: Option<String>,
    pub pattern: Option<String>,
    pub reference_table_key: Option<String>,
    pub reference_column_name: Option<String>,
    pub custom_sql: Option<String>,
    pub sample_percent: Option<f64>,
    pub interval_in_minutes: f64,
    pub alert_condition: Option<String>,
    pub alert_threshold: Option<f64>,
    pub description: Option<String>,
    pub is_enabled: bool,
}

/// The file's checks, and what is wrong with it (`DataCheckManifest`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataCheckManifest {
    pub checks: Vec<DataCheckManifestEntry>,
    pub errors: Vec<String>,
}

/// A value of the file, as js-yaml's JSON schema makes it.
#[derive(Debug, Clone, PartialEq)]
pub enum ManifestValue {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<ManifestValue>),
    /// A map's entries, in JavaScript's order of an object's keys.
    Map(Vec<(String, ManifestValue)>),
}

impl ManifestValue {
    fn get(&self, key: &str) -> Option<&ManifestValue> {
        match self {
            Self::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// JavaScript's `String(value)`.
    pub fn js_string(&self) -> String {
        match self {
            Self::Null => "null".to_string(),
            Self::Bool(flag) => flag.to_string(),
            Self::Number(number) => number_to_js_string(*number),
            Self::Text(text) => text.clone(),
            Self::List(items) => items
                .iter()
                .map(|item| match item {
                    Self::Null => String::new(),
                    other => other.js_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Self::Map(_) => "[object Object]".to_string(),
        }
    }

    /// JavaScript's `Number(value)`.
    pub fn js_number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(flag) => f64::from(u8::from(*flag)),
            Self::Number(number) => *number,
            Self::Text(text) => string_to_number(text),
            Self::List(_) => string_to_number(&self.js_string()),
            Self::Map(_) => f64::NAN,
        }
    }

    /// How many maps and lists deep it goes.
    fn levels(&self) -> usize {
        match self {
            Self::List(items) => 1 + items.iter().map(Self::levels).max().unwrap_or(0),
            Self::Map(entries) => 1 + entries.iter().map(|(_, v)| v.levels()).max().unwrap_or(0),
            _ => 0,
        }
    }

    /// How many values a copy of it is, a long text as many as it takes the room of.
    fn count(&self) -> usize {
        let of_text = |text: &str| text.len() / TEXT_PER_VALUE;
        1 + match self {
            Self::Text(text) => of_text(text),
            Self::List(items) => items.iter().map(Self::count).sum(),
            Self::Map(entries) => entries
                .iter()
                .map(|(key, value)| of_text(key) + value.count())
                .sum(),
            _ => 0,
        }
    }
}

/// `readText`: trimmed text, or nothing for anything else or text that is all white space.
fn read_text(value: Option<&ManifestValue>) -> Option<String> {
    match value {
        Some(ManifestValue::Text(text)) => {
            let trimmed = js_trim(text);
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

/// The number a value reads as, or nothing for a value that is not given or is null.
fn read_number(value: Option<&ManifestValue>) -> Option<f64> {
    match value {
        None | Some(ManifestValue::Null) => None,
        Some(value) => Some(value.js_number()),
    }
}

fn read_entry(
    value: &ManifestValue,
    label: &str,
    errors: &mut Vec<String>,
) -> Option<DataCheckManifestEntry> {
    let ManifestValue::Map(entries) = value else {
        errors.push(format!("{label} is not a check."));
        return None;
    };
    let before = errors.len();
    for (key, _) in entries {
        if !KNOWN_KEYS.contains(&key.as_str()) {
            errors.push(format!("{label}: there is no key named \"{key}\"."));
        }
    }
    let name = read_text(value.get("name"));
    let table = read_text(value.get("table"));
    let check_type = read_text(value.get("type"));
    let called = name.clone().unwrap_or_else(|| label.to_string());
    if name.is_none() {
        errors.push(format!("{label} needs a name."));
    }
    if table.is_none() {
        errors.push(format!("{called} needs a table, such as public.orders."));
    }
    let types: Vec<&str> = crate::data_observability::check_rules::ALL_DATA_CHECK_TYPES
        .iter()
        .copied()
        .filter(|t| *t != DBT_TEST_CHECK_TYPE)
        .collect();
    if !check_type
        .as_deref()
        .is_some_and(|check_type| types.contains(&check_type))
    {
        errors.push(format!(
            "{called}: \"type\" is one of {}.",
            types.join(", ")
        ));
    }
    let format = read_text(value.get("format"));
    if format
        .as_deref()
        .is_some_and(|format| !DATA_CHECK_FORMATS.contains(&format))
    {
        errors.push(format!(
            "{called}: \"format\" is one of {}.",
            DATA_CHECK_FORMATS.join(", ")
        ));
    }
    let accepted_values = value.get("accepted_values");
    if accepted_values.is_some() && !matches!(accepted_values, Some(ManifestValue::List(_))) {
        errors.push(format!("{called}: \"accepted_values\" is a list."));
    }
    // "schema.table.column": the last part is the column.
    let references = read_text(value.get("references"));
    let reference_dot = references.as_deref().and_then(|r| r.rfind('.'));
    if references.is_some() && reference_dot.is_none_or(|dot| dot == 0) {
        errors.push(format!(
            "{called}: \"references\" is a table and a column, such as public.customers.id."
        ));
    }
    let alert_value = value.get("alert");
    let alert =
        alert_value.filter(|alert| matches!(alert, ManifestValue::Map(_) | ManifestValue::List(_)));
    let when = alert.and_then(|alert| read_text(alert.get("when")));
    let is_known_condition = when
        .as_deref()
        .is_some_and(|when| DATA_CHECK_ALERT_CONDITIONS.contains(&when));
    if (alert_value.is_some() && alert.is_none()) || (alert.is_some() && !is_known_condition) {
        errors.push(format!(
            "{called}: \"alert\" says when, as one of {}.",
            DATA_CHECK_ALERT_CONDITIONS.join(", ")
        ));
    }
    let every = match value.get("every") {
        None => DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES as f64,
        Some(every) => every.js_number(),
    };
    let threshold = read_number(alert.and_then(|alert| alert.get("threshold")));
    let sample_percent = read_number(value.get("sample_percent"));
    if errors.len() > before {
        return None;
    }
    let (Some(name), Some(table), Some(check_type)) = (name, table, check_type) else {
        return None;
    };
    let (reference_table_key, reference_column_name) = match (&references, reference_dot) {
        (Some(references), Some(dot)) => (
            Some(references[..dot].to_string()),
            Some(references[dot + 1..].to_string()),
        ),
        _ => (None, None),
    };
    Some(DataCheckManifestEntry {
        name,
        table,
        database: read_text(value.get("database")),
        check_type,
        column_name: read_text(value.get("column")),
        segment_column: read_text(value.get("segment")),
        accepted_values: match accepted_values {
            Some(ManifestValue::List(items)) => {
                Some(items.iter().map(ManifestValue::js_string).collect())
            }
            _ => None,
        },
        format_preset: format,
        pattern: read_text(value.get("pattern")),
        reference_table_key,
        reference_column_name,
        custom_sql: read_text(value.get("query")),
        sample_percent,
        interval_in_minutes: every,
        alert_condition: when,
        alert_threshold: threshold,
        description: read_text(value.get("description")),
        is_enabled: value.get("enabled") != Some(&ManifestValue::Bool(false)),
    })
}

/// `getManifestKey`: what says two checks are the same - the same name, on the same table.
pub fn manifest_key(database: Option<&str>, table: &str, name: &str) -> String {
    format!("{}|{table}|{name}", database.unwrap_or_default())
}

/// `readDataCheckManifest`: the checks of the file `text`, or why it is not one.
pub fn read_data_check_manifest(text: Option<&str>) -> DataCheckManifest {
    let mut manifest = DataCheckManifest::default();
    let Some(text) = text.filter(|text| !js_trim(text).is_empty()) else {
        manifest.errors.push("The file is empty.".to_string());
        return manifest;
    };
    if text.encode_utf16().count() > MAX_MANIFEST_LENGTH {
        manifest.errors.push("The file is too long.".to_string());
        return manifest;
    }
    let parsed = match load_json_schema_yaml(text) {
        Ok(parsed) => parsed,
        Err(reason) => {
            let first_line = reason.split('\n').next().unwrap_or_default();
            manifest
                .errors
                .push(format!("The file is not YAML: {first_line}"));
            return manifest;
        }
    };
    let Some(ManifestValue::List(checks)) = parsed.as_ref().and_then(|p| p.get("checks")) else {
        manifest
            .errors
            .push("The file needs a list named \"checks\".".to_string());
        return manifest;
    };
    if checks.len() > MAX_CHECKS_PER_MANIFEST {
        manifest.errors.push(format!(
            "A file holds at most {MAX_CHECKS_PER_MANIFEST} checks."
        ));
        return manifest;
    }
    let mut seen: HashSet<String> = HashSet::new();
    for (index, value) in checks.iter().enumerate() {
        let label = format!("Check {}", index + 1);
        let Some(entry) = read_entry(value, &label, &mut manifest.errors) else {
            continue;
        };
        let key = manifest_key(entry.database.as_deref(), &entry.table, &entry.name);
        if !seen.insert(key) {
            manifest
                .errors
                .push(format!("\"{}\" is on {} twice.", entry.name, entry.table));
            continue;
        }
        manifest.checks.push(entry);
    }
    manifest
}

// ---------------------------------------------------------------------------------------
// Reading YAML as js-yaml's `load` reads it with `JSON_SCHEMA` (which js-yaml 4 resolves as
// its core schema).
// ---------------------------------------------------------------------------------------

const CORE_TAG_PREFIX: &str = "tag:yaml.org,2002:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Implicit,
    NonSpecific,
    Str,
    Int,
    Float,
    Bool,
    Null,
    Seq,
    Map,
}

fn tag_kind(tag: Option<&Tag>) -> Result<TagKind, String> {
    let Some(tag) = tag else {
        return Ok(TagKind::Implicit);
    };
    let full = format!("{}{}", tag.handle, tag.suffix);
    if full == "!" {
        return Ok(TagKind::NonSpecific);
    }
    Ok(match full.strip_prefix(CORE_TAG_PREFIX) {
        Some("str") => TagKind::Str,
        Some("int") => TagKind::Int,
        Some("float") => TagKind::Float,
        Some("bool") => TagKind::Bool,
        Some("null") => TagKind::Null,
        Some("seq") => TagKind::Seq,
        Some("map") => TagKind::Map,
        _ => return Err(format!("unknown tag !<{full}>")),
    })
}

fn is_core_null(text: &str) -> bool {
    matches!(text, "" | "~" | "null" | "Null" | "NULL")
}

fn core_bool(text: &str) -> Option<bool> {
    match text {
        "true" | "True" | "TRUE" => Some(true),
        "false" | "False" | "FALSE" => Some(false),
        _ => None,
    }
}

/// js-yaml's `resolveYamlInteger` and `constructYamlInteger`: decimal, `0b`, `0x` and `0o`,
/// with `_` between digits.
fn core_int(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'-' | b'+')) {
        index = 1;
    }
    let first = *bytes.get(index)?;
    let digits_of = |from: usize, is_digit: &dyn Fn(u8) -> bool| -> bool {
        let rest = bytes.get(from..).unwrap_or_default();
        rest.iter().any(|b| *b != b'_')
            && rest.iter().all(|b| *b == b'_' || is_digit(*b))
            && rest.last() != Some(&b'_')
    };
    let mut radix = 10;
    let mut digits_from = index;
    if first == b'0' && index + 1 < bytes.len() {
        let (base, is_digit): (u32, &dyn Fn(u8) -> bool) = match bytes.get(index + 1) {
            Some(b'b') => (2, &|b| b == b'0' || b == b'1'),
            Some(b'x') => (16, &|b: u8| b.is_ascii_hexdigit()),
            Some(b'o') => (8, &|b| (b'0'..=b'7').contains(&b)),
            _ => (10, &|b: u8| b.is_ascii_digit()),
        };
        if base != 10 {
            if !digits_of(index + 2, is_digit) {
                return None;
            }
            radix = base;
            digits_from = index + 2;
        } else if bytes.get(index + 1) == Some(&b'_') || !digits_of(index + 1, is_digit) {
            return None;
        }
    } else if first != b'0' && (first == b'_' || !digits_of(index, &|b| b.is_ascii_digit())) {
        return None;
    }
    let sign = if bytes.first() == Some(&b'-') {
        -1.0
    } else {
        1.0
    };
    let digits: String = text[digits_from..].chars().filter(|c| *c != '_').collect();
    let value = if radix == 10 {
        digits.parse::<f64>().ok()?
    } else {
        digits.chars().try_fold(0.0_f64, |acc, c| {
            c.to_digit(radix)
                .map(|d| acc * f64::from(radix) + f64::from(d))
        })?
    };
    Some(sign * value)
}

/// js-yaml's `resolveYamlFloat` and `constructYamlFloat`.
fn core_float(text: &str) -> Option<f64> {
    if text.ends_with('_') {
        return None;
    }
    let lower = text.replace('_', "").to_ascii_lowercase();
    let (sign, unsigned) = match lower.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, lower.strip_prefix('+').unwrap_or(&lower)),
    };
    if matches!(
        text,
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF"
    ) {
        return Some(sign * f64::INFINITY);
    }
    if matches!(text, ".nan" | ".NaN" | ".NAN") {
        return Some(f64::NAN);
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    let digits = |from: &mut usize, allow_underscore: bool| -> usize {
        let start = *from;
        while bytes
            .get(*from)
            .is_some_and(|b| b.is_ascii_digit() || (allow_underscore && *b == b'_'))
        {
            *from += 1;
        }
        *from - start
    };
    let exponent = |from: &mut usize| -> bool {
        if !matches!(bytes.get(*from), Some(b'e' | b'E')) {
            return true;
        }
        *from += 1;
        if matches!(bytes.get(*from), Some(b'-' | b'+')) {
            *from += 1;
        }
        digits(from, false) > 0
    };
    let matches = if bytes.first() == Some(&b'.') {
        index = 1;
        digits(&mut index, true) > 0 && exponent(&mut index) && index == bytes.len()
    } else {
        if matches!(bytes.first(), Some(b'-' | b'+')) {
            index = 1;
        }
        if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        digits(&mut index, true);
        if bytes.get(index) == Some(&b'.') {
            index += 1;
            digits(&mut index, true);
        }
        exponent(&mut index) && index == bytes.len()
    };
    if !matches {
        return None;
    }
    // `parseFloat` of what is left: Rust reads the same decimal text, bar a lone "." ending.
    let readable = unsigned
        .strip_suffix('.')
        .unwrap_or(unsigned)
        .replacen(".e", "e", 1);
    let readable = if readable.starts_with('.') {
        format!("0{readable}")
    } else {
        readable
    };
    Some(sign * readable.parse::<f64>().ok()?)
}

/// A scalar as the schema resolves it.
fn resolve_scalar(
    text: String,
    style: TScalarStyle,
    tag: TagKind,
) -> Result<ManifestValue, String> {
    let plain = style == TScalarStyle::Plain;
    let empty = plain && text.is_empty();
    Ok(match tag {
        TagKind::NonSpecific if empty => ManifestValue::Null,
        TagKind::Str | TagKind::NonSpecific => ManifestValue::Text(text),
        TagKind::Implicit if !plain => ManifestValue::Text(text),
        TagKind::Implicit => {
            if is_core_null(&text) {
                ManifestValue::Null
            } else if let Some(flag) = core_bool(&text) {
                ManifestValue::Bool(flag)
            } else if let Some(number) = core_int(&text).or_else(|| core_float(&text)) {
                ManifestValue::Number(number)
            } else {
                ManifestValue::Text(text)
            }
        }
        TagKind::Null if empty || matches!(text.as_str(), "~" | "null" | "Null" | "NULL") => {
            ManifestValue::Null
        }
        TagKind::Bool if core_bool(&text).is_some() => {
            ManifestValue::Bool(core_bool(&text).unwrap_or_default())
        }
        TagKind::Int if core_int(&text).is_some() => {
            ManifestValue::Number(core_int(&text).unwrap_or_default())
        }
        TagKind::Float if core_float(&text).is_some() => {
            ManifestValue::Number(core_float(&text).unwrap_or_default())
        }
        TagKind::Seq if empty => ManifestValue::List(Vec::new()),
        TagKind::Map if empty => ManifestValue::Map(Vec::new()),
        TagKind::Seq | TagKind::Map => {
            return Err("a scalar cannot carry a collection's tag".to_string())
        }
        _ => {
            return Err(format!(
                "cannot resolve a node with !<{CORE_TAG_PREFIX}...> explicit tag"
            ))
        }
    })
}

/// The key a value reads as in a JavaScript object.
fn key_of(value: &ManifestValue) -> Option<String> {
    match value {
        ManifestValue::List(_) | ManifestValue::Map(_) => None,
        other => Some(other.js_string()),
    }
}

/// Whether a key is an array index, which a JavaScript object lists first, in order.
fn array_index(key: &str) -> Option<u32> {
    let is_canonical = key == "0" || (!key.starts_with('0') && !key.is_empty());
    if !is_canonical || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index != u32::MAX)
}

/// A map's entries in the order JavaScript lists an object's keys: array indexes first, in
/// order, then the rest as they came.
fn in_object_order(entries: Vec<(String, ManifestValue)>) -> Vec<(String, ManifestValue)> {
    let (mut indexes, rest): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(key, _)| array_index(key).is_some());
    indexes.sort_by_key(|(key, _)| array_index(key));
    indexes.extend(rest);
    indexes
}

enum Frame {
    Seq {
        anchor: usize,
        items: Vec<ManifestValue>,
    },
    Map {
        anchor: usize,
        entries: Vec<(String, ManifestValue)>,
        keys: HashSet<String>,
        key: Option<String>,
    },
}

fn at(mark: &Marker) -> String {
    format!("({}:{})", mark.line(), mark.col() + 1)
}

/// A list (`is_seq`) or a map begins: unless its tag is not one of its kind, it stands as a
/// key, or the file nests too deeply.
fn open_collection(
    stack: &mut Vec<Frame>,
    is_seq: bool,
    anchor: usize,
    tag: Option<&Tag>,
    mark: &Marker,
) -> Result<(), String> {
    let kind = tag_kind(tag).map_err(|e| format!("{e} {}", at(mark)))?;
    let fits = match kind {
        TagKind::Implicit | TagKind::NonSpecific => true,
        TagKind::Seq => is_seq,
        TagKind::Map => !is_seq,
        _ => false,
    };
    if !fits {
        return Err(format!("unacceptable node kind for its tag {}", at(mark)));
    }
    if let Some(Frame::Map { key: None, .. }) = stack.last() {
        return Err(format!(
            "a key must be a single value, not a map or a list {}",
            at(mark)
        ));
    }
    if stack.len() >= MAX_DEPTH {
        return Err(format!("the file nests too deeply {}", at(mark)));
    }
    stack.push(if is_seq {
        Frame::Seq {
            anchor,
            items: Vec::new(),
        }
    } else {
        Frame::Map {
            anchor,
            entries: Vec::new(),
            keys: HashSet::new(),
            key: None,
        }
    });
    Ok(())
}

/// The single document of `text` as js-yaml reads it, or `None` for an empty one; why it is
/// not YAML otherwise.
pub fn load_json_schema_yaml(text: &str) -> Result<Option<ManifestValue>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.contains('\0') {
        return Err("null byte is not allowed in input".to_string());
    }
    let mut parser = Parser::new_from_str(text);
    let mut stack: Vec<Frame> = Vec::new();
    let mut anchors: HashMap<usize, ManifestValue> = HashMap::new();
    let mut root: Option<ManifestValue> = None;
    let mut documents = 0usize;
    let mut copied = 0usize;
    let mut copy = |value: &ManifestValue, mark: &Marker| {
        copied += value.count();
        if copied > MAX_COPIED_VALUES {
            return Err(format!("its aliases copy too much {}", at(mark)));
        }
        Ok(value.clone())
    };
    loop {
        let (event, mark) = parser
            .next_token()
            .map_err(|err| format!("{} {}", err.info(), at(err.marker())))?;
        let (finished, anchor) = match event {
            Event::StreamStart | Event::Nothing | Event::DocumentEnd => continue,
            Event::StreamEnd => break,
            Event::DocumentStart => {
                documents += 1;
                if documents > 1 {
                    return Err(format!(
                        "expected a single document in the stream, but found more {}",
                        at(&mark)
                    ));
                }
                continue;
            }
            Event::SequenceStart(anchor, tag) => {
                open_collection(&mut stack, true, anchor, tag.as_ref(), &mark)?;
                continue;
            }
            Event::MappingStart(anchor, tag) => {
                open_collection(&mut stack, false, anchor, tag.as_ref(), &mark)?;
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match stack.pop() {
                Some(Frame::Seq { anchor, items }) => (ManifestValue::List(items), anchor),
                Some(Frame::Map {
                    anchor,
                    entries,
                    key,
                    ..
                }) => {
                    if key.is_some() {
                        return Err(format!("a key has no value {}", at(&mark)));
                    }
                    (ManifestValue::Map(in_object_order(entries)), anchor)
                }
                None => return Err(format!("unexpected end of a collection {}", at(&mark))),
            },
            Event::Scalar(text, style, anchor, tag) => {
                let kind = tag_kind(tag.as_ref()).map_err(|e| format!("{e} {}", at(&mark)))?;
                let value =
                    resolve_scalar(text, style, kind).map_err(|e| format!("{e} {}", at(&mark)))?;
                (value, anchor)
            }
            Event::Alias(anchor) => {
                let Some(value) = anchors.get(&anchor) else {
                    return Err(format!("unidentified alias {}", at(&mark)));
                };
                if stack.len() + value.levels() > MAX_DEPTH {
                    return Err(format!("the file nests too deeply {}", at(&mark)));
                }
                (copy(value, &mark)?, 0)
            }
        };
        if anchor != 0 {
            anchors.insert(anchor, copy(&finished, &mark)?);
        }
        match stack.last_mut() {
            None => root = Some(finished),
            Some(Frame::Seq { items, .. }) => items.push(finished),
            Some(Frame::Map {
                entries, keys, key, ..
            }) => match key.take() {
                None => {
                    let Some(text) = key_of(&finished) else {
                        return Err(format!(
                            "a key must be a single value, not a map or a list {}",
                            at(&mark)
                        ));
                    };
                    if !keys.insert(text.clone()) {
                        return Err(format!("duplicated mapping key {}", at(&mark)));
                    }
                    *key = Some(text);
                }
                Some(name) => entries.push((name, finished)),
            },
        }
    }
    // A stream of white space and comments is no document: nothing.
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> DataCheckManifest {
        read_data_check_manifest(Some(text))
    }

    #[test]
    fn a_file_names_its_checks() {
        let manifest = read(
            "checks:\n  - name: Orders have a total\n    table: public.orders\n    type: Null Percent\n    column: total\n    every: 60\n    alert: { when: Above, threshold: 1 }\n  - name: \" Statuses \"\n    table: public.orders\n    database: warehouse\n    type: Invalid Percent\n    column: status\n    accepted_values: [open, 2, true, null]\n    format: Email\n    references: public.customers.id\n    query: \"  select 1  \"\n    sample_percent: '12.5'\n    enabled: false\n    description: Kept\n",
        );
        assert_eq!(manifest.errors, Vec::<String>::new());
        assert_eq!(manifest.checks.len(), 2);
        let first = &manifest.checks[0];
        assert_eq!(first.name, "Orders have a total");
        assert_eq!(first.check_type, "Null Percent");
        assert_eq!(first.column_name.as_deref(), Some("total"));
        assert_eq!(first.interval_in_minutes, 60.0);
        assert_eq!(first.alert_condition.as_deref(), Some("Above"));
        assert_eq!(first.alert_threshold, Some(1.0));
        assert!(first.is_enabled);
        assert_eq!(first.sample_percent, None);
        let second = &manifest.checks[1];
        assert_eq!(second.name, "Statuses");
        assert_eq!(second.database.as_deref(), Some("warehouse"));
        assert_eq!(
            second.accepted_values,
            Some(vec![
                "open".to_string(),
                "2".to_string(),
                "true".to_string(),
                "null".to_string()
            ])
        );
        assert_eq!(
            second.reference_table_key.as_deref(),
            Some("public.customers")
        );
        assert_eq!(second.reference_column_name.as_deref(), Some("id"));
        assert_eq!(second.custom_sql.as_deref(), Some("select 1"));
        assert_eq!(second.sample_percent, Some(12.5));
        assert_eq!(second.interval_in_minutes, 60.0);
        assert!(!second.is_enabled);
        assert_eq!(second.alert_condition, None);
    }

    #[test]
    fn a_file_that_is_not_one_says_so() {
        assert_eq!(
            read_data_check_manifest(None).errors,
            vec!["The file is empty."]
        );
        assert_eq!(read(" \n ").errors, vec!["The file is empty."]);
        assert_eq!(
            read(&"#".repeat(MAX_MANIFEST_LENGTH + 1)).errors,
            vec!["The file is too long."]
        );
        assert_eq!(
            read("checks: [1, 2]\nchecks: []\n").errors,
            vec!["The file is not YAML: duplicated mapping key (2:1)"]
        );
        assert!(read("a: !!binary x").errors[0].starts_with("The file is not YAML: unknown tag"));
        assert_eq!(
            read("other: 1").errors,
            vec!["The file needs a list named \"checks\"."]
        );
        assert_eq!(
            read("- checks").errors,
            vec!["The file needs a list named \"checks\"."]
        );
        let many = format!("checks:\n{}", "  - x\n".repeat(MAX_CHECKS_PER_MANIFEST + 1));
        assert_eq!(read(&many).errors, vec!["A file holds at most 500 checks."]);
    }

    #[test]
    fn each_mistake_in_a_check_is_named() {
        let manifest = read(
            "checks:\n  - 5\n  - {colour: red, 2: x}\n  - name: A\n    table: t\n    type: Row Count\n    format: Fancy\n    accepted_values: open\n    references: customers\n    alert: Above\n  - name: B\n    table: t\n    type: Row Count\n    alert: { when: Sideways }\n  - name: C\n    table: t\n    type: Row Count\n  - name: C\n    table: t\n    type: Row Count\n",
        );
        let types = "Null Percent, Duplicate Percent, Distinct Count, Minimum, Maximum, Average, Sum, Invalid Percent, Format Mismatch Percent, Orphan Count, Row Count, Custom SQL, Failing Rows";
        assert_eq!(
            manifest.errors,
            vec![
                "Check 1 is not a check.".to_string(),
                "Check 2: there is no key named \"2\".".to_string(),
                "Check 2: there is no key named \"colour\".".to_string(),
                "Check 2 needs a name.".to_string(),
                "Check 2 needs a table, such as public.orders.".to_string(),
                format!("Check 2: \"type\" is one of {types}."),
                "A: \"format\" is one of Email, UUID, Country Code, URL, IP Address, ISO Date, Phone Number, Custom.".to_string(),
                "A: \"accepted_values\" is a list.".to_string(),
                "A: \"references\" is a table and a column, such as public.customers.id.".to_string(),
                "A: \"alert\" says when, as one of Unusually High, Unusually Low, Above, Below.".to_string(),
                "B: \"alert\" says when, as one of Unusually High, Unusually Low, Above, Below.".to_string(),
                "\"C\" is on t twice.".to_string(),
            ]
        );
        assert_eq!(manifest.checks.len(), 1);
        let dbt = read("checks:\n  - name: A\n    table: t\n    type: dbt Test\n");
        assert_eq!(dbt.errors, vec![format!("A: \"type\" is one of {types}.")]);
    }

    #[test]
    fn values_read_as_js_yaml_reads_them() {
        let value = |text: &str| -> Option<ManifestValue> {
            load_json_schema_yaml(&format!("v: {text}"))
                .ok()
                .flatten()
                .and_then(|root| root.get("v").cloned())
        };
        assert_eq!(value("~"), Some(ManifestValue::Null));
        assert_eq!(value("NULL"), Some(ManifestValue::Null));
        assert_eq!(value("False"), Some(ManifestValue::Bool(false)));
        assert_eq!(value("0x1F"), Some(ManifestValue::Number(31.0)));
        assert_eq!(value("0o17"), Some(ManifestValue::Number(15.0)));
        assert_eq!(value("0b101"), Some(ManifestValue::Number(5.0)));
        assert_eq!(value("1_440"), Some(ManifestValue::Number(1440.0)));
        assert_eq!(value("-012"), Some(ManifestValue::Number(-12.0)));
        assert_eq!(value("1.5e1"), Some(ManifestValue::Number(15.0)));
        assert_eq!(
            value("-.inf"),
            Some(ManifestValue::Number(f64::NEG_INFINITY))
        );
        assert!(matches!(value(".nan"), Some(ManifestValue::Number(n)) if n.is_nan()));
        assert_eq!(value("1."), Some(ManifestValue::Number(1.0)));
        assert_eq!(value("1.e2"), Some(ManifestValue::Number(100.0)));
        assert!(load_json_schema_yaml("v: !!float 0x10").is_err());
        assert_eq!(value(".5"), Some(ManifestValue::Number(0.5)));
        assert_eq!(value("'60'"), Some(ManifestValue::Text("60".to_string())));
        assert_eq!(
            value("!!str 60"),
            Some(ManifestValue::Text("60".to_string()))
        );
        assert_eq!(value("!!int '60'"), Some(ManifestValue::Number(60.0)));
        assert_eq!(value("!!float 1"), Some(ManifestValue::Number(1.0)));
        assert_eq!(value("!!bool 'TRUE'"), Some(ManifestValue::Bool(true)));
        // js-yaml's null takes no quoted text, not even an empty one.
        assert!(load_json_schema_yaml("v: !!null ''").is_err());
        assert_eq!(value("!!null"), Some(ManifestValue::Null));
        assert_eq!(value("! 5"), Some(ManifestValue::Text("5".to_string())));
        assert_eq!(value("1_"), Some(ManifestValue::Text("1_".to_string())));
        assert_eq!(value("0x"), Some(ManifestValue::Text("0x".to_string())));
        assert_eq!(value("_1"), Some(ManifestValue::Text("_1".to_string())));
        assert_eq!(value("0_"), Some(ManifestValue::Text("0_".to_string())));
        assert_eq!(value("!!seq"), Some(ManifestValue::List(Vec::new())));
        assert_eq!(value("!!map"), Some(ManifestValue::Map(Vec::new())));
        assert!(load_json_schema_yaml("v: !!int x").is_err());
        assert!(load_json_schema_yaml("v: !!seq x").is_err());
        assert!(load_json_schema_yaml("v: !!map [1]").is_err());
        assert!(load_json_schema_yaml("v: *nowhere").is_err());
        assert!(load_json_schema_yaml("[a]: 1").is_err());
        assert!(load_json_schema_yaml("? [a]\n: 1").is_err());
        assert!(load_json_schema_yaml("a: 1\n---\nb: 2").is_err());
        assert!(load_json_schema_yaml("a\0").is_err());
        assert_eq!(load_json_schema_yaml("# nothing"), Ok(None));
        assert_eq!(
            load_json_schema_yaml("a: &x [1]\nb: *x\n1: c\nTrue: d"),
            Ok(Some(ManifestValue::Map(vec![
                ("1".to_string(), ManifestValue::Text("c".to_string())),
                (
                    "a".to_string(),
                    ManifestValue::List(vec![ManifestValue::Number(1.0)])
                ),
                (
                    "b".to_string(),
                    ManifestValue::List(vec![ManifestValue::Number(1.0)])
                ),
                ("true".to_string(), ManifestValue::Text("d".to_string())),
            ])))
        );
        let deep = format!(
            "{}1{}",
            "[".repeat(MAX_DEPTH + 1),
            "]".repeat(MAX_DEPTH + 1)
        );
        assert!(load_json_schema_yaml(&deep).is_err());
    }

    /// `lines` lines whose values each hold the one of the line before.
    fn named(lines: usize, value: impl Fn(&str) -> String) -> String {
        let mut text = "v0: &v0 [1]\n".to_string();
        for line in 1..=lines {
            let before = format!("*v{}", line - 1);
            text.push_str(&format!("v{line}: &v{line} {}\n", value(&before)));
        }
        text
    }

    #[test]
    fn values_that_use_one_another_by_name_nest_no_deeper_than_a_file_may() -> std::io::Result<()> {
        let listed = |levels: usize| {
            move |value: &str| format!("{}{value} {}", "[".repeat(levels), "]".repeat(levels))
        };
        // One level more with each line, in the map that is the file.
        let read = |lines| load_json_schema_yaml(&named(lines, listed(1)));
        assert_eq!(
            read(MAX_DEPTH - 2).map(|read| read.map(|read| read.levels())),
            Ok(Some(MAX_DEPTH))
        );
        let refused = read(MAX_DEPTH - 1).err().unwrap_or_default();
        assert!(
            refused.starts_with("the file nests too deeply ("),
            "{refused}"
        );
        // As deep as the file has room for, on a thread with a server's stack.
        let endless = named(2_000, listed(60));
        let errors =
            ou_testkit::on_a_server_thread(move || read_data_check_manifest(Some(&endless)))?
                .errors;
        assert!(
            matches!(errors.as_slice(), [error] if error.starts_with("The file is not YAML: the file nests too deeply")),
            "{errors:?}"
        );
        Ok(())
    }

    #[test]
    fn values_copied_by_name_are_no_more_than_a_file_can_hold() {
        let long = "x".repeat(100_000);
        for file in [
            // Twice as many with every line.
            named(20, |value| format!("[{value} , {value} ]")),
            // A long text as a value and as a key, and a list of them that is copied for each
            // name it is given.
            format!("a: &a {long}\nb: [{}]", "*a,".repeat(1_000)),
            format!("a: &a {long}\nb: [{}]", "{*a : 1},".repeat(1_000)),
            format!(
                "{}[{}]{}",
                "&a [".repeat(60),
                "1,".repeat(20_000),
                "]".repeat(60)
            ),
        ] {
            let errors = read(&file).errors;
            assert!(
                matches!(errors.as_slice(), [error] if error.starts_with("The file is not YAML: its aliases copy too much (")),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn five_hundred_checks_share_a_list_by_its_name() {
        let countries: Vec<String> = (0..200).map(|n| format!("A country's name {n}")).collect();
        let mut file = format!(
            "countries: &countries [{}]\nchecks:\n",
            countries.join(", ")
        );
        for check in 0..MAX_CHECKS_PER_MANIFEST {
            file.push_str(&format!(
                "  - {{name: Check {check}, table: public.orders, type: Invalid Percent, column: country, accepted_values: *countries }}\n"
            ));
        }
        let manifest = read(&file);
        assert_eq!(manifest.errors, Vec::<String>::new());
        assert_eq!(manifest.checks.len(), MAX_CHECKS_PER_MANIFEST);
        assert!(manifest
            .checks
            .iter()
            .all(|check| check.accepted_values.as_ref() == Some(&countries)));
    }

    #[test]
    fn values_read_as_javascript_reads_them() {
        let list = ManifestValue::List(vec![
            ManifestValue::Number(1.0),
            ManifestValue::Null,
            ManifestValue::Bool(true),
        ]);
        assert_eq!(list.js_string(), "1,,true");
        assert!(list.js_number().is_nan());
        assert_eq!(ManifestValue::List(vec![]).js_number(), 0.0);
        assert_eq!(ManifestValue::Map(vec![]).js_string(), "[object Object]");
        assert!(ManifestValue::Map(vec![]).js_number().is_nan());
        assert_eq!(ManifestValue::Null.js_number(), 0.0);
        assert_eq!(ManifestValue::Bool(true).js_number(), 1.0);
        assert_eq!(ManifestValue::Text(" 7 ".to_string()).js_number(), 7.0);
        assert_eq!(manifest_key(None, "t", "n"), "|t|n");
        assert_eq!(read_number(Some(&ManifestValue::Null)), None);
        assert_eq!(array_index("01"), None);
        assert_eq!(array_index("4294967295"), None);
    }
}
