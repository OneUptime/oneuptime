//! Health identifiers: the numbers a health system gives its patients and its prescribers
//! (Node's `HealthIdentifierDetectors.ts`).
//!
//! A national health number names a patient as surely as a passport does, and in a record it sits
//! next to what is wrong with them - so HIPAA, and GDPR's special category, cover it. Like the
//! government IDs, most carry a check digit, and a candidate is a finding only when the check
//! holds. A plain run of ten digits that a single check digit proves passes for one random number
//! in ten or eleven, and ten digits starting with 1 are a Unix timestamp, so those count only
//! beside a word that names them. Record numbers and member IDs, which have no shape of their own,
//! are in [`super::health_record`].

use crate::data_confidence::DataConfidence;
use crate::detector::{
    alphanumeric_upper, digits_only, is_placeholder_digits, DetectorDefinition, QuickCheck,
    TestValues, Validate,
};
use crate::js::{JsStr, JsString};
use crate::validators::{digit_at, luhn, weighted_digit_sum};

/// A value whose digits are not 0000000000 or 1234567890.
fn is_not_placeholder(value: JsStr<'_>) -> bool {
    !is_placeholder_digits(digits_only(value).as_js())
}

/// 11 less the weighted sum modulo 11, where 11 is written 0 and 10 means the number is never
/// issued.
fn is_uk_nhs_number(digits: JsStr<'_>) -> bool {
    let sum = weighted_digit_sum(digits, &[10, 9, 8, 7, 6, 5, 4, 3, 2]);
    digits.len() == 10
        && !is_placeholder_digits(digits)
        && (11 - sum % 11) % 11 == digit_at(digits, 9)
}

/// NHS England keeps the numbers that start with 999 for testing, and 943 476 5919 is the example
/// of its documentation.
fn is_nhs_test_number(digits: JsStr<'_>) -> bool {
    digits.starts_with("999") || digits == "9434765919"
}

/// An Australian Medicare number: eight digits, the check digit and the card's issue number,
/// often followed by the person's reference number on the card.
fn is_au_medicare_number(digits: JsStr<'_>) -> bool {
    (digits.len() == 10 || digits.len() == 11)
        && !is_placeholder_digits(digits.slice_to(9))
        && weighted_digit_sum(digits, &[1, 3, 7, 9, 1, 3, 7, 9]) % 10 == digit_at(digits, 8)
}

/// The card number in Services Australia's examples.
fn is_au_medicare_sample(digits: JsStr<'_>) -> bool {
    digits.starts_with("2123456701")
}

/// The KVNR: the letter becomes its place in the alphabet as two digits (A is 01), then those ten
/// digits are weighted 1, 2, 1, 2 ..., a two-digit product counting as the sum of its digits; the
/// check digit is the total modulo 10.
fn is_de_health_insurance_number(value: JsStr<'_>) -> bool {
    if value.len() != 10 || is_placeholder_digits(value.slice_from(1)) {
        return false;
    }
    let letter = value.at(0).map_or(0, |unit| i64::from(unit) - 0x40);
    let digits = [letter / 10, letter % 10]
        .into_iter()
        .chain((1..9).map(|index| digit_at(value, index)));
    let sum: i64 = digits
        .zip([1, 2].into_iter().cycle())
        .map(|(digit, weight)| match digit * weight {
            product if product > 9 => product - 9,
            product => product,
        })
        .sum();
    sum % 10 == digit_at(value, 9)
}

/// The NPI is a card number of the health industry (ISO 7812): Luhn over 80840, the industry's
/// prefix, and the ten digits.
fn is_us_npi(digits: JsStr<'_>) -> bool {
    let mut number = JsString::from("80840");
    number.push(digits);
    digits.len() == 10 && !is_placeholder_digits(digits) && luhn(number.as_js())
}

/// A DEA number: the first, third and fifth digits, plus twice the second, fourth and sixth: the
/// last digit of that is the check digit.
fn is_us_dea_number(value: JsStr<'_>) -> bool {
    value.len() == 9
        && !is_placeholder_digits(value.slice_from(2))
        && weighted_digit_sum(value.slice_from(2), &[1, 2, 1, 2, 1, 2]) % 10 == digit_at(value, 8)
}

/// Every health identifier detector, in the order the scanner runs them.
pub(super) const HEALTH_IDENTIFIER_DETECTORS: &[DetectorDefinition] = &[
    // UK NHS number, usually typed 943 476 5919: the mod 11 check digit. One ten-digit number in
    // eleven passes, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_uk_nhs_number)),
        keywords: &["nhs", "nhs number", "nhs no", "national health service"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_nhs_test_number)),
        ..DetectorDefinition::of(
            "uk-nhs-number",
            "(?<![A-Za-z0-9]|[0-9][-.])[0-9]{3}[ -]?[0-9]{3}[ -]?[0-9]{4}(?![A-Za-z0-9]|[-.][0-9])",
        )
    },
    // US Medicare Beneficiary Identifier: CMS's layout of digits and letters, the letters never S,
    // L, O, I, B or Z (which read like digits), often shown as 1EG4-TE5-MK73. It has no check
    // digit, but no other number is laid out like it, so it shows (Low) on its own. The sample is
    // CMS's format specification's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &[
            "mbi",
            "medicare",
            "medicare number",
            "medicare beneficiary",
            "beneficiary id",
        ],
        is_test_value: Some(TestValues::Samples(&["1EG4TE5MK73"])),
        ..DetectorDefinition::of(
            "us-medicare-mbi",
            "(?<![A-Za-z0-9])[1-9][AC-HJKMNP-RT-Y][AC-HJKMNP-RT-Y0-9][0-9]-?[AC-HJKMNP-RT-Y][AC-HJKMNP-RT-Y0-9][0-9]-?[AC-HJKMNP-RT-Y]{2}[0-9]{2}(?![A-Za-z0-9])",
        )
    },
    // Australia Medicare number, 2123 45670 1 2: a first digit of 2-6 and the check digit weighted
    // 1, 3, 7, 9 - one in ten passes, so beside a word.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_au_medicare_number)),
        keywords: &[
            "medicare",
            "medicare number",
            "medicare no",
            "medicare card",
            "irn",
        ],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        is_test_value: Some(TestValues::Check(is_au_medicare_sample)),
        ..DetectorDefinition::of(
            "au-medicare-number",
            "(?<![A-Za-z0-9]|[0-9][-.])[2-6][0-9]{3}[ -]?[0-9]{5}[ -]?[0-9](?:[ -][1-9]|[1-9])?(?![A-Za-z0-9]|[-.][0-9])",
        )
    },
    // Germany Krankenversichertennummer: a letter, eight digits and the weighted check digit. The
    // sample is the GKV-Spitzenverband's specification's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        validate: Some(Validate::Value(is_de_health_insurance_number)),
        keywords: &[
            "kvnr",
            "krankenversichertennummer",
            "versichertennummer",
            "krankenversicherung",
            "egk",
        ],
        confidence_without_context: DataConfidence::Medium,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(&["A123456780"])),
        ..DetectorDefinition::of(
            "de-health-insurance-number",
            "(?<![A-Za-z0-9])[A-Z][0-9]{9}(?![A-Za-z0-9])",
        )
    },
    // US National Provider Identifier: Luhn with the 80840 prefix. Ten digits starting with 1 are
    // a Unix timestamp too, so beside a word. The sample is CMS's check-digit document's.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_npi)),
        keywords: &["npi", "npi number", "national provider identifier"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(&["1234567893"])),
        ..DetectorDefinition::of(
            "us-npi",
            "(?<![A-Za-z0-9]|[0-9][-.])[12][0-9]{9}(?![A-Za-z0-9]|[-.][0-9])",
        )
    },
    // US DEA number: the kind of registrant (A, B, F and G practitioners, M mid-level
    // practitioners, P and R distributors, X for opioid treatment, and the rest of the DEA's
    // list), the first letter of the registrant's surname (or 9 for a business), six digits and
    // the check digit. Two letters and seven digits are a common shape for any code, and one in
    // ten passes, so beside a word. The sample is the one every explanation of the check digit
    // uses.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        validate: Some(Validate::Value(is_us_dea_number)),
        keywords: &["dea", "dea number", "dea no", "dea registration", "dea#"],
        requires_context: true,
        confidence_without_context: DataConfidence::Medium,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(&["AB1234563"])),
        ..DetectorDefinition::of(
            "us-dea-number",
            "(?<![A-Za-z0-9])[ABCDEFGHJKLMPRSTUX][A-Z9][0-9]{7}(?![A-Za-z0-9])",
        )
    },
];
