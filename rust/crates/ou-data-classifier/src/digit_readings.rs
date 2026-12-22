//! A text with every script's digits read by their values (Node's `DigitReadings.ts`, #10960).
//!
//! Japanese text often writes a card number in fullwidth digits (４１１１ １１１１ １１１１ １１１１),
//! Arabic and Persian text in their own. The detectors' patterns say `[0-9]`, so such a card was
//! neither found nor hidden. This reads a text as those patterns can: each decimal digit of the
//! 37 scripts whose digits Unicode's Basic Multilingual Plane holds written as the ASCII digit
//! of its value, as the OneUptime Android agent's redactor reads one.
//!
//! Each script's digits are read alone first, every other script's as no digit at all, so a
//! digit of another script right beside a card is no part of it. Then every script's are read
//! together, so a number typed in two scripts is read whole. A script is read alone only where
//! it holds a run of the shortest number's digits ([`MIN_DIGITS_OF_A_SCRIPT_READ_ALONE`]), and
//! at most [`MAX_SCRIPTS_READ_ALONE`] are.
//!
//! A digit is one code unit in either form, so a reading is exactly as long as the text, and a
//! match found in it is on the very characters the text writes it with.

/// The first of each script's ten decimal digits in the Basic Multilingual Plane (its zero), in
/// order: ASCII, Arabic-Indic, Persian (Extended Arabic-Indic), NKo, Devanagari, Bengali,
/// Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada, Malayalam, Sinhala, Thai, Lao, Tibetan,
/// Myanmar and Myanmar Shan, Khmer, Mongolian, Limbu, New Tai Lue, Tai Tham (two), Balinese,
/// Sundanese, Lepcha, Ol Chiki, Vai, Saurashtra, Kayah Li, Javanese, Myanmar Tai Laing, Cham,
/// Meetei Mayek and fullwidth.
pub const DIGIT_ZEROS: [u16; 37] = [
    0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66, 0x0ce6,
    0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80,
    0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
    0xff10,
];

const ASCII_ZERO: u16 = 0x30;

/// The lowest digit of a script beyond ASCII: Arabic-Indic's zero.
const LOWEST_BEYOND_ASCII: u16 = 0x0660;

/// The fewest digits of one script, each group apart by at most one space or dash, a value read
/// alone in that script's digits can be: the shortest of the numbers read in every script's
/// digits - a DEA number's, a phone number's - has seven.
pub const MIN_DIGITS_OF_A_SCRIPT_READ_ALONE: usize = 7;

/// The most scripts read alone in one text, the first to hold such a run first: every script's
/// digits are still read together.
pub const MAX_SCRIPTS_READ_ALONE: usize = 4;

/// The zero of the script whose ten decimal digits a code unit is one of, or none when it is no
/// digit.
pub fn digit_zero_of(unit: u16) -> Option<u16> {
    if unit < LOWEST_BEYOND_ASCII {
        return (0x30..=0x39).contains(&unit).then_some(ASCII_ZERO);
    }
    // The last zero at or before the unit.
    let after = DIGIT_ZEROS.partition_point(|zero| *zero <= unit);
    let zero = *DIGIT_ZEROS.get(after.checked_sub(1)?)?;
    (unit - zero <= 9).then_some(zero)
}

/// A digit's value, whatever its script.
pub fn digit_value_of(unit: u16) -> Option<u16> {
    digit_zero_of(unit).map(|zero| unit - zero)
}

/// Whether a text holds a digit of a script other than ASCII.
pub fn has_digit_beyond_ascii(text: &[u16]) -> bool {
    text.iter()
        .any(|unit| *unit >= LOWEST_BEYOND_ASCII && digit_zero_of(*unit).is_some())
}

/// The text with every digit of the 37 scripts written as the ASCII digit of its value, and
/// every other character as it is: "４１１１" is "4111".
pub fn fold_digits(text: &[u16]) -> Vec<u16> {
    text.iter()
        .map(|unit| digit_value_of(*unit).map_or(*unit, |value| ASCII_ZERO + value))
        .collect()
}

/// One script's reading: its digits written as ASCII ones, every other script's digits -
/// ASCII's among them - as no digit, no letter and no separator.
fn reading_of_script(text: &[u16], script_zero: u16) -> Vec<u16> {
    text.iter()
        .map(|unit| match digit_zero_of(*unit) {
            None => *unit,
            Some(zero) if zero == script_zero => ASCII_ZERO + unit - zero,
            Some(_) => 0,
        })
        .collect()
}

/// How many scripts' digits a text holds, and of those beyond ASCII the ones that hold a run of
/// [`MIN_DIGITS_OF_A_SCRIPT_READ_ALONE`] digits of their own, in the order they appear: a digit
/// of another script, two separators or anything else ends a run.
fn scripts_of(text: &[u16]) -> (usize, Vec<u16>) {
    let mut zeros: Vec<u16> = Vec::new();
    let mut with_runs: Vec<u16> = Vec::new();
    let mut run_zero = 0;
    let mut run_length = 0usize;
    let mut after_separator = false;
    for unit in text {
        let Some(zero) = digit_zero_of(*unit) else {
            if matches!(unit, 0x20 | 0x2d) && run_length > 0 && !after_separator {
                after_separator = true;
            } else {
                run_length = 0;
                after_separator = false;
            }
            continue;
        };
        if !zeros.contains(&zero) {
            zeros.push(zero);
        }
        run_length = if zero == run_zero && run_length > 0 {
            run_length + 1
        } else {
            1
        };
        run_zero = zero;
        after_separator = false;
        if run_length == MIN_DIGITS_OF_A_SCRIPT_READ_ALONE
            && zero != ASCII_ZERO
            && !with_runs.contains(&zero)
        {
            with_runs.push(zero);
        }
    }
    (zeros.len(), with_runs)
}

/// The readings of a text a detector of every script's digits reads beside the text itself:
/// each script beyond ASCII that holds a run of a value's digits alone, at most
/// [`MAX_SCRIPTS_READ_ALONE`] of them, then all of them together - unless that one script's
/// reading is every digit's already. None when the text holds no digit beyond ASCII. Each is as
/// long as the text.
pub fn read_digits_of_every_script(text: &[u16]) -> Vec<Vec<u16>> {
    if !has_digit_beyond_ascii(text) {
        return Vec::new();
    }
    let (scripts, with_runs) = scripts_of(text);
    let mut readings: Vec<Vec<u16>> = with_runs
        .iter()
        .take(MAX_SCRIPTS_READ_ALONE)
        .map(|zero| reading_of_script(text, *zero))
        .collect();
    // One script's digits alone, read alone already: that is every digit's reading.
    if !(scripts == 1 && readings.len() == 1) {
        readings.push(fold_digits(text));
    }
    readings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn readings(text: &str) -> Vec<String> {
        read_digits_of_every_script(&units(text))
            .iter()
            .map(|reading| String::from_utf16_lossy(reading))
            .collect()
    }

    #[test]
    fn a_digit_is_read_by_its_value_whatever_its_script() {
        for zero in DIGIT_ZEROS {
            for value in 0..10 {
                assert_eq!(digit_value_of(zero + value), Some(value));
            }
        }
        for other in [0x2f, 0x3a, 0x65f, 0x66a, 0xff0f, 0xff1a, 0xffff, 0x41, 0] {
            assert_eq!(digit_zero_of(other), None, "{other:x}");
        }
        assert_eq!(fold_digits(&units("４１a٣")), units("41a3"));
    }

    #[test]
    fn each_script_is_read_alone_then_all_of_them_together() {
        assert_eq!(readings("4111 1111"), Vec::<String>::new());
        // One script alone is every digit's reading.
        assert_eq!(readings("４１１１ １１１１"), ["4111 1111"]);
        // A digit of another script beside it is no part of it when it is read alone.
        assert_eq!(readings("４１１１１１１1"), ["4111111\0", "41111111"]);
        // Too short to read alone.
        assert_eq!(readings("٣٤ 5"), ["34 5"]);
        // Two separators end a run.
        assert_eq!(readings("٣٣٣٣  ٣٣٣"), ["3333  333"]);
    }
}
