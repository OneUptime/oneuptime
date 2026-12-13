//! Handlebars, as Node's notification service renders every email with it
//! (`handlebars` 4.7.10, `Handlebars.compile(template)(vars)` with the default
//! options): its lexer, its grammar, its whitespace control (standalone lines and
//! `~`), and its runtime - the built-in helpers, helper and context lookups, data
//! frames, partials and their indentation, inline partials - so a template renders
//! the bytes Node's does.
//!
//! What OneUptime's templates and the texts its senders write never use is refused,
//! with an error, rather than rendered differently: raw blocks (`{{{{raw}}}}`),
//! partial blocks (`{{#> name}}`), block parameters (`as |item|`), decorators other
//! than `inline`, and partials named by a sub-expression. A template Handlebars cannot
//! parse fails here too, in words of its own (Node's parser words its errors with
//! its grammar tables).

use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

/// What Handlebars throws (`Exception`, and the errors its runtime raises), in its
/// words where Node's are known: `Missing helper: "name"`, `The partial name could
/// not be found`, `#if requires exactly one argument`, `if doesn't match each - 1:3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlebarsError {
    message: String,
}

impl HandlebarsError {
    /// An error saying `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// What it says.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for HandlebarsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HandlebarsError {}

type HbResult<T> = Result<T, HandlebarsError>;

/// Where a node starts, as Handlebars places it: its line from 1, its column from 0,
/// in UTF-16 units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Loc {
    line: usize,
    column: usize,
}

/// `message`, with the place Handlebars appends to an `Exception` raised at a node.
fn error_at(message: &str, loc: Loc) -> HandlebarsError {
    HandlebarsError::new(format!("{message} - {}:{}", loc.line, loc.column))
}

/// Something these templates never use, refused.
fn unsupported(what: &str) -> HandlebarsError {
    HandlebarsError::new(format!(
        "{what} are not supported in OneUptime's email templates"
    ))
}

// ============================================================================
// JavaScript values
// ============================================================================

/// A value as a template sees it: JSON from the variables, or what a helper or a
/// literal made, with JavaScript's truthiness, equality and string conversion.
#[derive(Debug, Clone)]
pub enum JsValue<'a> {
    /// `undefined`: a variable that is not set.
    Undefined,
    /// A value of the variables (or a literal of the template).
    Json(&'a Value),
    /// A value made while rendering.
    Owned(Rc<Value>),
    /// A `Handlebars.SafeString`: written as it is, never escaped.
    Safe(Rc<str>),
    /// The context a partial's hash extends (`Utils.extend({}, context, hash)`).
    Extended(Rc<Extended<'a>>),
    /// A number JSON cannot hold, made while rendering: `NaN`, `Infinity` or
    /// `-Infinity`.
    NonFinite(f64),
}

/// A context with a partial's hash written over it.
#[derive(Debug)]
pub struct Extended<'a> {
    base: JsValue<'a>,
    hash: Vec<(String, JsValue<'a>)>,
}

impl<'a> JsValue<'a> {
    /// A string made while rendering.
    pub fn string(value: impl Into<String>) -> Self {
        Self::Owned(Rc::new(Value::String(value.into())))
    }

    /// A SafeString.
    pub fn safe(value: impl Into<String>) -> Self {
        Self::Safe(Rc::from(value.into()))
    }

    /// A number made while rendering.
    pub fn number(value: f64) -> Self {
        serde_json::Number::from_f64(value).map_or(Self::NonFinite(value), |number| {
            Self::Owned(Rc::new(Value::Number(number)))
        })
    }

    /// A boolean made while rendering.
    pub fn boolean(value: bool) -> Self {
        Self::Owned(Rc::new(Value::Bool(value)))
    }

    /// The JSON this is, when it is JSON.
    pub fn as_json(&self) -> Option<&Value> {
        match self {
            Self::Json(value) => Some(value),
            Self::Owned(value) => Some(value),
            _ => None,
        }
    }

    /// The text this is, when it is a string (not a SafeString).
    pub fn as_str(&self) -> Option<&str> {
        self.as_json().and_then(Value::as_str)
    }

    /// `typeof value`.
    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Json(_) | Self::Owned(_) => match self.as_json() {
                Some(Value::Bool(_)) => "boolean",
                Some(Value::Number(_)) => "number",
                Some(Value::String(_)) => "string",
                _ => "object",
            },
            Self::Safe(_) | Self::Extended(_) => "object",
            Self::NonFinite(_) => "number",
        }
    }

    /// `value == null`: `undefined` or `null`.
    pub fn is_nullish(&self) -> bool {
        matches!(self, Self::Undefined) || self.as_json().is_some_and(Value::is_null)
    }

    /// `!!value`.
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined => false,
            Self::Json(_) | Self::Owned(_) => match self.as_json() {
                Some(Value::Null | Value::Bool(false)) => false,
                Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
                Some(Value::String(text)) => !text.is_empty(),
                _ => true,
            },
            Self::Safe(_) | Self::Extended(_) => true,
            Self::NonFinite(number) => !number.is_nan(),
        }
    }

    /// `Utils.isEmpty`: falsy and not `0`, or an empty array.
    pub fn is_empty(&self) -> bool {
        let is_zero = self
            .as_json()
            .and_then(Value::as_f64)
            .is_some_and(|n| n == 0.0);
        (!self.is_truthy() && !is_zero)
            || self
                .as_json()
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
    }

    /// Whether this is an object or an array (compared by identity).
    fn is_object(&self) -> bool {
        match self {
            Self::Json(_) | Self::Owned(_) => {
                matches!(self.as_json(), Some(Value::Object(_) | Value::Array(_)))
            }
            Self::Safe(_) | Self::Extended(_) => true,
            Self::Undefined | Self::NonFinite(_) => false,
        }
    }

    /// Whether `self` and `other` are the same object.
    fn same_object(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Json(a), Self::Json(b)) => std::ptr::eq(*a, *b),
            (Self::Owned(a), Self::Owned(b)) => Rc::ptr_eq(a, b),
            (Self::Safe(a), Self::Safe(b)) => Rc::ptr_eq(a, b),
            (Self::Extended(a), Self::Extended(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// `self === other`.
    pub fn strict_equals(&self, other: &Self) -> bool {
        if self.is_object() || other.is_object() {
            return self.same_object(other);
        }
        match (self, other) {
            (Self::Undefined, Self::Undefined) => true,
            (Self::NonFinite(a), Self::NonFinite(b)) => a == b,
            _ => match (self.as_json(), other.as_json()) {
                (Some(Value::Null), Some(Value::Null)) => true,
                (Some(Value::Bool(a)), Some(Value::Bool(b))) => a == b,
                (Some(Value::String(a)), Some(Value::String(b))) => a == b,
                (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
                _ => false,
            },
        }
    }

    /// `self == other`, as `context != depths[0]` compares a program's context with
    /// the one it was called in: objects by identity, an object and a primitive by
    /// the object's string, mixed primitives by number.
    fn loosely_equals(&self, other: &Self) -> bool {
        if self.is_nullish() || other.is_nullish() {
            return self.is_nullish() && other.is_nullish();
        }
        match (self.is_object(), other.is_object()) {
            (true, true) => self.same_object(other),
            (true, false) => JsValue::string(self.to_js_string()).loosely_equals(other),
            (false, true) => self.loosely_equals(&JsValue::string(other.to_js_string())),
            (false, false) => match (self.as_json(), other.as_json()) {
                (Some(Value::String(a)), Some(Value::String(b))) => a == b,
                (Some(Value::Bool(a)), Some(Value::Bool(b))) => a == b,
                _ => js_to_number(self) == js_to_number(other),
            },
        }
    }

    /// `String(value)`.
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Json(value) => json_to_js_string(value),
            Self::Owned(value) => json_to_js_string(value),
            Self::Safe(text) => text.to_string(),
            Self::Extended(_) => "[object Object]".to_string(),
            Self::NonFinite(number) => js_number_to_string(*number),
        }
    }

    /// The value of an own property, as `container.lookupProperty` reads one: a key of
    /// an object, an index or the `length` of an array or a string, and nothing a
    /// prototype holds.
    pub fn lookup(&self, name: &str) -> JsValue<'a> {
        match self {
            Self::Undefined | Self::NonFinite(_) => Self::Undefined,
            Self::Json(value) => lookup_json(value, name, true)
                .map_or(Self::Undefined, |found| found.into_js(Self::Json)),
            Self::Owned(value) => lookup_json(value, name, true).map_or(Self::Undefined, |found| {
                found.into_js(|child| Self::Owned(Rc::new(child.clone())))
            }),
            Self::Safe(text) => {
                if name == "string" {
                    Self::string(text.to_string())
                } else {
                    Self::Undefined
                }
            }
            Self::Extended(extended) => extended
                .hash
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_else(|| extended.base.own_enumerable(name)),
        }
    }

    /// An own enumerable property, as `Utils.extend` copies one: not an array's or a
    /// string's `length`.
    fn own_enumerable(&self, name: &str) -> JsValue<'a> {
        match self {
            Self::Json(value) => lookup_json(value, name, false)
                .map_or(Self::Undefined, |found| found.into_js(Self::Json)),
            Self::Owned(value) => lookup_json(value, name, false)
                .map_or(Self::Undefined, |found| {
                    found.into_js(|child| Self::Owned(Rc::new(child.clone())))
                }),
            other => other.lookup(name),
        }
    }

    /// The keys `Object.keys` lists of this value, in JavaScript's order: an array's or a
    /// string's indexes, an object's integer keys from the smallest, then its others.
    fn keys(&self) -> Vec<String> {
        match self {
            Self::Json(_) | Self::Owned(_) => match self.as_json() {
                Some(Value::Object(map)) => js_key_order(map.keys()),
                Some(Value::Array(items)) => (0..items.len()).map(|i| i.to_string()).collect(),
                Some(Value::String(text)) => (0..text.encode_utf16().count())
                    .map(|i| i.to_string())
                    .collect(),
                _ => Vec::new(),
            },
            Self::Safe(_) => vec!["string".to_string()],
            Self::Extended(extended) => {
                let mut keys = extended.base.keys();
                for (key, _) in &extended.hash {
                    if !keys.contains(key) {
                        keys.push(key.clone());
                    }
                }
                keys
            }
            Self::Undefined | Self::NonFinite(_) => Vec::new(),
        }
    }
}

/// What a lookup found in JSON: a child value, or a value it made (a length, a
/// character).
enum Found<'v> {
    Child(&'v Value),
    Made(Value),
}

impl<'v> Found<'v> {
    fn into_js<'a, F>(self, child: F) -> JsValue<'a>
    where
        F: FnOnce(&'v Value) -> JsValue<'a>,
    {
        match self {
            Found::Child(value) => child(value),
            Found::Made(value) => JsValue::Owned(Rc::new(value)),
        }
    }
}

/// `name` of `value`, an own property; `with_length` reads an array's or a string's
/// `length`, which `Utils.extend` does not copy.
fn lookup_json<'v>(value: &'v Value, name: &str, with_length: bool) -> Option<Found<'v>> {
    match value {
        Value::Object(map) => map.get(name).map(Found::Child),
        Value::Array(items) => {
            if with_length && name == "length" {
                return Some(Found::Made(Value::from(items.len())));
            }
            array_index(name)
                .and_then(|i| items.get(i))
                .map(Found::Child)
        }
        Value::String(text) => {
            let units: Vec<u16> = text.encode_utf16().collect();
            if with_length && name == "length" {
                return Some(Found::Made(Value::from(units.len())));
            }
            let unit = array_index(name).and_then(|i| units.get(i))?;
            Some(Found::Made(Value::String(String::from_utf16_lossy(&[
                *unit,
            ]))))
        }
        _ => None,
    }
}

/// `name` as an array index: digits with no leading zero, below `2^32 - 1`.
fn array_index(name: &str) -> Option<usize> {
    let canonical = !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_digit())
        && (name == "0" || !name.starts_with('0'));
    canonical
        .then(|| name.parse::<u64>().ok())
        .flatten()
        .filter(|&i| i < u64::from(u32::MAX))
        .and_then(|i| usize::try_from(i).ok())
}

/// An object's keys in `Object.keys` order: integer keys from the smallest, then the
/// rest (in the order the variables hold them).
fn js_key_order<'k>(keys: impl Iterator<Item = &'k String>) -> Vec<String> {
    let mut integers: Vec<(usize, String)> = Vec::new();
    let mut others: Vec<String> = Vec::new();
    for key in keys {
        match array_index(key) {
            Some(index) => integers.push((index, key.clone())),
            None => others.push(key.clone()),
        }
    }
    integers.sort_by_key(|(index, _)| *index);
    integers
        .into_iter()
        .map(|(_, key)| key)
        .chain(others)
        .collect()
}

/// `String(value)` of JSON.
fn json_to_js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => json_to_js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// A number as JavaScript writes it (`Number.prototype.toString`).
pub fn js_number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).unwrap_or(0))
        )
    } else if 0 < n && n <= 21 {
        let (int, frac) = digits.split_at(usize::try_from(n).unwrap_or(0));
        format!("{int}.{frac}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let e = n - 1;
        format!(
            "{first}{fraction}e{}{}",
            if e >= 0 { "+" } else { "-" },
            e.abs()
        )
    };
    format!("{sign}{body}")
}

/// `Number(value)`: JavaScript's conversion of a value to a number.
pub fn js_to_number(value: &JsValue<'_>) -> f64 {
    match value {
        JsValue::Undefined => f64::NAN,
        JsValue::Json(_) | JsValue::Owned(_) => match value.as_json() {
            Some(Value::Null) => 0.0,
            Some(Value::Bool(b)) => f64::from(u8::from(*b)),
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
            Some(Value::String(text)) => string_to_number(text),
            _ => string_to_number(&value.to_js_string()),
        },
        JsValue::Safe(_) | JsValue::Extended(_) => string_to_number(&value.to_js_string()),
        JsValue::NonFinite(number) => *number,
    }
}

/// Whether `c` is whitespace to a JavaScript regular expression (`\s`).
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `Number(text)`: a decimal, hexadecimal, octal or binary literal between spaces, or
/// `Infinity`; an empty text is `0`, anything else `NaN`.
fn string_to_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_space);
    if trimmed.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return radix_literal_value(digits, radix);
        }
    }
    let unsigned = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
        .unwrap_or(trimmed);
    if unsigned == "Infinity" {
        return if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = digits(int) && digits(frac) && !(int.is_empty() && frac.is_empty());
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    if mantissa_ok && exponent_ok {
        trimmed.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// The value of a hexadecimal, octal or binary literal's digits, rounded to the nearest
/// number as JavaScript rounds it however many digits there are; `NaN` for anything
/// that is not such digits. Each digit is a whole number of bits (radix 16, 8 or 2):
/// the first 124 or more significant bits are kept, and any bit set past them breaks a
/// tie upwards, as the exact value would.
fn radix_literal_value(digits: &str, radix: u32) -> f64 {
    let bits = radix.trailing_zeros();
    let mut kept: u128 = 0;
    let mut dropped: i32 = 0;
    let mut sticky = false;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        if kept >> (128 - bits) == 0 {
            kept = (kept << bits) | u128::from(digit);
        } else {
            sticky |= digit != 0;
            dropped = dropped.saturating_add(bits as i32);
        }
    }
    if digits.is_empty() {
        return f64::NAN;
    }
    (kept | u128::from(sticky)) as f64 * 2f64.powi(dropped)
}

/// `Handlebars.escapeExpression`: a SafeString as it is, `null` and `undefined` as
/// nothing, and any other value as its string with `&<>"'`=` escaped.
pub fn escape_expression(value: &JsValue<'_>) -> String {
    match value {
        JsValue::Safe(text) => text.to_string(),
        _ if value.is_nullish() => String::new(),
        _ if !value.is_truthy() => value.to_js_string(),
        _ => escape_html(&value.to_js_string()),
    }
}

/// `text` with the characters Handlebars escapes written as entities.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '`' => out.push_str("&#x60;"),
            '=' => out.push_str("&#x3D;"),
            other => out.push(other),
        }
    }
    out
}

/// A value appended unescaped: `null` and `undefined` as nothing.
fn append_text(value: &JsValue<'_>) -> String {
    if value.is_nullish() {
        String::new()
    } else {
        value.to_js_string()
    }
}

// ============================================================================
// Lexer (Handlebars' Jison lexer, rule for rule)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Content,
    Comment,
    OpenSexpr,
    CloseSexpr,
    OpenPartial,
    OpenPartialBlock,
    OpenBlock,
    OpenEndBlock,
    Inverse,
    OpenInverse,
    OpenInverseChain,
    OpenUnescaped,
    Open,
    Equals,
    Id,
    Sep,
    CloseUnescaped,
    Close,
    Str,
    Number,
    Boolean,
    Undefined,
    Null,
    Data,
    OpenBlockParams,
    CloseBlockParams,
    Invalid,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    text: String,
    loc: Loc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LexState {
    Initial,
    Mu,
    Emu,
    Com,
}

struct Lexer<'s> {
    src: &'s str,
    pos: usize,
    loc: Loc,
    states: Vec<LexState>,
}

/// Whether `c` is a character an identifier may hold.
fn is_id_char(c: char) -> bool {
    !(is_js_space(c)
        || matches!(c, '!' | '"' | '#' | '%'..=',' | '.' | '/' | ';'..='>' | '@' | '['..='^' | '`' | '{'..='~'))
}

/// Whether `c` may follow an identifier (`[=~}\s\/.)|]`).
fn ends_id(c: Option<char>) -> bool {
    c.is_some_and(|c| matches!(c, '=' | '~' | '}' | '/' | '.' | ')' | '|') || is_js_space(c))
}

/// Whether `c` may follow a literal (`[~}\s)]`).
fn ends_literal(c: Option<char>) -> bool {
    c.is_some_and(|c| matches!(c, '~' | '}' | ')') || is_js_space(c))
}

/// The end of a quoted run opening `text` (`"…"`, `'…'`, `[…]`) as Handlebars'
/// `"(\\["]|[^"])*"` matches it, backtracking over `\"` when no other quote closes it.
fn quoted_end(text: &str, close: char) -> Option<usize> {
    let mut escapes: Vec<usize> = Vec::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|&(_, next)| next == close) {
            escapes.push(at + 1);
            chars.next();
            continue;
        }
        if c == close {
            return Some(at + 1);
        }
    }
    escapes.last().map(|&at| at + 1)
}

/// The length of a JavaScript-whitespace run starting `text`.
fn space_run(text: &str) -> usize {
    text.find(|c: char| !is_js_space(c)).unwrap_or(text.len())
}

impl<'s> Lexer<'s> {
    fn new(src: &'s str) -> Self {
        Self {
            src,
            pos: 0,
            loc: Loc { line: 1, column: 0 },
            states: vec![LexState::Initial],
        }
    }

    fn state(&self) -> LexState {
        self.states.last().copied().unwrap_or(LexState::Initial)
    }

    /// Jison's `popState`, which never pops `INITIAL`.
    fn pop_state(&mut self) {
        self.states
            .truncate(self.states.len().saturating_sub(1).max(1));
    }

    /// Consumes `len` bytes, moving the place on as Jison counts lines (`\r\n`, `\r`
    /// and `\n` each end one).
    fn advance(&mut self, len: usize) {
        let consumed = &self.src[self.pos..self.pos + len];
        let mut chars = consumed.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' && chars.peek() == Some(&'\n') {
                continue;
            }
            if c == '\n' || c == '\r' {
                self.loc.line += 1;
                self.loc.column = 0;
            } else {
                self.loc.column += c.len_utf16();
            }
        }
        self.pos += len;
    }

    fn token(&mut self, kind: Kind, len: usize, text: Option<String>) -> Token {
        let loc = self.loc;
        let text = text.unwrap_or_else(|| self.src[self.pos..self.pos + len].to_string());
        self.advance(len);
        Token { kind, text, loc }
    }

    fn lexical_error(&self) -> HandlebarsError {
        HandlebarsError::new(format!(
            "Lexical error on line {}. Unrecognized text.",
            self.loc.line
        ))
    }

    fn tokens(mut self) -> HbResult<Vec<Token>> {
        let mut tokens = Vec::new();
        loop {
            let token = self.next_token()?;
            let done = token.kind == Kind::Eof;
            tokens.push(token);
            if done {
                return Ok(tokens);
            }
        }
    }

    fn next_token(&mut self) -> HbResult<Token> {
        loop {
            let rest = &self.src[self.pos..];
            match self.state() {
                LexState::Initial => {
                    let nul = rest.find('\0').unwrap_or(rest.len());
                    if let Some(at) = rest[..nul].find("{{") {
                        let text = &rest[..at];
                        let (kept, next) = if text.ends_with("\\\\") {
                            (&text[..at - 1], LexState::Mu)
                        } else if text.ends_with('\\') {
                            (&text[..at - 1], LexState::Emu)
                        } else {
                            (text, LexState::Mu)
                        };
                        let kept = kept.to_string();
                        self.states.push(next);
                        if kept.is_empty() {
                            self.advance(at);
                            continue;
                        }
                        return Ok(self.token(Kind::Content, at, Some(kept)));
                    }
                    if nul > 0 {
                        return Ok(self.token(Kind::Content, nul, None));
                    }
                    if rest.is_empty() {
                        return Ok(self.token(Kind::Eof, 0, None));
                    }
                    return Err(self.lexical_error());
                }
                LexState::Emu => {
                    let end = rest
                        .char_indices()
                        .map(|(at, _)| at)
                        .chain(std::iter::once(rest.len()))
                        .find(|&at| {
                            at >= 2
                                && (at == rest.len()
                                    || rest[at..].starts_with("{{")
                                    || rest[at..].starts_with("\\{{")
                                    || rest[at..].starts_with("\\\\{{"))
                        })
                        .filter(|&end| !rest[..end].contains('\0'));
                    let Some(end) = end else {
                        return Err(self.lexical_error());
                    };
                    self.pop_state();
                    return Ok(self.token(Kind::Content, end, None));
                }
                LexState::Com => {
                    let close = rest
                        .char_indices()
                        .map(|(at, _)| at)
                        .filter(|&at| rest[at..].starts_with("--"))
                        .find_map(|at| {
                            let after = &rest[at + 2..];
                            let tilde = usize::from(after.starts_with('~'));
                            after[tilde..]
                                .starts_with("}}")
                                .then_some(at + 2 + tilde + 2)
                        })
                        .ok_or_else(|| self.lexical_error())?;
                    self.pop_state();
                    return Ok(self.token(Kind::Comment, close, None));
                }
                LexState::Mu => {
                    if let Some(token) = self.mu_token()? {
                        return Ok(token);
                    }
                }
            }
        }
    }

    /// The next token in a mustache, or `None` after whitespace (which it skips) or a
    /// long comment's opening (which it hands to the comment state).
    fn mu_token(&mut self) -> HbResult<Option<Token>> {
        let rest = &self.src[self.pos..];
        let first = rest.chars().next();
        if rest.starts_with('(') {
            return Ok(Some(self.token(Kind::OpenSexpr, 1, None)));
        }
        if rest.starts_with(')') {
            return Ok(Some(self.token(Kind::CloseSexpr, 1, None)));
        }
        if rest.starts_with("{{{{") || rest.starts_with("}}}}") {
            return Err(unsupported("Raw blocks"));
        }
        if let Some(after) = rest.strip_prefix("{{") {
            return self.open_token(after).map(Some);
        }
        if rest.starts_with('=') {
            return Ok(Some(self.token(Kind::Equals, 1, None)));
        }
        if rest.starts_with("..") {
            return Ok(Some(self.token(Kind::Id, 2, None)));
        }
        if rest.starts_with('.') && ends_id(rest[1..].chars().next()) {
            return Ok(Some(self.token(Kind::Id, 1, None)));
        }
        if rest.starts_with(['/', '.']) {
            return Ok(Some(self.token(Kind::Sep, 1, None)));
        }
        let spaces = space_run(rest);
        if spaces > 0 {
            self.advance(spaces);
            return Ok(None);
        }
        if let Some(after) = rest.strip_prefix('}') {
            let tilde = usize::from(after.starts_with('~'));
            if after[tilde..].starts_with("}}") {
                self.pop_state();
                return Ok(Some(self.token(Kind::CloseUnescaped, 3 + tilde, None)));
            }
        }
        let tilde = usize::from(rest.starts_with('~'));
        if rest[tilde..].starts_with("}}") {
            self.pop_state();
            return Ok(Some(self.token(Kind::Close, 2 + tilde, None)));
        }
        for quote in ['"', '\''] {
            if first == Some(quote) {
                if let Some(end) = quoted_end(rest, quote) {
                    let escaped = format!("\\{quote}");
                    let text = rest[1..end - 1].replace(&escaped, &quote.to_string());
                    return Ok(Some(self.token(Kind::Str, end, Some(text))));
                }
            }
        }
        if rest.starts_with('@') {
            return Ok(Some(self.token(Kind::Data, 1, None)));
        }
        for (word, kind) in [
            ("true", Kind::Boolean),
            ("false", Kind::Boolean),
            ("undefined", Kind::Undefined),
            ("null", Kind::Null),
        ] {
            if rest.starts_with(word) && ends_literal(rest[word.len()..].chars().next()) {
                return Ok(Some(self.token(kind, word.len(), None)));
            }
        }
        if let Some(len) = number_length(rest) {
            return Ok(Some(self.token(Kind::Number, len, None)));
        }
        if let Some(after) = rest.strip_prefix("as") {
            let spaces = space_run(after);
            if spaces > 0 && after[spaces..].starts_with('|') {
                return Ok(Some(self.token(
                    Kind::OpenBlockParams,
                    2 + spaces + 1,
                    None,
                )));
            }
        }
        if rest.starts_with('|') {
            return Ok(Some(self.token(Kind::CloseBlockParams, 1, None)));
        }
        let id = rest.find(|c: char| !is_id_char(c)).unwrap_or(rest.len());
        if id > 0 && ends_id(rest[id..].chars().next()) {
            return Ok(Some(self.token(Kind::Id, id, None)));
        }
        if first == Some('[') {
            if let Some(end) = quoted_end(rest, ']') {
                let text = unescape_segment(&rest[..end]);
                return Ok(Some(self.token(Kind::Id, end, Some(text))));
            }
        }
        match first {
            Some(c) => Ok(Some(self.token(Kind::Invalid, c.len_utf8(), None))),
            None => Ok(Some(self.token(Kind::Eof, 0, None))),
        }
    }

    /// A token opening with `{{` (rules 11 to 23 of Handlebars' lexer).
    fn open_token(&mut self, after: &str) -> HbResult<Token> {
        let tilde = usize::from(after.starts_with('~'));
        let body = &after[tilde..];
        let open = 2 + tilde;
        if body.starts_with('>') {
            return Ok(self.token(Kind::OpenPartial, open + 1, None));
        }
        if body.starts_with("#>") {
            return Ok(self.token(Kind::OpenPartialBlock, open + 2, None));
        }
        if let Some(after_hash) = body.strip_prefix('#') {
            let star = usize::from(after_hash.starts_with('*'));
            return Ok(self.token(Kind::OpenBlock, open + 1 + star, None));
        }
        if body.starts_with('/') {
            return Ok(self.token(Kind::OpenEndBlock, open + 1, None));
        }
        if let Some(len) = standalone_inverse(body) {
            self.pop_state();
            return Ok(self.token(Kind::Inverse, open + len, None));
        }
        if body.starts_with('^') {
            return Ok(self.token(Kind::OpenInverse, open + 1, None));
        }
        let spaces = space_run(body);
        if let Some(after_else) = body[spaces..].strip_prefix("else") {
            // `else\b`: not the start of a longer name.
            let bounded = after_else
                .chars()
                .next()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
            if bounded {
                return Ok(self.token(Kind::OpenInverseChain, open + spaces + 4, None));
            }
        }
        if body.starts_with('{') {
            return Ok(self.token(Kind::OpenUnescaped, open + 1, None));
        }
        if body.starts_with('&') {
            return Ok(self.token(Kind::Open, open + 1, None));
        }
        if body.starts_with("!--") {
            self.pop_state();
            self.states.push(LexState::Com);
            return self.next_token();
        }
        if body.starts_with('!') {
            if let Some(close) = body.find("}}") {
                self.pop_state();
                return Ok(self.token(Kind::Comment, open + close + 2, None));
            }
        }
        let star = usize::from(body.starts_with('*'));
        Ok(self.token(Kind::Open, open + star, None))
    }
}

/// The length of `^ ~}}` or `else ~}}` (after `{{` and its `~`), the inverse
/// tokens that stand alone, when `body` starts with one.
fn standalone_inverse(body: &str) -> Option<usize> {
    let word_len = if body.starts_with('^') {
        1
    } else {
        let spaces = space_run(body);
        body[spaces..].starts_with("else").then_some(spaces + 4)?
    };
    let after = &body[word_len..];
    let spaces = space_run(after);
    let tilde = usize::from(after[spaces..].starts_with('~'));
    after[spaces + tilde..]
        .starts_with("}}")
        .then_some(word_len + spaces + tilde + 2)
}

/// The length of a number literal (`-?[0-9]+(?:\.[0-9]+)?`) starting `text` and
/// followed by what may follow a literal.
fn number_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = usize::from(text.starts_with('-'));
    let int_start = at;
    while bytes.get(at).is_some_and(u8::is_ascii_digit) {
        at += 1;
    }
    if at == int_start {
        return None;
    }
    if bytes.get(at) == Some(&b'.') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
    }
    ends_literal(text[at..].chars().next()).then_some(at)
}

/// A `[segment]` as the lexer keeps it: `\\` and `\]` unescaped.
fn unescape_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let escaped = if c == '\\' {
            chars.next_if(|&next| next == '\\' || next == ']')
        } else {
            None
        };
        out.push(escaped.unwrap_or(c));
    }
    out
}

/// A segment's name (`id`): a `[segment]` without its brackets, when no line ends
/// in it (`/^\[.*\]$/`).
fn segment_name(token: &str) -> String {
    let one_line = !token.contains(['\n', '\r', '\u{2028}', '\u{2029}']);
    if one_line && token.len() >= 2 && token.starts_with('[') && token.ends_with(']') {
        token[1..token.len() - 1].to_string()
    } else {
        token.to_string()
    }
}

/// Which side of a mustache strips whitespace (`stripFlags`): `{{~` and `~}}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Strip {
    open: bool,
    close: bool,
}

fn strip_flags(open: &str, close: &str) -> Strip {
    let close_units: Vec<char> = close.chars().collect();
    Strip {
        open: open.chars().nth(2) == Some('~'),
        close: close_units.len() >= 3 && close_units[close_units.len() - 3] == '~',
    }
}

// ============================================================================
// AST and parser
// ============================================================================

#[derive(Debug, Clone)]
struct Program {
    body: Vec<Stmt>,
    chained: bool,
}

/// A program of nothing (`container.noop`).
static NO_PROGRAM: Program = Program {
    body: Vec::new(),
    chained: false,
};

#[derive(Debug, Clone)]
enum Stmt {
    Content(Content),
    Comment(Strip),
    Mustache(Mustache),
    Block(Box<Block>),
    Partial(Partial),
}

#[derive(Debug, Clone)]
struct Content {
    original: String,
    value: String,
    left_stripped: bool,
    right_stripped: bool,
}

#[derive(Debug, Clone)]
struct Mustache {
    call: Call,
    escaped: bool,
    strip: Strip,
}

#[derive(Debug, Clone)]
struct Block {
    call: Call,
    program: Option<Program>,
    inverse: Option<Program>,
    open_strip: Strip,
    inverse_strip: Option<Strip>,
    close_strip: Option<Strip>,
    is_decorator: bool,
}

#[derive(Debug, Clone)]
struct Partial {
    name: String,
    context: Option<Expr>,
    hash: Option<Vec<(String, Expr)>>,
    indent: String,
    strip: Strip,
}

/// A helper or path with its parameters: a mustache's, a block's, a sub-expression's.
#[derive(Debug, Clone)]
struct Call {
    path: PathExpr,
    params: Vec<Expr>,
    hash: Option<Vec<(String, Expr)>>,
}

#[derive(Debug, Clone)]
enum Expr {
    Path(PathExpr),
    Sub(Box<Call>),
    Literal(Value),
    Undefined,
}

#[derive(Debug, Clone)]
struct PathExpr {
    data: bool,
    depth: usize,
    parts: Vec<String>,
    original: String,
    loc: Loc,
    kind: HeadKind,
}

/// What a head was written as, which a block's close must match as well as its text
/// (`open.path.original !== close.path.original`, where a path's or a string's
/// `original` is a string and another literal's is its own value): `{{#1}}` is not
/// closed by `{{/"1"}}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeadKind {
    Text,
    Number,
    Boolean,
    Undefined,
    Null,
}

impl PathExpr {
    /// `AST.helpers.scopedId`: `/^\.|this\b/` holds of what was written.
    fn is_scoped(&self) -> bool {
        self.original.starts_with('.')
            || self.original.match_indices("this").any(|(at, _)| {
                self.original[at + 4..]
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            })
    }

    /// `AST.helpers.simpleId`.
    fn is_simple(&self) -> bool {
        self.parts.len() == 1 && !self.is_scoped() && self.depth == 0
    }
}

/// An open block's parts (`openBlock`, `openInverse`, `openInverseChain`).
struct OpenBlock {
    call: Call,
    strip: Strip,
    is_decorator: bool,
}

/// What follows a block's program: `{{else}}` and its program, or an `{{else if}}`
/// chain (`inverseAndProgram`, `inverseChain`).
#[derive(Clone)]
struct InverseAndProgram {
    strip: Strip,
    program: Program,
    chain: bool,
}

/// A block's close (`closeBlock`), or the chain that stands for it.
struct Close {
    path: Option<PathExpr>,
    strip: Strip,
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

/// A head as a path (`transformLiteralToPath`): `{{"name"}}` reads `name`, `{{1}}`
/// reads `1` and `{{undefined}}` reads `undefined`.
fn head_path(head: Expr, loc: Loc) -> PathExpr {
    let (kind, original) = match head {
        Expr::Path(path) => return path,
        Expr::Literal(value) => {
            let kind = match value {
                Value::String(_) => HeadKind::Text,
                Value::Number(_) => HeadKind::Number,
                Value::Bool(_) => HeadKind::Boolean,
                _ => HeadKind::Null,
            };
            (kind, json_to_js_string(&value))
        }
        _ => (HeadKind::Undefined, "undefined".to_string()),
    };
    PathExpr {
        data: false,
        depth: 0,
        parts: vec![original.clone()],
        original,
        loc,
        kind,
    }
}

impl Parser {
    fn peek(&self) -> Kind {
        self.tokens.get(self.at).map_or(Kind::Eof, |t| t.kind)
    }

    fn peek2(&self) -> Kind {
        self.tokens.get(self.at + 1).map_or(Kind::Eof, |t| t.kind)
    }

    fn bump(&mut self) -> Token {
        let token = self.tokens.get(self.at).cloned().unwrap_or(Token {
            kind: Kind::Eof,
            text: String::new(),
            loc: Loc::default(),
        });
        self.at += 1;
        token
    }

    fn parse_error(&self) -> HandlebarsError {
        let token = self.tokens.get(self.at);
        let line = token.map_or(0, |t| t.loc.line);
        let found = token.map_or("end of input", |t| t.text.as_str());
        HandlebarsError::new(format!("Parse error on line {line}: unexpected '{found}'"))
    }

    fn expect(&mut self, kind: Kind) -> HbResult<Token> {
        if self.peek() == kind {
            Ok(self.bump())
        } else {
            Err(self.parse_error())
        }
    }

    fn parse_root(&mut self) -> HbResult<Program> {
        let body = self.statements()?;
        self.expect(Kind::Eof)?;
        Ok(Program {
            body,
            chained: false,
        })
    }

    fn statements(&mut self) -> HbResult<Vec<Stmt>> {
        let mut body = Vec::new();
        loop {
            match self.peek() {
                Kind::Content => {
                    let text = self.bump().text;
                    body.push(Stmt::Content(Content {
                        original: text.clone(),
                        value: text,
                        left_stripped: false,
                        right_stripped: false,
                    }));
                }
                Kind::Comment => {
                    let text = self.bump().text;
                    body.push(Stmt::Comment(strip_flags(&text, &text)));
                }
                Kind::Open | Kind::OpenUnescaped => body.push(self.mustache()?),
                Kind::OpenBlock | Kind::OpenInverse => {
                    body.push(Stmt::Block(Box::new(self.block()?)));
                }
                Kind::OpenPartial => body.push(self.partial()?),
                Kind::OpenPartialBlock => return Err(unsupported("Partial blocks")),
                _ => return Ok(body),
            }
        }
    }

    fn mustache(&mut self) -> HbResult<Stmt> {
        let open = self.bump();
        if open.text.contains('*') {
            return Err(unsupported("Decorators"));
        }
        let call = self.call()?;
        let close = if open.kind == Kind::OpenUnescaped {
            self.expect(Kind::CloseUnescaped)?
        } else {
            self.expect(Kind::Close)?
        };
        let units: Vec<char> = open.text.chars().collect();
        let flag = units.get(3).or_else(|| units.get(2)).copied();
        Ok(Stmt::Mustache(Mustache {
            call,
            escaped: flag != Some('{') && flag != Some('&'),
            strip: strip_flags(&open.text, &close.text),
        }))
    }

    /// `helperName param* hash?`, the head a literal turns into a path.
    fn call(&mut self) -> HbResult<Call> {
        let loc = self.tokens.get(self.at).map_or(Loc::default(), |t| t.loc);
        let path = head_path(self.helper_name()?, loc);
        let mut params = Vec::new();
        while self.is_param_start() && !self.is_hash_start() {
            params.push(self.param()?);
        }
        let hash = if self.is_hash_start() {
            Some(self.hash()?)
        } else {
            None
        };
        if self.peek() == Kind::OpenBlockParams {
            return Err(unsupported("Block parameters"));
        }
        Ok(Call { path, params, hash })
    }

    fn is_hash_start(&self) -> bool {
        self.peek() == Kind::Id && self.peek2() == Kind::Equals
    }

    fn is_param_start(&self) -> bool {
        matches!(
            self.peek(),
            Kind::Id
                | Kind::Data
                | Kind::Str
                | Kind::Number
                | Kind::Boolean
                | Kind::Undefined
                | Kind::Null
                | Kind::OpenSexpr
        )
    }

    fn hash(&mut self) -> HbResult<Vec<(String, Expr)>> {
        let mut pairs = Vec::new();
        while self.is_hash_start() {
            let key = segment_name(&self.bump().text);
            self.bump();
            pairs.push((key, self.param()?));
        }
        Ok(pairs)
    }

    fn param(&mut self) -> HbResult<Expr> {
        if self.peek() == Kind::OpenSexpr {
            self.bump();
            let call = self.call()?;
            self.expect(Kind::CloseSexpr)?;
            return Ok(Expr::Sub(Box::new(call)));
        }
        self.helper_name()
    }

    fn helper_name(&mut self) -> HbResult<Expr> {
        match self.peek() {
            Kind::Id => self.path(false),
            Kind::Data => {
                self.bump();
                if self.peek() != Kind::Id {
                    return Err(self.parse_error());
                }
                self.path(true)
            }
            Kind::Str => Ok(Expr::Literal(Value::String(self.bump().text))),
            Kind::Number => {
                let text = self.bump().text;
                Ok(Expr::Literal(
                    serde_json::Number::from_f64(string_to_number(&text))
                        .map_or(Value::Null, Value::Number),
                ))
            }
            Kind::Boolean => Ok(Expr::Literal(Value::Bool(self.bump().text == "true"))),
            Kind::Undefined => {
                self.bump();
                Ok(Expr::Undefined)
            }
            Kind::Null => {
                self.bump();
                Ok(Expr::Literal(Value::Null))
            }
            _ => Err(self.parse_error()),
        }
    }

    /// `pathSegments`, prepared as `preparePath` prepares them.
    fn path(&mut self, data: bool) -> HbResult<Expr> {
        let first = self.bump();
        let loc = if data {
            self.tokens.get(self.at - 2).map_or(first.loc, |t| t.loc)
        } else {
            first.loc
        };
        let mut segments = vec![(None, first.text)];
        while self.peek() == Kind::Sep && self.peek2() == Kind::Id {
            let separator = self.bump().text;
            segments.push((Some(separator), self.bump().text));
        }
        let mut original = if data { "@".to_string() } else { String::new() };
        let mut parts = Vec::new();
        let mut depth = 0;
        for (separator, token) in segments {
            let part = segment_name(&token);
            let is_literal = part != token;
            original.push_str(separator.as_deref().unwrap_or(""));
            original.push_str(&part);
            if !is_literal && (part == ".." || part == "." || part == "this") {
                if !parts.is_empty() {
                    return Err(error_at(&format!("Invalid path: {original}"), loc));
                }
                if part == ".." {
                    depth += 1;
                }
            } else {
                parts.push(part);
            }
        }
        Ok(Expr::Path(PathExpr {
            data,
            depth,
            parts,
            original,
            loc,
            kind: HeadKind::Text,
        }))
    }

    fn block(&mut self) -> HbResult<Block> {
        let open = self.bump();
        let inverted = open.kind == Kind::OpenInverse;
        let call = self.call()?;
        let close = self.expect(Kind::Close)?;
        let open_block = OpenBlock {
            call,
            strip: strip_flags(&open.text, &close.text),
            is_decorator: open.text.contains('*'),
        };
        let program = Program {
            body: self.statements()?,
            chained: false,
        };
        let inverse = match self.peek() {
            Kind::OpenInverseChain if !inverted => Some(self.inverse_chain()?),
            Kind::Inverse => Some(self.inverse_and_program()?),
            _ => None,
        };
        let close = self.close_block()?;
        prepare_block(open_block, program, inverse, Some(close), inverted)
    }

    fn inverse_and_program(&mut self) -> HbResult<InverseAndProgram> {
        let token = self.bump();
        Ok(InverseAndProgram {
            strip: strip_flags(&token.text, &token.text),
            program: Program {
                body: self.statements()?,
                chained: false,
            },
            chain: false,
        })
    }

    fn inverse_chain(&mut self) -> HbResult<InverseAndProgram> {
        let open = self.bump();
        let call = self.call()?;
        let close = self.expect(Kind::Close)?;
        let strip = strip_flags(&open.text, &close.text);
        let program = Program {
            body: self.statements()?,
            chained: false,
        };
        let next = match self.peek() {
            Kind::OpenInverseChain => Some(self.inverse_chain()?),
            Kind::Inverse => Some(self.inverse_and_program()?),
            _ => None,
        };
        let next_close = next.as_ref().map(|next| Close {
            path: None,
            strip: next.strip,
        });
        let block = prepare_block(
            OpenBlock {
                call,
                strip,
                is_decorator: false,
            },
            program,
            next,
            next_close,
            false,
        )?;
        Ok(InverseAndProgram {
            strip,
            program: Program {
                body: vec![Stmt::Block(Box::new(block))],
                chained: true,
            },
            chain: true,
        })
    }

    fn close_block(&mut self) -> HbResult<Close> {
        let open = self.expect(Kind::OpenEndBlock)?;
        let path = head_path(self.helper_name()?, open.loc);
        let close = self.expect(Kind::Close)?;
        Ok(Close {
            path: Some(path),
            strip: strip_flags(&open.text, &close.text),
        })
    }

    fn partial(&mut self) -> HbResult<Stmt> {
        let open = self.bump();
        if self.peek() == Kind::OpenSexpr {
            return Err(unsupported("Partials named by a sub-expression"));
        }
        let name = head_path(self.helper_name()?, open.loc).original;
        let mut params = Vec::new();
        while self.is_param_start() && !self.is_hash_start() {
            params.push(self.param()?);
        }
        let hash = if self.is_hash_start() {
            Some(self.hash()?)
        } else {
            None
        };
        let close = self.expect(Kind::Close)?;
        if params.len() > 1 {
            return Err(error_at(
                &format!("Unsupported number of partial arguments: {}", params.len()),
                open.loc,
            ));
        }
        Ok(Stmt::Partial(Partial {
            name,
            context: params.pop(),
            hash,
            indent: String::new(),
            strip: strip_flags(&open.text, &close.text),
        }))
    }
}

/// `prepareBlock`: a block from its open, programs and close, the close's name
/// checked against the open's.
fn prepare_block(
    open: OpenBlock,
    program: Program,
    inverse_and_program: Option<InverseAndProgram>,
    close: Option<Close>,
    inverted: bool,
) -> HbResult<Block> {
    if let Some(Close {
        path: Some(close_path),
        ..
    }) = &close
    {
        let (opened, closed) = (&open.call.path, close_path);
        if (opened.kind, &opened.original) != (closed.kind, &closed.original) {
            return Err(error_at(
                &format!(
                    "{} doesn't match {}",
                    open.call.path.original, close_path.original
                ),
                open.call.path.loc,
            ));
        }
    }
    let close_strip = close.map(|close| close.strip);
    let mut inverse = None;
    let mut inverse_strip = None;
    if let Some(mut found) = inverse_and_program {
        if open.is_decorator {
            return Err(HandlebarsError::new(
                "Unexpected inverse block on decorator",
            ));
        }
        if let (true, Some(Stmt::Block(first))) = (found.chain, found.program.body.first_mut()) {
            first.close_strip = close_strip;
        }
        inverse_strip = Some(found.strip);
        inverse = Some(found.program);
    }
    let (program, inverse) = if inverted {
        (inverse, Some(program))
    } else {
        (Some(program), inverse)
    };
    Ok(Block {
        call: open.call,
        program,
        inverse,
        open_strip: open.strip,
        inverse_strip,
        close_strip,
        is_decorator: open.is_decorator,
    })
}

// ============================================================================
// Whitespace control (WhitespaceControl.js)
// ============================================================================

#[derive(Debug, Default, Clone, Copy)]
struct StripInfo {
    open: bool,
    close: bool,
    open_standalone: bool,
    close_standalone: bool,
    inline_standalone: bool,
}

/// The maximal whitespace run ending `text` holds a line break
/// (`/(?:^|\S)[^\S\n]*\n\s*$/`).
fn ends_in_line_break(text: &str) -> bool {
    let run = text.len() - text.trim_end_matches(is_js_space).len();
    text[text.len() - run..].contains('\n')
}

/// The maximal whitespace run starting `text` holds a line break (`/^\s*?\r?\n/`).
fn starts_with_line_break(text: &str) -> bool {
    text[..space_run(text)].contains('\n')
}

fn is_all_space(text: &str) -> bool {
    text.chars().all(is_js_space)
}

fn is_prev_whitespace(body: &[Stmt], i: Option<usize>, is_root: bool) -> bool {
    let i = i.unwrap_or(body.len());
    if i == 0 {
        return is_root;
    }
    match &body[i - 1] {
        Stmt::Content(content) => {
            if i >= 2 || !is_root {
                ends_in_line_break(&content.original)
            } else {
                is_all_space(&content.original) || ends_in_line_break(&content.original)
            }
        }
        _ => false,
    }
}

fn is_next_whitespace(body: &[Stmt], i: Option<usize>, is_root: bool) -> bool {
    let next = i.map_or(0, |i| i + 1);
    let Some(statement) = body.get(next) else {
        return is_root;
    };
    match statement {
        Stmt::Content(content) => {
            if next + 1 < body.len() || !is_root {
                starts_with_line_break(&content.original)
            } else {
                starts_with_line_break(&content.original) || is_all_space(&content.original)
            }
        }
        _ => false,
    }
}

fn omit_right(body: &mut [Stmt], i: Option<usize>, multiple: bool) {
    let index = i.map_or(0, |i| i + 1);
    let Some(Stmt::Content(content)) = body.get_mut(index) else {
        return;
    };
    if !multiple && content.right_stripped {
        return;
    }
    let stripped = if multiple {
        content.value.trim_start_matches(is_js_space).to_string()
    } else {
        let rest = content.value.trim_start_matches([' ', '\t']);
        let rest = rest.strip_prefix('\r').unwrap_or(rest);
        rest.strip_prefix('\n').unwrap_or(rest).to_string()
    };
    content.right_stripped = stripped != content.value;
    content.value = stripped;
}

fn omit_left(body: &mut [Stmt], i: Option<usize>, multiple: bool) -> bool {
    let index = match i {
        Some(i) => i.checked_sub(1),
        None => body.len().checked_sub(1),
    };
    let Some(Stmt::Content(content)) = index.and_then(|index| body.get_mut(index)) else {
        return false;
    };
    if !multiple && content.left_stripped {
        return false;
    }
    let stripped = if multiple {
        content.value.trim_end_matches(is_js_space).to_string()
    } else {
        content.value.trim_end_matches([' ', '\t']).to_string()
    };
    content.left_stripped = stripped != content.value;
    content.value = stripped;
    content.left_stripped
}

fn control_program(program: &mut Program, is_root: bool) {
    let body = &mut program.body;
    for i in 0..body.len() {
        // Whether a statement stands on its own line reads the text around it as it
        // was written, which no stripping changes: Node reads it after the statement's
        // own control, which can only strip inside the statement.
        let prev = is_prev_whitespace(body, Some(i), is_root);
        let next = is_next_whitespace(body, Some(i), is_root);
        let strip = match &mut body[i] {
            Stmt::Content(_) => continue,
            Stmt::Mustache(mustache) => StripInfo {
                open: mustache.strip.open,
                close: mustache.strip.close,
                ..StripInfo::default()
            },
            Stmt::Block(block) => control_block(block, prev, next),
            Stmt::Partial(Partial { strip, .. }) | Stmt::Comment(strip) => StripInfo {
                open: strip.open,
                close: strip.close,
                inline_standalone: true,
                ..StripInfo::default()
            },
        };
        if strip.close {
            omit_right(body, Some(i), true);
        }
        if strip.open {
            omit_left(body, Some(i), true);
        }
        if strip.inline_standalone && prev && next {
            omit_right(body, Some(i), false);
            let stripped = omit_left(body, Some(i), false);
            let before = i.checked_sub(1).and_then(|before| body.get(before));
            if let (true, Some(Stmt::Content(content))) = (stripped, before) {
                let kept = content.original.trim_end_matches([' ', '\t']).len();
                let indent = content.original[kept..].to_string();
                if let Stmt::Partial(partial) = &mut body[i] {
                    partial.indent = indent;
                }
            }
        }
        if strip.open_standalone && prev {
            omit_left(body, Some(i), false);
        }
        if strip.close_standalone && next {
            omit_right(body, Some(i), false);
        }
    }
}

/// Calls `f` with the program an `{{else}}` opens: an inverse's own, or the first
/// of its chain's (`firstInverse`, which is also its `lastInverse`: a chain's
/// program holds one block, whose program is never a chain).
fn with_first_inverse<R>(inverse: &mut Program, f: impl FnOnce(&mut Program) -> R) -> R {
    let chained = inverse.chained;
    let first = match inverse.body.first_mut() {
        Some(Stmt::Block(block)) if chained => block.program.as_mut(),
        _ => None,
    };
    match first {
        Some(program) => f(program),
        None => f(inverse),
    }
}

/// A block's own whitespace control (`WhitespaceControl.BlockStatement`), and the
/// stripping inside it that its standing on its own lines calls for (`prev`, `next`:
/// what the program around it holds before and after it).
fn control_block(block: &mut Block, prev: bool, next: bool) -> StripInfo {
    if let Some(program) = block.program.as_mut() {
        control_program(program, false);
    }
    if let Some(inverse) = block.inverse.as_mut() {
        control_program(inverse, false);
    }
    let open_strip = block.open_strip;
    let close_strip = block.close_strip.unwrap_or_default();
    let inverse_strip = block.inverse_strip.unwrap_or_default();
    match (block.program.as_mut(), block.inverse.as_mut()) {
        (Some(program), Some(inverse)) => {
            let strip = with_first_inverse(inverse, |first| {
                let strip = StripInfo {
                    open: open_strip.open,
                    close: close_strip.close,
                    open_standalone: is_next_whitespace(&program.body, None, false),
                    close_standalone: is_prev_whitespace(&first.body, None, false),
                    inline_standalone: false,
                };
                if open_strip.close {
                    omit_right(&mut program.body, None, true);
                }
                if inverse_strip.open {
                    omit_left(&mut program.body, None, true);
                }
                if inverse_strip.close {
                    omit_right(&mut first.body, None, true);
                }
                if close_strip.open {
                    omit_left(&mut first.body, None, true);
                }
                if is_prev_whitespace(&program.body, None, false)
                    && is_next_whitespace(&first.body, None, false)
                {
                    omit_left(&mut program.body, None, false);
                    omit_right(&mut first.body, None, false);
                }
                strip
            });
            if strip.open_standalone && prev {
                omit_right(&mut program.body, None, false);
            }
            if strip.close_standalone && next {
                omit_left(&mut inverse.body, None, false);
            }
            strip
        }
        // An inverted block without `{{else}}` has only its inverse; every block has
        // one program or the other.
        (program, inverse) => program
            .or(inverse)
            .map_or_else(StripInfo::default, |program| {
                let strip = StripInfo {
                    open: open_strip.open,
                    close: close_strip.close,
                    open_standalone: is_next_whitespace(&program.body, None, false),
                    close_standalone: is_prev_whitespace(&program.body, None, false),
                    inline_standalone: false,
                };
                if open_strip.close {
                    omit_right(&mut program.body, None, true);
                }
                if close_strip.open {
                    omit_left(&mut program.body, None, true);
                }
                if strip.open_standalone && prev {
                    omit_right(&mut program.body, None, false);
                }
                if strip.close_standalone && next {
                    omit_left(&mut program.body, None, false);
                }
                strip
            }),
    }
}

// ============================================================================
// Templates, helpers, partials
// ============================================================================

/// A template, parsed and with its whitespace controlled, ready to render.
#[derive(Debug, Clone)]
pub struct Template {
    program: Program,
}

impl Template {
    /// `source` parsed as Handlebars parses a template.
    pub fn compile(source: &str) -> Result<Self, HandlebarsError> {
        let tokens = Lexer::new(source).tokens()?;
        let mut program = Parser { tokens, at: 0 }.parse_root()?;
        control_program(&mut program, true);
        Ok(Self { program })
    }
}

/// The partials a template may name (`Handlebars.registerPartial`).
pub trait Partials {
    /// The partial called `name`.
    fn partial(&self, name: &str) -> Option<&Template>;
}

impl Partials for BTreeMap<String, Template> {
    fn partial(&self, name: &str) -> Option<&Template> {
        self.get(name)
    }
}

/// The helpers a template may call (`Handlebars.registerHelper`), besides
/// Handlebars' own (`if`, `unless`, `each`, `with`, `lookup`, `log`).
pub trait Helpers {
    /// Whether a helper is called `name`.
    fn has(&self, name: &str) -> bool;
    /// Calls the helper called `name`.
    fn call<'a>(
        &self,
        name: &str,
        call: &HelperCall<'a, '_>,
    ) -> Result<JsValue<'a>, HandlebarsError>;
}

/// What a data frame holds under a name: a value (`@index`, `@root`), or an object a
/// helper keeps there and changes (`options.data[key] = ...`), shared by the frames
/// copied from it as JavaScript shares an object between them.
#[derive(Debug, Clone)]
enum DataEntry<'a> {
    Value(JsValue<'a>),
    Slot(Rc<RefCell<Value>>),
}

/// A data frame (`options.data`): what `@name` reads.
#[derive(Debug)]
struct DataFrame<'a> {
    entries: BTreeMap<String, DataEntry<'a>>,
    parent: Option<Rc<RefCell<DataFrame<'a>>>>,
}

type DataRef<'a> = Rc<RefCell<DataFrame<'a>>>;

/// `Utils.createFrame`: a copy of `data` that knows it as its parent.
fn create_frame<'a>(data: &DataRef<'a>) -> DataRef<'a> {
    Rc::new(RefCell::new(DataFrame {
        entries: data.borrow().entries.clone(),
        parent: Some(Rc::clone(data)),
    }))
}

fn data_get<'a>(data: &DataRef<'a>, name: &str) -> JsValue<'a> {
    match data.borrow().entries.get(name) {
        Some(DataEntry::Value(value)) => value.clone(),
        Some(DataEntry::Slot(slot)) => JsValue::Owned(Rc::new(slot.borrow().clone())),
        None => JsValue::Undefined,
    }
}

fn data_set<'a>(data: &DataRef<'a>, name: &str, value: JsValue<'a>) {
    data.borrow_mut()
        .entries
        .insert(name.to_string(), DataEntry::Value(value));
}

/// The inline partials (`{{#*inline "name"}}`) in scope.
#[derive(Debug)]
struct Inline<'a> {
    own: Vec<(String, &'a Program)>,
    parent: Option<Rc<Inline<'a>>>,
}

impl<'a> Inline<'a> {
    fn find(&self, name: &str) -> Option<&'a Program> {
        self.own
            .iter()
            .rev()
            .find(|(own, _)| own == name)
            .map(|(_, program)| *program)
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.find(name)))
    }
}

/// Where a program runs: its context, the contexts around it (`../`), its data
/// frame and the inline partials in scope.
#[derive(Debug, Clone)]
struct Frame<'a> {
    context: JsValue<'a>,
    depths: Rc<Vec<JsValue<'a>>>,
    data: DataRef<'a>,
    inline: Option<Rc<Inline<'a>>>,
}

/// A helper's call: its parameters, hash and `this`, its data frame, and the
/// programs of its block (`options.fn`, `options.inverse`).
pub struct HelperCall<'a, 'r> {
    name: &'r str,
    params: Vec<JsValue<'a>>,
    hash: Vec<(String, JsValue<'a>)>,
    this: JsValue<'a>,
    frame: &'r Frame<'a>,
    block: Option<(Option<&'a Program>, Option<&'a Program>)>,
    renderer: &'r Renderer<'a>,
}

impl std::fmt::Debug for HelperCall<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperCall")
            .field("name", &self.name)
            .field("params", &self.params)
            .field("hash", &self.hash)
            .field("is_block", &self.block.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> HelperCall<'a, '_> {
    /// The parameters, in order.
    pub fn params(&self) -> &[JsValue<'a>] {
        &self.params
    }

    /// The parameter at `index`, `undefined` when there is none.
    pub fn param(&self, index: usize) -> JsValue<'a> {
        self.params
            .get(index)
            .cloned()
            .unwrap_or(JsValue::Undefined)
    }

    /// The hash (`options.hash`), in its key order.
    pub fn hash(&self) -> &[(String, JsValue<'a>)] {
        &self.hash
    }

    /// The hash's value under `name`.
    pub fn hash_value(&self, name: &str) -> JsValue<'a> {
        self.hash
            .iter()
            .find(|(key, _)| key == name)
            .map_or(JsValue::Undefined, |(_, value)| value.clone())
    }

    /// The context the helper was called in (`this`).
    pub fn this(&self) -> JsValue<'a> {
        self.this.clone()
    }

    /// `options.data.root`: the variables the template was rendered with.
    pub fn root(&self) -> JsValue<'a> {
        data_get(&self.frame.data, "root")
    }

    /// What the data frame keeps under `name`, when it is an object a helper keeps.
    pub fn data_slot(&self, name: &str) -> Option<Rc<RefCell<Value>>> {
        match self.frame.data.borrow().entries.get(name) {
            Some(DataEntry::Slot(slot)) => Some(Rc::clone(slot)),
            _ => None,
        }
    }

    /// Keeps `slot` in the data frame under `name` (`options.data[name] = ...`).
    pub fn set_data_slot(&self, name: &str, slot: Rc<RefCell<Value>>) {
        self.frame
            .data
            .borrow_mut()
            .entries
            .insert(name.to_string(), DataEntry::Slot(slot));
    }

    /// `options.fn(context)`.
    pub fn render_block(&self, context: JsValue<'a>) -> Result<String, HandlebarsError> {
        let (program, _) = self
            .block
            .ok_or_else(|| type_error("options.fn is not a function"))?;
        self.renderer
            .run_block_program(program, context, None, self.frame)
    }

    /// `options.inverse(context)`.
    pub fn render_inverse(&self, context: JsValue<'a>) -> Result<String, HandlebarsError> {
        let (_, inverse) = self
            .block
            .ok_or_else(|| type_error("options.inverse is not a function"))?;
        self.renderer
            .run_block_program(inverse, context, None, self.frame)
    }
}

/// What JavaScript throws where Handlebars calls what is not a function.
fn type_error(message: &str) -> HandlebarsError {
    HandlebarsError::new(format!("TypeError: {message}"))
}

/// Handlebars' own helpers (`knownHelpers`).
const KNOWN_HELPERS: [&str; 8] = [
    "helperMissing",
    "blockHelperMissing",
    "each",
    "if",
    "unless",
    "with",
    "log",
    "lookup",
];

/// How deep programs may call each other before rendering stops, as a JavaScript
/// stack would (a partial that calls itself without end).
const MAX_DEPTH: usize = 128;

/// One render.
struct Renderer<'a> {
    partials: &'a dyn Partials,
    helpers: &'a dyn Helpers,
    /// `container.nullContext`: what a helper is called on when the context is
    /// `null` or `undefined`.
    null_context: Rc<Value>,
    depth: Cell<usize>,
}

/// What kind of call a head makes.
#[derive(Clone, Copy)]
enum CallKind<'a> {
    Mustache,
    Sexpr,
    Block(Option<&'a Program>, Option<&'a Program>),
}

/// `template` rendered with `context`, as `Handlebars.compile(source)(context)`
/// renders it with these partials and helpers registered.
pub fn render(
    template: &Template,
    context: &Value,
    partials: &dyn Partials,
    helpers: &dyn Helpers,
) -> Result<String, HandlebarsError> {
    let renderer = Renderer {
        partials,
        helpers,
        null_context: Rc::new(Value::Object(serde_json::Map::new())),
        depth: Cell::new(0),
    };
    let root = JsValue::Json(context);
    let data = Rc::new(RefCell::new(DataFrame {
        entries: BTreeMap::from([("root".to_string(), DataEntry::Value(root.clone()))]),
        parent: None,
    }));
    renderer.run_template(template, root, data, None)
}

/// `text` rendered as Node's `HandlebarsText.render` renders a sender's own text: as
/// it is when it holds no `{{`, else as a template. (Node holds back the middle of a
/// long run of plain text from Handlebars, whose regular expressions run out of
/// stack on one, and writes it back after: the same text this renders.)
pub fn render_text(
    text: &str,
    context: &Value,
    partials: &dyn Partials,
    helpers: &dyn Helpers,
) -> Result<String, HandlebarsError> {
    if !text.contains("{{") {
        return Ok(text.to_string());
    }
    render(&Template::compile(text)?, context, partials, helpers)
}

impl<'a> Renderer<'a> {
    fn run_template(
        &self,
        template: &'a Template,
        context: JsValue<'a>,
        data: DataRef<'a>,
        inline: Option<Rc<Inline<'a>>>,
    ) -> HbResult<String> {
        let frame = Frame {
            depths: Rc::new(vec![context.clone()]),
            context,
            data,
            inline,
        };
        self.run_program(&template.program, frame)
    }

    fn run_program(&self, program: &'a Program, mut frame: Frame<'a>) -> HbResult<String> {
        let depth = self.depth.get() + 1;
        if depth > MAX_DEPTH {
            return Err(HandlebarsError::new(
                "RangeError: Maximum call stack size exceeded",
            ));
        }
        self.depth.set(depth);
        let result = self.run_body(program, &mut frame);
        self.depth.set(depth - 1);
        result
    }

    fn run_body(&self, program: &'a Program, frame: &mut Frame<'a>) -> HbResult<String> {
        let mut own = Vec::new();
        for statement in &program.body {
            if let Stmt::Block(block) = statement {
                if block.is_decorator {
                    own.push(self.inline_partial(block, frame)?);
                }
            }
        }
        if !own.is_empty() {
            frame.inline = Some(Rc::new(Inline {
                own,
                parent: frame.inline.take(),
            }));
        }
        let mut out = String::new();
        for statement in &program.body {
            match statement {
                Stmt::Content(content) => out.push_str(&content.value),
                Stmt::Comment(_) => {}
                Stmt::Mustache(mustache) => {
                    let value = self.eval_call(&mustache.call, frame, CallKind::Mustache)?;
                    if mustache.escaped {
                        out.push_str(&escape_expression(&value));
                    } else {
                        out.push_str(&append_text(&value));
                    }
                }
                Stmt::Block(block) => {
                    if !block.is_decorator {
                        let kind = CallKind::Block(block.program.as_ref(), block.inverse.as_ref());
                        let value = self.eval_call(&block.call, frame, kind)?;
                        out.push_str(&append_text(&value));
                    }
                }
                Stmt::Partial(partial) => out.push_str(&self.run_partial(partial, frame)?),
            }
        }
        Ok(out)
    }

    /// A `{{#*inline "name"}}` block's name and program (a decorator's block always
    /// has one: `{{^*` does not lex).
    fn inline_partial(
        &self,
        block: &'a Block,
        frame: &Frame<'a>,
    ) -> HbResult<(String, &'a Program)> {
        if block.call.path.original != "inline" {
            return Err(unsupported("Decorators other than inline"));
        }
        let name = match block.call.params.first() {
            Some(expr) => self.eval_expr(expr, frame)?.to_js_string(),
            None => "undefined".to_string(),
        };
        Ok((name, block.program.as_ref().unwrap_or(&NO_PROGRAM)))
    }

    fn run_partial(&self, partial: &'a Partial, frame: &Frame<'a>) -> HbResult<String> {
        let mut context = match &partial.context {
            Some(expr) => self.eval_expr(expr, frame)?,
            None => frame.context.clone(),
        };
        if let Some(hash) = &partial.hash {
            context = JsValue::Extended(Rc::new(Extended {
                base: context,
                hash: self.eval_hash(hash, frame)?,
            }));
        }
        let inline = frame
            .inline
            .as_ref()
            .and_then(|inline| inline.find(&partial.name));
        let result = if let Some(program) = inline {
            let inner = Frame {
                depths: Rc::new(vec![context.clone()]),
                context,
                data: Rc::clone(&frame.data),
                inline: frame.inline.clone(),
            };
            self.run_program(program, inner)?
        } else {
            let template = self.partials.partial(&partial.name).ok_or_else(|| {
                HandlebarsError::new(format!("The partial {} could not be found", partial.name))
            })?;
            self.run_template(
                template,
                context,
                Rc::clone(&frame.data),
                frame.inline.clone(),
            )?
        };
        if partial.indent.is_empty() {
            return Ok(result);
        }
        let lines: Vec<&str> = result.split('\n').collect();
        let count = lines.len();
        let indented: Vec<String> = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                if line.is_empty() && i + 1 == count {
                    String::new()
                } else {
                    format!("{}{line}", partial.indent)
                }
            })
            .collect();
        Ok(indented.join("\n"))
    }

    fn eval_expr(&self, expr: &'a Expr, frame: &Frame<'a>) -> HbResult<JsValue<'a>> {
        match expr {
            Expr::Path(path) => Ok(self.lookup_path(path, frame, false)),
            Expr::Sub(call) => self.eval_call(call, frame, CallKind::Sexpr),
            Expr::Literal(value) => Ok(JsValue::Json(value)),
            Expr::Undefined => Ok(JsValue::Undefined),
        }
    }

    /// A hash as Handlebars builds it: an object literal of its pairs from the last,
    /// so a repeated key keeps its last place and its first value, and only that
    /// value is evaluated; the values evaluated in the literal's order. A pair whose
    /// value is the literal `undefined` is left out of the literal (`objectLiteral`
    /// skips a value written as `undefined`).
    fn eval_hash(
        &self,
        pairs: &'a [(String, Expr)],
        frame: &Frame<'a>,
    ) -> HbResult<Vec<(String, JsValue<'a>)>> {
        let mut literal: Vec<(&'a str, &'a Expr)> = Vec::with_capacity(pairs.len());
        for (key, expr) in pairs.iter().rev() {
            match literal.iter_mut().find(|(existing, _)| *existing == key) {
                Some(slot) => slot.1 = expr,
                None => literal.push((key, expr)),
            }
        }
        let mut hash = Vec::with_capacity(literal.len());
        for (key, expr) in literal {
            if !matches!(expr, Expr::Undefined) {
                hash.push((key.to_string(), self.eval_expr(expr, frame)?));
            }
        }
        Ok(hash)
    }

    /// A path's value: `@data`, `../` and `this` resolved, each segment an own
    /// property of the one before. With `falsy`, a falsy value ends the walk (a
    /// helper's name looked up in the context, and every `@data` path); without,
    /// only `null` and `undefined`.
    fn lookup_path(&self, path: &PathExpr, frame: &Frame<'a>, falsy: bool) -> JsValue<'a> {
        if path.data {
            let mut data = Some(Rc::clone(&frame.data));
            for _ in 0..path.depth {
                data = data.and_then(|d| d.borrow().parent.clone());
            }
            let Some(data) = data else {
                return JsValue::Undefined;
            };
            let mut parts = path.parts.iter();
            let mut current = parts
                .next()
                .map_or(JsValue::Undefined, |first| data_get(&data, first));
            for part in parts {
                if !current.is_truthy() {
                    return current;
                }
                current = current.lookup(part);
            }
            return current;
        }
        let mut current = if path.depth == 0 {
            frame.context.clone()
        } else {
            frame
                .depths
                .get(path.depth)
                .cloned()
                .unwrap_or(JsValue::Undefined)
        };
        for part in &path.parts {
            let stops = if falsy {
                !current.is_truthy()
            } else {
                current.is_nullish()
            };
            if stops {
                return current;
            }
            current = current.lookup(part);
        }
        current
    }

    /// What a helper is called on (`this`): the context, or the null context when the
    /// context is `null` or `undefined`.
    fn call_context(&self, context: &JsValue<'a>) -> JsValue<'a> {
        if context.is_nullish() {
            JsValue::Owned(Rc::clone(&self.null_context))
        } else {
            context.clone()
        }
    }

    fn is_null_context(&self, value: &JsValue<'a>) -> bool {
        matches!(value, JsValue::Owned(owned) if Rc::ptr_eq(owned, &self.null_context))
    }

    /// A call's parameters and hash, evaluated in that order.
    fn helper_call<'r>(
        &'r self,
        call: &'a Call,
        frame: &'r Frame<'a>,
        block: Option<(Option<&'a Program>, Option<&'a Program>)>,
        this: JsValue<'a>,
    ) -> HbResult<HelperCall<'a, 'r>> {
        let mut params = Vec::with_capacity(call.params.len());
        for param in &call.params {
            params.push(self.eval_expr(param, frame)?);
        }
        let hash = match &call.hash {
            Some(pairs) => self.eval_hash(pairs, frame)?,
            None => Vec::new(),
        };
        Ok(HelperCall {
            name: &call.path.original,
            params,
            hash,
            this,
            frame,
            block,
            renderer: self,
        })
    }

    /// A mustache, block or sub-expression, classified as Handlebars' compiler
    /// classifies it (`classifySexpr`) and called as its runtime calls it: a helper
    /// (`invokeHelper`, `invokeKnownHelper`), a name that may be a helper or a value
    /// (`invokeAmbiguous`), or a value; a block on a value goes to
    /// `blockHelperMissing`.
    fn eval_call(
        &self,
        call: &'a Call,
        frame: &Frame<'a>,
        kind: CallKind<'a>,
    ) -> HbResult<JsValue<'a>> {
        let path = &call.path;
        let first = path.parts.first().map(String::as_str);
        let simple = path.is_simple();
        let mut is_helper =
            matches!(kind, CallKind::Sexpr) || !call.params.is_empty() || call.hash.is_some();
        let eligible = is_helper || simple;
        let known = first.is_some_and(|name| KNOWN_HELPERS.contains(&name));
        if eligible && !is_helper && known {
            is_helper = true;
        }
        let block = match kind {
            CallKind::Block(program, inverse) => Some((program, inverse)),
            _ => None,
        };
        let this = self.call_context(&frame.context);
        if is_helper {
            let helper_call = self.helper_call(call, frame, block, this)?;
            if let Some(name) = first.filter(|_| known) {
                return self.call_known(name, &helper_call);
            }
            if simple && self.helpers.has(&path.original) {
                return self.helpers.call(&path.original, &helper_call);
            }
            if self.lookup_path(path, frame, true).is_truthy() {
                return Err(type_error(&format!("{} is not a function", path.original)));
            }
            return helper_missing(&helper_call);
        }
        if let Some(name) = first.filter(|name| eligible && self.helpers.has(name)) {
            let helper_call = self.helper_call(call, frame, block, this)?;
            return self.helpers.call(name, &helper_call);
        }
        let mut value = self.lookup_path(path, frame, false);
        if eligible && value.is_nullish() {
            value = JsValue::Undefined;
        }
        if block.is_none() {
            return Ok(value);
        }
        let helper_call = self.helper_call(call, frame, block, frame.context.clone())?;
        self.block_helper_missing(value, &helper_call)
    }

    fn call_known(&self, name: &str, call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
        match name {
            "if" | "unless" => {
                if call.params.len() != 1 {
                    return Err(HandlebarsError::new(format!(
                        "#{name} requires exactly one argument"
                    )));
                }
                let conditional = call.param(0);
                let include_zero = call.hash_value("includeZero").is_truthy();
                let falsy = (!include_zero && !conditional.is_truthy()) || conditional.is_empty();
                let rendered = if falsy == (name == "unless") {
                    call.render_block(call.this())?
                } else {
                    call.render_inverse(call.this())?
                };
                Ok(JsValue::string(rendered))
            }
            "with" => {
                if call.params.len() != 1 {
                    return Err(HandlebarsError::new("#with requires exactly one argument"));
                }
                let context = call.param(0);
                let rendered = if context.is_empty() {
                    call.render_inverse(call.this())?
                } else {
                    call.render_block(context)?
                };
                Ok(JsValue::string(rendered))
            }
            "each" => {
                if call.params.len() != 1 {
                    if call.params.len() < 2 || !call.param(1).is_truthy() {
                        return Err(HandlebarsError::new("Must pass iterator to #each"));
                    }
                    return Err(type_error("fn is not a function"));
                }
                self.each(call.param(0), call)
            }
            "lookup" => {
                let object = call.param(0);
                if !call.params.is_empty() && !object.is_truthy() {
                    return Ok(object);
                }
                if call.params.len() != 2 {
                    return Err(type_error(
                        "Cannot read properties of undefined (reading 'lookupProperty')",
                    ));
                }
                Ok(object.lookup(&call.param(1).to_js_string()))
            }
            "log" => Ok(JsValue::Undefined),
            _ => Err(type_error(
                "Cannot read properties of undefined (reading 'call')",
            )),
        }
    }

    /// `blockHelperMissing`: a block named after a value that is no helper.
    fn block_helper_missing(
        &self,
        context: JsValue<'a>,
        call: &HelperCall<'a, '_>,
    ) -> HbResult<JsValue<'a>> {
        if context.as_json() == Some(&Value::Bool(true)) {
            return Ok(JsValue::string(call.render_block(call.this())?));
        }
        if context.is_nullish() || context.as_json() == Some(&Value::Bool(false)) {
            return Ok(JsValue::string(call.render_inverse(call.this())?));
        }
        if let Some(items) = context.as_json().and_then(Value::as_array) {
            if items.is_empty() {
                return Ok(JsValue::string(call.render_inverse(call.this())?));
            }
            return self.each(context, call);
        }
        Ok(JsValue::string(call.render_block(context)?))
    }

    /// `each`: the block once for each item of an array or each key of an object, with
    /// `@index`, `@key`, `@first` and `@last`; the inverse when there is none.
    fn each(&self, context: JsValue<'a>, call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
        let items: Vec<(JsValue<'a>, JsValue<'a>)> = match (&context, context.as_json()) {
            (_, Some(Value::Array(items))) => (0..items.len())
                .map(|i| (JsValue::number(i as f64), context.lookup(&i.to_string())))
                .collect(),
            (_, Some(Value::Object(_))) | (JsValue::Safe(_) | JsValue::Extended(_), _) => context
                .keys()
                .into_iter()
                .map(|key| (JsValue::string(key.clone()), context.lookup(&key)))
                .collect(),
            _ => Vec::new(),
        };
        let Some((program, _)) = call.block else {
            return Err(type_error(if items.is_empty() {
                "inverse is not a function"
            } else {
                "fn is not a function"
            }));
        };
        if items.is_empty() {
            return Ok(JsValue::string(call.render_inverse(call.this())?));
        }
        let data = create_frame(&call.frame.data);
        let total = items.len();
        let mut rendered = String::new();
        for (index, (key, value)) in items.into_iter().enumerate() {
            data_set(&data, "key", key);
            data_set(&data, "index", JsValue::number(index as f64));
            data_set(&data, "first", JsValue::boolean(index == 0));
            data_set(&data, "last", JsValue::boolean(index + 1 == total));
            rendered.push_str(&self.run_block_program(
                program,
                value,
                Some(Rc::clone(&data)),
                call.frame,
            )?);
        }
        Ok(JsValue::string(rendered))
    }

    /// A block's program called with `context` (`options.fn(context, { data })`):
    /// nothing for a block without one (`noop`). The context is pushed onto the
    /// contexts `../` reads unless it is the one the program was called in.
    fn run_block_program(
        &self,
        program: Option<&'a Program>,
        context: JsValue<'a>,
        data: Option<DataRef<'a>>,
        frame: &Frame<'a>,
    ) -> HbResult<String> {
        let Some(program) = program else {
            return Ok(String::new());
        };
        let keeps_depths = frame.depths.first().is_some_and(|current| {
            context.loosely_equals(current)
                || (self.is_null_context(&context) && current.as_json() == Some(&Value::Null))
        });
        let depths = if keeps_depths {
            Rc::clone(&frame.depths)
        } else {
            let mut depths = Vec::with_capacity(frame.depths.len() + 1);
            depths.push(context.clone());
            depths.extend(frame.depths.iter().cloned());
            Rc::new(depths)
        };
        let inner = Frame {
            context,
            depths,
            data: data.unwrap_or_else(|| Rc::clone(&frame.data)),
            inline: frame.inline.clone(),
        };
        self.run_program(program, inner)
    }
}

/// `helperMissing`: nothing for a name called without parameters, an error for one
/// called with them.
fn helper_missing<'a>(call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
    if call.params.is_empty() {
        Ok(JsValue::Undefined)
    } else {
        Err(HandlebarsError::new(format!(
            "Missing helper: \"{}\"",
            call.name
        )))
    }
}
