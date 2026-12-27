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

pub(super) use serde_json::Value;
pub(super) use std::cell::{Cell, RefCell};
pub(super) use std::collections::BTreeMap;
pub(super) use std::rc::Rc;

mod parser;
mod runtime;
#[cfg(test)]
mod typed_text;

use parser::*;
pub use runtime::*;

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
    #[cfg(any(test, feature = "testkit"))]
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

/// A number as JavaScript writes it (`ou_config::js::number_to_string`).
pub fn js_number_to_string(value: f64) -> String {
    ou_config::js::number_to_string(value)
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

/// Whether `c` is whitespace to a JavaScript regular expression (`ou_config::js::is_whitespace`).
pub fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `Number(text)`: a decimal, hexadecimal, octal or binary literal between spaces, or
/// `Infinity`; an empty text is `0`, anything else `NaN`.
fn string_to_number(text: &str) -> f64 {
    ou_config::js::number(text)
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

/// `text` with the seven characters `Handlebars.Utils.escapeExpression` escapes
/// (`&`, `<`, `>`, `"`, `'` as `&#x27;`, `` ` `` as `&#x60;`, `=` as `&#x3D;`).
///
/// Kept distinct from [`ou_config::escape::escape_html`] because Handlebars.js
/// emits `&#x27;` rather than `&#39;` and also escapes backticks and `=`.
pub fn escape_html(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;

    for (i, &b) in bytes.iter().enumerate() {
        let replacement = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#x27;",
            b'`' => "&#x60;",
            b'=' => "&#x3D;",
            _ => continue,
        };
        out.push_str(&text[pending..i]);
        out.push_str(replacement);
        pending = i + 1;
    }

    if pending == 0 {
        return text.to_owned();
    }
    out.push_str(&text[pending..]);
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
