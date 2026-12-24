//! A Collector Config read as js-yaml 4's `load` with `CORE_SCHEMA` reads it (Node's
//! `HostCollectorConfigPolicy` read configs with js-yaml 4.3), on yaml-rust2's events.
//!
//! The checks see what JavaScript saw:
//!
//! - A map's keys are text. A number key is the text JavaScript writes for the number (`0x10`
//!   and `16` are the one key `16`, `1e3` is `1000`), a list key is its items joined with `,`,
//!   and a map key is `[object Object]`. Keys that are array indexes come first, in
//!   increasing order, as in any JavaScript object.
//! - An alias inside the map or list it names is that map or list.
//! - Ints and floats are js-yaml 4's: no `_` between digits, and a number too large to be
//!   finite is text.
//! - What yaml-rust2 refuses and js-yaml reads is read: a tab after a key's `:`, and a key
//!   longer than 1024 characters. What js-yaml refuses and yaml-rust2 reads is refused: a `%YAML`
//!   directive for another major version or given twice, and a block map entry with no key.

use std::collections::{HashMap, HashSet};
use std::num::FpCategory;
use std::ops::Range;
use std::rc::Rc;
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::{Marker, ScanError, Scanner, TScalarStyle, Token, TokenType};

/// A node of the config as js-yaml's core schema loads it. Maps and lists reached through
/// an alias are the same `Rc`, as js-yaml hands back the same object.
#[derive(Debug)]
pub(super) enum Node {
    Null,
    Str(String),
    /// A boolean or a number, as the text JavaScript writes for it (`String(value)`): what
    /// it reads as when it is a key.
    Other(String),
    Seq(Vec<Rc<Node>>),
    /// The entries in JavaScript's order: keys that are array indexes first, in increasing
    /// order, then the others as they were written.
    Map(Vec<(String, Rc<Node>)>),
    /// An alias inside the map or list it names. js-yaml hands back that map or list, which
    /// so holds itself; this is met only inside it, so always after it.
    Ancestor {
        anchor: usize,
        is_map: bool,
    },
    /// A map or list nested past what the walk reads, left out of the tree: the walk stops
    /// at the first node past its depth, before it would read this. `as_key` is the text it
    /// reads as when it is a key (`None` for a list holding a list, or put here by an alias).
    TooDeep {
        is_seq: bool,
        as_key: Option<String>,
    },
}

impl Node {
    /// A map, or an alias to a map being read (whose entries the checks after the walk, which
    /// refuses it, never read).
    pub(super) fn is_map(&self) -> bool {
        matches!(self, Node::Map(_) | Node::Ancestor { is_map: true, .. })
    }

    pub(super) fn is_null(&self) -> bool {
        matches!(self, Node::Null)
    }

    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            Node::Str(text) => Some(text),
            _ => None,
        }
    }

    pub(super) fn entries(&self) -> &[(String, Rc<Node>)] {
        match self {
            Node::Map(entries) => entries,
            _ => &[],
        }
    }

    /// `map[key]`: `None` when the map has no such key (JavaScript's `undefined`).
    pub(super) fn get(&self, key: &str) -> Option<&Node> {
        self.entries()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_ref())
    }
}

const CORE_TAG_PREFIX: &str = "tag:yaml.org,2002:";
/// The text JavaScript writes for an object: what a map reads as when it is a key.
const OBJECT_KEY: &str = "[object Object]";
const NESTED_LIST_KEY: &str = "nested arrays are not supported inside keys";
/// yaml-rust2's words for what it refuses and js-yaml reads.
const TAB_AFTER_COLON: &str = "':' must be followed by a valid YAML whitespace";
const VALUE_NOT_ALLOWED: &str = "mapping values are not allowed in this context";
const SIMPLE_KEY_EXPECTED: &str = "simple key expect ':'";
/// The most text a config's keys and aliases may write out, in bytes: far more than a config is
/// long. A long text used as a key again and again would otherwise take more than memory holds.
const MAX_REPEATED_TEXT: usize = 4 * 1024 * 1024;
/// How far yaml-rust2 reads a key, in characters from its start to its `:` (the YAML spec's
/// limit for an implicit key; js-yaml has none).
const IMPLICIT_KEY_LIMIT: usize = 1024;
/// Starts the text that stands in for a key longer than yaml-rust2 reads: a private-use
/// character, so not one a config holds (if it does, no key is shortened).
const STAND_IN_MARK: char = '\u{F8FF}';

/// What a tag asks a node to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    /// No tag: resolved from the scalar's text.
    Implicit,
    /// `!`: a string, unresolved.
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
    let kind = match full.strip_prefix(CORE_TAG_PREFIX) {
        Some("str") => TagKind::Str,
        Some("int") => TagKind::Int,
        Some("float") => TagKind::Float,
        Some("bool") => TagKind::Bool,
        Some("null") => TagKind::Null,
        Some("seq") => TagKind::Seq,
        Some("map") => TagKind::Map,
        _ => return Err(format!("unknown tag !<{full}>")),
    };
    Ok(kind)
}

fn is_core_null(text: &str) -> bool {
    matches!(text, "" | "~" | "null" | "Null" | "NULL")
}

fn is_core_bool(text: &str) -> bool {
    matches!(text, "true" | "True" | "TRUE" | "false" | "False" | "FALSE")
}

/// js-yaml 4's int (`resolveYamlInteger`, `parseYamlInteger`): decimal, `0b`, `0x` or `0o`
/// digits after an optional sign, as the JavaScript number they make; `None` for other text
/// and for a number too large to be finite.
fn core_int(text: &str) -> Option<f64> {
    let (negative, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (true, text.get(1..)?),
        Some(b'+') => (false, text.get(1..)?),
        _ => (false, text),
    };
    let (radix, digits) = match unsigned.as_bytes() {
        // `-0` is 0: `parseYamlInteger` answers 0 before it reads the sign.
        [b'0'] => return Some(0.0),
        [b'0', b'b', ..] => (2, unsigned.get(2..)?),
        [b'0', b'x', ..] => (16, unsigned.get(2..)?),
        [b'0', b'o', ..] => (8, unsigned.get(2..)?),
        _ => (10, unsigned),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let magnitude = if radix == 10 {
        digits.parse::<f64>().ok()?
    } else {
        power_of_two_radix(digits, radix)
    };
    let value = if negative { -magnitude } else { magnitude };
    value.is_finite().then_some(value)
}

/// `parseInt(digits, radix)` for base 2, 8 or 16 digits: the value rounded to the nearest
/// double, ties to even, as V8 rounds it however many digits there are.
fn power_of_two_radix(digits: &str, radix: u32) -> f64 {
    let bits = radix.trailing_zeros();
    // The first 64 significant bits, and whether any bit after them is set.
    let mut leading: u64 = 0;
    let mut kept = 0u32;
    let mut dropped = 0i32;
    let mut sticky = false;
    for digit in digits.chars().filter_map(|c| c.to_digit(radix)) {
        for shift in (0..bits).rev() {
            let bit = u64::from((digit >> shift) & 1);
            if kept == 0 && bit == 0 {
                continue;
            }
            if kept < 64 {
                leading = (leading << 1) | bit;
                kept += 1;
            } else {
                dropped = dropped.saturating_add(1);
                sticky |= bit == 1;
            }
        }
    }
    if sticky {
        // Below the bits a double keeps: it only breaks what would read as a tie.
        leading |= 1;
    }
    // An integer converts to the nearest double, ties to even; the scale is exact.
    (leading as f64) * 2f64.powi(dropped)
}

/// js-yaml 4's float (`resolveYamlFloat`, `constructYamlFloat`): its pattern, and a finite
/// number or `.inf` / `.nan`, as the JavaScript number it makes.
fn core_float(text: &str) -> Option<f64> {
    if !is_float_pattern(text.as_bytes()) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let (negative, unsigned) = match lower.as_bytes().first() {
        Some(b'-') => (true, lower.get(1..)?),
        Some(b'+') => (false, lower.get(1..)?),
        _ => (false, lower.as_str()),
    };
    let magnitude = match unsigned {
        ".inf" => f64::INFINITY,
        ".nan" => f64::NAN,
        digits => Some(digits.parse::<f64>().ok()?).filter(|value| value.is_finite())?,
    };
    Some(if negative { -magnitude } else { magnitude })
}

/// js-yaml 4's `YAML_FLOAT_PATTERN`:
/// `[-+]?[0-9]+(\.[0-9]*)?([eE][-+]?[0-9]+)?`, `\.[0-9]+([eE][-+]?[0-9]+)?`,
/// `[-+]?\.(inf|Inf|INF)` or `\.(nan|NaN|NAN)`.
fn is_float_pattern(text: &[u8]) -> bool {
    let unsigned = text
        .strip_prefix(b"-")
        .or_else(|| text.strip_prefix(b"+"))
        .unwrap_or(text);
    if matches!(unsigned, b".inf" | b".Inf" | b".INF")
        || matches!(text, b".nan" | b".NaN" | b".NAN")
    {
        return true;
    }
    let digit_count = |bytes: &[u8]| bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if let Some(fraction) = text.strip_prefix(b".") {
        let digits = digit_count(fraction);
        return digits > 0 && is_exponent(fraction.get(digits..).unwrap_or_default());
    }
    let digits = digit_count(unsigned);
    if digits == 0 {
        return false;
    }
    let mut rest = unsigned.get(digits..).unwrap_or_default();
    if let Some(fraction) = rest.strip_prefix(b".") {
        rest = fraction.get(digit_count(fraction)..).unwrap_or_default();
    }
    is_exponent(rest)
}

/// `([eE][-+]?[0-9]+)?` and nothing after.
fn is_exponent(rest: &[u8]) -> bool {
    let Some(power) = rest.strip_prefix(b"e").or_else(|| rest.strip_prefix(b"E")) else {
        return rest.is_empty();
    };
    let power = power
        .strip_prefix(b"-")
        .or_else(|| power.strip_prefix(b"+"))
        .unwrap_or(power);
    !power.is_empty() && power.iter().all(u8::is_ascii_digit)
}

/// `String(value)` for a JavaScript number (ECMAScript's `Number::toString`): the shortest
/// digits that read back as the number, written plainly from 1e-6 up to 1e21 and with an
/// exponent outside.
fn js_number_text(value: f64) -> String {
    match value.classify() {
        FpCategory::Nan => return "NaN".to_string(),
        FpCategory::Zero => return "0".to_string(),
        FpCategory::Infinite if value > 0.0 => return "Infinity".to_string(),
        FpCategory::Infinite => return "-Infinity".to_string(),
        FpCategory::Normal | FpCategory::Subnormal => {}
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // Rust's shortest round-trip digits, as `d.ddde±x`.
    let scientific = format!("{:e}", value.abs());
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return format!("{sign}{scientific}");
    };
    let Ok(exponent) = exponent.parse::<i64>() else {
        return format!("{sign}{scientific}");
    };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    // The number is 0.digits × 10^n, with k digits.
    let k = digits.len() as i64;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let power = n - 1;
        let power = if power < 0 {
            power.to_string()
        } else {
            format!("+{power}")
        };
        match digits.split_at(1) {
            (first, "") => format!("{first}e{power}"),
            (first, rest) => format!("{first}.{rest}e{power}"),
        }
    };
    format!("{sign}{body}")
}

/// A scalar as the core schema resolves it.
fn resolve_scalar(text: String, style: TScalarStyle, tag: TagKind) -> Result<Node, String> {
    let plain = style == TScalarStyle::Plain;
    // A node with only a tag or an anchor arrives as an empty plain scalar: it has no content,
    // which js-yaml hands its tag as `null`.
    let empty = plain && text.is_empty();
    let number = |value: Option<f64>| value.map(|value| Node::Other(js_number_text(value)));
    let unresolved =
        |text: &str| format!("cannot resolve the value {text:?} with its explicit tag");
    let node = match tag {
        TagKind::NonSpecific if empty => Node::Null,
        TagKind::Str | TagKind::NonSpecific => Node::Str(text),
        TagKind::Implicit if !plain => Node::Str(text),
        TagKind::Implicit => {
            if is_core_null(&text) {
                Node::Null
            } else if is_core_bool(&text) {
                Node::Other(text.to_lowercase())
            } else if let Some(node) = number(core_int(&text).or_else(|| core_float(&text))) {
                node
            } else {
                Node::Str(text)
            }
        }
        TagKind::Null if empty || matches!(text.as_str(), "~" | "null" | "Null" | "NULL") => {
            Node::Null
        }
        TagKind::Bool if is_core_bool(&text) => Node::Other(text.to_lowercase()),
        TagKind::Int => number(core_int(&text)).ok_or_else(|| unresolved(&text))?,
        TagKind::Float => number(core_float(&text)).ok_or_else(|| unresolved(&text))?,
        TagKind::Seq if empty => Node::Seq(Vec::new()),
        TagKind::Map if empty => Node::Map(Vec::new()),
        TagKind::Seq | TagKind::Map => {
            return Err("a scalar cannot carry a collection's tag".to_string());
        }
        TagKind::Null | TagKind::Bool => return Err(unresolved(&text)),
    };
    Ok(node)
}

/// The text a list item adds to the key a list makes: `Array.prototype.join` writes nothing
/// for `null`, and js-yaml's `storeMappingPair` makes a map `[object Object]`; `None` for a
/// list, which js-yaml refuses there.
fn item_key_text(node: &Node) -> Option<String> {
    match node {
        Node::Null => Some(String::new()),
        Node::Str(text) | Node::Other(text) => Some(text.clone()),
        Node::Map(_)
        | Node::Ancestor { is_map: true, .. }
        | Node::TooDeep { is_seq: false, .. } => Some(OBJECT_KEY.to_string()),
        Node::Seq(_)
        | Node::Ancestor { is_map: false, .. }
        | Node::TooDeep { is_seq: true, .. } => None,
    }
}

fn joined_key(texts: Option<Vec<String>>) -> Result<String, String> {
    texts
        .map(|texts| texts.join(","))
        .ok_or_else(|| NESTED_LIST_KEY.to_string())
}

/// What a node reads as when it is a map's key: `String(key)`, once js-yaml's
/// `storeMappingPair` has made a map `[object Object]`, also inside a list.
fn key_text(node: &Node, stack: &[Frame]) -> Result<String, String> {
    match node {
        Node::Null => Ok("null".to_string()),
        Node::Str(text) | Node::Other(text) => Ok(text.clone()),
        Node::Map(_)
        | Node::Ancestor { is_map: true, .. }
        | Node::TooDeep { is_seq: false, .. } => Ok(OBJECT_KEY.to_string()),
        Node::Seq(items) => joined_key(items.iter().map(|item| item_key_text(item)).collect()),
        Node::TooDeep {
            is_seq: true,
            as_key,
        } => as_key.clone().ok_or_else(|| NESTED_LIST_KEY.to_string()),
        // A list being read: js-yaml's array holds the items read so far.
        Node::Ancestor {
            anchor,
            is_map: false,
        } => match stack.iter().find(|frame| frame.anchor() == *anchor) {
            Some(Frame::Seq { items, .. }) => joined_key(items.key_texts()),
            _ => Ok(String::new()),
        },
    }
}

/// A JavaScript object's keys in order: array indexes in increasing order, then the other
/// keys in the order they were added.
fn in_javascript_order(entries: Vec<(String, Rc<Node>)>) -> Vec<(String, Rc<Node>)> {
    if !entries.iter().any(|(key, _)| array_index(key).is_some()) {
        return entries;
    }
    let (mut indexes, others): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(key, _)| array_index(key).is_some());
    indexes.sort_by_key(|(key, _)| array_index(key));
    indexes.extend(others);
    indexes
}

/// The array index a key is in JavaScript: `0` to `2^32 - 2`, written without a leading zero.
fn array_index(key: &str) -> Option<u32> {
    let canonical = !key.is_empty()
        && key.len() <= 10
        && key.bytes().all(|b| b.is_ascii_digit())
        && (key.len() == 1 || !key.starts_with('0'));
    if !canonical {
        return None;
    }
    let index = u32::try_from(key.parse::<u64>().ok()?).ok()?;
    (index < u32::MAX).then_some(index)
}

/// A list's items; past the depth the walk reads, only the text each adds to a key the list
/// may be (`None` once one is a list).
#[derive(Debug)]
enum Items {
    Kept(Vec<Rc<Node>>),
    Dropped(Option<Vec<String>>),
}

impl Items {
    fn push(&mut self, item: &Rc<Node>) {
        match self {
            Items::Kept(items) => items.push(Rc::clone(item)),
            Items::Dropped(texts) => {
                *texts = texts.take().and_then(|mut texts| {
                    texts.push(item_key_text(item)?);
                    Some(texts)
                });
            }
        }
    }

    fn key_texts(&self) -> Option<Vec<String>> {
        match self {
            Items::Kept(items) => items.iter().map(|item| item_key_text(item)).collect(),
            Items::Dropped(texts) => texts.clone(),
        }
    }
}

/// A map or list being read, with what it has so far.
#[derive(Debug)]
enum Frame {
    Seq {
        anchor: usize,
        items: Items,
    },
    Map {
        anchor: usize,
        /// `None` past the depth the walk reads: the values are read and dropped.
        entries: Option<Vec<(String, Rc<Node>)>>,
        /// Every key read, kept or not: js-yaml refuses one read twice anywhere.
        keys: HashSet<String>,
        /// The key read, waiting for its value.
        key: Option<String>,
    },
}

impl Frame {
    fn new(anchor: usize, is_seq: bool, kept: bool) -> Self {
        if is_seq {
            let items = if kept {
                Items::Kept(Vec::new())
            } else {
                Items::Dropped(Some(Vec::new()))
            };
            Frame::Seq { anchor, items }
        } else {
            Frame::Map {
                anchor,
                entries: kept.then(Vec::new),
                keys: HashSet::new(),
                key: None,
            }
        }
    }

    fn anchor(&self) -> usize {
        match self {
            Frame::Seq { anchor, .. } | Frame::Map { anchor, .. } => *anchor,
        }
    }

    fn is_kept(&self) -> bool {
        match self {
            Frame::Seq { items, .. } => matches!(items, Items::Kept(_)),
            Frame::Map { entries, .. } => entries.is_some(),
        }
    }

    fn finish(self) -> Result<Node, &'static str> {
        match self {
            Frame::Seq {
                items: Items::Kept(items),
                ..
            } => Ok(Node::Seq(items)),
            Frame::Seq {
                items: Items::Dropped(texts),
                ..
            } => Ok(Node::TooDeep {
                is_seq: true,
                as_key: texts.map(|texts| texts.join(",")),
            }),
            Frame::Map { key: Some(_), .. } => Err("a key has no value"),
            Frame::Map {
                entries: Some(entries),
                ..
            } => Ok(Node::Map(in_javascript_order(entries))),
            Frame::Map { entries: None, .. } => Ok(Node::TooDeep {
                is_seq: false,
                as_key: Some(OBJECT_KEY.to_string()),
            }),
        }
    }
}

/// js-yaml's `PATTERN_NON_PRINTABLE`, for text that has no lone surrogates.
fn is_non_printable(ch: char) -> bool {
    matches!(
        ch,
        '\u{0}'..='\u{8}'
            | '\u{b}'
            | '\u{c}'
            | '\u{e}'..='\u{1f}'
            | '\u{7f}'..='\u{84}'
            | '\u{86}'..='\u{9f}'
            | '\u{fffe}'
            | '\u{ffff}'
    )
}

/// `(line:column)` of the byte at `index`.
fn position_of(text: &str, index: usize) -> String {
    let before = text.get(..index).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    format!("({line}:{column})")
}

/// Where yaml-rust2's marks stand in a text, as bytes. Its index counts characters (and bytes
/// inside a block text), so a mark is placed by its line and column.
struct Lines<'a> {
    text: &'a str,
    /// The byte each line starts at; `\r\n`, `\n` or `\r` ends a line, as for yaml-rust2.
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = vec![0];
        for (index, byte) in bytes.iter().enumerate() {
            let ends_line = match byte {
                b'\n' => true,
                b'\r' => bytes.get(index + 1) != Some(&b'\n'),
                _ => false,
            };
            if ends_line {
                starts.push(index + 1);
            }
        }
        Self { text, starts }
    }

    /// The byte at `mark`, outside a block text.
    fn byte(&self, mark: &Marker) -> Option<usize> {
        let start = *self.starts.get(mark.line().checked_sub(1)?)?;
        let line = self.text.get(start..)?;
        line.char_indices()
            .map(|(offset, _)| start + offset)
            .chain(std::iter::once(self.text.len()))
            .nth(mark.col())
    }
}

/// The text yaml-rust2 reads for a config: the config, unless yaml-rust2 refused something
/// js-yaml reads, which is then written as yaml-rust2 reads it.
struct Source {
    text: String,
    /// The tabs right after a `:` made spaces, as byte ranges.
    tabs: Vec<Range<usize>>,
    /// Whether the tabs that were inside a text, not after a key, have been put back.
    tabs_checked: bool,
    /// Keys longer than yaml-rust2 reads, each replaced by a short stand-in: the stand-in,
    /// and the key's text and style.
    long_keys: HashMap<String, (String, TScalarStyle)>,
    /// Where a stand-in shortened a line (line, column, characters fewer), to give positions
    /// in the config as written.
    shortened: Vec<(usize, usize, usize)>,
    holds_stand_in_mark: bool,
}

impl Source {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            tabs: Vec::new(),
            tabs_checked: false,
            long_keys: HashMap::new(),
            shortened: Vec::new(),
            holds_stand_in_mark: text.contains(STAND_IN_MARK),
        }
    }

    /// `(line:column)` of `mark` in the config as written.
    fn at(&self, mark: &Marker) -> String {
        let fewer: usize = self
            .shortened
            .iter()
            .filter(|(line, column, _)| *line == mark.line() && *column < mark.col())
            .map(|(_, _, fewer)| fewer)
            .sum();
        format!("({}:{})", mark.line(), mark.col() + 1 + fewer)
    }

    /// Writes what yaml-rust2 refused as yaml-rust2 reads it, where js-yaml reads it; whether
    /// it did (and the config is to be read again).
    fn rewrite_after(&mut self, error: &ScanError) -> bool {
        match error.info() {
            TAB_AFTER_COLON if self.tabs.is_empty() => self.replace_tabs_after_colons(),
            VALUE_NOT_ALLOWED | SIMPLE_KEY_EXPECTED => self.shorten_long_key(error.marker()),
            _ => false,
        }
    }

    /// yaml-rust2 refuses a tab right after a key's `:` when a letter, a digit, `_` or `-`
    /// follows; js-yaml reads it as the space before the value (`a:\tb` is `{a: b}`). Every
    /// such tab becomes a space; the ones inside a text are put back once the config has been
    /// read ([`Self::restore_tabs_inside_texts`]).
    fn replace_tabs_after_colons(&mut self) -> bool {
        let mut runs = Vec::new();
        let mut from = 0;
        while let Some(found) = self.text.get(from..).and_then(|rest| rest.find(":\t")) {
            let start = from + found + 1;
            let rest = self.text.as_bytes().get(start..).unwrap_or_default();
            let end = start + rest.iter().take_while(|b| **b == b'\t').count();
            let next = self.text.as_bytes().get(end);
            if next.is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
                runs.push(start..end);
            }
            from = end;
        }
        for run in &runs {
            self.text.replace_range(run.clone(), &" ".repeat(run.len()));
        }
        self.tabs = runs;
        !self.tabs.is_empty()
    }

    /// Puts back the tabs [`Self::replace_tabs_after_colons`] made spaces where the `:`
    /// before them did not end a key (inside a quoted or block text, or a comment), so those
    /// texts keep them; whether it put any back (and the config is to be read again).
    fn restore_tabs_inside_texts(&mut self) -> bool {
        if self.tabs.is_empty() || self.tabs_checked {
            return false;
        }
        self.tabs_checked = true;
        let lines = Lines::new(&self.text);
        let key_ends: HashSet<usize> = Scanner::new(self.text.chars())
            .filter(|Token(_, kind)| *kind == TokenType::Value)
            .filter_map(|Token(mark, _)| lines.byte(&mark))
            .collect();
        let inside: Vec<Range<usize>> = self
            .tabs
            .iter()
            .filter(|run| !key_ends.contains(&run.start.saturating_sub(1)))
            .cloned()
            .collect();
        for run in &inside {
            self.text
                .replace_range(run.clone(), &"\t".repeat(run.len()));
        }
        !inside.is_empty()
    }

    /// yaml-rust2 reads a key only up to 1024 characters from its start to its `:`, as the
    /// YAML spec allows; js-yaml reads any. A longer one ending at the `:` where yaml-rust2 stopped
    /// is replaced by a short stand-in, and read back as the key it was.
    fn shorten_long_key(&mut self, mark: &Marker) -> bool {
        let lines = Lines::new(&self.text);
        let Some(stopped) = lines.byte(mark) else {
            return false;
        };
        let Some(after) = self.text.get(stopped..) else {
            return false;
        };
        let colon = stopped + (after.len() - after.trim_start_matches([' ', '\t']).len());
        if self.holds_stand_in_mark || self.text.as_bytes().get(colon) != Some(&b':') {
            return false;
        }
        let (Some(before), Some(&line_start)) = (
            self.text.get(..colon),
            lines.starts.get(mark.line().saturating_sub(1)),
        ) else {
            return false;
        };
        let end = before.trim_end_matches([' ', '\t']).len();
        // The key starts on the line of its `:`, after any indicators (`-`, `?`, `---`).
        let mut start = line_start;
        for Token(token_mark, kind) in Scanner::new(self.text.chars()) {
            if token_mark.line() < mark.line() {
                continue;
            }
            let Some(at) = lines.byte(&token_mark).filter(|at| *at < end) else {
                break;
            };
            // Where each mark stands: before `?`, `:` and `---`, after `- `.
            let width = match kind {
                TokenType::StreamStart(_)
                | TokenType::BlockMappingStart
                | TokenType::BlockSequenceStart
                | TokenType::BlockEnd
                | TokenType::BlockEntry => 0,
                TokenType::Key | TokenType::Value => 1,
                TokenType::DocumentStart => 3,
                // The key's own tokens, given once yaml-rust2 no longer read it as a key.
                TokenType::Anchor(_) | TokenType::Tag(..) | TokenType::Scalar(..) => break,
                _ => return false,
            };
            start = at + width;
        }
        let Some(node) = self.text.get(start..end) else {
            return false;
        };
        let start = end - node.trim_start_matches([' ', '\t']).len();
        let key_length = self
            .text
            .get(start..colon)
            .map_or(0, |key| key.chars().count());
        if key_length <= IMPLICIT_KEY_LIMIT {
            return false;
        }
        // The key alone: its anchor and tag, which stay, and its text, which goes.
        let Some(node) = self.text.get(start..end) else {
            return false;
        };
        let mut scanner = Scanner::new(node.chars());
        let tokens: Vec<Token> = scanner.by_ref().collect();
        if scanner.get_error().is_some() {
            return false;
        }
        let [Token(_, TokenType::StreamStart(_)), properties @ .., Token(scalar, TokenType::Scalar(style, value)), Token(_, TokenType::StreamEnd)] =
            tokens.as_slice()
        else {
            return false;
        };
        let is_property =
            |Token(_, kind): &Token| matches!(kind, TokenType::Anchor(_) | TokenType::Tag(..));
        if !properties.iter().all(is_property) {
            return false;
        }
        let Some(text_start) = node
            .char_indices()
            .nth(scalar.col())
            .map(|(offset, _)| start + offset)
        else {
            return false;
        };
        let (Some(line), Some(written)) = (
            self.text.get(line_start..text_start),
            self.text.get(text_start..end),
        ) else {
            return false;
        };
        let stand_in = format!("{STAND_IN_MARK}{}", self.long_keys.len());
        let fewer = written
            .chars()
            .count()
            .saturating_sub(stand_in.chars().count());
        if key_length.saturating_sub(fewer) > IMPLICIT_KEY_LIMIT {
            return false;
        }
        let shorter_by = written.len().saturating_sub(stand_in.len());
        let column = line.chars().count();
        self.shortened.push((mark.line(), column, fewer));
        self.text.replace_range(text_start..end, &stand_in);
        for run in &mut self.tabs {
            if run.start > text_start {
                *run = run.start - shorter_by..run.end - shorter_by;
            }
        }
        self.long_keys.insert(stand_in, (value.clone(), *style));
        true
    }
}

/// What reading the events gave: the document, and where (line, column) each key
/// yaml-rust2 read as empty stands: a `:` with no key before it, or after a `?` with none.
struct Read {
    root: Option<Rc<Node>>,
    empty_keys: HashSet<(usize, usize)>,
}

enum ReadError {
    /// yaml-rust2 refused the text.
    Scan(ScanError),
    /// js-yaml refuses what yaml-rust2 read.
    Refused(String),
}

fn read_events(source: &Source, max_depth: usize) -> Result<Read, ReadError> {
    let mut parser = Parser::new_from_str(&source.text);
    let mut stack: Vec<Frame> = Vec::new();
    // How many maps and lists deep what each open one holds goes, and what each anchor names.
    let mut nested: Vec<usize> = Vec::new();
    let mut anchors: HashMap<usize, (Rc<Node>, usize)> = HashMap::new();
    let mut repeated_text = 0usize;
    let mut root: Option<Rc<Node>> = None;
    let mut documents = 0usize;
    let mut empty_keys = HashSet::new();

    loop {
        let (event, mark) = parser.next_token().map_err(ReadError::Scan)?;
        let refused = |reason: &str| ReadError::Refused(format!("{reason} {}", source.at(&mark)));
        let is_sequence_start = matches!(event, Event::SequenceStart(..));
        let (finished, anchor, levels): (Rc<Node>, usize, usize) = match event {
            Event::StreamStart | Event::Nothing | Event::DocumentEnd => continue,
            Event::StreamEnd => break,
            Event::DocumentStart => {
                documents += 1;
                if documents > 1 {
                    return Err(refused(
                        "expected a single document in the stream, but found more",
                    ));
                }
                continue;
            }
            Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) => {
                let is_seq = is_sequence_start;
                let kind = tag_kind(tag.as_ref()).map_err(|e| refused(&e))?;
                let fits = match kind {
                    TagKind::Implicit | TagKind::NonSpecific => true,
                    TagKind::Seq => is_seq,
                    TagKind::Map => !is_seq,
                    _ => false,
                };
                if !fits {
                    return Err(refused("unacceptable node kind for its tag"));
                }
                // The root is depth 0: a collection at max_depth + 1 is never walked into.
                let kept = stack.len() <= max_depth && stack.last().is_none_or(Frame::is_kept);
                if anchor != 0 {
                    // An alias inside it is the map or list itself.
                    let is_map = !is_seq;
                    anchors.insert(anchor, (Rc::new(Node::Ancestor { anchor, is_map }), 0));
                }
                stack.push(Frame::new(anchor, is_seq, kept));
                nested.push(0);
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let Some(frame) = stack.pop() else {
                    return Err(refused("unexpected end of a collection"));
                };
                let (anchor, is_kept) = (frame.anchor(), frame.is_kept());
                let levels = nested
                    .pop()
                    .filter(|_| is_kept)
                    .map_or(0, |levels| levels + 1);
                (Rc::new(frame.finish().map_err(refused)?), anchor, levels)
            }
            Event::Scalar(text, style, anchor, tag) => {
                let (text, style) = match source.long_keys.get(&text) {
                    Some((key, key_style)) if style == TScalarStyle::Plain => {
                        (key.clone(), *key_style)
                    }
                    _ => (text, style),
                };
                let is_key = matches!(stack.last(), Some(Frame::Map { key: None, .. }));
                if is_key
                    && text.is_empty()
                    && style == TScalarStyle::Plain
                    && anchor == 0
                    && tag.is_none()
                {
                    empty_keys.insert((mark.line(), mark.col()));
                }
                let kind = tag_kind(tag.as_ref()).map_err(|e| refused(&e))?;
                let node = resolve_scalar(text, style, kind).map_err(|e| refused(&e))?;
                (Rc::new(node), anchor, 0)
            }
            Event::Alias(anchor) => {
                let Some((node, levels)) = anchors.get(&anchor).cloned() else {
                    return Err(refused("unidentified alias"));
                };
                if let Node::Str(text) | Node::Other(text) = node.as_ref() {
                    repeated_text += text.len();
                }
                // It brings its own levels: values that each hold the one before them nest as
                // deep as the config has lines.
                if stack.len() + levels > max_depth + 1 {
                    let is_map = node.is_map();
                    let as_key = is_map.then(|| OBJECT_KEY.to_string());
                    let is_seq = !is_map;
                    (Rc::new(Node::TooDeep { is_seq, as_key }), 0, 0)
                } else {
                    (node, 0, levels)
                }
            }
        };
        if repeated_text > MAX_REPEATED_TEXT {
            return Err(refused("its keys and aliases repeat too much text"));
        }

        if anchor != 0 {
            anchors.insert(anchor, (Rc::clone(&finished), levels));
        }
        if let Some(deepest) = nested.last_mut() {
            *deepest = levels.max(*deepest);
        }

        let Some(mut parent) = stack.pop() else {
            root = Some(finished);
            continue;
        };
        match &mut parent {
            Frame::Seq { items, .. } => items.push(&finished),
            Frame::Map {
                entries, keys, key, ..
            } => match key.take() {
                Some(name) => {
                    if let Some(entries) = entries {
                        entries.push((name, finished));
                    }
                }
                None => {
                    // The parent is out of the stack: an alias to it, a map, needs no lookup.
                    let text = key_text(&finished, &stack).map_err(|e| refused(&e))?;
                    repeated_text += text.len();
                    if !keys.insert(text.clone()) {
                        return Err(refused("duplicated mapping key"));
                    }
                    *key = Some(text);
                }
            },
        }
        stack.push(parent);
    }

    Ok(Read { root, empty_keys })
}

/// What js-yaml refuses and yaml-rust2 reads: a `%YAML` directive for another major version,
/// or a second one; and a block map entry with no key (`: value` with no `?` before it),
/// which yaml-rust2 reads as an empty key.
fn check_tokens(source: &Source, empty_keys: &HashSet<(usize, usize)>) -> Result<(), String> {
    let text = &source.text;
    let has_directive = text.starts_with("%YAML") || text.contains("\n%YAML");
    if !has_directive && empty_keys.is_empty() {
        return Ok(());
    }
    let mut flow_level = 0usize;
    let mut versions = 0usize;
    let mut previous: Option<TokenType> = None;
    for Token(mark, kind) in Scanner::new(text.chars()) {
        match &kind {
            TokenType::VersionDirective(major, _) => {
                versions += 1;
                if versions > 1 {
                    return Err(format!(
                        "duplication of %YAML directive {}",
                        source.at(&mark)
                    ));
                }
                if *major != 1 {
                    return Err(format!(
                        "unacceptable YAML version of the document {}",
                        source.at(&mark)
                    ));
                }
            }
            TokenType::FlowSequenceStart | TokenType::FlowMappingStart => flow_level += 1,
            TokenType::FlowSequenceEnd | TokenType::FlowMappingEnd => {
                flow_level = flow_level.saturating_sub(1);
            }
            // A `:` that starts an entry of a block map: a key only `?` may leave out.
            TokenType::Value
                if flow_level == 0
                    && previous != Some(TokenType::Key)
                    && empty_keys.contains(&(mark.line(), mark.col())) =>
            {
                return Err(format!(
                    "incomplete explicit mapping pair; a key node is missed; or followed by a non-tabulated empty line {}",
                    source.at(&mark)
                ));
            }
            _ => {}
        }
        previous = Some(kind);
    }
    Ok(())
}

/// The single document of `text` as js-yaml's `load` with `CORE_SCHEMA` reads it, or `None`
/// for an empty stream; the reason it is not valid YAML otherwise. Maps and lists nested
/// past `max_depth` are left out of the tree ([`Node::TooDeep`]).
pub(super) fn load_core_yaml(text: &str, max_depth: usize) -> Result<Option<Rc<Node>>, String> {
    // js-yaml drops a leading byte order mark, refuses a null byte anywhere, and refuses the
    // characters YAML does not print (js-yaml in a scalar's text; here anywhere).
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(index) = text.find('\0') {
        return Err(format!(
            "null byte is not allowed in input {}",
            position_of(text, index)
        ));
    }
    if let Some(index) = text.find(is_non_printable) {
        return Err(format!(
            "the stream contains non-printable characters {}",
            position_of(text, index)
        ));
    }
    let mut source = Source::new(text);
    let read = loop {
        match read_events(&source, max_depth) {
            Ok(read) => {
                if source.restore_tabs_inside_texts() {
                    continue;
                }
                break read;
            }
            Err(ReadError::Scan(error)) => {
                if !source.rewrite_after(&error) {
                    return Err(format!("{} {}", error.info(), source.at(error.marker())));
                }
            }
            Err(ReadError::Refused(reason)) => return Err(reason),
        }
    };
    check_tokens(&source, &read.empty_keys)?;
    Ok(read.root)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), String>;

    fn load(text: &str) -> Result<Rc<Node>, String> {
        load_core_yaml(text, 32)?.ok_or_else(|| "empty".to_string())
    }

    fn keys(node: &Node) -> Vec<&str> {
        node.entries().iter().map(|(key, _)| key.as_str()).collect()
    }

    fn value<'a>(node: &'a Node, key: &str) -> Option<&'a str> {
        node.get(key).and_then(Node::as_str)
    }

    /// `tests/fixtures/js_yaml_core_schema_reads.json`: YAML texts and what js-yaml 4.3.2
    /// (packages/Common's, the version Node's policy ran) made of each with
    /// `load(text, { schema: CORE_SCHEMA })`, or that it refused it. A value is written as
    /// `str:<text>`, `other:<String(value)>` (numbers and booleans), `null`, a list, a map as
    /// `[key, value]` pairs in `Object.keys` order, or `cycle` for a map or list met again
    /// inside itself. The texts are the number, list and map keys, key orders, aliases,
    /// directives, empty keys, tabs after `:` and long keys this reader handles.
    #[test]
    fn every_text_is_read_as_js_yaml_reads_it() -> TestResult {
        #[derive(serde::Deserialize)]
        struct Case {
            text: String,
            read: Option<serde_json::Value>,
        }
        fn shown(node: &Node) -> serde_json::Value {
            use serde_json::{json, Value};
            match node {
                Node::Null => json!("null"),
                Node::Str(text) => json!(format!("str:{text}")),
                Node::Other(text) => json!(format!("other:{text}")),
                Node::Seq(items) => Value::Array(items.iter().map(|item| shown(item)).collect()),
                Node::Map(entries) => Value::Array(
                    entries
                        .iter()
                        .map(|(key, value)| json!([key, shown(value)]))
                        .collect(),
                ),
                Node::Ancestor { .. } => json!("cycle"),
                Node::TooDeep { .. } => json!("too deep"),
            }
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../tests/fixtures/js_yaml_core_schema_reads.json"
        ))
        .map_err(|error| error.to_string())?;
        assert!(cases.len() > 400, "{} cases", cases.len());
        let mut differences = Vec::new();
        for case in &cases {
            let read = load_core_yaml(&case.text, 32).map(|document| {
                document.map_or(serde_json::json!("null"), |document| shown(&document))
            });
            let same = match (&case.read, &read) {
                (Some(expected), Ok(found)) => expected == found,
                (None, Err(_)) => true,
                _ => false,
            };
            if !same {
                let text: String = case.text.chars().take(120).collect();
                differences.push(format!(
                    "{text:?}\n  js-yaml: {:?}\n  here: {read:?}",
                    case.read
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "{} of {} texts read differently:\n{}",
            differences.len(),
            cases.len(),
            differences.join("\n")
        );
        Ok(())
    }

    #[test]
    fn ints_and_floats_are_js_yaml_4s() {
        for (text, number) in [
            ("0", 0.0),
            ("-0", 0.0),
            ("-12", -12.0),
            ("+12", 12.0),
            ("012", 12.0),
            ("0x1F", 31.0),
            ("-0x10", -16.0),
            ("0o17", 15.0),
            ("0b101", 5.0),
            ("9007199254740993", 9_007_199_254_740_992.0),
        ] {
            assert_eq!(core_int(text), Some(number), "{text}");
        }
        // js-yaml 4.3 reads no `_` in a number; a number too large to be finite is text.
        let too_large = format!("1{}", "0".repeat(400));
        for text in [
            "1_000", "0x_1F", "_1", "1_", "0x", "0b", "0b2", "0B1", "abc", "", "+", "1.0",
        ] {
            assert_eq!(core_int(text), None, "{text}");
        }
        assert_eq!(core_int(&too_large), None);
        assert_eq!(core_float(&too_large), None);
        for (text, number) in [
            ("1.5", 1.5),
            ("-1.5e3", -1500.0),
            (".5", 0.5),
            ("3.", 3.0),
            ("1E3", 1000.0),
            ("1", 1.0),
            (".inf", f64::INFINITY),
            ("-.Inf", f64::NEG_INFINITY),
        ] {
            assert_eq!(core_float(text), Some(number), "{text}");
        }
        assert!(core_float(".NaN").is_some_and(f64::is_nan));
        for text in [
            "1.5.2", "e5", ".", "1e", "30s", "1_000.5", "+.nan", "-.5", "0x10", "1e400",
        ] {
            assert_eq!(core_float(text), None, "{text}");
        }
        // Hex past 64 bits rounds to the nearest double, ties to even, as V8's parseInt does.
        assert_eq!(core_int("0x20000000000001"), Some(9_007_199_254_740_992.0));
        assert_eq!(core_int("0x20000000000003"), Some(9_007_199_254_740_996.0));
        // 2^117 + 2^64 is a tie, kept even; one more bit past the double's breaks it.
        let tie = format!("0x2{}1{}", "0".repeat(12), "0".repeat(16));
        assert_eq!(core_int(&tie), Some(2f64.powi(117)));
        let past_tie = format!("0x2{}1{}1", "0".repeat(12), "0".repeat(15));
        assert_eq!(core_int(&past_tie), Some(2f64.powi(117) + 2f64.powi(65)));
        assert_eq!(core_int(&format!("0x1{}", "0".repeat(256))), None);
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        for (number, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (16.0, "16"),
            (-12.0, "-12"),
            (1.5, "1.5"),
            (0.1, "0.1"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (2e21, "2e+21"),
            (1.234_567_890_123_456_8e29, "1.2345678901234568e+29"),
            (0.000_001, "0.000001"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (123.456, "123.456"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (f64::NAN, "NaN"),
        ] {
            assert_eq!(js_number_text(number), text, "{number:e}");
        }
    }

    #[test]
    fn keys_are_the_text_javascript_makes_of_them() -> TestResult {
        let document = load("0x10: a\n1e3: b\ntrue: c\n~: d\n.inf: e\n")?;
        assert_eq!(keys(&document), ["16", "1000", "true", "null", "Infinity"]);
        assert_eq!(
            load("0x10: a\n16: b\n").err().as_deref(),
            Some("duplicated mapping key (2:1)")
        );
        // Array indexes first, in order; then the rest as written.
        let document = load("b: 1\n\"2\": 2\na: 3\n1: 4\n4294967295: 5\n\"01\": 6\n")?;
        assert_eq!(keys(&document), ["1", "2", "b", "a", "4294967295", "01"]);
        // A list is its items joined, a map is [object Object]: as a key and inside one.
        let document = load("? [a, 1.0, ~, {b: c}]\n: v\n{x: y}: w\n")?;
        assert_eq!(keys(&document), ["a,1,,[object Object]", "[object Object]"]);
        let document = load("list: [{b: c}: d]\n")?;
        let list = document.get("list").ok_or("no list")?;
        let Node::Seq(items) = list else {
            return Err(format!("{list:?}"));
        };
        assert_eq!(items.first().map(|item| keys(item)), Some(vec![OBJECT_KEY]));
        assert!(load("? [a, [b]]\n: v\n").is_err_and(|error| error.starts_with(NESTED_LIST_KEY)));
        assert!(load("? {a: 1}\n: x\n? {b: 2}\n: y\n")
            .is_err_and(|error| error.starts_with("duplicated mapping key")));
        // An alias to a number or a boolean is its text too.
        let document = load("a: &n 0x10\n*n : b\n")?;
        assert_eq!(keys(&document), ["16", "a"]);
        Ok(())
    }

    #[test]
    fn an_alias_inside_its_own_anchor_is_that_map_or_list() -> TestResult {
        let document = load("a: &x [b, *x]\nc: &y {d: *y}\n")?;
        let a = document.get("a").ok_or("no a")?;
        let Node::Seq(items) = a else {
            return Err(format!("{a:?}"));
        };
        assert!(matches!(
            items.get(1).map(Rc::as_ref),
            Some(Node::Ancestor { is_map: false, .. })
        ));
        let c = document.get("c").ok_or("no c")?;
        assert!(matches!(
            c.get("d"),
            Some(Node::Ancestor { is_map: true, .. })
        ));
        // As a key, a list being read is the items it has so far.
        let document = load("&x [a, {*x : v}]\n")?;
        let Node::Seq(items) = document.as_ref() else {
            return Err(format!("{document:?}"));
        };
        assert_eq!(items.get(1).map(|item| keys(item)), Some(vec!["a"]));
        Ok(())
    }

    /// `lines` lines whose values each hold the one of the line before, `levels` lists deeper.
    fn named(lines: usize, levels: usize) -> String {
        let mut text = "v0: &v0 [1]\n".to_string();
        for line in 1..=lines {
            let (open, close) = ("[".repeat(levels), "]".repeat(levels));
            text.push_str(&format!("v{line}: &v{line} {open}*v{} {close}\n", line - 1));
        }
        text
    }

    #[test]
    fn values_that_use_one_another_by_name_are_kept_no_deeper_than_the_walk_reads(
    ) -> std::io::Result<()> {
        fn levels(node: &Node) -> usize {
            match node {
                Node::Seq(items) => 1 + items.iter().map(|item| levels(item)).max().unwrap_or(0),
                Node::Map(entries) => 1 + entries.iter().map(|(_, v)| levels(v)).max().unwrap_or(0),
                _ => 0,
            }
        }
        // The map that is the config is one, and each line makes one more.
        for (lines, kept) in [(20, 22), (31, 33), (32, 33), (1_000, 33)] {
            let read = load(&named(lines, 1)).map(|document| levels(&document));
            assert_eq!(read, Ok(kept), "{lines} lines");
        }
        // As deep as a config has room for, read and freed on a thread with a server's stack.
        let endless = named(1_500, 31);
        assert!(endless.len() < crate::host_collector::HOST_COLLECTOR_CONFIG_MAX_BYTES);
        let is_map = move || load(&endless).map(|document| document.is_map());
        assert_eq!(ou_testkit::on_a_server_thread(is_map)?, Ok(true));
        Ok(())
    }

    #[test]
    fn a_long_text_is_a_key_no_more_often_than_memory_holds() {
        let long = "x".repeat(50_000);
        for uses in [
            // A key of its own in each map, one key made of many, and past the depth read.
            "{*a : 1},".repeat(1_000),
            format!("{{? [{}] : 1}}", "*a,".repeat(1_000)),
            format!(
                "{}{}{}",
                "[".repeat(40),
                "*a,".repeat(1_000),
                "]".repeat(40)
            ),
            format!("&l [*a], {}", "{*l : 1},".repeat(1_000)),
        ] {
            let refused = load(&format!("a: &a {long}\nb: [{uses}]\n")).err();
            assert!(
                refused
                    .as_ref()
                    .is_some_and(|reason| reason
                        .starts_with("its keys and aliases repeat too much text (2:")),
                "{refused:?}"
            );
        }
        // A setting that many components share is no such text.
        let shared = format!(
            "a: &a {}\nb: [{}]\n",
            "x".repeat(300),
            "{*a : *a },".repeat(1_000)
        );
        assert!(load(&shared).is_ok_and(|document| document.is_map()));
    }

    #[test]
    fn past_the_depth_read_keys_are_still_checked_as_js_yaml_checks_them() {
        let deep = |inner: &str| format!("{}{inner}{}", "[".repeat(40), "]".repeat(40));
        assert!(load_core_yaml(&deep("{a: 1, a: 2}"), 32)
            .is_err_and(|error| error.starts_with("duplicated mapping key")));
        assert!(load_core_yaml(&deep("{[a, [b]]: 1}"), 32)
            .is_err_and(|error| error.starts_with(NESTED_LIST_KEY)));
        assert!(load_core_yaml(&deep("{[a, b]: 1, \"a,b\": 2}"), 32)
            .is_err_and(|error| error.starts_with("duplicated mapping key")));
        assert!(load_core_yaml(&deep("{a: 1, b: 2}"), 32).is_ok());
    }

    #[test]
    fn what_yaml_rust2_refuses_and_js_yaml_reads_is_read() -> TestResult {
        // A tab after a key's colon; a tab after a colon inside a text stays in it.
        let document = load("a:\tb\nc: \"x:\ty\"\nd: |\n  e:\tf\n# g:\th\ni:\t\t-1\n")?;
        assert_eq!(value(&document, "a"), Some("b"));
        assert_eq!(value(&document, "c"), Some("x:\ty"));
        assert_eq!(value(&document, "d"), Some("e:\tf\n"));
        assert!(matches!(document.get("i"), Some(Node::Other(text)) if text == "-1"));
        // Keys longer than 1024 characters: plain, quoted, anchored, after `- `.
        let long = "k".repeat(1100);
        let document = load(&format!(
            "{long}: a\n\"{long}\\t\": b\n&x {long}x: c\nalias: *x\n"
        ))?;
        assert_eq!(value(&document, &long), Some("a"));
        assert_eq!(value(&document, &format!("{long}\t")), Some("b"));
        assert_eq!(value(&document, &format!("{long}x")), Some("c"));
        assert_eq!(value(&document, "alias"), Some(format!("{long}x").as_str()));
        let document = load(&format!("list:\n  - {long}: a\n"))?;
        let list = document.get("list").ok_or("no list")?;
        let Node::Seq(items) = list else {
            return Err(format!("{list:?}"));
        };
        assert_eq!(
            items.first().map(|item| keys(item)),
            Some(vec![long.as_str()])
        );
        // What is wrong after a long key is placed in the config as written.
        assert_eq!(
            load(&format!("{long}: a: b\n")).err().as_deref(),
            Some("mapping values are not allowed in this context (1:1104)")
        );
        assert!(load(&format!("a: {long}: b\n")).is_err());
        Ok(())
    }

    #[test]
    fn what_js_yaml_refuses_and_yaml_rust2_reads_is_refused() -> TestResult {
        assert_eq!(
            load("%YAML 2.0\n---\na: 1\n").err().as_deref(),
            Some("unacceptable YAML version of the document (1:1)")
        );
        assert!(load("%YAML 1.1\n---\na: 1\n").is_ok());
        assert_eq!(
            load(": v\n").err().as_deref(),
            Some("incomplete explicit mapping pair; a key node is missed; or followed by a non-tabulated empty line (1:1)")
        );
        assert!(load("a: 1\n: v\n").is_err());
        assert!(load("- : v\n").is_err());
        // A key `?` leaves out, or one in a flow map, is null.
        assert_eq!(keys(&*load("?\n: v\n")?), ["null"]);
        assert_eq!(keys(&*load("{: v}\n")?), ["null"]);
        Ok(())
    }
}
