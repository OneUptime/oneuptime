//! JSON as `JSON.stringify` writes it and `JSON.parse` reads it, held to
//! the memory the run has left while it is made: a value can print far
//! larger than it is held (indentation grows with depth), and a text can
//! read into far more than it takes (each `0,` of an array is two bytes of
//! text and a slot of dozens), so neither is built in full before it is
//! checked.

use crate::error::SandboxError;
use crate::host::MemoryTracker;
use crate::js::clock;
use crate::js::date;
use crate::js::heap::{self, JsObjectData, OBJECT_ENTRY_BYTES};
use crate::js::value::{
    is_symbol_property_key, nesting_too_deep, number_to_js_string, JsValue, NativeHandle,
    MAX_VALUE_DEPTH,
};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::mem::size_of;

/// Why [`stringify_into`] stopped before finishing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StringifyError {
    /// The text was cut at its byte limit.
    TooLong,
    /// A circular array or object reference was encountered.
    Circular,
    /// A BigInt value cannot be serialized to JSON.
    BigInt,
    /// The script's time is over.
    Over(SandboxError),
}

impl StringifyError {
    /// The error `JSON.stringify` fails with, whose text had `room` bytes of
    /// the memory of `memory`.
    pub fn into_sandbox_error(self, memory: &MemoryTracker, room: usize) -> SandboxError {
        match self {
            Self::TooLong => memory.out_of_room(room.saturating_add(1)),
            Self::Circular => SandboxError::RuntimeError(
                "TypeError: Converting circular structure to JSON".to_string(),
            ),
            Self::BigInt => SandboxError::RuntimeError(
                "TypeError: Do not know how to serialize a BigInt".to_string(),
            ),
            Self::Over(error) => error,
        }
    }
}

/// `JSON.stringify(value, null, space)`'s gap: up to 10 spaces for a number,
/// the first 10 characters (UTF-16 code units) of a string, none otherwise.
pub fn gap_of(space: Option<&JsValue>) -> String {
    match space {
        Some(JsValue::Number(count)) if *count >= 1.0 => " ".repeat(count.min(10.0) as usize),
        Some(JsValue::String(text)) => {
            let mut units = 0;
            text.chars()
                .take_while(|character| {
                    units += character.len_utf16();
                    units <= 10
                })
                .collect()
        }
        _ => String::new(),
    }
}

/// `JSON.stringify(value, null, gap)` written into `out`, which may grow to
/// at most `limit` bytes. `Ok(false)` if the value has no JSON text
/// (undefined, a function), where `JSON.stringify` returns undefined.
/// `Err(TooLong)` once the text passes `limit`; `out` then holds as much of
/// its start as fits.
pub fn stringify_into(
    out: &mut String,
    value: &JsValue,
    gap: &str,
    limit: usize,
) -> Result<bool, StringifyError> {
    stringify_with_whitelist(out, value, None, gap, limit)
}

/// The only names that a `JSON.stringify` writes of an object, each once and in their order.
#[derive(Debug)]
pub struct Whitelist<'a> {
    names: Vec<&'a str>,
    places: HashMap<&'a str, usize>,
}

impl<'a> Whitelist<'a> {
    /// The names of a list, of which one may be there again and again.
    pub fn new(given: impl Iterator<Item = &'a str>) -> Result<Self, SandboxError> {
        let (mut names, mut places) = (Vec::new(), HashMap::new());
        for name in given {
            clock::read(name.len())?;
            if let Entry::Vacant(place) = places.entry(name) {
                place.insert(names.len());
                names.push(name);
            }
        }
        Ok(Self { names, places })
    }

    /// What `object` has under these names. The shorter of the two is gone through: there may be
    /// as many names as there are objects.
    pub fn entries_of<'o>(
        &self,
        object: &'o JsObjectData,
    ) -> Result<Vec<(&'a str, &'o JsValue)>, SandboxError> {
        if self.names.len() <= object.len() {
            let mut entries = Vec::new();
            for name in &self.names {
                clock::read(name.len())?;
                entries.extend(object.get(name).map(|value| (*name, value)));
            }
            return Ok(entries);
        }
        let mut found = Vec::new();
        for (key, entry) in object.properties() {
            clock::read(key.len())?;
            if let Some(place) = self.places.get(key.as_ref()) {
                found.push((*place, &entry.value));
            }
        }
        found.sort_unstable_by_key(|(place, _)| *place);
        let found = found.into_iter();
        Ok(found
            .filter_map(|(place, value)| Some((*self.names.get(place)?, value)))
            .collect())
    }
}

/// `JSON.stringify(value, whitelist, gap)` written into `out`, optionally
/// restricting object property keys to `whitelist` (in whitelist order).
pub fn stringify_with_whitelist(
    out: &mut String,
    value: &JsValue,
    whitelist: Option<&Whitelist<'_>>,
    gap: &str,
    limit: usize,
) -> Result<bool, StringifyError> {
    Writer {
        out,
        whitelist,
        gap,
        indent: String::new(),
        limit,
        visited: Vec::new(),
    }
    .value(value)
}

/// Whether `JSON.stringify` writes `value` at all: an object skips a property
/// without JSON text, and an array writes null in its place.
fn has_json_text(value: &JsValue) -> bool {
    match value {
        JsValue::Undefined | JsValue::Symbol(_) | JsValue::Function(_) | JsValue::Class(_) => false,
        JsValue::Native(handle) => matches!(
            handle,
            NativeHandle::Date(_)
                | NativeHandle::Map(_)
                | NativeHandle::Set(_)
                | NativeHandle::WeakMap(_)
                | NativeHandle::WeakSet(_)
                | NativeHandle::ArrayBuffer(_)
                | NativeHandle::TypedArray(_)
                | NativeHandle::DataView(_)
                | NativeHandle::Proxy(_)
        ),
        _ => true,
    }
}

struct Writer<'a> {
    out: &'a mut String,
    whitelist: Option<&'a Whitelist<'a>>,
    gap: &'a str,
    indent: String,
    limit: usize,
    visited: Vec<usize>,
}

impl Writer<'_> {
    /// Appends `text`, or as much of it as fits before failing.
    fn push(&mut self, text: &str) -> Result<(), StringifyError> {
        let room = self.limit.saturating_sub(self.out.len());
        if !heap::may_write(self.out.len().saturating_add(text.len())) {
            return Err(StringifyError::TooLong);
        }
        if text.len() <= room {
            self.out.push_str(text);
            return Ok(());
        }
        let mut end = room;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.out.push_str(&text[..end]);
        Err(StringifyError::TooLong)
    }

    /// Counts so many items or properties that are walked through.
    fn walk(&self, parts: usize) -> Result<(), StringifyError> {
        clock::walk(parts).map_err(StringifyError::Over)
    }

    fn value(&mut self, value: &JsValue) -> Result<bool, StringifyError> {
        self.walk(1)?;
        match value {
            JsValue::Undefined | JsValue::Symbol(_) | JsValue::Function(_) | JsValue::Class(_) => {
                return Ok(false)
            }
            JsValue::BigInt(_) => return Err(StringifyError::BigInt),
            JsValue::RegExp(_)
            | JsValue::Promise(_)
            | JsValue::Native(
                NativeHandle::Map(_)
                | NativeHandle::Set(_)
                | NativeHandle::WeakMap(_)
                | NativeHandle::WeakSet(_)
                | NativeHandle::ArrayBuffer(_)
                | NativeHandle::DataView(_),
            ) => self.push("{}")?,
            JsValue::Native(NativeHandle::Proxy(p)) => return self.value(&p.target),
            JsValue::Native(NativeHandle::TypedArray(ta)) => {
                let bytes = ta.buffer.lock().clone();
                let outer = self.indent.len();
                self.indent.push_str(self.gap);
                for index in 0..ta.length {
                    self.push(if index == 0 { "{" } else { "," })?;
                    self.line_break()?;
                    self.quoted(&index.to_string())?;
                    self.push(if self.gap.is_empty() { ":" } else { ": " })?;
                    let elem = ta.kind.read_element(&bytes, ta.byte_offset, index);
                    self.value(&elem)?;
                }
                self.indent.truncate(outer);
                if ta.length == 0 {
                    self.push("{}")?;
                } else {
                    self.line_break()?;
                    self.push("}")?;
                }
            }
            JsValue::Null => self.push("null")?,
            JsValue::Bool(true) => self.push("true")?,
            JsValue::Bool(false) => self.push("false")?,
            JsValue::Number(number) if number.is_finite() => {
                self.push(&number_to_js_string(*number))?;
            }
            JsValue::Number(_) => self.push("null")?,
            JsValue::String(text) => self.quoted(text)?,
            // A Uint8Array is an object of its bytes, by index.
            JsValue::Bytes(bytes) => {
                let outer = self.indent.len();
                self.indent.push_str(self.gap);
                for (index, byte) in bytes.iter().enumerate() {
                    self.push(if index == 0 { "{" } else { "," })?;
                    self.line_break()?;
                    self.quoted(&index.to_string())?;
                    self.push(if self.gap.is_empty() { ":" } else { ": " })?;
                    self.push(&byte.to_string())?;
                }
                self.indent.truncate(outer);
                if bytes.is_empty() {
                    self.push("{}")?;
                } else {
                    self.line_break()?;
                    self.push("}")?;
                }
            }
            // A date is written by its `toJSON`: its ISO string, or null.
            JsValue::Native(NativeHandle::Date(time)) => match date::iso_string(*time.lock()) {
                Some(iso) => self.quoted(&iso)?,
                None => self.push("null")?,
            },
            JsValue::Native(_) => return Ok(false),
            JsValue::Array(cell) => {
                let addr = cell.addr();
                if self.visited.contains(&addr) {
                    return Err(StringifyError::Circular);
                }
                self.visited.push(addr);
                // Nothing in it locks it again, as below.
                let list = cell.lock();
                let items = &list.items;
                if items.is_empty() {
                    self.push("[]")?;
                } else {
                    self.push("[")?;
                    let outer = self.indent.len();
                    self.indent.push_str(self.gap);
                    for (index, item) in items.iter().enumerate() {
                        if index > 0 {
                            self.push(",")?;
                        }
                        self.line_break()?;
                        if !self.value(item)? {
                            self.push("null")?;
                        }
                    }
                    self.indent.truncate(outer);
                    self.line_break()?;
                    self.push("]")?;
                }
                self.visited.pop();
            }
            JsValue::Object(cell) => {
                let addr = cell.addr();
                if self.visited.contains(&addr) {
                    return Err(StringifyError::Circular);
                }
                self.visited.push(addr);
                // Nothing in it locks it again: a value it is part of itself is circular.
                let object = cell.lock();
                let entries: Vec<(Cow<'_, str>, &JsValue)> = match self.whitelist {
                    Some(names) => {
                        let entries = names.entries_of(&object).map_err(StringifyError::Over)?;
                        entries
                            .into_iter()
                            .map(|(name, item)| (Cow::Borrowed(name), item))
                            .collect()
                    }
                    None => {
                        let entries = object.properties().filter(|(key, entry)| {
                            entry.enumerable && !is_symbol_property_key(key)
                        });
                        entries.map(|(key, entry)| (key, &entry.value)).collect()
                    }
                };
                self.walk(entries.len())?;
                let outer = self.indent.len();
                self.indent.push_str(self.gap);
                let mut written = 0;
                for (key, item) in entries.iter().filter(|(_, item)| has_json_text(item)) {
                    self.push(if written == 0 { "{" } else { "," })?;
                    self.line_break()?;
                    self.quoted(key)?;
                    self.push(if self.gap.is_empty() { ":" } else { ": " })?;
                    self.value(item)?;
                    written += 1;
                }
                self.indent.truncate(outer);
                if written == 0 {
                    self.push("{}")?;
                } else {
                    self.line_break()?;
                    self.push("}")?;
                }
                self.visited.pop();
            }
        }
        Ok(true)
    }

    /// A new line at the current indentation, when there is a gap.
    fn line_break(&mut self) -> Result<(), StringifyError> {
        if self.gap.is_empty() {
            return Ok(());
        }
        self.push("\n")?;
        let indent = std::mem::take(&mut self.indent);
        let pushed = self.push(&indent);
        self.indent = indent;
        pushed
    }

    /// `text` as a JSON string (`QuoteJSONString`): quotes, backslashes and
    /// control characters escaped, everything else as it is.
    fn quoted(&mut self, text: &str) -> Result<(), StringifyError> {
        self.push("\"")?;
        let mut plain_from = 0;
        for (at, character) in text.char_indices() {
            let escape = match character {
                '"' => "\\\"".to_string(),
                '\\' => "\\\\".to_string(),
                '\u{8}' => "\\b".to_string(),
                '\u{c}' => "\\f".to_string(),
                '\n' => "\\n".to_string(),
                '\r' => "\\r".to_string(),
                '\t' => "\\t".to_string(),
                control if u32::from(control) < 0x20 => format!("\\u{:04x}", u32::from(control)),
                _ => continue,
            };
            self.push(&text[plain_from..at])?;
            self.push(&escape)?;
            plain_from = at + character.len_utf8();
        }
        self.push(&text[plain_from..])?;
        self.push("\"")
    }
}

/// Why [`parse`] read no value.
#[derive(Debug)]
pub enum ParseError {
    /// The text is not JSON: V8's message for what is wrong with it.
    Syntax(String),
    /// The value would take the run past its memory, or nest deeper than a
    /// value may.
    Limit(SandboxError),
}

impl ParseError {
    /// The error `JSON.parse` fails with.
    pub fn into_sandbox_error(self) -> SandboxError {
        match self {
            Self::Syntax(message) => SandboxError::RuntimeError(format!("SyntaxError: {message}")),
            Self::Limit(error) => error,
        }
    }
}

/// `JSON.parse(text)`: the value `text` writes, or V8's SyntaxError for it.
///
/// The value is held to `memory` while it is read: each string, array and
/// object is charged as it is completed, and the arrays and objects still
/// open are counted against what is left before they grow. Nesting is held
/// to [`MAX_VALUE_DEPTH`], as a variable's is; V8 reads deeper texts.
/// A lone surrogate written as an escape (`"\ud800"`), which a Rust string
/// cannot hold, reads as U+FFFD.
pub fn parse(text: &str, memory: &MemoryTracker) -> Result<JsValue, ParseError> {
    Reader {
        text,
        at: 0,
        memory,
        open_bytes: 0,
    }
    .read()
}

/// The characters of context V8 quotes around an unexpected token.
const CONTEXT: usize = 10;

/// An array or object [`Reader`] has started and not yet closed, with the
/// bytes it holds, which are charged when it closes.
enum Open {
    Array {
        items: Vec<JsValue>,
        bytes: usize,
    },
    Object {
        entries: JsObjectData,
        /// The name of the property whose value is being read.
        key: String,
        bytes: usize,
    },
}

/// Reads JSON as V8's `JsonParser` does, with its messages for what it
/// cannot read.
struct Reader<'a> {
    text: &'a str,
    /// Byte offset of the next character.
    at: usize,
    memory: &'a MemoryTracker,
    /// Bytes the arrays and objects still open hold.
    open_bytes: usize,
}

impl Reader<'_> {
    fn read(mut self) -> Result<JsValue, ParseError> {
        let mut open: Vec<Open> = Vec::new();
        'value: loop {
            self.skip_whitespace();
            let mut value = match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    JsValue::string(self.string()?)
                }
                Some(b'-' | b'0'..=b'9') => JsValue::Number(self.number()?),
                Some(bracket @ (b'[' | b'{')) => {
                    if open.len() >= MAX_VALUE_DEPTH {
                        return Err(ParseError::Limit(nesting_too_deep()));
                    }
                    self.at += 1;
                    if bracket == b'[' {
                        if self.check(b']') {
                            JsValue::array(Vec::new())
                        } else {
                            open.push(Open::Array {
                                items: Vec::new(),
                                bytes: 0,
                            });
                            continue 'value;
                        }
                    } else if self.check(b'}') {
                        JsValue::empty_object()
                    } else {
                        let key = self.property_name("Expected property name or '}' in JSON")?;
                        open.push(Open::Object {
                            entries: JsObjectData::new(),
                            key,
                            bytes: 0,
                        });
                        continue 'value;
                    }
                }
                Some(b't') => self.literal("true", JsValue::Bool(true))?,
                Some(b'f') => self.literal("false", JsValue::Bool(false))?,
                Some(b'n') => self.literal("null", JsValue::Null)?,
                _ => return Err(self.unexpected_character()),
            };
            // Put the value where it belongs, closing what it completes.
            loop {
                self.memory
                    .ensure_room(self.open_bytes)
                    .map_err(ParseError::Limit)?;
                match open.pop() {
                    None => {
                        self.skip_whitespace();
                        if self.peek().is_some() {
                            return Err(
                                self.at_position("Unexpected non-whitespace character after JSON")
                            );
                        }
                        return Ok(value);
                    }
                    Some(Open::Array {
                        mut items,
                        mut bytes,
                    }) => {
                        if items.len() == items.capacity() {
                            // Grown only when the room for it is there.
                            let before = items.capacity();
                            let more = before.max(4);
                            self.memory
                                .ensure_room(
                                    self.open_bytes
                                        .saturating_add(more.saturating_mul(size_of::<JsValue>())),
                                )
                                .map_err(ParseError::Limit)?;
                            items.reserve_exact(more);
                            let grown = (items.capacity() - before) * size_of::<JsValue>();
                            bytes += grown;
                            self.open_bytes += grown;
                        }
                        items.push(value);
                        if self.check(b',') {
                            open.push(Open::Array { items, bytes });
                            continue 'value;
                        }
                        self.expect(b']', "Expected ',' or ']' after array element in JSON")?;
                        self.open_bytes -= bytes;
                        value = JsValue::array(items);
                    }
                    Some(Open::Object {
                        mut entries,
                        key,
                        mut bytes,
                    }) => {
                        let entry = OBJECT_ENTRY_BYTES;
                        // A repeated name keeps its first key, with the last value.
                        if entries.insert(key, value).is_none() {
                            bytes += entry;
                            self.open_bytes += entry;
                        }
                        if self.check(b',') {
                            let key =
                                self.property_name("Expected double-quoted property name in JSON")?;
                            open.push(Open::Object {
                                entries,
                                key,
                                bytes,
                            });
                            continue 'value;
                        }
                        self.expect(b'}', "Expected ',' or '}' after property value in JSON")?;
                        self.open_bytes -= bytes;
                        entries.fit();
                        value = JsValue::object_data(entries);
                    }
                }
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// JSON's whitespace: space, tab, line feed and carriage return.
    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// Steps past `byte` if it comes next, after any whitespace.
    fn check(&mut self, byte: u8) -> bool {
        self.skip_whitespace();
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
        }
        found
    }

    /// Steps past `byte`, which must come next; `what` is V8's message if
    /// it does not.
    fn expect(&mut self, byte: u8, what: &str) -> Result<(), ParseError> {
        if self.peek() != Some(byte) {
            return Err(self.at_position(what));
        }
        self.at += 1;
        Ok(())
    }

    /// A property's name and the colon after it; `what` is V8's message if
    /// no name comes next.
    fn property_name(&mut self, what: &str) -> Result<String, ParseError> {
        self.skip_whitespace();
        if self.peek() != Some(b'"') {
            return Err(self.at_position(what));
        }
        self.at += 1;
        let key = self.string()?;
        self.skip_whitespace();
        self.expect(b':', "Expected ':' after property name in JSON")?;
        Ok(key)
    }

    /// The rest of the literal `word`, whose first letter is next.
    fn literal(&mut self, word: &str, value: JsValue) -> Result<JsValue, ParseError> {
        for letter in word.bytes().skip(1) {
            self.at += 1;
            if self.peek() != Some(letter) {
                return Err(self.unexpected_character());
            }
        }
        self.at += 1;
        Ok(value)
    }

    fn skip_digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
    }

    /// The number that starts next.
    fn number(&mut self) -> Result<f64, ParseError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.at += 1;
                // A leading zero stands alone.
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.at_position("Unexpected number in JSON"));
                }
            }
            Some(b'1'..=b'9') => self.skip_digits(),
            _ => return Err(self.at_position("No number after minus sign in JSON")),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.at_position("Unterminated fractional number in JSON"));
            }
            self.skip_digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.at_position("Exponent part is missing a number in JSON"));
            }
            self.skip_digits();
        }
        // JSON's number grammar is a subset of what Rust reads, with the
        // same rounding; past the largest double it is Infinity, as in V8.
        Ok(self
            .text
            .get(start..self.at)
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(f64::NAN))
    }

    /// The rest of a string whose opening quote is behind, up to and past
    /// its closing quote.
    fn string(&mut self) -> Result<String, ParseError> {
        let mut out = String::new();
        let mut plain_from = self.at;
        loop {
            match self.peek() {
                None => return Err(self.at_position("Unterminated string in JSON")),
                Some(b'"') => {
                    out.push_str(self.text.get(plain_from..self.at).unwrap_or_default());
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    out.push_str(self.text.get(plain_from..self.at).unwrap_or_default());
                    self.at += 1;
                    self.escape(&mut out)?;
                    plain_from = self.at;
                }
                Some(0..=0x1f) => {
                    return Err(self.at_position("Bad control character in string literal in JSON"));
                }
                Some(_) => self.at += 1,
            }
        }
    }

    /// The escape whose backslash is behind, into `out`.
    fn escape(&mut self, out: &mut String) -> Result<(), ParseError> {
        let Some(letter) = self
            .text
            .get(self.at..)
            .and_then(|rest| rest.chars().next())
        else {
            return Err(end_of_input());
        };
        let character = match letter {
            '"' | '\\' | '/' => letter,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let unit = self.hex_unit()?;
                let low = (0xd800..0xdc00)
                    .contains(&unit)
                    .then(|| self.low_surrogate_next())
                    .flatten();
                let code = match low {
                    Some(low) => {
                        self.at += 6;
                        0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00)
                    }
                    None => unit,
                };
                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                return Ok(());
            }
            _ if u32::from(letter) <= 0xff => {
                return Err(self.at_position("Bad escaped character in JSON"));
            }
            _ => return Err(self.unexpected_token()),
        };
        out.push(character);
        self.at += 1;
        Ok(())
    }

    /// The four hex digits after the `u` of `\u` next, stepping past them.
    fn hex_unit(&mut self) -> Result<u32, ParseError> {
        let mut unit = 0;
        for _ in 0..4 {
            self.at += 1;
            let Some(digit) = self.peek().and_then(|byte| char::from(byte).to_digit(16)) else {
                return Err(self.at_position("Bad Unicode escape in JSON"));
            };
            unit = unit * 16 + digit;
        }
        self.at += 1;
        Ok(unit)
    }

    /// The low surrogate a `\uDC00`-`\uDFFF` escape next writes, if one does.
    fn low_surrogate_next(&self) -> Option<u32> {
        let escape = self.text.as_bytes().get(self.at..self.at + 6)?;
        let digits = escape.strip_prefix(b"\\u")?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let unit = u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
        (0xdc00..0xe000).contains(&unit).then_some(unit)
    }

    /// V8's error where no token may start with the character next: the
    /// end of the text, a string, a number, or any other character.
    fn unexpected_character(&self) -> ParseError {
        match self.peek() {
            None => end_of_input(),
            Some(b'"') => self.at_position("Unexpected string in JSON"),
            Some(b'-' | b'0'..=b'9') => self.at_position("Unexpected number in JSON"),
            Some(_) => self.unexpected_token(),
        }
    }

    /// V8's error for the character next, quoting the text around it.
    fn unexpected_token(&self) -> ParseError {
        let source = self.text;
        if matches!(source, "[object Object]" | "undefined" | "Infinity" | "NaN") {
            return ParseError::Syntax(format!("\"{source}\" is not valid JSON"));
        }
        // V8 quotes one UTF-16 code unit: half of a character outside the
        // Basic Multilingual Plane, which prints as U+FFFD.
        let token = source
            .get(self.at..)
            .and_then(|rest| rest.chars().next())
            .filter(|character| character.len_utf16() == 1)
            .unwrap_or('\u{fffd}');
        let (position, _, _) = location(source, self.at);
        let length = utf16_window(source, 0, usize::MAX).1;
        let message = if length <= 2 * CONTEXT + 1 {
            format!("Unexpected token '{token}', \"{source}\" is not valid JSON")
        } else if position < CONTEXT {
            let (context, _) = utf16_window(source, 0, position + CONTEXT);
            format!("Unexpected token '{token}', \"{context}\"... is not valid JSON")
        } else if position < length - CONTEXT {
            let (context, _) = utf16_window(source, position - CONTEXT, position + CONTEXT);
            format!("Unexpected token '{token}', ...\"{context}\"... is not valid JSON")
        } else {
            let (context, _) = utf16_window(source, position - CONTEXT, length);
            format!("Unexpected token '{token}', ...\"{context}\" is not valid JSON")
        };
        ParseError::Syntax(message)
    }

    /// V8's error `what`, at the position of the character next.
    fn at_position(&self, what: &str) -> ParseError {
        let (position, line, column) = location(self.text, self.at);
        ParseError::Syntax(format!(
            "{what} at position {position} (line {line} column {column})"
        ))
    }
}

fn end_of_input() -> ParseError {
    ParseError::Syntax("Unexpected end of JSON input".to_string())
}

/// Where byte `at` of `text` is, as V8 reports it: its offset, line and
/// column in UTF-16 code units, lines ending at `\n`, `\r` or `\r\n`.
fn location(text: &str, at: usize) -> (usize, usize, usize) {
    let mut position = 0;
    let mut line = 1;
    let mut line_start = 0;
    let mut characters = text
        .char_indices()
        .take_while(|(index, _)| *index < at)
        .peekable();
    while let Some((_, character)) = characters.next() {
        position += character.len_utf16();
        if character == '\r' && matches!(characters.peek(), Some((_, '\n'))) {
            continue;
        }
        if matches!(character, '\r' | '\n') {
            line += 1;
            line_start = position;
        }
    }
    (position, line, 1 + position - line_start)
}

/// The UTF-16 code units `start..end` of `text`, a character split by either
/// end as U+FFFD, and the length of `text` in code units.
fn utf16_window(text: &str, start: usize, end: usize) -> (String, usize) {
    let mut window = String::new();
    let mut unit = 0;
    for character in text.chars() {
        let next = unit + character.len_utf16();
        if unit >= start && next <= end {
            window.push(character);
        } else if next > start && unit < end {
            window.push('\u{fffd}');
        }
        unit = next;
    }
    (window, unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_cut_at_its_limit_keeps_whole_characters() {
        let mut out = String::new();
        let cut = stringify_into(&mut out, &JsValue::string("ééé"), "", 4);
        assert_eq!(cut, Err(StringifyError::TooLong));
        // `"` and one two-byte `é` fit in 4 bytes; half of the next does not.
        assert_eq!(out, "\"é");
    }
}
