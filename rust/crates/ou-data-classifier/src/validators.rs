//! The checksums and rules that turn a shape into a finding (Node's `Validators.ts`).
//!
//! Most identifiers carry a check digit so that a typo is caught where it is typed; the same
//! arithmetic tells a real card or ID number from any other run of digits of the same length.
//! Each function takes the value already normalized - digits only, or letters and digits in
//! capitals - and runs in time in line with its length.

use crate::js::JsStr;
use sha2::{Digest, Sha256};

/// Whether a code unit is an ASCII digit.
pub(crate) fn is_ascii_digit(unit: u16) -> bool {
    (0x30..=0x39).contains(&unit)
}

/// The digit at a position, or -1.
pub fn digit_at(digits: JsStr<'_>, index: usize) -> i64 {
    match digits.at(index) {
        Some(unit) if is_ascii_digit(unit) => i64::from(unit) - 0x30,
        _ => -1,
    }
}

/// Two digits of a text as a number, or -1.
pub fn two_digits(value: JsStr<'_>, index: usize) -> i64 {
    let tens = digit_at(value, index);
    let ones = digit_at(value, index + 1);
    if tens < 0 || ones < 0 {
        -1
    } else {
        tens * 10 + ones
    }
}

/// The number a run of ASCII digits writes (`Number(digits)`), held to what fits: 0 for none,
/// and -1 for a text with anything else in it.
pub(crate) fn number_of(digits: JsStr<'_>) -> i64 {
    digits
        .units()
        .iter()
        .try_fold(0i64, |number, unit| {
            is_ascii_digit(*unit).then(|| {
                number
                    .saturating_mul(10)
                    .saturating_add(i64::from(*unit) - 0x30)
            })
        })
        .unwrap_or(-1)
}

/// Luhn (ISO/IEC 7812-1): cards, Canada's SIN, South Africa's ID, IMEIs.
pub fn luhn(digits: JsStr<'_>) -> bool {
    if digits.len() < 2 {
        return false;
    }
    let mut sum = 0;
    for (place, unit) in digits.units().iter().rev().enumerate() {
        if !is_ascii_digit(*unit) {
            return false;
        }
        let digit = u32::from(*unit) - 0x30;
        sum += match (place % 2, digit) {
            (0, digit) => digit,
            (_, digit) if digit > 4 => digit * 2 - 9,
            (_, digit) => digit * 2,
        };
    }
    sum % 10 == 0
}

/// The remainder of a long decimal text divided by a small number, or -1 when it holds
/// anything but digits.
pub fn decimal_string_mod(digits: JsStr<'_>, divisor: i64) -> i64 {
    let mut remainder = 0;
    for index in 0..digits.len() {
        let digit = digit_at(digits, index);
        if digit < 0 {
            return -1;
        }
        remainder = (remainder * 10 + digit) % divisor;
    }
    remainder
}

/// ISO 7064 MOD 97-10 as IBANs use it: the first four characters move to the end, letters
/// become 10 to 35, and the number must leave 1 when divided by 97.
pub fn iban_mod97(iban: JsStr<'_>) -> bool {
    let mut remainder = 0i64;
    for unit in iban
        .slice_from(4)
        .units()
        .iter()
        .chain(iban.slice_to(4).units())
    {
        remainder = match unit {
            0x30..=0x39 => remainder * 10 + i64::from(*unit) - 0x30,
            0x41..=0x5a => remainder * 100 + i64::from(*unit) - 55,
            _ => return false,
        } % 97;
    }
    remainder == 1
}

// Verhoeff: India's Aadhaar.
const VERHOEFF_MULTIPLY: [[u8; 10]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 2, 3, 4, 0, 6, 7, 8, 9, 5],
    [2, 3, 4, 0, 1, 7, 8, 9, 5, 6],
    [3, 4, 0, 1, 2, 8, 9, 5, 6, 7],
    [4, 0, 1, 2, 3, 9, 5, 6, 7, 8],
    [5, 9, 8, 7, 6, 0, 4, 3, 2, 1],
    [6, 5, 9, 8, 7, 1, 0, 4, 3, 2],
    [7, 6, 5, 9, 8, 2, 1, 0, 4, 3],
    [8, 7, 6, 5, 9, 3, 2, 1, 0, 4],
    [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
];

const VERHOEFF_PERMUTE: [[u8; 10]; 8] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 5, 7, 6, 2, 8, 3, 0, 9, 4],
    [5, 8, 0, 3, 7, 9, 6, 1, 4, 2],
    [8, 9, 1, 6, 0, 4, 3, 5, 2, 7],
    [9, 4, 5, 3, 1, 2, 6, 8, 7, 0],
    [4, 2, 8, 6, 5, 7, 3, 9, 0, 1],
    [2, 7, 9, 3, 8, 0, 6, 4, 1, 5],
    [7, 0, 4, 6, 9, 1, 3, 2, 5, 8],
];

/// Verhoeff's check digit, India's Aadhaar number's.
pub fn verhoeff(digits: JsStr<'_>) -> bool {
    // A check digit with nothing to check: "" would pass, and so would "0".
    if digits.len() < 2 {
        return false;
    }
    let mut check = 0usize;
    for (position, unit) in digits.units().iter().rev().enumerate() {
        if !is_ascii_digit(*unit) {
            return false;
        }
        let permuted = VERHOEFF_PERMUTE[position % 8][usize::from(*unit - 0x30)];
        check = usize::from(VERHOEFF_MULTIPLY[check][usize::from(permuted)]);
    }
    check == 0
}

/// The weighted sum of a value's leading digits: digit i times `weights[i]`, or -1 when one of
/// them is not a digit.
pub fn weighted_digit_sum(digits: JsStr<'_>, weights: &[i64]) -> i64 {
    let mut sum = 0;
    for (index, weight) in weights.iter().enumerate() {
        let digit = digit_at(digits, index);
        if digit < 0 {
            return -1;
        }
        sum += digit * weight;
    }
    sum
}

/// ISO 7064 MOD 11,10 (a hybrid system): Germany's tax ID, Croatia's OIB. The last digit is
/// the check digit.
pub fn iso7064_mod11_mod10(digits: JsStr<'_>) -> bool {
    let mut product = 10;
    for index in 0..digits.len().saturating_sub(1) {
        let digit = digit_at(digits, index);
        if digit < 0 {
            return false;
        }
        let sum = match (digit + product) % 10 {
            0 => 10,
            sum => sum,
        };
        product = (sum * 2) % 11;
    }
    let check = match 11 - product {
        10 => 0,
        check => check,
    };
    digits
        .len()
        .checked_sub(1)
        .is_some_and(|last| check == digit_at(digits, last))
}

/// The EAN-13 / GTIN check digit (weights 1 and 3 from the left): the Swiss AHV number is an
/// EAN-13 with the prefix 756.
pub fn ean13(digits: JsStr<'_>) -> bool {
    if digits.len() != 13 {
        return false;
    }
    let sum = weighted_digit_sum(digits, &[1, 3, 1, 3, 1, 3, 1, 3, 1, 3, 1, 3]);
    sum >= 0 && (10 - sum % 10) % 10 == digit_at(digits, 12)
}

const DAYS_IN_MONTH: [i64; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Whether year-month-day is a real calendar date.
pub fn is_real_date(year: i64, month: i64, day: i64) -> bool {
    let Some(days) = usize::try_from(month - 1)
        .ok()
        .and_then(|month| DAYS_IN_MONTH.get(month))
    else {
        return false;
    };
    if day < 1 || day > *days {
        return false;
    }
    if month == 2 && day == 29 {
        return (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    }
    true
}

/// Whether a YYMMDD date - a two-digit year in either century - is real. Used by IDs that start
/// with a birth date and do not say which century.
pub fn is_real_two_digit_year_date(two_digit_year: i64, month: i64, day: i64) -> bool {
    is_real_date(1900 + two_digit_year, month, day)
        || is_real_date(2000 + two_digit_year, month, day)
}

const BASE58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Decodes base58 into bytes, or none if a character is outside the alphabet.
pub fn base58_decode(value: JsStr<'_>) -> Option<Vec<u8>> {
    // The number so far, least significant byte first.
    let mut bytes: Vec<u8> = Vec::new();
    for unit in value.units() {
        let digit = BASE58_ALPHABET
            .iter()
            .position(|character| u16::from(*character) == *unit)?;
        let mut carry = u32::try_from(digit).ok()?;
        for byte in &mut bytes {
            carry += u32::from(*byte) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    // Each leading "1" is a leading zero byte.
    let zeros = value.units().iter().take_while(|unit| **unit == 0x31);
    bytes.extend(zeros.map(|_| 0u8));
    bytes.reverse();
    Some(bytes)
}

/// Base58Check, as Bitcoin addresses and wallet-import keys use it: the last four bytes are the
/// first four of SHA-256(SHA-256(payload)).
pub fn base58_check(value: JsStr<'_>) -> bool {
    let Some(bytes) = base58_decode(value).filter(|bytes| bytes.len() >= 5) else {
        return false;
    };
    let (payload, checksum) = bytes.split_at(bytes.len() - 4);
    let digest = Sha256::digest(Sha256::digest(payload));
    digest[..4] == *checksum
}

/// The leading version byte of a Base58Check value.
pub fn base58_version(value: JsStr<'_>) -> Option<u8> {
    base58_decode(value)?.first().copied()
}

const BECH32_CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32_GENERATOR: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];

fn bech32_polymod(values: impl Iterator<Item = u32>) -> u32 {
    values.fold(1u32, |checksum, value| {
        let top = checksum >> 25;
        BECH32_GENERATOR.iter().enumerate().fold(
            ((checksum & 0x1ffffff) << 5) ^ value,
            |checksum, (bit, generator)| {
                if (top >> bit) & 1 == 1 {
                    checksum ^ generator
                } else {
                    checksum
                }
            },
        )
    })
}

/// Bech32 (BIP 173) and Bech32m (BIP 350), as Bitcoin's bc1 addresses use them: the polymod
/// over the expanded prefix and the data must equal 1 (Bech32) or 0x2bc830a3 (Bech32m). Takes
/// the address in lower case.
pub fn bech32(address: JsStr<'_>) -> bool {
    let Some(separator) = address.last_index_of("1") else {
        return false;
    };
    if separator < 1 || separator + 7 > address.len() || address.len() > 90 {
        return false;
    }
    let prefix = address.slice_to(separator);
    let mut values: Vec<u32> = prefix
        .units()
        .iter()
        .map(|unit| u32::from(*unit) >> 5)
        .collect();
    values.push(0);
    values.extend(prefix.units().iter().map(|unit| u32::from(*unit) & 31));
    for unit in address.slice_from(separator + 1).units() {
        let Some(value) = BECH32_CHARSET
            .iter()
            .position(|character| u16::from(*character) == *unit)
            .and_then(|value| u32::try_from(value).ok())
        else {
            return false;
        };
        values.push(value);
    }
    matches!(bech32_polymod(values.into_iter()), 1 | 0x2bc830a3)
}

/// Shannon entropy of a text in bits per character: random secrets sit above 3.5, words and
/// placeholders well below.
pub fn shannon_entropy(value: JsStr<'_>) -> f64 {
    // Each character with how often it is there, the first seen first: a sum of fractions
    // depends on their order in its last bits.
    let mut counts: Vec<(u32, u32)> = Vec::new();
    let mut total = 0u32;
    for character in value.code_points() {
        total += 1;
        match counts.iter_mut().find(|(known, _)| *known == character) {
            Some((_, count)) => *count += 1,
            None => counts.push((character, 1)),
        }
    }
    let mut entropy = 0.0;
    for (_, count) in counts {
        let probability = f64::from(count) / f64::from(total);
        entropy -= probability * probability.log2();
    }
    entropy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::JsString;

    fn check(function: fn(JsStr<'_>) -> bool, value: &str) -> bool {
        function(JsString::from(value).as_js())
    }

    #[test]
    fn each_checksum_takes_its_own_and_nothing_of_another_length() {
        assert!(check(luhn, "4111111111111111") && !check(luhn, "4111111111111112"));
        assert!(!check(luhn, "0") && !check(luhn, "41x1"));
        assert!(check(verhoeff, "2363") && !check(verhoeff, "2364"));
        assert!(!check(verhoeff, "") && !check(verhoeff, "0") && !check(verhoeff, "a0"));
        assert!(check(iban_mod97, "GB82WEST12345698765432") && !check(iban_mod97, "GB82west"));
        assert!(check(ean13, "7569217076985") && !check(ean13, "756921707698"));
        assert!(check(iso7064_mod11_mod10, "86095742719") && !check(iso7064_mod11_mod10, ""));
        assert!(check(bech32, "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"));
        assert!(!check(bech32, "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t5"));
        assert!(!check(bech32, "1") && !check(bech32, "bc1b"));
        assert!(check(base58_check, "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"));
        assert!(!check(base58_check, "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNb"));
        assert!(!check(base58_check, "0") && !check(base58_check, "11"));
    }

    #[test]
    fn a_date_is_real_or_not() {
        assert!(is_real_date(2024, 2, 29) && !is_real_date(2023, 2, 29));
        assert!(is_real_date(2000, 2, 29) && !is_real_date(1900, 2, 29));
        assert!(!is_real_date(2024, 13, 1) && !is_real_date(2024, 0, 1));
        assert!(!is_real_date(2024, 4, 31) && !is_real_date(2024, 4, 0));
        assert!(is_real_two_digit_year_date(0, 2, 29) && !is_real_two_digit_year_date(1, 2, 29));
    }

    #[test]
    fn numbers_are_read_from_their_digits() {
        let js = JsString::from("12a");
        assert_eq!(two_digits(js.as_js(), 0), 12);
        assert_eq!(two_digits(js.as_js(), 1), -1);
        assert_eq!(digit_at(js.as_js(), 9), -1);
        assert_eq!(number_of(js.as_js()), -1);
        assert_eq!(number_of(js.as_js().slice_to(2)), 12);
        assert_eq!(decimal_string_mod(js.as_js(), 97), -1);
        assert_eq!(weighted_digit_sum(js.as_js(), &[1, 2, 3]), -1);
        assert_eq!(weighted_digit_sum(js.as_js(), &[1, 2]), 5);
    }

    #[test]
    fn entropy_counts_whole_characters() {
        let bits = |value: &str| shannon_entropy(JsString::from(value).as_js());
        assert_eq!(bits(""), 0.0);
        assert_eq!(bits("aaaa"), 0.0);
        assert_eq!(bits("abcdefgh"), 3.0);
        assert_eq!(bits("\u{1f600}\u{1f601}"), 1.0);
    }
}
