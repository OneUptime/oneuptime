//! What a built-in scrub pattern finds in a value, for every place a rule runs (Node's
//! `Utils/Telemetry/ScrubBuiltInPatterns.ts`, at `9d77202ce4e`).
//!
//! The log and trace engines (`pipelines`), the lookup of what reads a value a rule would hide
//! (`pipelines::does_scrub_rule_find_under_key`) and a metric pipeline rule's Matches Pattern Type
//! filter find a built-in pattern's matches here, so a rule means the same thing wherever it runs.
//!
//! A rule covers every finding of its data type (Data Security's coverage), so beside its own
//! pattern's matches it hides what Data Security's detectors find, through the one function every
//! rule built on the detectors finds with ([`find_detector_ranges`]):
//!
//! - Email Address: its own pattern's matches, as written, with the text's percent-escapes read
//!   (`jane.doe%40acmecorp.io`, #10935) and with its fullwidth letters read (#11385), and every
//!   address the email detectors find, one in any script among them (`张伟@acmecorp.io`, #10960);
//! - Credit Card Number: its own pattern's matches in every reading of a number - with every
//!   script's digits read by their values (#10960), in a URL with `%20` or a `+` between its groups
//!   (#11199), typed wholly in fullwidth (#11115) or with another dash between its groups (#11385) -
//!   and every card the card detectors find, an American Express number's 15 digits among them;
//! - Phone Number: its own pattern's North American numbers in every reading of a number, and every
//!   phone number the detectors find (#11025, #11030): an international one in the groups people
//!   write it in, a UK mobile, and a national number of 9 to 12 digits beside a word that names it,
//!   `tel 02012345678` (#11114). What only looks like one - an order number, a timestamp, a version,
//!   a decimal, a coordinate - is left as its own pattern leaves it;
//! - SSN: its own pattern's `123-45-6789` in every reading of a number, and every Social Security
//!   number the detectors find: its groups set apart by dots or spaces too, by the SSA's rules, and
//!   nine digits in a row beside a word that says SSN, `SSN 536221234` (#11114);
//! - IP Address: what the detectors call an IP address and nothing else (`ScrubIpAddress`, #10393):
//!   a public or documentation address, right after a key's colon too (#10936), and in a
//!   percent-encoded URL (#10467); never a private, loopback or link-local one;
//! - Postal Code and Coordinates: what the detectors find and nothing else (#11502): a UK postcode
//!   and a Canadian postal code on their own, a US ZIP code beside a word that names it, a latitude
//!   and longitude pair, and one coordinate beside a word that names it.
//!
//! Each pattern's own matches are kept, so a rule hides everything it hid before. What two readings,
//! or the pattern and a detector, share is one match, hidden whole and placed on the characters the
//! text writes it with, escapes and `+`s and fullwidth forms and all.
//!
//! `hinted`: whether the name of the field the text is the value of - an attribute's key - names
//! the rule's type (#11383, [`does_key_name`]): there the name is the word every candidate needs, a
//! national number alone under `user.phone`, nine digits under `customer.ssn`, a ZIP code under
//! `address.zip`, and a whole value of the type's shape is one.
//!
//! In time in line with the text's length: each pattern and detector is bounded, each reading of a
//! text is made once, and a text with too few digits to hold a number is read no further.

use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::detectors::built_in_detectors_of;
use ou_data_classifier::field_name_hints::{
    contains_word_run, field_name_words, MAX_FIELD_PATH_LENGTH,
};
use ou_data_classifier::js::{JsStr, JsString};
use ou_data_classifier::regexp::Regex;
use ou_data_classifier::text_readings::{
    find_detector_ranges, find_in_every_reading, merge_ranges, ReadingNeeds, TextRange,
    TextReadings,
};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// An Email Address rule's own pattern (`SCRUB_RULE_BUILT_IN_PATTERNS`): each part of the address
/// length-bounded to the sizes RFC 5321 allows, so it reads a value in time in line with its length.
pub const EMAIL_PATTERN_SOURCE: &str =
    r"[a-zA-Z0-9._%+-]{1,64}@[a-zA-Z0-9.-]{1,253}\.[a-zA-Z]{2,63}";
/// A Credit Card rule's own pattern: sixteen digits, in groups of four or not.
pub const CREDIT_CARD_PATTERN_SOURCE: &str = r"\b(?:\d{4}[-\s]?){3}\d{4}\b";
/// An SSN rule's own pattern: `123-45-6789`.
pub const SSN_PATTERN_SOURCE: &str = r"\b\d{3}-\d{2}-\d{4}\b";
/// A Phone Number rule's own pattern: a North American number.
pub const PHONE_NUMBER_PATTERN_SOURCE: &str =
    r"\b(?:\+?1[-.\s]?)?\(?\d{3}\)?[-.\s]?\d{3}[-.\s]?\d{4}\b";

/// A built-in pattern, compiled twice: as JavaScript compiles it, for a reading of any characters,
/// and by the linear-time matcher, for a reading of ASCII alone - where both find the very same
/// matches at the same places, since the patterns hold no look-around and no reference back, and
/// `\b`, `\d` and `\s` read ASCII as JavaScript reads it - in time in line with its length, a
/// 16 MiB log line among them.
#[derive(Debug)]
struct BuiltInPattern {
    javascript: Option<Regex>,
    ascii: Option<regex_automata::meta::Regex>,
}

impl BuiltInPattern {
    /// The pattern of `source`; a matcher that does not compile matches nothing, which the tests
    /// hold none of to do.
    fn new(source: &str) -> Self {
        Self {
            javascript: Regex::new(source, "g").ok(),
            ascii: regex_automata::meta::Regex::new(source).ok(),
        }
    }

    /// Whether both matchers compiled.
    fn is_compiled(&self) -> bool {
        self.javascript.as_ref().is_some_and(Regex::is_compiled) && self.ascii.is_some()
    }
}

static EMAIL_PATTERN: LazyLock<BuiltInPattern> =
    LazyLock::new(|| BuiltInPattern::new(EMAIL_PATTERN_SOURCE));
static CREDIT_CARD_PATTERN: LazyLock<BuiltInPattern> =
    LazyLock::new(|| BuiltInPattern::new(CREDIT_CARD_PATTERN_SOURCE));
static SSN_PATTERN: LazyLock<BuiltInPattern> =
    LazyLock::new(|| BuiltInPattern::new(SSN_PATTERN_SOURCE));
static PHONE_NUMBER_PATTERN: LazyLock<BuiltInPattern> =
    LazyLock::new(|| BuiltInPattern::new(PHONE_NUMBER_PATTERN_SOURCE));

/// Whether every built-in pattern compiled: what the tests hold.
pub fn every_pattern_compiles() -> bool {
    [
        &EMAIL_PATTERN,
        &CREDIT_CARD_PATTERN,
        &SSN_PATTERN,
        &PHONE_NUMBER_PATTERN,
    ]
    .into_iter()
    .all(|pattern| pattern.is_compiled())
}

/// Every match of a built-in pattern in a text, as `String.prototype.replace` finds them
/// (`BuiltInScrubRegExp.matchRanges`): left to right, none overlapping, in UTF-16 code units -
/// which are the bytes of a text of ASCII alone.
fn own_matches(pattern: &BuiltInPattern, text: JsStr<'_>) -> Vec<TextRange> {
    if text.is_ascii() {
        let bytes: Vec<u8> = text
            .units()
            .iter()
            .filter_map(|&unit| u8::try_from(unit).ok())
            .collect();
        return pattern
            .ascii
            .as_ref()
            .map(|ascii| {
                ascii
                    .find_iter(bytes.as_slice())
                    .map(|found| (found.start(), found.end()))
                    .collect()
            })
            .unwrap_or_default();
    }
    pattern
        .javascript
        .as_ref()
        .map(|pattern| {
            pattern
                .find_iter(text)
                .map(|found| (found.start, found.end))
                .collect()
        })
        .unwrap_or_default()
}

/// Every reading a number is read in (`EVERY_READING_OF_A_NUMBER`): as written, with its
/// percent-escapes read, as a URL's query string reads it (a `+` for a space, #11199), with every
/// script's digits read by their values, with its fullwidth signs and separators read as ASCII
/// (#11115) and the other dashes between its digits as hyphens, and with the fullwidth ASCII block
/// read as ASCII (#11385) - as the card, phone and Social Security number detectors read one.
const EVERY_READING_OF_A_NUMBER: ReadingNeeds = ReadingNeeds::EVERY;

/// Every reading an email address is read in (`EVERY_READING_OF_AN_ADDRESS`): as written, with its
/// percent-escapes read, and with its fullwidth letters read (#11385), as the email detectors read
/// one.
const EVERY_READING_OF_AN_ADDRESS: ReadingNeeds = ReadingNeeds {
    percent_encoded: true,
    digits_of_every_script: false,
    plus_as_space: false,
    fullwidth_forms: false,
    fullwidth_letters: true,
    plus_as_its_own: false,
    takes_what_is_glued_to_an_escape: false,
};

/// The data type of an Email Address rule.
pub const EMAIL_ADDRESS: &str = "email-address";
/// The data type of a Credit Card rule.
pub const CREDIT_CARD_NUMBER: &str = "credit-card-number";
/// The data type of a Phone Number rule.
pub const PHONE_NUMBER: &str = "phone-number";
/// The data type of an SSN rule.
pub const US_SSN: &str = "us-ssn";
/// The data type of a Postal Code rule.
pub const POSTAL_CODE: &str = "postal-code";
/// The data type of a Coordinates rule.
pub const GEOLOCATION: &str = "geolocation";
/// The data type of an IP Address rule.
pub const IP_ADDRESS: &str = "ip-address";

/// Whether a text holds at least `min_digits` ASCII digits, or a character that can read as digits
/// (a `%` escape, or a character of another script, U+0660 on): a cheap single pass that skips a
/// text with too few digits to hold a card, a phone number or a Social Security number.
fn has_enough_digits_or_special(text: JsStr<'_>, min_digits: usize) -> bool {
    let mut digits = 0usize;
    for &unit in text.units() {
        if (0x30..=0x39).contains(&unit) {
            digits += 1;
            if digits >= min_digits {
                return true;
            }
        } else if unit == 0x25 || unit >= 0x0660 {
            return true;
        }
    }
    false
}

/// The same check over a text as Rust holds it, before it is read as UTF-16: a character of
/// another script is U+0660 or beyond in either.
fn str_has_enough_digits_or_special(text: &str, min_digits: usize) -> bool {
    let mut digits = 0usize;
    for character in text.chars() {
        if character.is_ascii_digit() {
            digits += 1;
            if digits >= min_digits {
                return true;
            }
        } else if character == '%' || u32::from(character) >= 0x0660 {
            return true;
        }
    }
    false
}

/// Whether a text holds any of these ASCII bytes, each looked for in one fast pass.
fn holds_any_byte(text: &str, bytes: &[u8]) -> bool {
    bytes.iter().any(|byte| text.as_bytes().contains(byte))
}

/// The hinted set a type's detectors are handed: the type, when the field's name names it.
fn hinted_set(data_type: &str, hinted: bool) -> HashSet<String> {
    if hinted {
        HashSet::from([data_type.to_string()])
    } else {
        HashSet::new()
    }
}

/// Where an Email Address rule's matches are (`findEmailAddressRanges`): its pattern's, as written,
/// with the text's percent-escapes read and with its fullwidth letters read, and every address the
/// email detectors find, ranges two of them share made one.
pub fn find_email_address_ranges(text: JsStr<'_>) -> Vec<TextRange> {
    if text.is_empty() {
        return Vec::new();
    }
    // One pass for "@", "%", "+", a fullwidth "@", what is not ASCII, and "--" (a punycode label).
    let mut has_at = false;
    let mut has_percent_or_plus = false;
    let mut has_non_ascii = false;
    let mut has_fullwidth_at = false;
    let mut has_double_dash = false;
    let mut previous = 0u16;
    for &unit in text.units() {
        if unit == 0x40 {
            has_at = true;
        } else if unit == 0x25 || unit == 0x2b {
            has_percent_or_plus = true;
        } else if unit >= 0x80 {
            has_non_ascii = true;
            if unit == 0xff20 {
                has_fullwidth_at = true;
            }
        } else if unit == 0x2d && previous == 0x2d {
            has_double_dash = true;
        }
        previous = unit;
    }
    // No "@", no escape one could be written as (%40) and no fullwidth one: no address.
    if !has_at && !has_percent_or_plus && !has_fullwidth_at {
        return Vec::new();
    }
    // On plain ASCII with no "%", no "+" and no "--", the text has one reading, as written, and
    // both email detectors find nothing the pattern does not.
    if !has_non_ascii && !has_percent_or_plus && !has_double_dash {
        return own_matches(&EMAIL_PATTERN, text);
    }
    let readings = TextReadings::new(text);
    let mut found = find_in_every_reading(&readings, EVERY_READING_OF_AN_ADDRESS, |reading| {
        own_matches(&EMAIL_PATTERN, reading)
    });
    found.extend(find_detector_ranges(
        built_in_detectors_of(EMAIL_ADDRESS),
        &readings,
        &HashSet::new(),
    ));
    merge_ranges(found)
}

/// A number's rule's matches: its own pattern's in every reading of a number, and what the type's
/// detectors find, ranges two of them share made one.
fn find_number_ranges(
    text: JsStr<'_>,
    pattern: &BuiltInPattern,
    data_type: &str,
    hinted: bool,
) -> Vec<TextRange> {
    let readings = TextReadings::new(text);
    let mut found = find_in_every_reading(&readings, EVERY_READING_OF_A_NUMBER, |reading| {
        own_matches(pattern, reading)
    });
    found.extend(find_detector_ranges(
        built_in_detectors_of(data_type),
        &readings,
        &hinted_set(data_type, hinted),
    ));
    merge_ranges(found)
}

/// Where a Credit Card rule's matches are (`findCardNumberRanges`): its pattern's in every reading
/// of a number, and every card the card detectors find. `hinted`: under `payment.card_number` a
/// whole value of a card's shape that passes its check is one, written in groups no brand prints,
/// `4111 11 1111 1111 1111` (#11502).
pub fn find_card_number_ranges(text: JsStr<'_>, hinted: bool) -> Vec<TextRange> {
    if text.is_empty() || !has_enough_digits_or_special(text, 12) {
        return Vec::new();
    }
    find_number_ranges(text, &CREDIT_CARD_PATTERN, CREDIT_CARD_NUMBER, hinted)
}

/// Where a Phone Number rule's matches are (`findPhoneNumberRanges`): its pattern's in every
/// reading of a number, and every phone number the detectors find, a national one beside a word
/// that names it. `hinted`: under `user.phone` a national number needs no word, and a whole value
/// of a phone's shape is one.
pub fn find_phone_number_ranges(text: JsStr<'_>, hinted: bool) -> Vec<TextRange> {
    let min_digits = if hinted { 2 } else { 8 };
    if text.is_empty() || !has_enough_digits_or_special(text, min_digits) {
        return Vec::new();
    }
    find_number_ranges(text, &PHONE_NUMBER_PATTERN, PHONE_NUMBER, hinted)
}

/// Where an SSN rule's matches are (`findSsnRanges`): its pattern's in every reading of a number,
/// and every Social Security number the detectors find, nine digits in a row beside a word that
/// says SSN. `hinted`: under `customer.ssn` nine digits in a row need no word.
pub fn find_ssn_ranges(text: JsStr<'_>, hinted: bool) -> Vec<TextRange> {
    if text.is_empty() || !has_enough_digits_or_special(text, 9) {
        return Vec::new();
    }
    find_number_ranges(text, &SSN_PATTERN, US_SSN, hinted)
}

/// What a type's detectors alone find in a text (`findDetectorRanges` with no readings handed in).
fn find_by_detectors(text: JsStr<'_>, data_type: &str, hinted: bool) -> Vec<TextRange> {
    if text.is_empty() {
        return Vec::new();
    }
    find_detector_ranges(
        built_in_detectors_of(data_type),
        &TextReadings::new(text),
        &hinted_set(data_type, hinted),
    )
}

/// Where a Postal Code rule's matches are (`findPostalCodeRanges`, #11502): every postal code the
/// detectors find - a UK postcode and a Canadian postal code on their own, in every reading they
/// read, and a US ZIP code or ZIP+4 beside a word that names it (`zip 94107`). `hinted`: under
/// `address.zip` a ZIP code needs no word, and a whole value of its shape is one.
pub fn find_postal_code_ranges(text: JsStr<'_>, hinted: bool) -> Vec<TextRange> {
    find_by_detectors(text, POSTAL_CODE, hinted)
}

/// Where a Coordinates rule's matches are (`findCoordinateRanges`, #11502): every precise location
/// the detectors find - a latitude and longitude pair on its own, and one coordinate beside a word
/// that names it (`lat 51.50722`). `hinted`: under `location.lat` a lone coordinate needs no word,
/// and a whole value of its shape is one.
pub fn find_coordinate_ranges(text: JsStr<'_>, hinted: bool) -> Vec<TextRange> {
    find_by_detectors(text, GEOLOCATION, hinted)
}

/// Whether a text may hold an IP address, read in one cheap pass (`ScrubIpAddress.findRanges`): a
/// colon, an escape or a character of another script, or three dots and four digits.
fn str_may_hold_an_ip_address(text: &str) -> bool {
    let mut dots = 0usize;
    let mut digits = 0usize;
    for character in text.chars() {
        if character == ':' || character == '%' || u32::from(character) >= 0x0660 {
            return true;
        }
        if character == '.' {
            dots += 1;
        } else if character.is_ascii_digit() {
            digits += 1;
        }
        if dots >= 3 && digits >= 4 {
            return true;
        }
    }
    false
}

/// The runs of digits and dots of an ASCII text that may hold an IPv4 address - three dots and four
/// digits at least - as byte ranges, left to right: each found from a dot, which a text is searched
/// for in one fast pass.
fn ipv4_runs(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let is_of_a_run = |byte: &u8| *byte == b'.' || byte.is_ascii_digit();
    let mut runs = Vec::new();
    let mut from = 0usize;
    while let Some(dot) = text.get(from..).and_then(|rest| rest.find('.')) {
        let dot = from + dot;
        let mut start = dot;
        while start > from && bytes.get(start - 1).is_some_and(is_of_a_run) {
            start -= 1;
        }
        let mut end = dot;
        while bytes.get(end).is_some_and(is_of_a_run) {
            end += 1;
        }
        let dots = bytes
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .filter(|byte| **byte == b'.')
            .count();
        if dots >= 3 && end - start - dots >= 4 {
            runs.push((start, end));
        }
        from = end;
    }
    runs
}

/// Where an IP Address rule's matches are (`ScrubIpAddress.findRanges`, #10393): exactly what
/// Data Security calls an IP address - a public or a documentation IPv4 or IPv6 address, found by
/// the type's own detectors as written and with its percent-escapes read (#10467), right after a
/// key's colon too (#10936) - and nothing else: a private, loopback or link-local address, a time,
/// a MAC address and a version stay as they are.
pub fn find_ip_address_ranges(text: JsStr<'_>) -> Vec<TextRange> {
    find_by_detectors(text, IP_ADDRESS, false)
}

/// A built-in pattern type whose matches this module finds (`compileBuiltInScrubPattern`), by the
/// data type each finds (`DATA_TYPE_OF_SCRUB_PATTERN_TYPE`). A custom pattern or a rule of keys is
/// compiled where its rule is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltInFinder {
    /// An Email Address rule's.
    Email,
    /// A Credit Card rule's.
    CreditCard,
    /// A Phone Number rule's.
    PhoneNumber,
    /// An SSN rule's.
    Ssn,
    /// A Postal Code rule's.
    PostalCode,
    /// A Coordinates rule's.
    Coordinates,
    /// An IP Address rule's.
    IpAddress,
}

impl BuiltInFinder {
    /// The data type the rule finds (`DATA_TYPE_OF_SCRUB_PATTERN_TYPE`).
    pub fn data_type_id(self) -> &'static str {
        match self {
            Self::Email => EMAIL_ADDRESS,
            Self::CreditCard => CREDIT_CARD_NUMBER,
            Self::PhoneNumber => PHONE_NUMBER,
            Self::Ssn => US_SSN,
            Self::PostalCode => POSTAL_CODE,
            Self::Coordinates => GEOLOCATION,
            Self::IpAddress => IP_ADDRESS,
        }
    }

    /// Whether the rule reads a value as the key holding it says (`findRangesUnderKey`, #11383,
    /// #11502): every type Data Security also finds by a field's name or a word beside it - all but
    /// an email address, which is one on its own.
    pub fn reads_under_key(self) -> bool {
        !matches!(self, Self::Email | Self::IpAddress)
    }

    /// Where the rule finds its matches in `text`, in UTF-16 code units of it.
    pub fn find_in_units(self, text: JsStr<'_>, hinted: bool) -> Vec<TextRange> {
        match self {
            Self::Email => find_email_address_ranges(text),
            Self::CreditCard => find_card_number_ranges(text, hinted),
            Self::PhoneNumber => find_phone_number_ranges(text, hinted),
            Self::Ssn => find_ssn_ranges(text, hinted),
            Self::PostalCode => find_postal_code_ranges(text, hinted),
            Self::Coordinates => find_coordinate_ranges(text, hinted),
            Self::IpAddress => find_ip_address_ranges(text),
        }
    }

    /// Whether a text may hold anything the rule finds, read cheaply before it is read as UTF-16:
    /// false only where the finder finds nothing.
    fn may_find_in(self, text: &str, hinted: bool) -> bool {
        match self {
            // An "@", an escape it may be written as, a "+" a URL writes a space as, or a
            // fullwidth "@".
            Self::Email => holds_any_byte(text, b"@%+") || text.contains('\u{ff20}'),
            Self::CreditCard => str_has_enough_digits_or_special(text, 12),
            Self::PhoneNumber => str_has_enough_digits_or_special(text, if hinted { 2 } else { 8 }),
            Self::Ssn => str_has_enough_digits_or_special(text, 9),
            // Every postal code and coordinate holds a digit, in some reading.
            Self::PostalCode | Self::Coordinates => str_has_enough_digits_or_special(text, 1),
            Self::IpAddress => str_may_hold_an_ip_address(text),
        }
    }

    /// Where the rule finds its matches in `text`, as byte ranges of it, left to right, none
    /// overlapping. `hinted`: whether the key holding the text names the rule's type.
    pub fn find(self, text: &str, hinted: bool) -> Vec<(usize, usize)> {
        if text.is_empty() {
            return Vec::new();
        }
        // On ASCII with no colon, no "%" and no "+", the text has one reading and holds no IPv6
        // address, and an IPv4 address lies within a run of digits and dots, which is all the
        // IPv4 detector reads around one: read run by run, a 16 MiB log line among them.
        if self == Self::IpAddress && text.is_ascii() && !holds_any_byte(text, b":%+") {
            return ipv4_runs(text)
                .into_iter()
                .flat_map(|(start, end)| {
                    let units = JsString::from(&text[start..end]);
                    find_ip_address_ranges(units.as_js())
                        .into_iter()
                        .map(move |(from, to)| (start + from, start + to))
                })
                .collect();
        }
        if !self.may_find_in(text, hinted) {
            return Vec::new();
        }
        // On ASCII with no "%", no "+" and no "--", an address has one reading, as written, which
        // its own pattern alone reads (`findEmailAddressRanges`): read on the text's own bytes, a
        // 16 MiB log line among them.
        if self == Self::Email
            && text.is_ascii()
            && !holds_any_byte(text, b"%+")
            && !text.contains("--")
        {
            return EMAIL_PATTERN
                .ascii
                .as_ref()
                .map(|ascii| {
                    ascii
                        .find_iter(text)
                        .map(|found| (found.start(), found.end()))
                        .collect()
                })
                .unwrap_or_default();
        }
        let units = JsString::from(text);
        utf16_ranges_to_bytes(text, &self.find_in_units(units.as_js(), hinted))
    }

    /// Where the rule's own pattern alone matches in `text`, as byte ranges of it, as
    /// `String.prototype.replace` finds them: a Phone Number or SSN rule as it read before
    /// #11030, which hid its own pattern's matches alone (Node's `withOwnPhoneAndSsnPatterns`,
    /// `scrubRegExpFromBuiltIn`). `None` for a type whose rule never read so.
    pub fn find_own_pattern(self, text: &str) -> Option<Vec<(usize, usize)>> {
        let pattern: &BuiltInPattern = match self {
            Self::PhoneNumber => &PHONE_NUMBER_PATTERN,
            Self::Ssn => &SSN_PATTERN,
            _ => return None,
        };
        if text.is_empty() {
            return Some(Vec::new());
        }
        let units = JsString::from(text);
        Some(utf16_ranges_to_bytes(
            text,
            &own_matches(pattern, units.as_js()),
        ))
    }

    /// Where the type's detectors alone find a value in `text`, as byte ranges of it
    /// (`findDetectorRanges`): what a list's or a map's JSON text holds by its own words and its
    /// key's name (#11500), and what a number sent under a key that names nothing holds by its
    /// digits alone - a card number's, by its brand's range and length and its Luhn check (#11565).
    pub fn find_by_detectors(self, text: &str, hinted: bool) -> Vec<(usize, usize)> {
        if text.is_empty() || !self.may_find_in(text, hinted) {
            return Vec::new();
        }
        let units = JsString::from(text);
        utf16_ranges_to_bytes(
            text,
            &find_by_detectors(units.as_js(), self.data_type_id(), hinted),
        )
    }
}

/// The words of each field name that hints at a data type, by the type's id.
type NameHintWords = Vec<(&'static str, Vec<Vec<&'static str>>)>;

/// Whether the name of the field holding a value - an attribute's key - names `data_type`, as Data
/// Security reads a field's name (`getHintsOfKey`, `FieldNameHints`): `user.phone`,
/// `customer.mobile` and `msisdn` a phone number, `customer.ssn` a Social Security number,
/// `payment.card_number` a card, `address.zip` a postal code, `location.lat` a coordinate - and
/// `user.phones` or `order.id` none of them.
pub fn does_key_name(key: &str, data_type: &str) -> bool {
    // The words of each name that hints at a type read under a key, from Data Security's catalog.
    static NAME_HINTS: LazyLock<NameHintWords> = LazyLock::new(|| {
        [
            PHONE_NUMBER,
            US_SSN,
            CREDIT_CARD_NUMBER,
            POSTAL_CODE,
            GEOLOCATION,
        ]
        .into_iter()
        .map(|data_type| {
            let hints = built_in_data_type(data_type)
                .map(|info| {
                    info.name_hints
                        .iter()
                        .map(|hint| hint.split(' ').collect())
                        .collect()
                })
                .unwrap_or_default();
            (data_type, hints)
        })
        .collect()
    });
    let Some((_, hints)) = NAME_HINTS.iter().find(|(id, _)| *id == data_type) else {
        return false;
    };
    // A name's words are its runs of ASCII letters and digits, in lower case: a key that writes
    // none of the hints' first words is read no further.
    let lower = key.to_ascii_lowercase();
    if !hints
        .iter()
        .any(|hint| hint.first().is_some_and(|word| lower.contains(word)))
    {
        return false;
    }
    // Read by its first characters, as a field's name is (`MAX_FIELD_PATH_LENGTH`).
    let units = JsString::from(key);
    let read = units.as_js();
    let read = read.slice(0, read.len().min(MAX_FIELD_PATH_LENGTH));
    let words = field_name_words(read);
    hints.iter().any(|hint| contains_word_run(&words, hint))
}

/// `ranges`, in UTF-16 code units of `text`, as byte ranges of it; one that does not begin and end
/// between two characters is left out.
pub fn utf16_ranges_to_bytes(text: &str, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if ranges.is_empty() {
        return Vec::new();
    }
    // Text of ASCII alone: a code unit is a byte.
    if text.is_ascii() {
        return ranges
            .iter()
            .copied()
            .filter(|&(start, end)| start < end && end <= text.len())
            .collect();
    }
    // Every bound, in order, placed in one pass over the text: where a character starts at it, or
    // where the text ends.
    let mut bounds: Vec<usize> = ranges
        .iter()
        .flat_map(|&(start, end)| [start, end])
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let mut placed: HashMap<usize, usize> = HashMap::with_capacity(bounds.len());
    let mut pending = bounds.iter().peekable();
    let mut units = 0usize;
    for (byte, character) in text.char_indices() {
        while let Some(&&bound) = pending.peek() {
            if bound > units {
                break;
            }
            if bound == units {
                placed.insert(bound, byte);
            }
            pending.next();
        }
        if pending.peek().is_none() {
            break;
        }
        units += character.len_utf16();
    }
    for &bound in pending {
        if bound == units {
            placed.insert(bound, text.len());
        }
    }
    ranges
        .iter()
        .filter_map(|&(start, end)| Some((*placed.get(&start)?, *placed.get(&end)?)))
        .filter(|(start, end)| start < end)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a finder hides in a text, as the text writes it.
    fn hidden(finder: BuiltInFinder, text: &str, hinted: bool) -> Vec<String> {
        finder
            .find(text, hinted)
            .into_iter()
            .map(|(start, end)| text[start..end].to_string())
            .collect()
    }

    #[test]
    fn every_built_in_pattern_compiles() {
        assert!(every_pattern_compiles());
    }

    /// The linear-time matcher finds in a text of ASCII alone what JavaScript finds there.
    #[test]
    fn the_ascii_matcher_finds_what_javascript_finds() {
        let texts = [
            "call 555-123-4567, (555) 123-4567, +1 555 123 4567 or 5551234567 now",
            "order 1234-567890-1234 at 2026-11-24 10:15:00 +0000, ts=1734220800000",
            "card 4532 0151 1283 0366, 4532-0151-1283-0366, 4532015112830366x, n 1111222233334444",
            "ssn 123-45-6789, 000-12-3456, ref 123-45-6789-01, a123-45-6789",
            "mail jane@acme.io, logo@2x.png, a@b.co and x.y+z@sub.domain.example.org, -@http.route:/x",
            "tabs\t555\t123\t4567 and\x0b4111\x0c1111\r1111\n1111 end",
            "",
        ];
        for source in [
            EMAIL_PATTERN_SOURCE,
            CREDIT_CARD_PATTERN_SOURCE,
            SSN_PATTERN_SOURCE,
            PHONE_NUMBER_PATTERN_SOURCE,
        ] {
            let pattern = BuiltInPattern::new(source);
            let Some(javascript) = pattern.javascript.as_ref() else {
                panic_free_fail(source);
                continue;
            };
            for text in texts {
                let units = JsString::from(text);
                let as_javascript: Vec<TextRange> = javascript
                    .find_iter(units.as_js())
                    .map(|found| (found.start, found.end))
                    .collect();
                assert_eq!(
                    own_matches(&pattern, units.as_js()),
                    as_javascript,
                    "{source} in {text}"
                );
            }
        }
    }

    /// A pattern that does not compile fails its test.
    fn panic_free_fail(source: &str) {
        assert_eq!(source, "a pattern that compiles");
    }

    #[test]
    fn a_range_in_utf16_units_is_placed_on_the_bytes_of_its_characters() {
        let text = "a４b😀c";
        // "a" 1 unit, "４" 1 unit (3 bytes), "b", "😀" 2 units (4 bytes), "c".
        assert_eq!(utf16_ranges_to_bytes(text, &[(1, 2)]), [(1, 4)]);
        assert_eq!(utf16_ranges_to_bytes(text, &[(3, 5)]), [(5, 9)]);
        // Inside a surrogate pair: no character's bounds, left out.
        assert!(utf16_ranges_to_bytes(text, &[(4, 6)]).is_empty());
        assert!(utf16_ranges_to_bytes(text, &[]).is_empty());
    }

    #[test]
    fn the_cheap_check_lets_through_whatever_the_finder_reads() {
        assert!(str_has_enough_digits_or_special("1234567", 7));
        assert!(!str_has_enough_digits_or_special("123456", 7));
        assert!(str_has_enough_digits_or_special("a%20b", 7));
        assert!(str_has_enough_digits_or_special("٤", 7));
        assert!(!str_has_enough_digits_or_special("abc", 1));
        for text in [
            "call 0201234567",
            "a%2B44",
            "tel ０２０１２３４５６７８",
            "x",
        ] {
            let units = JsString::from(text);
            assert_eq!(
                str_has_enough_digits_or_special(text, 8),
                has_enough_digits_or_special(units.as_js(), 8),
                "{text}"
            );
        }
    }

    #[test]
    fn a_key_names_the_type_its_words_name() {
        assert!(does_key_name("user.phone", PHONE_NUMBER));
        assert!(does_key_name("customer.mobile", PHONE_NUMBER));
        assert!(!does_key_name("user.phones", PHONE_NUMBER));
        assert!(does_key_name("customer.ssn", US_SSN));
        assert!(!does_key_name("order.id", US_SSN));
        assert!(does_key_name("payment.card_number", CREDIT_CARD_NUMBER));
        assert!(does_key_name("address.zip", POSTAL_CODE));
        assert!(does_key_name("location.lat", GEOLOCATION));
        assert!(!does_key_name("user.phone", EMAIL_ADDRESS));
        assert!(!does_key_name("", PHONE_NUMBER));
    }

    #[test]
    fn a_number_beside_the_word_that_names_it_is_found_and_one_alone_is_not() {
        assert_eq!(
            hidden(BuiltInFinder::PhoneNumber, "tel 02012345678 ok", false),
            ["02012345678"]
        );
        assert!(hidden(BuiltInFinder::PhoneNumber, "order 02012345678 ok", false).is_empty());
        assert_eq!(
            hidden(BuiltInFinder::PhoneNumber, "02012345678", true),
            ["02012345678"]
        );
        assert_eq!(
            hidden(BuiltInFinder::Ssn, "SSN 536221234 ok", false),
            ["536221234"]
        );
        assert!(hidden(BuiltInFinder::Ssn, "ref 536221234 ok", false).is_empty());
    }

    /// Read run by run, an ASCII text's IPv4 addresses are what the detectors find in the whole.
    #[test]
    fn an_ascii_texts_ipv4_addresses_are_found_run_by_run() {
        assert_eq!(
            ipv4_runs("a 1.2.3.4 b 10.0.0.1. c 1.2.3 d 198.51.100.42"),
            [(2, 9), (12, 21), (32, 45)]
        );
        for text in [
            "client 8.8.8.8 sent, peer 10.0.0.1 and 203.0.113.7.",
            "release 1.2.3.4.5 and v1.22.333.4444, at 198.51.100.23",
            "x8.8.8.8y 1.1.1.1.1 255.255.255.255 0.0.0.0 93.184.216.34",
        ] {
            let units = JsString::from(text);
            assert_eq!(
                BuiltInFinder::IpAddress.find(text, false),
                find_ip_address_ranges(units.as_js()),
                "{text}"
            );
        }
    }

    #[test]
    fn a_finder_reads_nothing_in_a_text_too_short_to_hold_its_type() {
        assert!(BuiltInFinder::CreditCard.find("4111", false).is_empty());
        assert!(BuiltInFinder::Email.find("no address", false).is_empty());
        assert!(BuiltInFinder::PostalCode.find("no digits", true).is_empty());
        assert!(BuiltInFinder::Coordinates.find("", true).is_empty());
    }
}
