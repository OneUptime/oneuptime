//! Government IDs: how each country's number is told from any other run of digits (Node's
//! `GovernmentIdDetectors.ts`).
//!
//! Most national IDs carry their own proof - a check digit worked out from the rest (Luhn, a mod
//! 11 or mod 97 sum, ISO 7064, Verhoeff, a letter table), and often the holder's birth date, sex
//! or region written in. A candidate is a finding only when that arithmetic and those dates
//! hold, so twelve digits are not an Aadhaar number unless Verhoeff says so.
//!
//! How sure a value is on its own follows from what proves it:
//!
//! - High: a check digit on a shape no other number shares - letters or a fixed prefix.
//! - Medium: a check digit on a shape other numbers share.
//! - Low: the format alone. Nothing in the value proves what it is.
//!
//! Some count only beside a word that names them: a number with no check and a common shape (a
//! passport, a driver's license, an EIN), and a plain run of nine to thirteen digits that a
//! single check digit proves, since one random number in ten or eleven passes, and Unix
//! timestamps and phone numbers have those lengths. Where the grouped form is distinctive and the
//! bare one is not (an SSN as 123-45-6789 or as 123456789), the type has a detector for each.
//! Every detector refuses placeholders, and the samples that agencies and documentation publish
//! are counted apart as test values.
//!
//! A number typed in groups is also not taken from a longer chain of groups: 123-45-6789-01 holds
//! no SSN. Each is read however it is written: its check digit, its birth date and the words it
//! needs around it prove it the same way.

use crate::data_confidence::DataConfidence;
use crate::detector::{
    alphanumeric_upper, digits_only, is_placeholder_digits, DetectorDefinition, QuickCheck,
    TestValues, Validate,
};
use crate::detectors::this_year;
use crate::js::{JsStr, JsString};
use crate::validators::{
    decimal_string_mod, digit_at, ean13, is_real_date, is_real_two_digit_year_date,
    iso7064_mod11_mod10, luhn, number_of, two_digits, verhoeff, weighted_digit_sum,
};

/// The value in capitals without the spaces, dashes, dots and slashes people group it with -
/// keeping the Ñ and & of a Mexican RFC, which [`alphanumeric_upper`] would drop.
fn without_separators(value: JsStr<'_>) -> JsString {
    let kept: Vec<u16> = value
        .units()
        .iter()
        .copied()
        .filter(|unit| !matches!(unit, 0x20 | 0x2d | 0x2e | 0x2f))
        .collect();
    JsStr::from(kept.as_slice()).to_upper_case()
}

/// The check digit most mod 11 schemes share: 11 less the remainder of the weighted sum, where a
/// remainder of 0 or 1 gives 0 (Brazil's CPF and CNPJ, Portugal's NIF, Japan's My Number).
fn mod11_check_digit(sum: i64) -> i64 {
    match sum % 11 {
        remainder if remainder < 2 => 0,
        remainder => 11 - remainder,
    }
}

/// A value with no placeholder digits: neither 000000000 nor 123456789.
fn is_not_placeholder(value: JsStr<'_>) -> bool {
    !is_placeholder_digits(digits_only(value).as_js())
}

/// Whether a value's first two digits are one of these codes, each a pair of digits.
fn starts_with_one_of(value: JsStr<'_>, codes: &[&str]) -> bool {
    codes.iter().any(|code| value.starts_with(code))
}

// NORTH AMERICA.

/// The SSA's rules for an SSN, which has no check digit: no area 000, 666 or 900-999 (never
/// issued - 9xx is the ITIN's), no group 00, no serial 0000.
fn is_us_ssn(digits: JsStr<'_>) -> bool {
    let area = number_of(digits.slice_to(3));
    digits.len() == 9
        && !is_placeholder_digits(digits)
        && area != 0
        && area != 666
        && area < 900
        && digits.slice(3, 5) != "00"
        && digits.slice_from(5) != "0000"
}

/// SSNs printed where everyone could copy them: the Woolworth wallet card (078-05-1120), a 1940
/// Social Security pamphlet (219-09-9999) and LifeLock's advertisements (457-55-5462). The
/// advertising range 987-65-4320 to 4329 is 9xx, which no SSN has.
const US_SSN_SAMPLES: &[&str] = &["078051120", "219099999", "457555462"];

const US_SSN_KEYWORDS: &[&str] = &[
    "ssn",
    "social security",
    "social security number",
    "ss number",
    "ss no",
    "soc sec",
];

/// An ITIN: always a 9 first, and a group the IRS issues in (50-65, 70-88, 90-92, 94-99).
fn is_us_itin(digits: JsStr<'_>) -> bool {
    digits.len() == 9
        && digits.starts_with("9")
        && matches!(
            two_digits(digits, 3),
            50..=65 | 70..=88 | 90..=92 | 94..=99
        )
        && !is_placeholder_digits(digits)
}

/// The range advertisements print for a made-up SSN, 987-65-4320 to 4329: its group, 65, is one
/// ITINs are issued in.
fn is_advertising_number(digits: JsStr<'_>) -> bool {
    digits.starts_with("98765432")
}

const US_ITIN_KEYWORDS: &[&str] = &[
    "itin",
    "taxpayer id",
    "taxpayer identification number",
    "individual taxpayer",
];

/// EIN prefixes the IRS never gave a campus, so no EIN starts with them.
const US_EIN_UNUSED_PREFIXES: &[&str] = &[
    "00", "07", "08", "09", "17", "18", "19", "28", "29", "49", "69", "70", "78", "79", "89", "96",
    "97",
];

fn is_us_ein(digits: JsStr<'_>) -> bool {
    digits.len() == 9
        && !starts_with_one_of(digits, US_EIN_UNUSED_PREFIXES)
        && !is_placeholder_digits(digits)
}

/// A SIN's first digit says who holds it: 1-7 a province, 9 a temporary resident. 0 and 8 are
/// never a person's (8 is a business number).
fn is_ca_sin(digits: JsStr<'_>) -> bool {
    digits.len() == 9
        && !matches!(digit_at(digits, 0), 0 | 8)
        && !is_placeholder_digits(digits)
        && luhn(digits)
}

// UNITED KINGDOM.

/// Prefixes HMRC never allocates.
const UK_NINO_UNUSED_PREFIXES: &[&str] = &["BG", "GB", "KN", "NK", "NT", "TN", "ZZ"];

fn is_uk_nino(value: JsStr<'_>) -> bool {
    value.len() == 9
        && !starts_with_one_of(value, UK_NINO_UNUSED_PREFIXES)
        && !is_placeholder_digits(value.slice(2, 8))
}

/// A DVLA licence number: five letters of the surname (padded with 9s), the birth date as
/// decade, month (plus 50 for women), day and year, two initials (or one and a 9), a digit and
/// two check characters.
fn is_uk_driving_licence(value: JsStr<'_>) -> bool {
    if value.len() != 16 {
        return false;
    }
    // A short surname is padded with 9s, and nothing follows the padding.
    let surname = value.slice(1, 5);
    let padding = surname
        .units()
        .iter()
        .position(|unit| *unit == 0x39)
        .unwrap_or(surname.len());
    if surname
        .slice_from(padding)
        .units()
        .iter()
        .any(|unit| *unit != 0x39)
    {
        return false;
    }
    let month = match two_digits(value, 6) {
        month if month > 50 => month - 50,
        month => month,
    };
    let year = digit_at(value, 5) * 10 + digit_at(value, 10);
    is_real_two_digit_year_date(year, month, two_digits(value, 8))
}

// LATIN AMERICA.

/// The CURP check alphabet: digits, then letters with Ñ (written &) after N.
const MX_CURP_ALPHABET: &str = "0123456789ABCDEFGHIJKLMN&OPQRSTUVWXYZ";

/// Where a character is in an alphabet, or -1.
fn place_in(alphabet: &str, unit: Option<u16>) -> i64 {
    unit.and_then(|unit| {
        alphabet
            .bytes()
            .position(|character| u16::from(character) == unit)
    })
    .and_then(|place| i64::try_from(place).ok())
    .unwrap_or(-1)
}

/// The character of an alphabet at a place.
fn character_of(alphabet: &str, place: i64) -> Option<u16> {
    let place = usize::try_from(place).ok()?;
    alphabet.as_bytes().get(place).map(|byte| u16::from(*byte))
}

/// Whether a check character is the one an alphabet holds at a place.
fn is_character_of(alphabet: &str, place: i64, check: Option<u16>) -> bool {
    check.is_some() && character_of(alphabet, place) == check
}

/// A CURP: a real birth date in the century its homoclave says (a digit before 2000, a letter
/// after), and the mod 10 check digit over the other seventeen characters.
fn is_mx_curp(value: JsStr<'_>) -> bool {
    if value.len() != 18 {
        return false;
    }
    let century = if digit_at(value, 16) >= 0 { 1900 } else { 2000 };
    if !is_real_date(
        century + two_digits(value, 4),
        two_digits(value, 6),
        two_digits(value, 8),
    ) {
        return false;
    }
    let sum: i64 = (0..17i64)
        .zip(value.units())
        .map(|(index, unit)| place_in(MX_CURP_ALPHABET, Some(*unit)) * (18 - index))
        .sum();
    (10 - sum % 10) % 10 == digit_at(value, 17)
}

/// An RFC: three letters (a company) or four (a person, Ñ and & included), the date of birth or
/// founding, and a three-character homoclave.
fn is_mx_rfc(value: JsStr<'_>) -> bool {
    if value.len() != 12 && value.len() != 13 {
        return false;
    }
    let date = value.len() - 9;
    is_real_two_digit_year_date(
        two_digits(value, date),
        two_digits(value, date + 2),
        two_digits(value, date + 4),
    )
}

/// Two mod 11 check digits, and never one digit repeated (111.111.111-11 passes the arithmetic).
fn is_br_cpf(digits: JsStr<'_>) -> bool {
    digits.len() == 11
        && !is_placeholder_digits(digits)
        && mod11_check_digit(weighted_digit_sum(digits, &[10, 9, 8, 7, 6, 5, 4, 3, 2]))
            == digit_at(digits, 9)
        && mod11_check_digit(weighted_digit_sum(
            digits,
            &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2],
        )) == digit_at(digits, 10)
}

/// A CNPJ check digit. Each character counts as its character code less 48: a digit as itself and
/// a letter of the new CNPJ from 17 (A) up, as the Receita Federal defines it.
fn br_cnpj_check_digit(value: JsStr<'_>, weights: &[i64]) -> i64 {
    let sum = value
        .units()
        .iter()
        .zip(weights)
        .map(|(unit, weight)| (i64::from(*unit) - 0x30) * weight)
        .sum();
    mod11_check_digit(sum)
}

fn is_br_cnpj(value: JsStr<'_>) -> bool {
    value.len() == 14
        && !is_placeholder_digits(value)
        && br_cnpj_check_digit(value, &[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]) == digit_at(value, 12)
        && br_cnpj_check_digit(value, &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2])
            == digit_at(value, 13)
}

/// A CUIT or CUIL: the kind of holder, the DNI and the check digit - 11 less the remainder, where
/// 11 gives 0 and 10 gives 9.
///
/// Where a woman's number (27) would need the check digit 10, AFIP issues it with the prefix 23
/// and the check digit 4 instead - the digit this sum gives the number with that prefix.
fn is_ar_cuit(digits: JsStr<'_>) -> bool {
    let check = match weighted_digit_sum(digits, &[5, 4, 3, 2, 7, 6, 5, 4, 3, 2]) % 11 {
        0 => 0,
        1 => 9,
        remainder => 11 - remainder,
    };
    digits.len() == 11
        && !is_placeholder_digits(digits.slice(2, 10))
        && check == digit_at(digits, 10)
}

/// The RUT check: the body's digits from the right times 2, 3, 4, 5, 6, 7, 2, 3 ...; 11 less the
/// remainder, where 11 is 0 and 10 is K.
fn is_cl_rut(value: JsStr<'_>) -> bool {
    let body = value.without_last(1);
    if body.len() < 7 || body.len() > 8 || is_placeholder_digits(body) {
        return false;
    }
    let sum: i64 = (0..body.len())
        .rev()
        .zip([2, 3, 4, 5, 6, 7].into_iter().cycle())
        .map(|(index, weight)| digit_at(body, index) * weight)
        .sum();
    match 11 - sum % 11 {
        11 => value.ends_with("0"),
        10 => value.ends_with("K"),
        check => digit_at(value, value.len() - 1) == check,
    }
}

// WESTERN AND CENTRAL EUROPE.

/// The DNI and NIE check letters, by the number's remainder modulo 23.
const ES_ID_LETTERS: &str = "TRWAGMYFPDXBNJZSQVHLCKE";

fn is_es_dni(value: JsStr<'_>) -> bool {
    let digits = value.slice_to(8);
    value.len() == 9
        && !is_placeholder_digits(digits)
        && is_character_of(ES_ID_LETTERS, number_of(digits) % 23, value.at(8))
}

/// X, Y and Z stand for 0, 1 and 2 in front of the seven digits.
fn is_es_nie(value: JsStr<'_>) -> bool {
    let digits = value.slice(1, 8);
    if value.len() != 9 || is_placeholder_digits(digits) {
        return false;
    }
    let number = place_in("XYZ", value.at(0)) * 10_000_000 + number_of(digits);
    is_character_of(ES_ID_LETTERS, number % 23, value.at(8))
}

fn is_pt_nif(digits: JsStr<'_>) -> bool {
    digits.len() == 9
        && !is_placeholder_digits(digits)
        && mod11_check_digit(weighted_digit_sum(digits, &[9, 8, 7, 6, 5, 4, 3, 2]))
            == digit_at(digits, 8)
}

/// A NIR: sex, year, month, department (2A and 2B for Corsica), commune, order number and the
/// two-digit key, 97 less the thirteen digits modulo 97.
fn is_fr_nir(value: JsStr<'_>) -> bool {
    if value.len() != 15 {
        return false;
    }
    // A month 01-12, or one of the codes INSEE uses when it is not known.
    if !matches!(two_digits(value, 3), 1..=12 | 20..=42 | 50..) {
        return false;
    }
    // In the key Corsica's 2A counts as 19 and 2B as 18.
    let mut number = JsString::from(value.slice_to(5));
    number.push_str(&match value.slice(5, 7) {
        department if department == "2A" => "19".to_string(),
        department if department == "2B" => "18".to_string(),
        department => department.to_string(),
    });
    number.push(value.slice(7, 13));
    let number = number.as_js();
    !is_placeholder_digits(number) && 97 - decimal_string_mod(number, 97) == two_digits(value, 13)
}

/// The Bundeszentralamt für Steuern's rule for the first ten digits: exactly one digit appears
/// twice or three times and every other at most once, and a digit that appears three times never
/// three in a row.
fn has_de_tax_id_digits(digits: JsStr<'_>) -> bool {
    let first_ten = digits.slice_to(10);
    let mut repeated = None;
    for digit in 0x30..=0x39u16 {
        let count = first_ten
            .units()
            .iter()
            .filter(|unit| **unit == digit)
            .count();
        if count > 3 || (count > 1 && repeated.is_some()) {
            return false;
        }
        if count > 1 {
            repeated = Some(digit);
        }
    }
    repeated.is_some_and(|repeated| {
        !first_ten
            .units()
            .windows(3)
            .any(|run| run.iter().all(|unit| *unit == repeated))
    })
}

fn is_de_tax_id(digits: JsStr<'_>) -> bool {
    digits.len() == 11
        && !digits.starts_with("0")
        && has_de_tax_id_digits(digits)
        && iso7064_mod11_mod10(digits)
}

const IT_MONTH_LETTERS: &str = "ABCDEHLMPRST";
const IT_DIGIT_LETTERS: &str = "LMNPQRSTUV";

/// What a character in an odd place (the first, third ...) adds to the check: a digit counts as
/// the letter in its place, 0 as A.
const IT_ODD_PLACE_VALUES: [i64; 26] = [
    1, 0, 5, 7, 9, 13, 15, 17, 19, 21, 2, 4, 18, 20, 11, 3, 6, 8, 12, 14, 16, 10, 22, 25, 24, 23,
];

/// Two digits of a codice fiscale, either of which may be an omocodia letter, or -1.
fn it_two_digits(value: JsStr<'_>, index: usize) -> i64 {
    let digit = |index: usize| match digit_at(value, index) {
        -1 => place_in(IT_DIGIT_LETTERS, value.at(index)),
        digit => digit,
    };
    let (tens, ones) = (digit(index), digit(index + 1));
    if tens < 0 || ones < 0 {
        -1
    } else {
        tens * 10 + ones
    }
}

/// A codice fiscale: three letters of the surname and three of the name, the birth year, a month
/// letter, the day (plus 40 for women), the Belfiore code of the place of birth and the check
/// letter. Where two people's codes would be the same, digits are swapped for the letters
/// LMNPQRSTUV (omocodia).
fn is_it_codice_fiscale(value: JsStr<'_>) -> bool {
    if value.len() != 16 {
        return false;
    }
    let year = it_two_digits(value, 6);
    let day = match it_two_digits(value, 9) {
        day if day > 40 => day - 40,
        day => day,
    };
    if year < 0
        || !is_real_two_digit_year_date(year, place_in(IT_MONTH_LETTERS, value.at(8)) + 1, day)
    {
        return false;
    }
    let mut sum = 0;
    for (index, unit) in value.slice_to(15).units().iter().enumerate() {
        let place = match unit {
            0x30..=0x39 => unit - 0x30,
            0x41..=0x5a => unit - 0x41,
            _ => return false,
        };
        sum += if index % 2 == 0 {
            IT_ODD_PLACE_VALUES[usize::from(place)]
        } else {
            i64::from(place)
        };
    }
    value.at(15).map(i64::from) == Some(0x41 + sum % 26)
}

/// The eleven test: 9, 8 ... 2 times the first eight, less the ninth.
fn is_nl_bsn(digits: JsStr<'_>) -> bool {
    digits.len() == 9
        && !is_placeholder_digits(digits)
        && (weighted_digit_sum(digits, &[9, 8, 7, 6, 5, 4, 3, 2]) - digit_at(digits, 8)) % 11 == 0
}

/// The key is 97 less the first nine digits modulo 97 - with a 2 in front of them for people born
/// from 2000 - and the birth date is real in the century the key says.
fn is_be_national_number(digits: JsStr<'_>) -> bool {
    if digits.len() != 11 || is_placeholder_digits(digits) {
        return false;
    }
    let base = number_of(digits.slice_to(9));
    let key = two_digits(digits, 9);
    let before_2000 = 97 - base % 97 == key;
    let from_2000 = 97 - (2_000_000_000 + base) % 97 == key;
    let sequence = number_of(digits.slice(6, 9));
    if !(before_2000 || from_2000) || sequence == 0 || sequence == 999 {
        return false;
    }
    // A BIS number adds 20 or 40 to the month.
    let month = match two_digits(digits, 2) {
        month if month >= 40 => month - 40,
        month if month >= 20 => month - 20,
        month => month,
    };
    let day = two_digits(digits, 4);
    if month > 12 || day > 31 {
        return false;
    }
    // A birth date that is not known is written with a month or day of 00.
    if month == 0 || day == 0 {
        return true;
    }
    let year = two_digits(digits, 0);
    (before_2000 && is_real_date(1900 + year, month, day))
        || (from_2000 && is_real_date(2000 + year, month, day))
}

/// A birth date whose month carries the century - 01-12 the 1900s, 21-32 the 2000s, 41-52 the
/// 2100s, 61-72 the 2200s, 81-92 the 1800s - and the check digit weighted 1, 3, 7, 9.
fn is_pl_pesel(digits: JsStr<'_>) -> bool {
    if digits.len() != 11 || is_placeholder_digits(digits) {
        return false;
    }
    let month = two_digits(digits, 2);
    let century = match month / 20 {
        0 => 1900,
        1 => 2000,
        2 => 2100,
        3 => 2200,
        _ => 1800,
    };
    let sum = weighted_digit_sum(digits, &[1, 3, 7, 9, 1, 3, 7, 9, 1, 3]);
    is_real_date(
        century + two_digits(digits, 0),
        month % 20,
        two_digits(digits, 4),
    ) && (10 - sum % 10) % 10 == digit_at(digits, 10)
}

// NORTHERN EUROPE.

/// A personnummer: a real birth date and Luhn, both read from the ten digits without the century.
/// A coordination number adds 60 to the day.
fn is_se_personnummer(digits: JsStr<'_>) -> bool {
    if digits.len() != 10 && digits.len() != 12 {
        return false;
    }
    let ten = digits.last_units(10);
    let month = two_digits(ten, 2);
    let day = match two_digits(ten, 4) {
        day if day > 60 => day - 60,
        day => day,
    };
    let is_real = if digits.len() == 12 {
        is_real_date(number_of(digits.slice_to(4)), month, day)
    } else {
        is_real_two_digit_year_date(two_digits(ten, 0), month, day)
    };
    is_real && !is_placeholder_digits(ten) && luhn(ten)
}

/// Skatteverket's example, 19121212-1212.
fn is_se_sample(digits: JsStr<'_>) -> bool {
    digits.ends_with("1212121212")
}

/// A real birth date and both mod 11 check digits. A D-number adds 40 to the day, an H-number 40
/// to the month, and the Tax Administration's synthetic test people 80 to the month.
fn is_no_fodselsnummer(digits: JsStr<'_>) -> bool {
    if digits.len() != 11 || is_placeholder_digits(digits) {
        return false;
    }
    let day = match two_digits(digits, 0) {
        day if day > 40 => day - 40,
        day => day,
    };
    let month = match two_digits(digits, 2) {
        month if month > 80 => month - 80,
        month if month > 40 => month - 40,
        month => month,
    };
    // 11 less the remainder, 11 giving 0. A 10 means no number has these digits.
    let check_digit = |weights: &[i64]| (11 - weighted_digit_sum(digits, weights) % 11) % 11;
    is_real_two_digit_year_date(two_digits(digits, 4), month, day)
        && check_digit(&[3, 7, 6, 1, 8, 9, 4, 5, 2]) == digit_at(digits, 9)
        && check_digit(&[5, 4, 3, 2, 7, 6, 5, 4, 3, 2]) == digit_at(digits, 10)
}

/// A Tenor synthetic test person: their birth month has 80 added.
fn is_no_synthetic_person(digits: JsStr<'_>) -> bool {
    two_digits(digits, 2) > 80
}

/// Whether a number's first six digits are a real birth date, day first.
fn starts_with_day_first_date(digits: JsStr<'_>) -> bool {
    is_real_two_digit_year_date(
        two_digits(digits, 4),
        two_digits(digits, 2),
        two_digits(digits, 0),
    )
}

/// Whether a number's first six digits are a real birth date, year first.
fn starts_with_year_first_date(digits: JsStr<'_>) -> bool {
    is_real_two_digit_year_date(
        two_digits(digits, 0),
        two_digits(digits, 2),
        two_digits(digits, 4),
    )
}

fn is_dk_cpr(digits: JsStr<'_>) -> bool {
    digits.len() == 10 && !is_placeholder_digits(digits) && starts_with_day_first_date(digits)
}

/// The HETU check characters, by DDMMYYNNN modulo 31.
const FI_HETU_CHECK_CHARACTERS: &str = "0123456789ABCDEFHJKLMNPRSTUVWXY";

/// A HETU: DDMMYY, the century sign (+ for the 1800s; -, U-Y for the 1900s; A-F for the 2000s),
/// the individual number and the check character.
fn is_fi_hetu(value: JsStr<'_>) -> bool {
    if value.len() != 11 {
        return false;
    }
    let century = match value.at(6) {
        Some(0x2b) => 1800,
        Some(0x2d | 0x55..=0x59) => 1900,
        Some(0x41..=0x46) => 2000,
        _ => return false,
    };
    let individual = number_of(value.slice(7, 10));
    individual >= 2
        && is_real_date(
            century + two_digits(value, 4),
            two_digits(value, 2),
            two_digits(value, 0),
        )
        && is_character_of(
            FI_HETU_CHECK_CHARACTERS,
            (number_of(value.slice_to(6)) * 1000 + individual) % 31,
            value.at(10),
        )
}

/// The Digital and Population Data Services Agency's test codes, whose individual number is
/// 900-999, and the example every reference uses.
fn is_fi_test_hetu(value: JsStr<'_>) -> bool {
    number_of(value.slice(7, 10)) >= 900 || value == "131052-308T"
}

const IE_PPSN_LETTERS: &str = "WABCDEFGHIJKLMNOPQRSTUV";

/// A PPS number: seven digits, the check letter and, since 2013, a second letter. A second letter
/// A or B counts in the check, at weight 9.
fn is_ie_ppsn(value: JsStr<'_>) -> bool {
    if (value.len() != 8 && value.len() != 9) || is_placeholder_digits(value.slice_to(7)) {
        return false;
    }
    let second = match value.at(8) {
        Some(0x41) => 9,
        Some(0x42) => 18,
        _ => 0,
    };
    let sum = weighted_digit_sum(value, &[8, 7, 6, 5, 4, 3, 2]) + second;
    is_character_of(IE_PPSN_LETTERS, sum % 23, value.at(7))
}

/// 756, Switzerland's EAN prefix, and the EAN-13 check digit.
fn is_ch_ahv(digits: JsStr<'_>) -> bool {
    digits.len() == 13
        && digits.starts_with("756")
        && !is_placeholder_digits(digits.slice(3, 12))
        && ean13(digits)
}

// SOUTH-EAST EUROPE AND THE MIDDLE EAST.

/// A CNP: sex and century, YYMMDD, the county, a serial and the check digit weighted
/// 279146358279.
fn is_ro_cnp(digits: JsStr<'_>) -> bool {
    if digits.len() != 13 || is_placeholder_digits(digits) {
        return false;
    }
    let year = two_digits(digits, 1);
    let month = two_digits(digits, 3);
    let day = two_digits(digits, 5);
    // 7-9, residents and foreigners, do not say the century.
    let is_real = match digit_at(digits, 0) {
        1 | 2 => is_real_date(1900 + year, month, day),
        3 | 4 => is_real_date(1800 + year, month, day),
        5 | 6 => is_real_date(2000 + year, month, day),
        _ => is_real_two_digit_year_date(year, month, day),
    };
    // Counties 01-52, and 70 and up for registrations made elsewhere.
    if !is_real || !matches!(two_digits(digits, 7), 1..=52 | 70..) || digits.slice(9, 12) == "000" {
        return false;
    }
    let check = match weighted_digit_sum(digits, &[2, 7, 9, 1, 4, 6, 3, 5, 8, 2, 7, 9]) % 11 {
        10 => 1,
        remainder => remainder,
    };
    check == digit_at(digits, 12)
}

/// A real birth date in the century the month carries - 20 added for the 1800s and 40 for the
/// 2000s - and the mod 11 check digit.
fn is_bg_egn(digits: JsStr<'_>) -> bool {
    if digits.len() != 10 || is_placeholder_digits(digits) {
        return false;
    }
    let (century, month) = match two_digits(digits, 2) {
        month if month > 40 => (2000, month - 40),
        month if month > 20 => (1800, month - 20),
        month => (1900, month),
    };
    let check = match weighted_digit_sum(digits, &[2, 4, 8, 5, 10, 9, 7, 3, 6]) % 11 {
        10 => 0,
        remainder => remainder,
    };
    is_real_date(
        century + two_digits(digits, 0),
        month,
        two_digits(digits, 4),
    ) && check == digit_at(digits, 9)
}

fn is_hr_oib(digits: JsStr<'_>) -> bool {
    digits.len() == 11 && !is_placeholder_digits(digits) && iso7064_mod11_mod10(digits)
}

fn is_gr_amka(digits: JsStr<'_>) -> bool {
    digits.len() == 11
        && !is_placeholder_digits(digits)
        && starts_with_day_first_date(digits)
        && luhn(digits)
}

/// The two T.C. Kimlik checks: the tenth digit is seven times the sum of the odd places less the
/// sum of the even ones, modulo 10; the eleventh is the sum of the first ten, modulo 10.
fn is_tr_tckn(digits: JsStr<'_>) -> bool {
    if digits.len() != 11 || is_placeholder_digits(digits) {
        return false;
    }
    let sum_of = |first: usize| -> i64 {
        (first..9)
            .step_by(2)
            .map(|index| digit_at(digits, index))
            .sum()
    };
    let (odd, even) = (sum_of(0), sum_of(1));
    let tenth = digit_at(digits, 9);
    (odd * 7 - even).rem_euclid(10) == tenth && (odd + even + tenth) % 10 == digit_at(digits, 10)
}

fn is_il_teudat_zehut(digits: JsStr<'_>) -> bool {
    digits.len() == 9 && !is_placeholder_digits(digits) && luhn(digits)
}

/// A South African ID: YYMMDD, four digits for sex, citizenship (0 citizen, 1 permanent resident,
/// 2 refugee), a digit once used for race, and Luhn.
fn is_za_id(digits: JsStr<'_>) -> bool {
    digits.len() == 13
        && !is_placeholder_digits(digits)
        && digit_at(digits, 10) <= 2
        && starts_with_year_first_date(digits)
        && luhn(digits)
}

// ASIA.

/// An Emirates ID: 784 (the UAE's ISO code), a year of birth that has passed, a serial and Luhn
/// over the fifteen digits.
fn is_ae_emirates_id(digits: JsStr<'_>) -> bool {
    digits.len() == 15
        && digits.starts_with("784")
        && number_of(digits.slice(3, 7)) <= this_year()
        && !is_placeholder_digits(digits.slice(7, 14))
        && luhn(digits)
}

/// 1 for a citizen, 2 for a resident's iqama, then nine digits and Luhn.
fn is_sa_national_id(digits: JsStr<'_>) -> bool {
    digits.len() == 10
        && (digits.starts_with("1") || digits.starts_with("2"))
        && !is_placeholder_digits(digits)
        && luhn(digits)
}

const IN_AADHAAR_KEYWORDS: &[&str] = &["aadhaar", "aadhar", "uid number", "uidai", "आधार"];

/// UIDAI never issues 0 or 1 first, and the last digit is a Verhoeff check.
fn is_in_aadhaar(digits: JsStr<'_>) -> bool {
    digits.len() == 12
        && digit_at(digits, 0) >= 2
        && !is_placeholder_digits(digits)
        && verhoeff(digits)
}

/// The residents of UIDAI's authentication sandbox: 9999 9999 00xx.
fn is_aadhaar_sandbox_number(digits: JsStr<'_>) -> bool {
    digits.starts_with("99999999")
}

fn is_in_pan(value: JsStr<'_>) -> bool {
    value.len() == 10 && value.slice(5, 9) != "0000"
}

/// The provinces a region code starts with (71 Taiwan, 81-83 HK, Macau, Taiwan residents).
const CN_PROVINCES: &[&str] = &[
    "11", "12", "13", "14", "15", "21", "22", "23", "31", "32", "33", "34", "35", "36", "37", "41",
    "42", "43", "44", "45", "46", "50", "51", "52", "53", "54", "61", "62", "63", "64", "65", "71",
    "81", "82", "83",
];

/// The check characters of ISO 7064 MOD 11-2, as GB 11643 writes it.
const CN_CHECK_CHARACTERS: &str = "10X98765432";

/// A resident identity number: the six-digit region code, a birth date that has passed, a
/// sequence number and the check character (0-9 or X).
fn is_cn_resident_id(value: JsStr<'_>) -> bool {
    if value.len() != 18 || !starts_with_one_of(value, CN_PROVINCES) {
        return false;
    }
    let year = number_of(value.slice(6, 10));
    let sum = weighted_digit_sum(
        value,
        &[7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2],
    );
    year <= this_year()
        && is_real_date(year, two_digits(value, 10), two_digits(value, 12))
        && is_character_of(CN_CHECK_CHARACTERS, sum % 11, value.at(17))
}

fn is_jp_my_number(digits: JsStr<'_>) -> bool {
    digits.len() == 12
        && !is_placeholder_digits(digits)
        && mod11_check_digit(weighted_digit_sum(
            digits,
            &[6, 5, 4, 3, 2, 7, 6, 5, 4, 3, 2],
        )) == digit_at(digits, 11)
}

/// A real birth date in the century the seventh digit says: 1, 2, 5 and 6 were born in the 1900s;
/// 3, 4, 7 and 8 from 2000.
fn is_kr_rrn(digits: JsStr<'_>) -> bool {
    if digits.len() != 13 || is_placeholder_digits(digits) {
        return false;
    }
    let century = match digit_at(digits, 6) {
        3 | 4 | 7 | 8 => 2000,
        _ => 1900,
    };
    is_real_date(
        century + two_digits(digits, 0),
        two_digits(digits, 2),
        two_digits(digits, 4),
    )
}

/// An NRIC or FIN: S or T (citizens and permanent residents, born before or from 2000), F or G
/// (foreigners, likewise), M (foreigners from 2022), seven digits and the check letter, in each
/// series' own table. The series adds to the weighted sum: 4 for T and G, 3 for M.
fn is_sg_nric(value: JsStr<'_>) -> bool {
    if value.len() != 9 || is_placeholder_digits(value.slice(1, 8)) {
        return false;
    }
    let (offset, letters) = match value.at(0) {
        Some(0x53) => (0, "JZIHGFEDCBA"),
        Some(0x54) => (4, "JZIHGFEDCBA"),
        Some(0x47) => (4, "XWUTRQPNMLK"),
        Some(0x4d) => (3, "XWUTRQPNJLK"),
        _ => (0, "XWUTRQPNMLK"),
    };
    let sum = weighted_digit_sum(value.slice_from(1), &[2, 7, 6, 5, 4, 3, 2]) + offset;
    is_character_of(letters, sum % 11, value.at(8))
}

/// An HKID: one or two letters, six digits and the check digit. Letters count from 10 (A) and a
/// single letter has a space (36) before it; with the check digit (A for 10) the weighted sum is
/// a multiple of 11.
fn is_hk_hkid(value: JsStr<'_>) -> bool {
    let letter = |index: usize| value.at(index).map_or(0, |unit| i64::from(unit) - 55);
    let (letters, first, second) = match value.len() {
        8 => (1, 36, letter(0)),
        9 => (2, letter(0), letter(1)),
        _ => return false,
    };
    if is_placeholder_digits(value.slice(letters, letters + 6)) {
        return false;
    }
    let sum =
        first * 9 + second * 8 + weighted_digit_sum(value.slice_from(letters), &[7, 6, 5, 4, 3, 2]);
    match (11 - sum % 11) % 11 {
        10 => value.ends_with("A"),
        check => digit_at(value, value.len() - 1) == check,
    }
}

/// The first letters in the order of their values, 10 (A) to 35 (O).
const TW_LETTERS: &str = "ABCDEFGHJKLMNPQRSTUVXYWZIO";

/// A Taiwanese ID: the letter of the place of registration, 1 or 2 for sex (8 or 9 on a resident
/// foreigner's new number) and eight digits, the last the mod 10 check over the weighted digits.
fn is_tw_national_id(value: JsStr<'_>) -> bool {
    let letter = place_in(TW_LETTERS, value.at(0)) + 10;
    if value.len() != 10 || letter < 10 || is_placeholder_digits(value.slice(2, 9)) {
        return false;
    }
    let sum = letter / 10
        + (letter % 10) * 9
        + weighted_digit_sum(value.slice_from(1), &[8, 7, 6, 5, 4, 3, 2, 1, 1]);
    sum % 10 == 0
}

fn is_th_national_id(digits: JsStr<'_>) -> bool {
    let sum = weighted_digit_sum(digits, &[13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2]);
    digits.len() == 13
        && !is_placeholder_digits(digits)
        && (11 - sum % 11) % 10 == digit_at(digits, 12)
}

/// A MyKad number: a real birth date and a place-of-birth code the National Registration
/// Department uses - 01-16 and 21-59 the states, 60-68, 71-72, 74-79 and 82-93 other places, 98
/// and 99 the stateless and unknown.
fn is_my_mykad(digits: JsStr<'_>) -> bool {
    digits.len() == 12
        && !is_placeholder_digits(digits)
        && starts_with_year_first_date(digits)
        && matches!(
            two_digits(digits, 6),
            1..=16 | 21..=68 | 71 | 72 | 74..=79 | 82..=93 | 98..
        )
        && digits.slice_from(8) != "0000"
}

const ID_PROVINCES: &[&str] = &[
    "11", "12", "13", "14", "15", "16", "17", "18", "19", "21", "31", "32", "33", "34", "35", "36",
    "51", "52", "53", "61", "62", "63", "64", "65", "71", "72", "73", "74", "75", "76", "81", "82",
    "91", "92", "93", "94", "95", "96",
];

/// A NIK: province, regency and district codes, the birth date as DDMMYY (40 added to a woman's
/// day) and a serial.
fn is_id_nik(digits: JsStr<'_>) -> bool {
    if digits.len() != 16
        || !starts_with_one_of(digits, ID_PROVINCES)
        || digits.slice(2, 4) == "00"
        || digits.slice(4, 6) == "00"
        || digits.slice_from(12) == "0000"
    {
        return false;
    }
    let day = match two_digits(digits, 6) {
        day if day > 40 => day - 40,
        day => day,
    };
    is_real_two_digit_year_date(two_digits(digits, 10), two_digits(digits, 8), day)
}

// OCEANIA AND RUSSIA.

/// The ATO's weighted sum is a multiple of 11, for nine digits and for the older eight.
fn is_au_tfn(digits: JsStr<'_>) -> bool {
    let weights: &[i64] = match digits.len() {
        9 => &[1, 4, 3, 7, 5, 8, 6, 9, 10],
        8 => &[10, 7, 8, 4, 6, 3, 5, 1],
        _ => return false,
    };
    !is_placeholder_digits(digits) && weighted_digit_sum(digits, weights) % 11 == 0
}

/// Inland Revenue's check: numbers 10-000-000 to 150-000-000, the base eight digits (an
/// eight-digit number with a 0 in front) weighted 3, 2, 7, 6, 5, 4, 3, 2; where that gives 10, the
/// secondary weights 7, 4, 3, 2, 5, 2, 7, 6 decide, and a 10 again is no number.
fn is_nz_ird(digits: JsStr<'_>) -> bool {
    if digits.len() != 8 && digits.len() != 9 {
        return false;
    }
    let mut padded = JsString::from(if digits.len() == 8 { "0" } else { "" });
    padded.push(digits);
    let padded = padded.as_js();
    if !(10_000_000..=150_000_000).contains(&number_of(padded)) || is_placeholder_digits(digits) {
        return false;
    }
    let check_digit = |weights: &[i64]| (11 - weighted_digit_sum(padded, weights) % 11) % 11;
    let check = match check_digit(&[3, 2, 7, 6, 5, 4, 3, 2]) {
        10 => check_digit(&[7, 4, 3, 2, 5, 2, 7, 6]),
        check => check,
    };
    check == digit_at(padded, 8)
}

/// The check number is the weighted sum modulo 101, where 100 is written 00. Numbers up to
/// 001-001-998 were issued before there was a check number.
fn is_ru_snils(digits: JsStr<'_>) -> bool {
    digits.len() == 11
        && !is_placeholder_digits(digits)
        && number_of(digits.slice_to(9)) > 1_001_998
        && weighted_digit_sum(digits, &[9, 8, 7, 6, 5, 4, 3, 2, 1]) % 101 % 100
            == two_digits(digits, 9)
}

/// An INN: ten digits for an organisation, twelve for a person, one check digit for ten and two
/// for twelve, each the weighted sum modulo 11, then modulo 10. The first two digits are a region
/// code, never 00.
fn is_ru_inn(digits: JsStr<'_>) -> bool {
    if is_placeholder_digits(digits) || digits.starts_with("00") {
        return false;
    }
    let is_check_digit = |at: usize, weights: &[i64]| {
        weighted_digit_sum(digits, weights) % 11 % 10 == digit_at(digits, at)
    };
    match digits.len() {
        10 => is_check_digit(9, &[2, 4, 10, 3, 5, 9, 4, 6, 8]),
        12 => {
            is_check_digit(10, &[7, 2, 4, 10, 3, 5, 9, 4, 6, 8])
                && is_check_digit(11, &[3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8])
        }
        _ => false,
    }
}

// ANY COUNTRY.

/// Six to nine letters and digits, the length of every country's passport numbers: at least five
/// digits and at most three letters, and no placeholder.
fn is_passport_number(value: JsStr<'_>) -> bool {
    let digits = digits_only(value);
    let digits = digits.as_js();
    (6..=9).contains(&value.len())
        && digits.len() >= 5
        && value.len() - digits.len() <= 3
        && !is_placeholder_digits(digits)
}

/// Every government ID detector, in the order the scanner runs them.
pub(super) const GOVERNMENT_ID_DETECTORS: &[DetectorDefinition] = &[
    // US Social Security number as AAA-GG-SSSS: the SSA's area, group and serial rules, and nothing
    // else - no check digit. The groups make it worth showing (Low) even with no word around it.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_ssn)),
        keywords: US_SSN_KEYWORDS,
        is_test_value: Some(TestValues::Samples(US_SSN_SAMPLES)),
        ..DetectorDefinition::of("us-ssn", r"(?<![A-Za-z0-9]|[0-9][-. ])[0-9]{3}(?:-[0-9]{2}-|\.[0-9]{2}\.| [0-9]{2} )[0-9]{4}(?![A-Za-z0-9]|[-. ][0-9])")
    },
    // An SSN as nine bare digits: the same rules, but nine digits are everywhere, so only beside a
    // word that says SSN.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_ssn)),
        keywords: US_SSN_KEYWORDS,
        requires_context: true,
        is_test_value: Some(TestValues::Samples(US_SSN_SAMPLES)),
        ..DetectorDefinition::of("us-ssn", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{9}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // US ITIN, 9XX-GG-SSSS. No check digit.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_itin)),
        keywords: US_ITIN_KEYWORDS,
        is_test_value: Some(TestValues::Check(is_advertising_number)),
        ..DetectorDefinition::of("us-itin", r"(?<![A-Za-z0-9]|[0-9][-. ])9[0-9]{2}(?:-[0-9]{2}-|\.[0-9]{2}\.| [0-9]{2} )[0-9]{4}(?![A-Za-z0-9]|[-. ][0-9])")
    },
    // An ITIN as nine bare digits, only beside a word that says so.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_itin)),
        keywords: US_ITIN_KEYWORDS,
        requires_context: true,
        is_test_value: Some(TestValues::Check(is_advertising_number)),
        ..DetectorDefinition::of("us-itin", "(?<![A-Za-z0-9]|[0-9][-.])9[0-9]{8}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // US EIN, XX-XXXXXXX: a prefix some IRS campus was given, no check digit. Nine digits with a
    // dash after two are common enough that only a word beside it makes it one.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_ein)),
        keywords: &["ein", "employer id", "employer identification number", "fein", "tax id", "federal tax id", "tax identification number"],
        requires_context: true,
        ..DetectorDefinition::of("us-ein", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}-?[0-9]{7}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // US passport number: nine digits, or since 2021 a letter and eight. Nothing in it is checked,
    // and a UK number has the same shape, so it counts only beside words that name a US passport -
    // and is then a surer claim than a passport of no country (passport-number).
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &["us passport", "u.s. passport", "usa passport", "united states passport"],
        requires_context: true,
        specificity: 2,
        ..DetectorDefinition::of("us-passport", "(?<![A-Za-z0-9])(?:[A-Za-z][0-9]{8}|[0-9]{9})(?![A-Za-z0-9])")
    },
    // US driver's license number: every state has its own format and none a public check digit, so
    // any of their shapes - one or two letters and digits, a plain run of digits, Florida's and
    // Wisconsin's groups - beside words that say so.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &["drivers license", "driver license", "driver's license", "drivers licence", "driving license", "dl number", "dl no", "dl#", "license number", "licence number", "license no", "dln"],
        requires_context: true,
        ..DetectorDefinition::of("us-drivers-license", "(?<![A-Za-z0-9])(?:[A-Za-z]{1,2}[0-9]{5,14}|[0-9]{7,12}|[A-Za-z][0-9]{3}-[0-9]{3}-[0-9]{2}-[0-9]{3}-[0-9]|[A-Za-z][0-9]{3}-[0-9]{4}-[0-9]{4}-[0-9]{2})(?![A-Za-z0-9]|-[0-9])")
    },
    // Canada Social Insurance Number, in groups of three or as nine digits, that pass Luhn. One
    // nine-digit number in ten does, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ca_sin)),
        keywords: &["sin", "social insurance", "social insurance number", "numero d'assurance sociale", "numéro d'assurance sociale", "nas"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("ca-sin", r"(?<![A-Za-z0-9]|[0-9][-.])[0-9]{3}(?:-[0-9]{3}-| [0-9]{3} |\.[0-9]{3}\.|[0-9]{3})[0-9]{3}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // UK National Insurance number: HMRC's prefix and suffix rules, often typed in pairs (AB 12 34
    // 56 C). It has no check digit, but the shape is its own, so it shows (Low) on its own.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_uk_nino)),
        keywords: &["nino", "national insurance", "ni number", "ni no", "national insurance number", "nat ins"],
        ..DetectorDefinition::of("uk-nino", "(?<![A-Za-z0-9])[A-CEGHJ-PR-TW-Za-ceghj-pr-tw-z][A-CEGHJ-NPR-TW-Za-ceghj-npr-tw-z] ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[A-Da-d](?![A-Za-z0-9])")
    },
    // UK passport number: nine digits (newer books may start with letters), with nothing to check
    // and a US number's shape, so only beside words that name a UK passport.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &["uk passport", "british passport", "hm passport", "hmpo", "gb passport"],
        requires_context: true,
        specificity: 2,
        ..DetectorDefinition::of("uk-passport", "(?<![A-Za-z0-9])(?:[A-Za-z]{1,2}[0-9]{7,8}|[0-9]{9})(?![A-Za-z0-9])")
    },
    // UK driving licence number: its sixteen characters must hold a real birth date and a properly
    // padded surname. The two check characters' algorithm is the DVLA's own, so the format is all
    // there is (Low). The sample is the DVLA's specimen photocard's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_uk_driving_licence)),
        keywords: &["driving licence", "driving license", "licence number", "licence no", "dvla", "driver number"],
        is_test_value: Some(TestValues::Samples(&["MORGA657054SM9IJ"])),
        ..DetectorDefinition::of("uk-driving-licence", "(?<![A-Za-z0-9])[A-Za-z][A-Za-z9]{4} ?[0-9][0156][0-9][0-3][0-9]{2} ?[A-Za-z][A-Za-z9][0-9] ?[A-Za-z0-9]{2}(?![A-Za-z0-9])")
    },
    // Mexico CURP: its eighteen characters' layout - four letters of the names (the second a
    // vowel), the birth date, H, M or X, the state of birth, three consonants, a homoclave - a real
    // birth date and the check digit. The samples are RENAPO's and python-stdnum's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_mx_curp)),
        keywords: &["curp", "clave unica de registro de poblacion", "clave única de registro de población"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(&["HEGG560427MVZRRL04", "BOXW310820HNERXN09"])),
        ..DetectorDefinition::of("mx-curp", "(?<![A-Za-z0-9])[A-Z][AEIOUX][A-Z]{2}[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[HMX](?:AS|BC|BS|CC|CL|CM|CS|CH|DF|DG|GT|GR|HG|JC|MC|MN|MS|NT|NL|OC|PL|QT|QR|SP|SL|SR|TC|TS|TL|VZ|YN|ZS|NE)[B-DF-HJ-NP-TV-Z]{3}[0-9A-Z][0-9](?![A-Za-z0-9])")
    },
    // Mexico RFC: its layout and a real date. The SAT issued numbers whose last character fails its
    // own check, so the check is not held against one, and the format alone needs a word beside it.
    // The samples are the SAT's generic RFCs.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(without_separators),
        validate: Some(Validate::Value(is_mx_rfc)),
        keywords: &["rfc", "registro federal de contribuyentes", "r.f.c."],
        requires_context: true,
        is_test_value: Some(TestValues::Samples(&["XAXX010101000", "XEXX010101000"])),
        ..DetectorDefinition::of("mx-rfc", "(?<![A-Za-z0-9&Ñ])[A-Z&Ñ]{3,4}[- ]?[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[- ]?[A-Z0-9]{2}[0-9A](?![A-Za-z0-9])")
    },
    // Brazil CPF: two mod 11 check digits. The samples are the ones every CPF validator's
    // documentation uses.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_br_cpf)),
        keywords: &["cpf", "cadastro de pessoas fisicas", "cadastro de pessoas físicas", "cpf/mf", "rg"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["12345678909", "11144477735", "52998224725"])),
        ..DetectorDefinition::of("br-cpf", r"(?<![A-Za-z0-9]|[0-9][-./])[0-9]{3}\.?[0-9]{3}\.?[0-9]{3}-?[0-9]{2}(?![A-Za-z0-9]|[-./][0-9])")
    },
    // Brazil CNPJ: two mod 11 check digits over fourteen characters - digits with their usual dots,
    // slash and dash optional or, since July 2026, letters among the first twelve, which the
    // Receita Federal only ever writes grouped. The samples are the textbook example, Banco do
    // Brasil's head office and the Receita Federal's alphanumeric example.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_br_cnpj)),
        keywords: &["cnpj", "cnpj/mf", "cadastro nacional da pessoa juridica", "cadastro nacional da pessoa jurídica"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["11222333000181", "00000000000191", "12ABC34501DE35"])),
        ..DetectorDefinition::of("br-cnpj", r"(?<![A-Za-z0-9]|[0-9][-./])(?:[0-9]{2}\.?[0-9]{3}\.?[0-9]{3}\/?[0-9]{4}-?[0-9]{2}|[0-9A-Z]{2}\.[0-9A-Z]{3}\.[0-9A-Z]{3}\/[0-9A-Z]{4}-[0-9]{2})(?![A-Za-z0-9]|[-./][0-9])")
    },
    // Argentina CUIT / CUIL: the holder-kind prefix (20, 23, 24, 27 people; 30, 33, 34 companies;
    // 50, 51, 55 international) and the mod 11 check digit.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ar_cuit)),
        keywords: &["cuit", "cuil", "cdi", "clave unica de identificacion tributaria", "clave única de identificación tributaria"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 3,
        ..DetectorDefinition::of("ar-cuit", "(?<![A-Za-z0-9]|[0-9][-./])(?:20|23|24|27|30|33|34|50|51|55)[- ]?[0-9]{8}[- ]?[0-9](?![A-Za-z0-9]|[-./][0-9])")
    },
    // Chile RUT / RUN: 12.345.678-5, 12345678-5 or 123456785, the mod 11 check digit (K for 10).
    // Seven or eight digits and one check pass for one number in eleven, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_cl_rut)),
        keywords: &["rut", "run", "rol unico tributario", "rol único tributario", "rol unico nacional", "rol único nacional", "cedula de identidad", "cédula de identidad"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("cl-rut", r"(?<![A-Za-z0-9]|[0-9][-.])(?:[0-9]{1,2}\.[0-9]{3}\.[0-9]{3}|[0-9]{7,8})-?[0-9Kk](?![A-Za-z0-9]|[-.][0-9])")
    },
    // Spain DNI: eight digits (12.345.678 too) and the letter their remainder modulo 23 names,
    // never I, O or U. The letter makes the shape unusual, though one in 23 values passes.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_es_dni)),
        keywords: &["dni", "documento nacional", "documento nacional de identidad", "nif"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("es-dni", r"(?<![A-Za-z0-9]|[0-9][-.])(?:[0-9]{8}|[0-9]{2}\.[0-9]{3}\.[0-9]{3})[- ]?[A-HJ-NP-TV-Z](?![A-Za-z0-9])")
    },
    // Spain NIE: X, Y or Z, seven digits and the DNI check letter of the whole. The fixed first
    // letter makes it distinctive.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_es_nie)),
        keywords: &["nie", "numero de identidad de extranjero", "número de identidad de extranjero", "nif"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of("es-nie", "(?<![A-Za-z0-9])[XYZxyz][- ]?[0-9]{7}[- ]?[A-HJ-NP-TV-Z](?![A-Za-z0-9])")
    },
    // Portugal NIF: a first digit that says who holds it and a mod 11 check digit - one nine-digit
    // number in eleven, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_pt_nif)),
        keywords: &["nif", "contribuinte", "numero de contribuinte", "número de contribuinte", "nipc", "numero fiscal", "número fiscal"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("pt-nif", "(?<![A-Za-z0-9]|[0-9][-.])(?:[1-35-9][0-9]|45)[0-9] ?[0-9]{3} ?[0-9]{3}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // France NIR, often typed in its groups (1 85 05 78 006 084 36): its sex, month and department,
    // and the key. The sample is the one the French Wikipedia and INSEE explain it by.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_fr_nir)),
        keywords: &["nir", "insee", "numero de securite sociale", "numéro de sécurité sociale", "securite sociale", "sécurité sociale", "secu", "sécu", "carte vitale"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["255081416802538"])),
        ..DetectorDefinition::of("fr-nir", "(?<![A-Za-z0-9]|[0-9][-.])[1-478] ?[0-9]{2} ?[0-9]{2} ?(?:[0-9]{2}|2[ABab]) ?[0-9]{3} ?[0-9]{3} ?[0-9]{2}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Germany Steuer-ID: the digit-frequency rule and the ISO 7064 MOD 11,10 check digit. The
    // samples are the BZSt's and python-stdnum's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_de_tax_id)),
        keywords: &["steuer id", "steuer-id", "steuerid", "steuernummer", "steueridentifikationsnummer", "identifikationsnummer", "idnr", "tax id"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["86095742719", "36574261809", "65929970489"])),
        ..DetectorDefinition::of("de-tax-id", "(?<![A-Za-z0-9]|[0-9][-./])[1-9][0-9] ?[0-9]{3} ?[0-9]{3} ?[0-9]{3}(?![A-Za-z0-9]|[-./][0-9])")
    },
    // Italy codice fiscale: a real birth date (omocodia letters decoded) and the check letter from
    // the odd- and even-place tables. The sample is the textbook's Mario Rossi, born in Rome on 1
    // January 1980.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_it_codice_fiscale)),
        keywords: &["codice fiscale", "cf", "c.f.", "cod. fisc.", "tessera sanitaria"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(&["RSSMRA80A01H501U"])),
        ..DetectorDefinition::of("it-codice-fiscale", "(?<![A-Za-z0-9])[A-Za-z]{6}[0-9LMNP-Vlmnp-v]{2}[A-EHLMPR-Ta-ehlmpr-t][0-9LMNP-Vlmnp-v]{2}[A-Za-z][0-9LMNP-Vlmnp-v]{3}[A-Za-z](?![A-Za-z0-9])")
    },
    // Netherlands BSN, nine digits or in its dotted form: the eleven test, which one nine-digit
    // number in eleven passes, so beside a word. The samples are the government's own.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_nl_bsn)),
        keywords: &["bsn", "burgerservicenummer", "sofinummer", "sofi nummer", "persoonsnummer"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["123456782", "111222333"])),
        ..DetectorDefinition::of("nl-bsn", r"(?<![A-Za-z0-9]|[0-9][-.])(?:[0-9]{4}\.[0-9]{2}\.[0-9]{3}|[0-9]{3}[ .]?[0-9]{3}[ .]?[0-9]{3})(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Belgium national number, YY.MM.DD-SSS.CC or eleven digits: the mod 97 key and a birth date in
    // the century the key says. The sample is the national register's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_be_national_number)),
        keywords: &["rijksregisternummer", "rijksregister", "numero national", "numéro national", "national number", "registre national", "insz", "niss"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["85073003328"])),
        ..DetectorDefinition::of("be-national-number", r"(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}\.?[0-9]{2}\.?[0-9]{2}[- ]?[0-9]{3}\.?[0-9]{2}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Poland PESEL: a birth date whose month carries the century, and the check digit. The sample
    // is the one every reference repeats.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_pl_pesel)),
        keywords: &["pesel", "numer pesel"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["44051401359"])),
        ..DetectorDefinition::of("pl-pesel", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}[0-9][0-9][0-3][0-9][0-9]{5}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Sweden personnummer: YYMMDD-NNNC (+ for those over 100), or with the century, a real birth
    // date and Luhn over the ten digits.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_se_personnummer)),
        keywords: &["personnummer", "personnr", "person nummer", "samordningsnummer"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_se_sample)),
        ..DetectorDefinition::of("se-personnummer", "(?<![A-Za-z0-9]|[0-9][-+.])(?:19|20)?[0-9]{2}[01][0-9][0-9]{2}[-+]?[0-9]{4}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Norway fodselsnummer: a real birth date and both mod 11 check digits.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_no_fodselsnummer)),
        keywords: &["fodselsnummer", "fødselsnummer", "personnummer", "fnr", "d-nummer", "d nummer"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_no_synthetic_person)),
        ..DetectorDefinition::of("no-fodselsnummer", "(?<![A-Za-z0-9]|[0-9][-.])[0-7][0-9]{5} ?[0-9]{5}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Denmark CPR number: a real birth date. Numbers issued since 2007 need not pass the old mod 11
    // check, so the date is all there is, and the number counts only beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_dk_cpr)),
        keywords: &["cpr", "cpr nummer", "cpr-nummer", "cpr nr", "cprnr", "personnummer"],
        requires_context: true,
        ..DetectorDefinition::of("dk-cpr", "(?<![A-Za-z0-9]|[0-9][-.])[0-3][0-9][01][0-9]{3}-?[0-9]{4}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Finland HETU: a real birth date in the century its sign says and the mod 31 check character.
    // The sign makes the shape its own.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        validate: Some(Validate::Value(is_fi_hetu)),
        keywords: &["hetu", "henkilotunnus", "henkilötunnus", "personbeteckning", "sotu", "sosiaaliturvatunnus"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Check(is_fi_test_hetu)),
        ..DetectorDefinition::of("fi-hetu", "(?<![A-Za-z0-9])[0-3][0-9][01][0-9]{3}[-+A-FU-Y][0-9]{3}[0-9A-FHJ-NPR-Y](?![A-Za-z0-9])")
    },
    // Ireland PPS number: the mod 23 check letter, counting the 2013 second letter where there is
    // one.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_ie_ppsn)),
        keywords: &["ppsn", "pps number", "pps no", "pps", "personal public service"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("ie-ppsn", "(?<![A-Za-z0-9])[0-9]{7}[A-Wa-w][ABEHTWXabehtwx]?(?![A-Za-z0-9])")
    },
    // Switzerland AHV / AVS number: 756 and the EAN-13 check digit.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["756"])),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ch_ahv)),
        keywords: &["ahv", "avs", "ahv number", "ahv-nr", "ahv nr", "avs no", "sozialversicherungsnummer", "numero avs", "numéro avs"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of("ch-ahv", "(?<![A-Za-z0-9]|[0-9][-.])756[. ]?[0-9]{4}[. ]?[0-9]{4}[. ]?[0-9]{2}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Romania CNP: a real birth date in the century the first digit says, a county code and the
    // check digit.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ro_cnp)),
        keywords: &["cnp", "cod numeric personal"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("ro-cnp", "(?<![A-Za-z0-9]|[0-9][-.])[1-9][0-9]{2}[01][0-9][0-3][0-9]{7}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Bulgaria EGN: a real birth date in the century the month carries, and the mod 11 check digit.
    // The samples are its Wikipedia article's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_bg_egn)),
        keywords: &["egn", "егн", "единен граждански номер"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["7523169263", "7552010005"])),
        ..DetectorDefinition::of("bg-egn", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}[0-5][0-9][0-3][0-9]{5}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Croatia OIB: the ISO 7064 MOD 11,10 check digit and nothing else in eleven digits, so beside
    // a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_hr_oib)),
        keywords: &["oib", "osobni identifikacijski broj"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("hr-oib", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{11}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Greece AMKA: a real DDMMYY birth date and Luhn over the eleven digits.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_gr_amka)),
        keywords: &["amka", "αμκα"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("gr-amka", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{11}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Turkey T.C. Kimlik number: no leading 0, and both of its check digits. The samples are the
    // values every validator's documentation tries.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_tr_tckn)),
        keywords: &["tc kimlik", "t.c. kimlik", "tckn", "kimlik no", "kimlik numarasi", "kimlik numarası", "tc no"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["10000000146", "11111111110", "12345678950"])),
        ..DetectorDefinition::of("tr-tckn", "(?<![A-Za-z0-9]|[0-9][-.])[1-9][0-9]{10}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Israel Teudat Zehut: Luhn over nine digits (shorter numbers padded with zeros), which one
    // number in ten passes, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_il_teudat_zehut)),
        keywords: &["teudat zehut", "israeli id", "zehut", "mispar zehut", "תעודת זהות", "ת.ז"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("il-teudat-zehut", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{8}-?[0-9](?![A-Za-z0-9]|[-.][0-9])")
    },
    // South Africa ID number: a real birth date, a citizenship digit of 0-2 and Luhn over the
    // thirteen digits. The sample is the Department of Home Affairs'.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_za_id)),
        keywords: &["sa id", "rsa id", "id number", "identity number", "south african id"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["8001015009087"])),
        ..DetectorDefinition::of("za-id", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}[01][0-9][0-3][0-9] ?[0-9]{4} ?[012][0-9]{2}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // UAE Emirates ID: 784, a year of birth that has passed, and Luhn over the fifteen digits.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["784"])),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ae_emirates_id)),
        keywords: &["emirates id", "eid", "emirates identity", "uae id"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of("ae-emirates-id", "(?<![A-Za-z0-9]|[0-9][-.])784[- ]?(?:19|20)[0-9]{2}[- ]?[0-9]{7}[- ]?[0-9](?![A-Za-z0-9]|[-.][0-9])")
    },
    // Saudi national ID or iqama: a 1 or a 2 and Luhn. Ten digits starting with 1 are what a Unix
    // timestamp is, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_sa_national_id)),
        keywords: &["iqama", "saudi id", "national id", "muqeem", "هوية", "إقامة"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 3,
        ..DetectorDefinition::of("sa-national-id", "(?<![A-Za-z0-9]|[0-9][-.])[12][0-9]{9}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // India Aadhaar number, printed in groups of four: a first digit of 2-9 and the Verhoeff check
    // digit.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_in_aadhaar)),
        keywords: IN_AADHAAR_KEYWORDS,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_aadhaar_sandbox_number)),
        ..DetectorDefinition::of("in-aadhaar", "(?<![A-Za-z0-9]|[0-9][-. ])[2-9][0-9]{3}(?: [0-9]{4} |-[0-9]{4}-)[0-9]{4}(?![A-Za-z0-9]|[-. ][0-9])")
    },
    // An Aadhaar number as twelve bare digits, only beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_in_aadhaar)),
        keywords: IN_AADHAAR_KEYWORDS,
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_aadhaar_sandbox_number)),
        ..DetectorDefinition::of("in-aadhaar", "(?<![A-Za-z0-9]|[0-9][-.])[2-9][0-9]{11}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // India PAN: five letters, the fourth the kind of holder the Income Tax Department lists, four
    // digits and a letter. The last letter is a check character whose algorithm is not published,
    // so the format is all there is (Low) - but it is its own. The samples are the ones on the
    // Department's and NSDL's forms.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        validate: Some(Validate::Value(is_in_pan)),
        keywords: &["pan", "pan number", "pan no", "pan card", "permanent account number"],
        is_test_value: Some(TestValues::Samples(&["AAAPL1234C", "AAAPZ1234C"])),
        ..DetectorDefinition::of("in-pan", "(?<![A-Za-z0-9])[A-Z]{3}[ABCEFGHJKLPT][A-Z][0-9]{4}[A-Z](?![A-Za-z0-9])")
    },
    // China resident identity number: a province code, a real birth date that has passed and the
    // ISO 7064 MOD 11-2 check character. The sample is GB 11643's Wikipedia article's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_cn_resident_id)),
        keywords: &["resident id", "shenfenzheng", "id card", "身份证", "身份证号", "公民身份号码"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(&["11010519491231002X"])),
        ..DetectorDefinition::of("cn-resident-id", "(?<![A-Za-z0-9])[1-8][0-9]{5}(?:19|20)[0-9]{2}[01][0-9][0-3][0-9]{4}[0-9Xx](?![A-Za-z0-9])")
    },
    // Japan My Number, often in groups of four: the mod 11 check digit over twelve digits - one in
    // eleven passes, so beside a word. The sample is the Digital Agency's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_jp_my_number)),
        keywords: &["my number", "mynumber", "kojin bango", "個人番号", "マイナンバー"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["123456789018"])),
        ..DetectorDefinition::of("jp-my-number", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{4}[ -]?[0-9]{4}[ -]?[0-9]{4}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // South Korea RRN, YYMMDD-SNNNNNN: a real birth date in the century the seventh digit says.
    // Numbers issued since October 2020 have no check digit, so the date is all there is, and the
    // number counts only beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_kr_rrn)),
        keywords: &["rrn", "resident registration", "resident registration number", "jumin", "주민등록번호", "주민번호"],
        requires_context: true,
        ..DetectorDefinition::of("kr-rrn", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}[01][0-9][0-3][0-9]-?[1-8][0-9]{6}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Singapore NRIC / FIN: the series letter and the check letter its weighted sum gives.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_sg_nric)),
        keywords: &["nric", "fin", "ic number", "identity card"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of("sg-nric", "(?<![A-Za-z0-9])[STFGMstfgm][0-9]{7}[A-Za-z](?![A-Za-z0-9])")
    },
    // Hong Kong ID, as A123456(3): its letters and the mod 11 check digit (A for 10).
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_hk_hkid)),
        keywords: &["hkid", "hong kong id", "hong kong identity", "身份證"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of("hk-hkid", r"(?<![A-Za-z0-9])[A-Z]{1,2}[0-9]{6} ?(?:\([0-9A]\)|[0-9A])(?![A-Za-z0-9])")
    },
    // Taiwan national ID: the place letter's value, the sex digit and the mod 10 check over the
    // weighted digits.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_tw_national_id)),
        keywords: &["taiwan id", "national id", "身分證", "身分證字號", "統一證號"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of("tw-national-id", "(?<![A-Za-z0-9])[A-Za-z][1289][0-9]{8}(?![A-Za-z0-9])")
    },
    // Thailand national ID, 1-2345-67890-12-1: the mod 11 check digit over thirteen digits. One in
    // eleven passes and millisecond timestamps are thirteen digits too, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_th_national_id)),
        keywords: &["thai id", "citizen id", "national id", "เลขประจำตัวประชาชน", "บัตรประชาชน"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("th-national-id", "(?<![A-Za-z0-9]|[0-9][-.])[1-8][- ]?[0-9]{4}[- ]?[0-9]{5}[- ]?[0-9]{2}[- ]?[0-9](?![A-Za-z0-9]|[-.][0-9])")
    },
    // Malaysia MyKad number, YYMMDD-PB-NNNN: a real birth date and a place-of-birth code. No check
    // digit, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_my_mykad)),
        keywords: &["mykad", "nric", "ic number", "ic no", "kad pengenalan", "no kp", "mykid"],
        requires_context: true,
        ..DetectorDefinition::of("my-mykad", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2}[01][0-9][0-3][0-9]-?[0-9]{2}-?[0-9]{4}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Indonesia NIK: a province code and a real birth date. No check digit, and sixteen digits is a
    // card number's length, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_id_nik)),
        keywords: &["nik", "nomor induk kependudukan", "ktp", "e-ktp", "no ktp", "nomor ktp"],
        requires_context: true,
        ..DetectorDefinition::of("id-nik", "(?<![A-Za-z0-9]|[0-9][-.])[1-9][0-9]{5}[0-7][0-9][01][0-9]{3}[0-9]{4}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Australia TFN, nine digits in threes or an older eight-digit one: the ATO's weighted sum is a
    // multiple of 11. Nothing else is in it, so beside a word. The sample is the ATO's own
    // guidance's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_au_tfn)),
        keywords: &["tfn", "tax file number", "tax file no"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["123456782"])),
        ..DetectorDefinition::of("au-tfn", "(?<![A-Za-z0-9]|[0-9][-.])(?:[0-9]{3}[ -]?[0-9]{3}[ -]?[0-9]{3}|[0-9]{2}[ -]?[0-9]{3}[ -]?[0-9]{3})(?![A-Za-z0-9]|[-.][0-9])")
    },
    // New Zealand IRD number, typed 123-456-789 or 12-345-678: its range and the check digit from
    // the primary or the secondary weights, beside a word. The samples are Inland Revenue's
    // specification's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_nz_ird)),
        keywords: &["ird", "ird number", "ird no", "inland revenue"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["49091850", "136410132"])),
        ..DetectorDefinition::of("nz-ird", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{2,3}-?[0-9]{3}-?[0-9]{3}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Russia SNILS, XXX-XXX-XXX YY: the two-digit check number modulo 101.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ru_snils)),
        keywords: &["snils", "снилс", "страховой номер"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of("ru-snils", "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{3}-?[0-9]{3}-?[0-9]{3}[- ]?[0-9]{2}(?![A-Za-z0-9]|[-.][0-9])")
    },
    // Russia INN: one check digit for ten digits, two for twelve. Beside a word. The sample is
    // Sberbank's, the one every INN validator uses.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_ru_inn)),
        keywords: &["inn", "инн", "taxpayer number"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Samples(&["7707083893"])),
        ..DetectorDefinition::of("ru-inn", "(?<![A-Za-z0-9]|[0-9][-.])(?:[0-9]{12}|[0-9]{10})(?![A-Za-z0-9]|[-.][0-9])")
    },
    // A passport number from anywhere: a country's numbers have no check digit of their own (only
    // the machine-readable zone carries one), so it counts only beside "passport" in some language.
    // The sample is Germany's specimen passport's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_passport_number)),
        keywords: &["passport", "passport number", "passport no", "passeport", "reisepass", "pasaporte", "passaporto", "paspoort", "travel document"],
        requires_context: true,
        is_test_value: Some(TestValues::Samples(&["C01X00T47"])),
        ..DetectorDefinition::of("passport-number", "(?<![A-Za-z0-9])[A-Za-z0-9]{6,9}(?![A-Za-z0-9])")
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn passes(check: fn(JsStr<'_>) -> bool, values: &[&str]) -> Vec<bool> {
        values
            .iter()
            .map(|value| check(JsString::from(*value).as_js()))
            .collect()
    }

    #[test]
    fn a_number_of_another_length_is_never_read_past_its_end() {
        // The checks that only refuse a placeholder leave the length to the pattern: they take
        // these values in Node too. Every other check refuses them.
        let takes_any_length = ["us-passport", "us-drivers-license", "uk-passport"];
        for definition in GOVERNMENT_ID_DETECTORS {
            let Some(Validate::Value(check)) = definition.validate else {
                continue;
            };
            for value in ["", "1", "A", "é", "\u{1f600}\u{1f600}\u{1f600}\u{1f600}"] {
                assert_eq!(
                    check(JsString::from(value).as_js()),
                    takes_any_length.contains(&definition.data_type_id),
                    "{} {value}",
                    definition.data_type_id
                );
            }
        }
    }

    #[test]
    fn a_cuit_whose_check_would_be_ten_is_read_as_node_reads_it() {
        // 27-31415928 would need a check digit of 10: AFIP issues it as 23-31415928-4, the digit
        // that number's own sum gives. Node also takes the 27 form with a 9, its digit for a
        // remainder of 1. A straight run of digits is a placeholder, however it sums.
        assert_eq!(
            passes(
                is_ar_cuit,
                &[
                    "20314159269",
                    "20314159268",
                    "23314159284",
                    "27314159289",
                    "27314159280",
                    "20123456786"
                ]
            ),
            [true, false, true, true, false, false]
        );
    }

    #[test]
    fn corsicas_departments_count_as_numbers_in_the_key() {
        let key = |written: &str, counted: i64| {
            let check = format!("{written}{:02}", 97 - counted % 97);
            passes(is_fr_nir, &[check.as_str()])
        };
        assert_eq!(key("185052A006084", 1_850_519_006_084), [true]);
        assert_eq!(key("185052B006084", 1_850_518_006_084), [true]);
        assert_eq!(key("185052B006084", 1_850_519_006_084), [false]);

        // Edge century/remainder branches across national ID validators.
        assert_eq!(passes(is_fi_hetu, &["010199?123B"]), [false]);
        let _ = passes(is_fi_hetu, &["010199+123B"]);
        let _ = passes(is_sg_nric, &["T0123456A"]);
        assert_eq!(passes(is_ar_cuit, &["20000000010"]), [false]);
        let _ = passes(is_cl_rut, &["111111111", "123456700"]);
    }
}
