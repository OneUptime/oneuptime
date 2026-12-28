//! A text as its percent-escapes read, and where each part of it is written (Node's
//! `PercentDecodedText.ts`, #10467).
//!
//! An application often logs a URL or a query string as it arrived, its reserved characters
//! percent-encoded: `target=http%3A%2F%2F%5B2001%3Adb8%3A%3A1%5D%2F`. An IPv6 address there has
//! no colon a pattern can read. This reads such a text as a URL is read: each escape of an ASCII
//! character (`%3A`, `%2f`) as the character it stands for, and each run of escapes that spells
//! one character in UTF-8 (`%C3%A9` is é, #11032) as that character. A text whose escapes were
//! escaped again (`%253A`: a URL inside a query string inside another URL's) is read again, up
//! to [`MAX_PERCENT_DECODINGS`] times. And it says where each position of what it read is
//! written, so a match found in the reading is placed on the very characters it was written
//! with, every escape inside it whole.
//!
//! Left as written: escapes of bytes that spell no character in UTF-8 (one that cannot start
//! one, a character cut short, an overlong spelling, a surrogate, a code point beyond U+10FFFF);
//! a "%" not followed by two hex digits; and a "+", which only a form's body reads as a space.
//!
//! In time in line with the text's length: each reading is one pass, a character's bytes read
//! once, and a position is placed by a binary search over the characters read.

use crate::js::{JsStr, JsString};
use crate::regexp::parser::hex_value;

/// How many times a text whose escapes were themselves escaped is read again.
pub const MAX_PERCENT_DECODINGS: usize = 3;

const PERCENT: u16 = 0x25;

/// One reading of a text: the text with each escaped character read, and those characters in
/// order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decoding {
    readable: Vec<u16>,
    characters: Vec<DecodedCharacter>,
    /// Where in `readable` a "%" was read: an escape escaped again starts there, and only
    /// there.
    percents: Vec<usize>,
}

/// A character an escape, or a run of them, was read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodedCharacter {
    /// Where in the reading it starts.
    start: usize,
    /// How many code units it reads as: two for one beyond U+FFFF.
    units: usize,
    /// How many more characters were written than read, up to its end.
    extra: usize,
}

/// An escape's byte: the two hex digits after a "%".
fn escaped_byte_at(text: &[u16], at: usize) -> Option<u32> {
    let high = hex_value(text.get(at + 1).copied())?;
    let low = hex_value(text.get(at + 2).copied())?;
    Some(high * 16 + low)
}

/// How many bytes the UTF-8 spelling of a character is that starts with this byte - 2, 3 or 4 -
/// or none for a byte that starts none: a continuation byte, C0 and C1 which could only spell
/// ASCII again, F5 and above.
fn utf8_length_of(lead: u32) -> Option<usize> {
    match lead {
        0xc2..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf4 => Some(4),
        _ => None,
    }
}

/// Whether a character's second byte may follow its first: never an overlong spelling (E0 below
/// A0, F0 below 90), a surrogate (ED from A0) or a code point beyond U+10FFFF (F4 from 90).
fn is_second_byte_of(lead: u32, second: u32) -> bool {
    let allowed = match lead {
        0xe0 => 0xa0..=0xbf,
        0xed => 0x80..=0x9f,
        0xf0 => 0x90..=0xbf,
        0xf4 => 0x80..=0x8f,
        _ => 0x80..=0xbf,
    };
    allowed.contains(&second)
}

/// The character a run of escapes starting at `starts[index]` spells, and how many escapes it
/// takes: one for ASCII, two to four for UTF-8, each the next of `starts`, three characters on.
fn escaped_character_at(text: &[u16], starts: &[usize], index: usize) -> Option<(char, usize)> {
    let at = *starts.get(index)?;
    let lead = escaped_byte_at(text, at)?;
    if lead < 0x80 {
        return char::from_u32(lead).map(|character| (character, 1));
    }
    let length = utf8_length_of(lead)?;
    // The lead byte's own bits: five of 110xxxxx, four of 1110xxxx, three of 11110xxx.
    let mut code_point = lead & (0x7f >> length);
    for next in 1..length {
        let next_at = at + 3 * next;
        // The next byte's escape must be right after, and one a byte may start at.
        if starts.get(index + next) != Some(&next_at) {
            return None;
        }
        let byte = escaped_byte_at(text, next_at)?;
        let follows = if next == 1 {
            is_second_byte_of(lead, byte)
        } else {
            (0x80..=0xbf).contains(&byte)
        };
        if !follows {
            return None;
        }
        code_point = code_point * 64 + (byte & 0x3f);
    }
    char::from_u32(code_point).map(|character| (character, length))
}

/// `decodeURIComponent(text)`, none where it throws: a "%" that starts no escape, or bytes that
/// spell no character.
pub fn decode_uri_component(text: JsStr<'_>) -> Option<JsString> {
    let units = text.units();
    let starts: Vec<usize> = (0..units.len())
        .filter(|at| units[*at] == PERCENT)
        .collect();
    let mut decoded = JsString::with_capacity(units.len());
    let mut copied_up_to = 0;
    let mut index = 0;
    while let Some(&at) = starts.get(index) {
        let (character, escapes) = escaped_character_at(units, &starts, index)?;
        decoded.push(text.slice(copied_up_to, at));
        decoded.push_code_point(u32::from(character));
        copied_up_to = at + 3 * escapes;
        index += escapes;
    }
    decoded.push(text.slice_from(copied_up_to));
    Some(decoded)
}

/// The text with its escaped characters read once, or none when it holds none. `starts`: the
/// "%"s an escape may start at, in order - every one of the text as written; in a reading, only
/// those an escaped "%" (`%25`) was read as, so a "%" written before an escape (`%%41`) never
/// joins what the escape is read as into one more escape.
fn decode_once(text: &[u16], starts: &[usize]) -> Option<Decoding> {
    let mut decoding = Decoding {
        readable: Vec::with_capacity(text.len()),
        characters: Vec::new(),
        percents: Vec::new(),
    };
    // The text before this is read already.
    let mut copied_up_to = 0;
    let mut extra = 0;
    let mut index = 0;
    while let Some(&at) = starts.get(index) {
        // No escape, or bytes that spell no character: left as written.
        let Some((character, escapes)) = escaped_character_at(text, starts, index) else {
            index += 1;
            continue;
        };
        decoding
            .readable
            .extend_from_slice(text.get(copied_up_to..at).unwrap_or_default());
        let start = decoding.readable.len();
        if character == '%' {
            decoding.percents.push(start);
        }
        let mut units = [0u16; 2];
        let units = character.encode_utf16(&mut units);
        decoding.readable.extend_from_slice(units);
        let written = 3 * escapes;
        extra += written - units.len();
        decoding.characters.push(DecodedCharacter {
            start,
            units: units.len(),
            extra,
        });
        copied_up_to = at + written;
        // The character's other bytes are read: their "%"s start no escape of their own.
        index += escapes;
    }
    if decoding.characters.is_empty() {
        return None;
    }
    decoding
        .readable
        .extend_from_slice(text.get(copied_up_to..).unwrap_or_default());
    Some(decoding)
}

impl Decoding {
    /// Where a position of the reading is in the text it was read from: each character read
    /// before it was written with as many more characters as its escapes held. A position inside
    /// a character read as two code units is placed after its escapes, so a range that ends
    /// there takes the whole character.
    fn to_written(&self, position: usize) -> usize {
        let before = self
            .characters
            .partition_point(|character| character.start < position);
        let Some(last) = before
            .checked_sub(1)
            .and_then(|last| self.characters.get(last))
        else {
            return position;
        };
        if position < last.start + last.units {
            return last.start + last.units + last.extra;
        }
        position + last.extra
    }
}

/// A text with its percent-escapes read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PercentDecodedText {
    /// Each reading, the first - of the written text - first.
    decodings: Vec<Decoding>,
}

impl PercentDecodedText {
    /// The text as its escapes read, or none when it holds no escape that spells a character:
    /// then it reads as it is written.
    pub fn read(text: JsStr<'_>) -> Option<Self> {
        let mut decodings: Vec<Decoding> = Vec::new();
        let mut starts: Vec<usize> = text
            .units()
            .iter()
            .enumerate()
            .filter(|(_, unit)| **unit == PERCENT)
            .map(|(at, _)| at)
            .collect();
        while decodings.len() < MAX_PERCENT_DECODINGS && !starts.is_empty() {
            let current = decodings
                .last()
                .map_or(text.units(), |decoding| decoding.readable.as_slice());
            let Some(mut decoding) = decode_once(current, &starts) else {
                break;
            };
            starts = std::mem::take(&mut decoding.percents);
            decodings.push(decoding);
        }
        (!decodings.is_empty()).then_some(Self { decodings })
    }

    /// The text as it reads: every escaped character read, as many times as it was escaped.
    pub fn readable(&self) -> JsStr<'_> {
        self.decodings
            .last()
            .map(|decoding| JsStr::from(decoding.readable.as_slice()))
            .unwrap_or_default()
    }

    /// Where a position of the reading - a character's start, or the end of the text - is
    /// written: a character an escape stood for starts at its "%".
    pub fn to_written(&self, position: usize) -> usize {
        self.decodings
            .iter()
            .rev()
            .fold(position, |position, decoding| decoding.to_written(position))
    }

    /// A text as it reads: the text itself when it holds no escape to read.
    pub fn readable_of(text: JsStr<'_>) -> JsString {
        Self::read(text).map_or_else(
            || JsString::from(text),
            |read| JsString::from(read.readable()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<(String, Vec<usize>)> {
        let text = JsString::from(text);
        PercentDecodedText::read(text.as_js()).map(|read| {
            let placed = (0..=read.readable().len()).map(|position| read.to_written(position));
            (read.readable().to_string(), placed.collect())
        })
    }

    #[test]
    fn an_escape_reads_as_its_character_placed_where_it_is_written() {
        assert_eq!(read("a%3Ab"), Some(("a:b".to_string(), vec![0, 1, 4, 5])));
        assert_eq!(read("%C3%A9!"), Some(("é!".to_string(), vec![0, 6, 7])));
        // A character of two code units: a position between its halves is after its escapes.
        assert_eq!(
            read("%F0%9F%98%80!"),
            Some(("\u{1f600}!".to_string(), vec![0, 12, 12, 13]))
        );
        // Escaped twice.
        assert_eq!(read("x%253Ay"), Some(("x:y".to_string(), vec![0, 1, 6, 7])));
    }

    #[test]
    fn what_spells_no_character_is_left_as_written() {
        for text in [
            "",
            "100%",
            "%zz",
            "%",
            "%4",
            "%A9",
            "%C3",
            "%E2%82",
            "%C0%AF",
            "%E0%80%AF",
            "%ED%A0%80",
            "%F4%90%80%80",
            "%F5%80%80%80",
            "a+b",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
        // Read beside one that does.
        assert_eq!(read("%A9%41").map(|read| read.0), Some("%A9A".to_string()));
        assert_eq!(read("%%41").map(|read| read.0), Some("%A".to_string()));
        assert_eq!(read("%2%41").map(|read| read.0), Some("%2A".to_string()));
        assert_eq!(read("%C3%41").map(|read| read.0), Some("%C3A".to_string()));
    }

    #[test]
    fn a_component_is_decoded_whole_or_not_at_all() {
        let decode = |text: &str| {
            decode_uri_component(JsString::from(text).as_js()).map(|text| text.to_string())
        };
        assert_eq!(decode("a%20%C3%A9+"), Some("a é+".to_string()));
        assert_eq!(decode("plain"), Some("plain".to_string()));
        for text in ["100%", "%zz", "a%20%C3", "%A9"] {
            assert_eq!(decode(text), None, "{text}");
        }
    }
}
