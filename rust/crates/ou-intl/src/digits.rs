//! The digits of the numbering systems, and whole numbers written with them.

use crate::shared::shared;

/// The ten digits of a numbering system, and the sign of negative numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Digits {
    digits: [char; 10],
    minus: String,
}

impl Digits {
    /// Those of the system `name`; the usual ones where it has none ("roman").
    pub(crate) fn new(name: &str, minus: &str) -> Digits {
        let mut digits = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
        if let Some(known) = shared().digits.get(name) {
            for (digit, known) in digits.iter_mut().zip(known.chars()) {
                *digit = known;
            }
        }
        Digits {
            digits,
            minus: minus.to_string(),
        }
    }

    /// Whether a letter is one of the digits. The Chinese ones are words to ICU.
    pub(crate) fn has(&self, letter: char) -> bool {
        self.digits.contains(&letter) && !matches!(letter, '\u{3000}'..='\u{9fff}')
    }

    pub(crate) fn digit(&self, value: usize) -> char {
        self.digits.get(value % 10).copied().unwrap_or('0')
    }

    /// `text` with its digits written in this system.
    pub(crate) fn of_text(&self, text: &str) -> String {
        text.chars()
            .map(|letter| match letter.to_digit(10) {
                Some(digit) if letter.is_ascii() => self.digit(digit as usize),
                _ => letter,
            })
            .collect()
    }

    /// `number` with at least so many digits.
    pub(crate) fn write(&self, number: i64, least: usize) -> String {
        let digits = self.of_text(&format!("{:0least$}", number.unsigned_abs()));
        if number < 0 {
            format!("{}{digits}", self.minus)
        } else {
            digits
        }
    }

    /// The last two digits of `number`.
    pub(crate) fn write_two(&self, number: i64) -> String {
        self.write(number % 100, 2)
    }
}
