//! JSON text made from script values as `JSON.stringify` makes it, held to a
//! byte limit while it is written: a value can print far larger than it is
//! held (indentation grows with depth), so the text is never built in full
//! before it is checked.

use crate::js::date;
use crate::js::value::{number_to_js_string, JsValue, NativeHandle};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;

/// The text was cut at its byte limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong;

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
) -> Result<bool, TooLong> {
    Writer {
        out,
        gap,
        indent: String::new(),
        limit,
    }
    .value(value)
}

/// Whether `JSON.stringify` writes `value` at all: an object skips a property
/// without JSON text, and an array writes null in its place. Of the host's
/// objects only a date has JSON text, as in [`JsValue::to_json`].
fn has_json_text(value: &JsValue) -> bool {
    match value {
        JsValue::Undefined | JsValue::Function(_) => false,
        JsValue::Native(handle) => matches!(handle, NativeHandle::Date(_)),
        _ => true,
    }
}

struct Writer<'a> {
    out: &'a mut String,
    gap: &'a str,
    indent: String,
    limit: usize,
}

impl Writer<'_> {
    /// Appends `text`, or as much of it as fits before failing.
    fn push(&mut self, text: &str) -> Result<(), TooLong> {
        let room = self.limit.saturating_sub(self.out.len());
        if text.len() <= room {
            self.out.push_str(text);
            return Ok(());
        }
        let mut end = room;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.out.push_str(&text[..end]);
        Err(TooLong)
    }

    fn value(&mut self, value: &JsValue) -> Result<bool, TooLong> {
        match value {
            JsValue::Undefined | JsValue::Function(_) => return Ok(false),
            JsValue::Null => self.push("null")?,
            JsValue::Bool(true) => self.push("true")?,
            JsValue::Bool(false) => self.push("false")?,
            JsValue::Number(number) if number.is_finite() => {
                self.push(&number_to_js_string(*number))?;
            }
            JsValue::Number(_) => self.push("null")?,
            JsValue::String(text) => self.quoted(text)?,
            // A buffer is written as its base64, as a returned one is.
            JsValue::Bytes(bytes) => self.quoted(&STANDARD.encode(bytes.as_slice()))?,
            // A date is written by its `toJSON`: its ISO string, or null.
            JsValue::Native(NativeHandle::Date(time)) => match date::iso_string(*time) {
                Some(iso) => self.quoted(&iso)?,
                None => self.push("null")?,
            },
            JsValue::Native(_) => return Ok(false),
            JsValue::Array(items) => {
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
            }
            JsValue::Object(map) => {
                let outer = self.indent.len();
                self.indent.push_str(self.gap);
                let mut written = 0;
                for (key, item) in map.iter().filter(|(_, item)| has_json_text(item)) {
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
            }
        }
        Ok(true)
    }

    /// A new line at the current indentation, when there is a gap.
    fn line_break(&mut self) -> Result<(), TooLong> {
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
    fn quoted(&mut self, text: &str) -> Result<(), TooLong> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_cut_at_its_limit_keeps_whole_characters() {
        let mut out = String::new();
        let cut = stringify_into(&mut out, &JsValue::string("ééé"), "", 4);
        assert_eq!(cut, Err(TooLong));
        // `"` and one two-byte `é` fit in 4 bytes; half of the next does not.
        assert_eq!(out, "\"é");
    }
}
