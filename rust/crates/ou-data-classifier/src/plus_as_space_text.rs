//! A text as a URL's query string reads it: a "+" for a space (Node's `PlusAsSpaceText.ts`,
//! #11199).
//!
//! A form - and URLSearchParams, and most code that builds a query string - writes each space of
//! a value as "+": a card typed in its groups is `card=4111+1111+1111+1111`, and a phone number,
//! its own "+" escaped, `phone=%2B44+20+7946+0958`. A URL inside another's query string has those
//! "+"s escaped once more: `next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111`. This reads such a
//! text as a query string is read:
//!
//! 1. each "+" written in it is a space, but for a number's own sign - a "+" with a digit of any
//!    script after it and, before it, the text's start, a space or what a value starts after -
//!    and a "+" of a run of them (`C++`);
//! 2. then its escapes are read, so in a text a form wrote an escaped "+" is the "+" it escaped;
//! 3. in a text with no "+" a form wrote for a space, a "+" an escape was read as between two
//!    characters of a value is the space of a query string inside the URL.
//!
//! A space for a "+" is one character for one, so the reading of the escapes places every
//! position, and a match found here is placed on the characters it is written with, "+"s and
//! escapes and all. In time in line with the text's length.

use crate::js::{is_js_white_space, JsStr, JsString};
use crate::percent_decoded_text::PercentDecodedText;
use crate::regexp::unicode::{is_decimal_digit, is_letter_or_number};

const PLUS: u16 = 0x2b;
const PERCENT: u16 = 0x25;
const SPACE: u16 = 0x20;

/// What may end a value's group: a letter, a digit, a closing parenthesis or bracket.
fn ends_a_value(character: Option<u32>) -> bool {
    character
        .is_some_and(|character| matches!(character, 0x29 | 0x5d) || is_letter_or_number(character))
}

/// What may start a value's group: a letter, a digit, an opening parenthesis.
fn starts_a_value(character: Option<u32>) -> bool {
    character.is_some_and(|character| character == 0x28 || is_letter_or_number(character))
}

/// The character that ends right before `at` - a pair's whole code point - or none at the start.
fn code_point_before(text: JsStr<'_>, at: usize) -> Option<u32> {
    let before = at.checked_sub(1)?;
    let whole = before
        .checked_sub(1)
        .and_then(|start| text.code_point_at(start))
        .filter(|code_point| *code_point > 0xffff);
    whole.or_else(|| text.at(before).map(u32::from))
}

/// The character that starts right after `at`, or none at the end.
fn code_point_after(text: JsStr<'_>, at: usize) -> Option<u32> {
    text.code_point_at(at + 1)
}

fn is_white_space(character: u32) -> bool {
    u16::try_from(character).is_ok_and(is_js_white_space)
}

/// Whether a "+" after this may be a number's sign: the text's start, a space, or what a value
/// starts after - a key's end, an opening bracket, a quote, a list's comma.
fn starts_a_value_after(character: Option<u32>) -> bool {
    character.is_none_or(|character| {
        is_white_space(character)
            || char::from_u32(character)
                .is_some_and(|character| "=:,;&?([{<>\"'`".contains(character))
    })
}

/// Whether the "+" written at `at` is the space a query string writes one as (step 1 of the
/// module's account): any but a number's own sign and one of a run of "+"s.
pub fn is_written_plus_a_space(text: JsStr<'_>, at: usize) -> bool {
    if text.at(at) != Some(PLUS) {
        return false;
    }
    let before = code_point_before(text, at);
    let after = code_point_after(text, at);
    if before == Some(u32::from(PLUS)) || after == Some(u32::from(PLUS)) {
        return false;
    }
    !(after.is_some_and(is_decimal_digit) && starts_a_value_after(before))
}

/// Whether a "+" an escape was read as, at `at` of the text as its escapes read, is the space of
/// a query string inside the URL (step 3): between two characters of a value.
pub fn is_escaped_plus_a_space(readable: JsStr<'_>, at: usize) -> bool {
    readable.at(at) == Some(PLUS)
        && ends_a_value(code_point_before(readable, at))
        && starts_a_value(code_point_after(readable, at))
}

/// The text with each "+" `is_space` says is a space written as one, and every other character as
/// it is - as long as the text - or none when it holds no such "+".
fn with_spaces(text: JsStr<'_>, is_space: fn(JsStr<'_>, usize) -> bool) -> Option<Vec<u16>> {
    let mut spaced: Option<Vec<u16>> = None;
    let mut from = 0;
    while let Some(at) = text.index_of_unit(PLUS, from) {
        if is_space(text, at) {
            if let Some(unit) = spaced
                .get_or_insert_with(|| text.units().to_vec())
                .get_mut(at)
            {
                *unit = SPACE;
            }
        }
        from = at + 1;
    }
    spaced
}

/// The text with each "+" written as the space a query string writes it for (step 1), or none.
pub fn with_written_pluses_as_spaces(text: JsStr<'_>) -> Option<JsString> {
    with_spaces(text, is_written_plus_a_space).map(JsString::from)
}

/// What ends a value of a form's own query string, written: its separators, a quote, a bracket.
fn ends_a_form_value(unit: u16) -> bool {
    matches!(unit, 0x26 | 0x3d | 0x3f | 0x23 | 0x22 | 0x27 | 0x3c | 0x3e)
}

/// Where each escaped "+" of a text a form wrote is that of a query string inside a URL in it
/// (#11341): the "%" of each `%2B` that an escaped "?" or "=" before it in the same value of the
/// form's own query string opens, and that sits between two characters of a value. A written
/// "&", "=", "?", "#", quote or bracket, a space - written, a form's "+", or escaped - ends that
/// value.
fn inner_query_string_pluses_of(text: JsStr<'_>) -> Vec<usize> {
    let Some(decoded) = PercentDecodedText::read(text) else {
        return Vec::new();
    };
    let readable = decoded.readable();
    let mut found = Vec::new();
    let mut is_inner = false;
    for (at, unit) in readable.units().iter().enumerate() {
        let written = decoded.to_written(at);
        if is_js_white_space(*unit) {
            is_inner = false;
            continue;
        }
        if text.at(written) != Some(PERCENT) {
            if ends_a_form_value(*unit) || (*unit == PLUS && is_written_plus_a_space(text, written))
            {
                is_inner = false;
            }
            continue;
        }
        if matches!(unit, 0x3f | 0x3d) {
            is_inner = true;
        } else if *unit == PLUS && is_inner && is_escaped_plus_a_space(readable, at) {
            found.push(written);
        }
    }
    found
}

/// A text as a URL's query string reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlusAsSpaceText {
    /// The text with its "+"s for spaces as spaces, its escapes read.
    readable: JsString,
    /// Whether a form wrote it: a "+" written in it is read as a space (step 1), and an escaped
    /// one as the "+" it is. Else only a "+" an escape was read as is (step 3).
    is_form_written: bool,
    /// The reading of its escapes, which places every position.
    escapes: Option<PercentDecodedText>,
}

impl PlusAsSpaceText {
    /// The text as a query string reads it, or none when it holds no "+" a query string means a
    /// space by, written or escaped: then it reads as its escapes read ([`PercentDecodedText`]).
    pub fn read(text: JsStr<'_>) -> Option<Self> {
        // A form wrote it: its "+"s are spaces, an escaped one the "+" it escaped.
        if let Some(spaced) = with_written_pluses_as_spaces(text) {
            let escapes = PercentDecodedText::read(spaced.as_js());
            let readable = escapes
                .as_ref()
                .map(|read| JsString::from(read.readable()))
                .unwrap_or(spaced);
            return Some(Self {
                readable,
                is_form_written: true,
                escapes,
            });
        }
        // A query string inside the URL: an escaped "+" between two characters of a value.
        let escapes = PercentDecodedText::read(text)?;
        let nested = with_spaces(escapes.readable(), is_escaped_plus_a_space)?;
        Some(Self {
            readable: JsString::from(nested),
            is_form_written: false,
            escapes: Some(escapes),
        })
    }

    /// A text a form wrote, the URL inside it read as its own query string reads it (#11341).
    ///
    /// In a text a form wrote an escaped "+" is the "+" the form escaped, so a centenarian's
    /// personnummer, `pnr=19991231%2B1234`, keeps its own. But a URL inside such a text writes
    /// its own query string's spaces as "+"s, which the form escaped once more: in
    /// `q=red+shoes&return=%2Fcheckout%3Fcard%3D4111%2B1111%2B1111%2B1111` the card's groups are
    /// joined by "+"s. This reading takes such an escaped "+" for the space of the inner query
    /// string - only one inside it.
    ///
    /// None for a text no form wrote, or one with no such "+".
    pub fn read_nested(text: JsStr<'_>) -> Option<Self> {
        text.index_of_unit(PERCENT, 0)?;
        with_written_pluses_as_spaces(text)?;
        let pluses = inner_query_string_pluses_of(text);
        if pluses.is_empty() {
            return None;
        }
        // Each as the escaped space it stands for (%20), one escape for one, so the reading
        // places every position on the text as written.
        let mut spaced = text.units().to_vec();
        for at in pluses {
            if let Some(escape) = spaced.get_mut(at + 1..at + 3) {
                escape.copy_from_slice(&[0x32, 0x30]);
            }
        }
        let read = Self::read(JsStr::from(spaced.as_slice()))?;
        Some(Self {
            is_form_written: true,
            ..read
        })
    }

    /// The text as a query string reads it.
    pub fn readable(&self) -> JsStr<'_> {
        self.readable.as_js()
    }

    /// Whether a form wrote the text: a "+" written in it is a space.
    pub fn is_form_written(&self) -> bool {
        self.is_form_written
    }

    /// Where a position of the reading - a character's start, or the end of the text - is
    /// written: a space starts where its "+" is, a character an escape stood for at its "%".
    pub fn to_written(&self, position: usize) -> usize {
        self.escapes
            .as_ref()
            .map_or(position, |escapes| escapes.to_written(position))
    }

    /// A text as a query string reads it, or as its escapes read when it holds no "+" for a
    /// space: the value a match written so reads as.
    pub fn readable_of(text: JsStr<'_>) -> JsString {
        Self::read(text).map_or_else(
            || PercentDecodedText::readable_of(text),
            |read| read.readable,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<(String, bool)> {
        let text = JsString::from(text);
        PlusAsSpaceText::read(text.as_js())
            .map(|read| (read.readable().to_string(), read.is_form_written()))
    }

    fn nested(text: &str) -> Option<String> {
        let text = JsString::from(text);
        PlusAsSpaceText::read_nested(text.as_js()).map(|read| read.readable().to_string())
    }

    #[test]
    fn a_forms_plus_is_a_space_and_a_numbers_sign_is_not() {
        let form = |text: &str| Some((text.to_string(), true));
        assert_eq!(read("card=4111+1111"), form("card=4111 1111"));
        assert_eq!(read("phone=+44+20+7946"), form("phone=+44 20 7946"));
        assert_eq!(read("phone=%2B44+20"), form("phone=+44 20"));
        assert_eq!(read("C++ a+b"), form("C++ a b"));
        assert_eq!(read("(+44)"), None);
        assert_eq!(read("tz=+05:30"), None);
        assert_eq!(read("++41"), None);
        assert_eq!(read("plain"), None);
    }

    #[test]
    fn an_escaped_plus_inside_a_url_is_a_space_where_no_form_wrote_the_text() {
        assert_eq!(
            read("next=%2Fpay%3Fcard%3D4111%2B1111"),
            Some(("next=/pay?card=4111 1111".to_string(), false))
        );
        assert_eq!(read("next=%3Fphone%3D%2B44"), None);
    }

    #[test]
    fn a_url_inside_a_forms_text_is_read_as_its_own_query_string() {
        assert_eq!(
            nested("q=red+shoes&return=%2Fcheckout%3Fcard%3D4111%2B1111"),
            Some("q=red shoes&return=/checkout?card=4111 1111".to_string())
        );
        assert_eq!(nested("a=b+c&pnr=19991231%2B1234"), None);
        assert_eq!(nested("return=%3Fcard%3D4111%2B1111"), None);
        assert_eq!(nested("a+b"), None);
    }

    #[test]
    fn a_reading_places_its_characters_where_they_are_written() {
        let text = JsString::from("a=1+%C3%A9+2");
        let placed = PlusAsSpaceText::read(text.as_js()).map(|read| {
            (0..=read.readable().len())
                .map(|position| read.to_written(position))
                .collect::<Vec<_>>()
        });
        assert_eq!(placed, Some(vec![0, 1, 2, 3, 4, 10, 11, 12]));
    }
}
