//! Texts as JavaScript holds them: UTF-16 code units.
//!
//! Node's classifiers read a text by its code units - where a match starts, how long a label
//! is, which characters sit around a value - and cut it anywhere, inside a character that takes
//! two units too. [`JsString`] and [`JsStr`] hold a text so, and read it with JavaScript's own
//! methods under their own names, so a position or a length here is the one Node finds. No
//! method panics: a range is held to the text, as `String.prototype.slice` holds it.
//!
//! A `&str` is read into code units on the way in ([`JsString::from`]) and written back on the
//! way out (`to_string`). Half a character a cut left behind is written U+FFFD, as Node writes
//! one in UTF-8.

use std::fmt;

/// A text of UTF-16 code units, owned.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct JsString(Vec<u16>);

/// A text of UTF-16 code units, borrowed.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct JsStr<'a>(&'a [u16]);

/// Whether a code unit is white space to JavaScript's `trim` and `\s`: WhiteSpace and
/// LineTerminator.
pub fn is_js_white_space(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0d
            | 0x20
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xd800..0xdc00).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xdc00..0xe000).contains(&unit)
}

/// A code point beyond U+FFFF from its two halves.
fn pair(high: u16, low: u16) -> u32 {
    0x10000 + ((u32::from(high) - 0xd800) << 10) + (u32::from(low) - 0xdc00)
}

impl JsString {
    /// An empty text.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty text with room for `capacity` code units.
    pub fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    /// The text, borrowed.
    pub fn as_js(&self) -> JsStr<'_> {
        JsStr(&self.0)
    }

    /// Its code units.
    pub fn units(&self) -> &[u16] {
        &self.0
    }

    /// `text += String.fromCharCode(unit)`.
    pub fn push_unit(&mut self, unit: u16) {
        self.0.push(unit);
    }

    /// `text += String.fromCodePoint(codePoint)`.
    pub fn push_code_point(&mut self, code_point: u32) {
        match char::from_u32(code_point) {
            Some(character) => {
                let mut units = [0u16; 2];
                self.0.extend_from_slice(character.encode_utf16(&mut units));
            }
            // Half a character: one code unit in JavaScript.
            None => self.0.push(u16::try_from(code_point).unwrap_or(0xfffd)),
        }
    }

    /// `text += other`.
    pub fn push(&mut self, other: JsStr<'_>) {
        self.0.extend_from_slice(other.0);
    }

    /// `text += "other"`.
    pub fn push_str(&mut self, other: &str) {
        self.0.extend(other.encode_utf16());
    }
}

impl From<&str> for JsString {
    fn from(text: &str) -> Self {
        Self(text.encode_utf16().collect())
    }
}

impl From<String> for JsString {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<Vec<u16>> for JsString {
    fn from(units: Vec<u16>) -> Self {
        Self(units)
    }
}

impl From<JsStr<'_>> for JsString {
    fn from(text: JsStr<'_>) -> Self {
        Self(text.0.to_vec())
    }
}

impl<'a> From<&'a JsString> for JsStr<'a> {
    fn from(text: &'a JsString) -> Self {
        text.as_js()
    }
}

impl<'a> From<&'a [u16]> for JsStr<'a> {
    fn from(units: &'a [u16]) -> Self {
        Self(units)
    }
}

impl fmt::Display for JsString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_js().fmt(formatter)
    }
}

impl fmt::Display for JsStr<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&String::from_utf16_lossy(self.0))
    }
}

// A value a scan read is never printed: these say how long the text is and nothing of it.
impl fmt::Debug for JsString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_js().fmt_length(formatter)
    }
}

impl fmt::Debug for JsStr<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_length(formatter)
    }
}

impl PartialEq<str> for JsStr<'_> {
    fn eq(&self, other: &str) -> bool {
        self.0.iter().copied().eq(other.encode_utf16())
    }
}

impl PartialEq<&str> for JsStr<'_> {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<str> for JsString {
    fn eq(&self, other: &str) -> bool {
        self.as_js() == *other
    }
}

impl PartialEq<&str> for JsString {
    fn eq(&self, other: &&str) -> bool {
        self.as_js() == **other
    }
}

impl<'a> JsStr<'a> {
    fn fmt_length(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "<{} code units>", self.0.len())
    }

    /// Its code units.
    pub fn units(&self) -> &'a [u16] {
        self.0
    }

    /// `text.length`.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `text.length === 0`.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `text.charCodeAt(index)`, none past the end.
    pub fn at(&self, index: usize) -> Option<u16> {
        self.0.get(index).copied()
    }

    /// The last code unit.
    pub fn last(&self) -> Option<u16> {
        self.0.last().copied()
    }

    /// `text.codePointAt(index)`: a whole character where one starts, half of one inside it.
    pub fn code_point_at(&self, index: usize) -> Option<u32> {
        let unit = self.at(index)?;
        if is_high_surrogate(unit) {
            if let Some(low) = self.at(index + 1).filter(|low| is_low_surrogate(*low)) {
                return Some(pair(unit, low));
            }
        }
        Some(u32::from(unit))
    }

    /// `text.slice(start, end)` for positions from the start.
    pub fn slice(&self, start: usize, end: usize) -> JsStr<'a> {
        let end = end.min(self.0.len());
        JsStr(self.0.get(start.min(end)..end).unwrap_or_default())
    }

    /// `text.slice(start)`.
    pub fn slice_from(&self, start: usize) -> JsStr<'a> {
        self.slice(start, self.0.len())
    }

    /// `text.slice(0, end)`.
    pub fn slice_to(&self, end: usize) -> JsStr<'a> {
        self.slice(0, end)
    }

    /// `text.slice(-count)`: the last `count` code units.
    pub fn last_units(&self, count: usize) -> JsStr<'a> {
        self.slice_from(self.0.len().saturating_sub(count))
    }

    /// `text.slice(0, -count)`: all but the last `count` code units.
    pub fn without_last(&self, count: usize) -> JsStr<'a> {
        self.slice_to(self.0.len().saturating_sub(count))
    }

    /// `text.startsWith(literal)`.
    pub fn starts_with(&self, literal: &str) -> bool {
        self.starts_with_at(literal, 0)
    }

    /// `text.startsWith(literal, at)`.
    pub fn starts_with_at(&self, literal: &str, at: usize) -> bool {
        (at..)
            .zip(literal.encode_utf16())
            .all(|(index, unit)| self.at(index) == Some(unit))
    }

    /// `text.endsWith(literal)`.
    pub fn ends_with(&self, literal: &str) -> bool {
        let length = literal.encode_utf16().count();
        self.0.len() >= length && self.starts_with_at(literal, self.0.len() - length)
    }

    /// `text.includes(literal)`.
    pub fn includes(&self, literal: &str) -> bool {
        self.index_of(literal, 0).is_some()
    }

    /// `text.indexOf(literal, from)`, none for -1.
    pub fn index_of(&self, literal: &str, from: usize) -> Option<usize> {
        let Some(first) = literal.encode_utf16().next() else {
            return Some(from.min(self.0.len()));
        };
        let mut start = from;
        while let Some(found) = self.index_of_unit(first, start) {
            if self.starts_with_at(literal, found) {
                return Some(found);
            }
            start = found + 1;
        }
        None
    }

    /// `text.indexOf(other)` for a text, none for -1.
    pub fn index_of_js(&self, other: JsStr<'_>) -> Option<usize> {
        let Some((&first, rest)) = other.0.split_first() else {
            return Some(0);
        };
        let mut start = 0;
        while let Some(found) = self.index_of_unit(first, start) {
            if self.0[found + 1..].starts_with(rest) {
                return Some(found);
            }
            start = found + 1;
        }
        None
    }

    /// `text.indexOf(character, from)` for one code unit, none for -1.
    pub fn index_of_unit(&self, unit: u16, from: usize) -> Option<usize> {
        self.0
            .get(from..)?
            .iter()
            .position(|candidate| *candidate == unit)
            .map(|at| at + from)
    }

    /// `text.lastIndexOf(literal)`, none for -1.
    pub fn last_index_of(&self, literal: &str) -> Option<usize> {
        let length = literal.encode_utf16().count();
        let last = self.0.len().checked_sub(length)?;
        (0..=last)
            .rev()
            .find(|at| self.starts_with_at(literal, *at))
    }

    /// `text.split(separator)` for a separator of one character or more.
    pub fn split(&self, separator: &str) -> Vec<JsStr<'a>> {
        let length = separator.encode_utf16().count().max(1);
        let mut parts = Vec::new();
        let mut start = 0;
        while let Some(at) = self.index_of(separator, start) {
            parts.push(self.slice(start, at));
            start = at + length;
        }
        parts.push(self.slice_from(start));
        parts
    }

    /// `text.trim()`.
    pub fn trim(&self) -> JsStr<'a> {
        self.trim_start().trim_end()
    }

    /// `text.trimStart()`.
    pub fn trim_start(&self) -> JsStr<'a> {
        let start = self
            .0
            .iter()
            .position(|unit| !is_js_white_space(*unit))
            .unwrap_or(self.0.len());
        self.slice_from(start)
    }

    /// `text.trimEnd()`.
    pub fn trim_end(&self) -> JsStr<'a> {
        let end = self
            .0
            .iter()
            .rposition(|unit| !is_js_white_space(*unit))
            .map_or(0, |at| at + 1);
        self.slice_to(end)
    }

    /// Whether every code unit is ASCII.
    pub fn is_ascii(&self) -> bool {
        self.0.iter().all(|unit| *unit < 0x80)
    }

    /// `text.toLowerCase()`.
    pub fn to_lower_case(&self) -> JsString {
        if self.is_ascii() {
            return JsString(
                self.0
                    .iter()
                    .map(|unit| match unit {
                        0x41..=0x5a => unit + 0x20,
                        _ => *unit,
                    })
                    .collect(),
            );
        }
        JsString::from(self.to_string().to_lowercase())
    }

    /// `text.toUpperCase()`.
    pub fn to_upper_case(&self) -> JsString {
        if self.is_ascii() {
            return JsString(
                self.0
                    .iter()
                    .map(|unit| match unit {
                        0x61..=0x7a => unit - 0x20,
                        _ => *unit,
                    })
                    .collect(),
            );
        }
        JsString::from(self.to_string().to_uppercase())
    }

    /// Its characters as `for (const character of text)` gives them: whole ones, and each half
    /// of one on its own.
    pub fn code_points(&self) -> impl Iterator<Item = u32> + 'a {
        let text = *self;
        let mut index = 0;
        std::iter::from_fn(move || {
            let code_point = text.code_point_at(index)?;
            index += if code_point > 0xffff { 2 } else { 1 };
            Some(code_point)
        })
    }
}

/// `String(value)` for a JavaScript number.
///
/// The shortest digits that read back as the number, written out for a magnitude from 1e-6 up
/// to 1e21 and with an exponent beyond it.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}Infinity");
    }
    // "d.ddde±x": the shortest digits, and the exponent of the first.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    // Where the decimal point sits, counted from before the first digit.
    let point = exponent + 1;
    let body = if count <= point && point <= 21 {
        let zeros = usize::try_from(point - count).unwrap_or(0);
        format!("{digits}{}", "0".repeat(zeros))
    } else if 0 < point && point <= 21 {
        let at = usize::try_from(point).unwrap_or(0);
        format!(
            "{}.{}",
            digits.get(..at).unwrap_or_default(),
            digits.get(at..).unwrap_or_default()
        )
    } else if -6 < point && point <= 0 {
        let zeros = usize::try_from(-point).unwrap_or(0);
        format!("0.{}{digits}", "0".repeat(zeros))
    } else {
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{fraction}e{exponent_sign}{}", exponent.abs())
    };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn js(text: &str) -> JsString {
        JsString::from(text)
    }

    #[test]
    fn a_text_is_read_by_its_code_units() {
        let text = js("a\u{1f600}b");
        let text = text.as_js();
        assert_eq!(text.len(), 4);
        assert_eq!(text.code_point_at(1), Some(0x1f600));
        assert_eq!(text.at(4), None);
        assert_eq!(text.slice(1, 3).to_string(), "\u{1f600}");
        // A cut inside a character leaves half of it, which is written U+FFFD.
        assert_eq!(text.slice_to(2).to_string(), "a\u{fffd}");
        assert_eq!(
            text.code_points().collect::<Vec<_>>(),
            vec![0x61, 0x1f600, 0x62]
        );
        assert_eq!(
            text.slice_to(2).code_points().collect::<Vec<_>>(),
            vec![0x61, 0xd83d]
        );
    }

    #[test]
    fn a_range_is_held_to_the_text() {
        let text = js("abc");
        let text = text.as_js();
        assert_eq!(text.slice(2, 99), "c");
        assert_eq!(text.slice(99, 120), "");
        assert_eq!(text.slice(2, 1), "");
        assert_eq!(text.last_units(2), "bc");
        assert_eq!(text.last_units(9), "abc");
        assert_eq!(text.without_last(1), "ab");
        assert_eq!(text.without_last(9), "");
    }

    #[test]
    fn a_text_is_searched_as_javascript_searches_it() {
        let text = js("a.b..c");
        let text = text.as_js();
        assert_eq!(text.index_of("..", 0), Some(3));
        assert_eq!(text.index_of(".", 2), Some(3));
        assert_eq!(text.index_of("", 9), Some(6));
        assert_eq!(text.last_index_of("."), Some(4));
        assert_eq!(text.last_index_of("x"), None);
        assert_eq!(text.last_index_of("longer than it"), None);
        assert!(text.starts_with("a.") && text.ends_with(".c") && !text.ends_with("xa.b..c"));
        let parts: Vec<String> = text.split(".").iter().map(ToString::to_string).collect();
        assert_eq!(parts, ["a", "b", "", "c"]);
        assert_eq!(text.index_of_js(js(".c").as_js()), Some(4));
        assert_eq!(text.index_of_js(js("..b").as_js()), None);
    }

    #[test]
    fn white_space_and_case_are_javascripts() {
        assert_eq!(js("\u{feff}\u{3000} a b \n").as_js().trim(), "a b");
        assert_eq!(js(" \t").as_js().trim(), "");
        assert_eq!(js("ÀB\u{130}").as_js().to_lower_case(), "àbi\u{307}");
        assert_eq!(js("straße").as_js().to_upper_case(), "STRASSE");
        // A capital sigma that ends a word has its own small letter.
        assert_eq!(js("ΟΔΟΣ ΟΔΟΣΑ").as_js().to_lower_case(), "οδος οδοσα");
    }

    #[test]
    fn a_text_is_never_printed_by_its_debug_form() {
        assert_eq!(format!("{:?}", js("secret")), "<6 code units>");
        assert_eq!(format!("{:?}", js("secret").as_js()), "<6 code units>");
    }

    #[test]
    fn a_number_is_written_as_javascript_writes_it() {
        let cases: [(f64, &str); 16] = [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-12.5, "-12.5"),
            (0.1, "0.1"),
            (0.000001, "0.000001"),
            (0.0000001, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (123456789012345680.0, "123456789012345680"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1.2345e22, "1.2345e+22"),
            (5e-324, "5e-324"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (value, written) in cases {
            assert_eq!(number_to_string(value), written);
        }
    }
}
