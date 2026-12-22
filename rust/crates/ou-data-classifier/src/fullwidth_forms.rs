//! A text with a number's fullwidth signs and separators read as ASCII (#11115), the dashes
//! between its digits read as hyphens, and a value typed in fullwidth letters read as ASCII
//! (#11385) (Node's `FullwidthForms.ts`).
//!
//! Japanese and Chinese text often types a number wholly in fullwidth forms, as an input method
//! in fullwidth mode writes every character: ＋８１ ３－１２３４－５６７８, ５３６－２２－８７３１. Its digits
//! are read by their values (`digit_readings`), but every detector's pattern sets a value's
//! groups apart, and signs it, with ASCII characters alone. And a number's groups are set apart
//! by other dashes: the prolonged sound mark ー, a hyphen ‐, a non-breaking hyphen ‑, a figure
//! dash ‒, an en dash – or a minus sign −, each read as a "-", but only between two digits of
//! any script.
//!
//! [`read_fullwidth_forms`] reads each of those so, and a fullwidth Latin letter as its ASCII
//! letter, so a number glued to a word typed in fullwidth is a longer token, as in ASCII. Only a
//! text with a form right beside a digit, or a dash between two, is read so: CJK prose, which
//! sets its sentences apart by ideographic spaces, would find nothing more.
//!
//! An input method in fullwidth mode types a value's letters in fullwidth too: an IBAN
//! ＤＥ８９ ３７０４ …, an email address ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ.
//! [`read_fullwidth_letters`] folds every character of the fullwidth ASCII block, as NFKC folds
//! it, for a text that holds some of a value typed so.
//!
//! A form and the character it is read as are each one code unit, so a reading is as long as
//! the text, and a match found in it is on the very characters the text writes it with.

use crate::digit_readings::digit_zero_of;

/// The fullwidth forms read: the plus sign, the hyphen, the parentheses, the full stop, the
/// solidus and the ideographic space.
pub const FULLWIDTH_FORMS: [u16; 7] = [0xff0b, 0xff0d, 0xff08, 0xff09, 0xff0e, 0xff0f, 0x3000];

/// The dashes a number's groups are set apart by besides the hyphen-minus and its fullwidth
/// form, read as "-" between two digits: the prolonged sound mark and its halfwidth form, the
/// hyphen, the non-breaking hyphen, the figure dash, the en dash and the minus sign.
pub const NUMBER_DASHES: [u16; 7] = [0x30fc, 0xff70, 0x2010, 0x2011, 0x2012, 0x2013, 0x2212];

/// The lowest of the forms and dashes: no character before it is one.
const LOWEST_FORM: u16 = 0x2010;

const FULLWIDTH_TO_ASCII: u16 = 0xfee0;
const FULLWIDTH_COMMERCIAL_AT: u16 = 0xff20;
const HYPHEN: u16 = 0x2d;

/// The ASCII character a fullwidth form a number is written with is the form of.
fn ascii_of_fullwidth_form(unit: u16) -> Option<u16> {
    match unit {
        0xff0b | 0xff0d | 0xff08 | 0xff09 | 0xff0e | 0xff0f => Some(unit - FULLWIDTH_TO_ASCII),
        0x3000 => Some(0x20),
        _ => None,
    }
}

/// Whether a code unit is a fullwidth Latin letter: Ａ to Ｚ, ａ to ｚ.
fn is_fullwidth_letter(unit: u16) -> bool {
    matches!(unit, 0xff21..=0xff3a | 0xff41..=0xff5a)
}

/// Whether a code unit is one of the dashes read between two digits.
fn is_number_dash(unit: u16) -> bool {
    unit >= LOWEST_FORM && NUMBER_DASHES.contains(&unit)
}

/// Whether the unit at `at` is a decimal digit of any script.
fn is_digit_at(text: &[u16], at: Option<usize>) -> bool {
    at.and_then(|at| text.get(at))
        .is_some_and(|unit| digit_zero_of(*unit).is_some())
}

/// Whether the dash at `at` sits between two digits of any script.
fn is_dash_between_digits_at(text: &[u16], at: usize) -> bool {
    is_digit_at(text, at.checked_sub(1)) && is_digit_at(text, Some(at + 1))
}

/// Whether a text holds a fullwidth form right beside a digit of any script, before or after it
/// (a number's sign or separator), or one of the dashes between two digits: a text the reading
/// reads.
pub fn holds_fullwidth_form_of_a_number(text: &[u16]) -> bool {
    text.iter().enumerate().any(|(at, unit)| {
        *unit >= LOWEST_FORM
            && ((ascii_of_fullwidth_form(*unit).is_some()
                && (is_digit_at(text, at.checked_sub(1)) || is_digit_at(text, Some(at + 1))))
                || (is_number_dash(*unit) && is_dash_between_digits_at(text, at)))
    })
}

/// The text with every fullwidth form written as its ASCII character, each dash between two
/// digits as "-", a fullwidth Latin letter as its ASCII letter, and every other character as it
/// is: "＋８１ ３ー１２３４" is "+８１ ３-１２３４".
pub fn fold_fullwidth_forms(text: &[u16]) -> Vec<u16> {
    text.iter()
        .enumerate()
        .map(|(at, unit)| match *unit {
            unit if unit < LOWEST_FORM => unit,
            unit if is_fullwidth_letter(unit) => unit - FULLWIDTH_TO_ASCII,
            unit if is_number_dash(unit) && is_dash_between_digits_at(text, at) => HYPHEN,
            unit => ascii_of_fullwidth_form(unit).unwrap_or(unit),
        })
        .collect()
}

/// The reading of a text a detector of a number reads beside it ([`fold_fullwidth_forms`]), or
/// none when the text holds no form beside a digit and no dash between two.
pub fn read_fullwidth_forms(text: &[u16]) -> Option<Vec<u16>> {
    holds_fullwidth_form_of_a_number(text).then(|| fold_fullwidth_forms(text))
}

fn is_fullwidth_digit(unit: u16) -> bool {
    (0xff10..=0xff19).contains(&unit)
}

fn is_ascii_letter_or_digit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a)
}

/// Whether two neighbouring units are some of a value typed in fullwidth: a fullwidth letter
/// beside a fullwidth letter, a fullwidth digit or ＠, or ＠ beside a letter or a digit of either
/// width (jane＠example.com).
fn is_pair_of_a_value(left: u16, right: u16) -> bool {
    if is_fullwidth_letter(left) {
        return is_fullwidth_letter(right)
            || is_fullwidth_digit(right)
            || right == FULLWIDTH_COMMERCIAL_AT;
    }
    if is_fullwidth_letter(right) {
        return is_fullwidth_digit(left) || left == FULLWIDTH_COMMERCIAL_AT;
    }
    let is_of_a_value = |unit: u16| is_ascii_letter_or_digit(unit) || is_fullwidth_digit(unit);
    (left == FULLWIDTH_COMMERCIAL_AT && is_of_a_value(right))
        || (right == FULLWIDTH_COMMERCIAL_AT && is_of_a_value(left))
}

/// Whether a text holds some of a value typed in fullwidth letters: a text the letters' reading
/// reads. CJK prose - kana, kanji, its fullwidth punctuation and digits - holds none.
pub fn holds_fullwidth_letters_of_a_value(text: &[u16]) -> bool {
    text.windows(2).any(|pair| {
        let [left, right] = [pair[0], pair[1]];
        (left >= FULLWIDTH_COMMERCIAL_AT || right >= FULLWIDTH_COMMERCIAL_AT)
            && is_pair_of_a_value(left, right)
    })
}

/// The text with every character of the fullwidth ASCII block written as the ASCII character it
/// is the form of (ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ is jane@example.com), the ideographic space as a
/// space, each dash between two digits as "-", and every other character as it is.
pub fn fold_fullwidth_letters(text: &[u16]) -> Vec<u16> {
    text.iter()
        .enumerate()
        .map(|(at, unit)| match *unit {
            unit @ 0xff01..=0xff5e => unit - FULLWIDTH_TO_ASCII,
            0x3000 => 0x20,
            unit if is_number_dash(unit) && is_dash_between_digits_at(text, at) => HYPHEN,
            unit => unit,
        })
        .collect()
}

/// The reading of a text a detector of a value with letters reads beside it
/// ([`fold_fullwidth_letters`]), or none when the text holds no value typed in fullwidth
/// letters.
pub fn read_fullwidth_letters(text: &[u16]) -> Option<Vec<u16>> {
    holds_fullwidth_letters_of_a_value(text).then(|| fold_fullwidth_letters(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(with: fn(&[u16]) -> Option<Vec<u16>>, text: &str) -> Option<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        with(&units).map(|read| String::from_utf16_lossy(&read))
    }

    #[test]
    fn a_numbers_signs_and_separators_are_read_as_ascii() {
        let forms = |text: &str| read(read_fullwidth_forms, text);
        assert_eq!(
            forms("＋８１ ３－１２３４ー５６"),
            Some("+８１ ３-１２３４-５６".to_string())
        );
        assert_eq!(forms("ｅ＋７７"), Some("e+７７".to_string()));
        // No digit beside a form, and a dash beside one digit alone.
        assert_eq!(forms("（サーバー）　です"), None);
        assert_eq!(forms("−5 and – so"), None);
        assert_eq!(forms(""), None);
    }

    #[test]
    fn a_value_typed_in_fullwidth_letters_is_read_as_ascii() {
        let letters = |text: &str| read(read_fullwidth_letters, text);
        assert_eq!(
            letters("ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ　です"),
            Some("jane@example.com です".to_string())
        );
        assert_eq!(
            letters("jane＠example.com"),
            Some("jane@example.com".to_string())
        );
        assert_eq!(letters("Ａ です１２３（円）"), None);
    }
}
