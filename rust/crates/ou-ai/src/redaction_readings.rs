//! What the redaction rules that read a text themselves find in it, as Node's serializer finds
//! it (`ToolResultSerializer`'s `redactEmailAddresses`, `redactIpAddresses`, `redactCardNumbers`
//! and `redactFoundBy`), with Data Security's own detectors and readings (`ou-data-classifier`,
//! the port of `packages/Common/Utils/DataSecurity`):
//!
//! - email addresses: the serializer's pattern in the text as written, with its percent-escapes
//!   read and with its fullwidth letters read, and every address the email detectors find that
//!   holds a character beyond ASCII (an address in another script);
//! - IP addresses: exactly those an IP Address scrub rule hides (`ScrubIpAddress.findRanges`), a
//!   public or documentation IPv4 or IPv6 address, escaped or not;
//! - card numbers: the serializer's grouped pattern in every reading of a number (any script's
//!   digits, escapes, a query string's `+`, fullwidth forms and letters), and every card the card
//!   detectors find;
//! - phone numbers and US Social Security numbers: what their detectors find, in any spelling and
//!   reading they read.
//!
//! A field's name hints the detectors (`getHintsOfKey`): under `user.phone` a national number needs
//! no word beside it, under `customer.ssn` nine digits in a row are a Social Security number.
//!
//! Every range is answered in bytes of the text.

use ou_data_classifier::detectors::built_in_detectors_of;
use ou_data_classifier::digit_readings::digit_zero_of;
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::{JsStr, JsString};
use ou_data_classifier::regexp::Regex;
use ou_data_classifier::text_readings::{
    find_detector_ranges, find_in_every_reading, merge_ranges, ReadingNeeds, TextReadings,
};
use ou_telemetry::scrub_built_in_patterns::{find_ip_address_ranges, utf16_ranges_to_bytes};
use std::collections::HashSet;
use std::sync::LazyLock;

/// `SERIALIZER_EMAIL_PATTERN`.
static EMAIL_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"[A-Za-z0-9_%+][A-Za-z0-9._%+-]{0,63}@[A-Za-z0-9.-]{1,253}\.[A-Za-z]{2,63}",
        "g",
    )
    .ok()
});

/// `SERIALIZER_CARD_PATTERN`.
static CARD_PATTERN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b\d{4}[ -]\d{4}[ -]\d{4}[ -]\d{4}\b", "g").ok());

/// The readings an email address is looked for in (`readsPercentEncoded`,
/// `readsFullwidthLetters`).
const EMAIL_READINGS: ReadingNeeds = ReadingNeeds {
    percent_encoded: true,
    digits_of_every_script: false,
    plus_as_space: false,
    fullwidth_forms: false,
    fullwidth_letters: true,
    plus_as_its_own: false,
    takes_what_is_glued_to_an_escape: false,
};

/// The readings a card number is looked for in: every script's digits, escapes, a query
/// string's `+`, fullwidth forms and letters.
const CARD_READINGS: ReadingNeeds = ReadingNeeds {
    percent_encoded: true,
    digits_of_every_script: true,
    plus_as_space: true,
    fullwidth_forms: true,
    fullwidth_letters: true,
    plus_as_its_own: false,
    takes_what_is_glued_to_an_escape: false,
};

/// The longest field name read for hints (`MAX_FIELD_PATH_LENGTH`), in UTF-16 units.
const MAX_FIELD_PATH_LENGTH: usize = 1_024;

/// Every match of `pattern` in `text`, in UTF-16 units (`scrubRegExpFromBuiltIn(...).matchRanges`).
fn matches_of(pattern: &LazyLock<Option<Regex>>, text: JsStr<'_>) -> Vec<(usize, usize)> {
    pattern.as_ref().map_or_else(Vec::new, |pattern| {
        pattern
            .find_iter(text)
            .filter(|found| found.end > found.start)
            .map(|found| (found.start, found.end))
            .collect()
    })
}

/// The data types a field's name hints (`getHintsOfKey`).
fn hints_of(field: Option<&str>) -> HashSet<String> {
    let Some(field) = field else {
        return HashSet::new();
    };
    let name = JsString::from(field);
    let units = name.as_js();
    let read = units.slice(0, units.len().min(MAX_FIELD_PATH_LENGTH));
    hinted_data_type_ids(read, &[]).into_iter().collect()
}

/// Whether `text` holds a digit of any script (`hasAnyDigit`): what every number's detector needs.
fn has_any_digit(text: JsStr<'_>) -> bool {
    text.units()
        .iter()
        .any(|&unit| digit_zero_of(unit).is_some())
}

/// Where the email rule hides addresses (`redactEmailAddresses`).
pub(crate) fn email_address_ranges(text: &str) -> Vec<(usize, usize)> {
    if !text.contains(['@', '%', '\u{ff20}']) {
        return Vec::new();
    }
    let written = JsString::from(text);
    let units = written.as_js();
    let readings = TextReadings::new(units);
    let in_scripts = find_detector_ranges(
        built_in_detectors_of("email-address"),
        &readings,
        &HashSet::new(),
    )
    .into_iter()
    .filter(|&(start, end)| {
        units
            .slice(start, end)
            .units()
            .iter()
            .any(|&unit| unit > 0x7f)
    });
    let mut found = find_in_every_reading(&readings, EMAIL_READINGS, |reading| {
        matches_of(&EMAIL_PATTERN, reading)
    });
    found.extend(in_scripts);
    utf16_ranges_to_bytes(text, &merge_ranges(found))
}

/// Where the IP address rule hides addresses (`redactIpAddresses`): exactly those an IP Address
/// scrub rule hides.
pub(crate) fn ip_address_ranges(text: &str) -> Vec<(usize, usize)> {
    let written = JsString::from(text);
    utf16_ranges_to_bytes(text, &find_ip_address_ranges(written.as_js()))
}

/// Where the card rule hides card numbers (`redactCardNumbers`), under the field `field`.
pub(crate) fn card_number_ranges(text: &str, field: Option<&str>) -> Vec<(usize, usize)> {
    let written = JsString::from(text);
    let units = written.as_js();
    if !has_any_digit(units) && !text.contains('%') {
        return Vec::new();
    }
    let readings = TextReadings::new(units);
    let mut found = find_in_every_reading(&readings, CARD_READINGS, |reading| {
        matches_of(&CARD_PATTERN, reading)
    });
    found.extend(find_detector_ranges(
        built_in_detectors_of("credit-card-number"),
        &readings,
        &hints_of(field),
    ));
    utf16_ranges_to_bytes(text, &merge_ranges(found))
}

/// Where the detectors of `data_type` find values in `text`, under the field `field`
/// (`redactFoundBy`): the phone number and Social Security number rules.
pub(crate) fn detected_number_ranges(
    data_type: &str,
    text: &str,
    field: Option<&str>,
) -> Vec<(usize, usize)> {
    let written = JsString::from(text);
    let units = written.as_js();
    if !has_any_digit(units) {
        return Vec::new();
    }
    let found = find_detector_ranges(
        built_in_detectors_of(data_type),
        &TextReadings::new(units),
        &hints_of(field),
    );
    utf16_ranges_to_bytes(text, &merge_ranges(found))
}
