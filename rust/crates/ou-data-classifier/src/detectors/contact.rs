//! Contact and identity: who someone is and how to reach them (Node's `ContactDetectors.ts`).
//!
//! These are the most common personal data in any store and in any log, so each detector errs
//! toward proof: an email's domain must end in a real top-level label (not ".png"), an IP address
//! must be public, a date counts as a birth date only next to words that say so.

use crate::data_confidence::DataConfidence;
use crate::detector::{
    alphanumeric_upper, digits_only, is_placeholder_digits, DetectorDefinition, QuickCheck,
    TestValues, Validate,
};
use crate::detectors::this_year;
use crate::js::{JsStr, JsString};
use crate::percent_decoded_text::PercentDecodedText;
use crate::recognized_entity::is_test_street_address;
use crate::regexp::Regex;
use crate::text_readings::ReadingNeeds;
use crate::validators::{digit_at, is_ascii_digit, is_real_date, number_of};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

// EMAIL ADDRESSES.

/// Reserved for documentation and testing (RFC 2606, RFC 6761), and an address on this machine.
const RESERVED_EMAIL_DOMAINS: &[&str] = &[
    "example.com",
    "example.org",
    "example.net",
    "example.edu",
    "localhost",
];

const RESERVED_EMAIL_SUFFIXES: &[&str] = &[
    ".example",
    ".test",
    ".invalid",
    ".localhost",
    ".example.com",
    ".example.org",
    ".example.net",
];

/// Labels after the last dot that are file extensions, not top-level domains: "logo@2x.png" is an
/// image asset, "icon@3x.webp" too.
const FILE_EXTENSION_LABELS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico", "css", "js", "mjs", "ts", "tsx",
    "jsx", "map", "json", "html", "htm", "txt", "woff", "woff2", "ttf", "otf", "eot", "scss",
    "less", "md", "yml", "yaml", "lock",
];

/// Whether an address's name and domain are ones: no dot at the name's ends and none doubled, and
/// each label of the domain at most 63 characters with no hyphen at its ends.
pub fn is_valid_email(email: JsStr<'_>) -> bool {
    let Some(at) = email.last_index_of("@").filter(|at| *at >= 1) else {
        return false;
    };
    let local = email.slice_to(at);
    let domain = email.slice_from(at + 1);
    if local.starts_with(".")
        || local.ends_with(".")
        || local.includes("..")
        || domain.includes("..")
    {
        return false;
    }
    let labels = domain.split(".");
    let are_labels = labels.iter().all(|label| {
        !label.is_empty() && label.len() <= 63 && !label.starts_with("-") && !label.ends_with("-")
    });
    are_labels
        && labels.last().is_some_and(|last| {
            let last = last.to_lower_case();
            !FILE_EXTENSION_LABELS
                .iter()
                .any(|extension| last == *extension)
        })
}

/// Whether an address is of a domain reserved for examples and tests.
pub fn is_test_email(email: JsStr<'_>) -> bool {
    let start = email.last_index_of("@").map_or(0, |at| at + 1);
    let domain = email.slice_from(start).to_lower_case();
    let domain = domain.as_js();
    RESERVED_EMAIL_DOMAINS
        .iter()
        .any(|reserved| domain == *reserved)
        || RESERVED_EMAIL_SUFFIXES
            .iter()
            .any(|suffix| domain.ends_with(suffix))
}

/// An address in one spelling: its percent-escapes read (`jos%C3%A9` is josé, #11032), lower case,
/// and its accents composed - so an encoded address and the same address written plainly are one
/// value, to a fingerprint, an allowed value and a test value alike.
fn normalize_email(value: JsStr<'_>) -> JsString {
    let decoded = PercentDecodedText::readable_of(value);
    if decoded.as_js().is_ascii() {
        return decoded.as_js().to_lower_case();
    }
    let composed: String = decoded.to_string().nfc().collect();
    JsString::from(composed).as_js().to_lower_case()
}

const EMAIL: DetectorDefinition = DetectorDefinition {
    quick_check: Some(QuickCheck::any_of(&["@"])),
    normalize: Some(normalize_email),
    validate: Some(Validate::Value(is_valid_email)),
    keywords: &["email", "e-mail", "mail", "contact", "to:", "from:", "cc:"],
    confidence_without_context: DataConfidence::High,
    specificity: 2,
    is_test_value: Some(TestValues::Check(is_test_email)),
    // Its "+" is its own (jane+news@example.com): a text a form wrote is read with its escapes
    // alone too, so an address escaped but for its "+" is found whole.
    needs: ReadingNeeds {
        plus_as_its_own: true,
        ..ReadingNeeds::EVERY
    },
    ..DetectorDefinition::of(
        "email-address",
        r"(?<![A-Za-z0-9._%+-])[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,253}\.[A-Za-z]{2,24}(?![A-Za-z0-9-])",
    )
};

/// An email address in any script, as RFC 6531 allows one (#10960), read as the OneUptime Android
/// agent's redactor reads one, so the two agree on what an address is:
///
/// - its name is Latin, in ASCII or not (josé, müller), or in the letters of other scripts (张伟,
///   почта), each with digits, marks and "._%+-", but not both: where the two meet is where an
///   address begins;
/// - neither starts with a digit right after a digit and a space: that is the next group of a
///   number, and a card written in groups keeps its last one;
/// - its domain holds the letters, marks and digits of any script, or punycode, and its top-level
///   domain is ASCII letters, punycode - which always holds a letter - or another script's
///   letters (рф, 中国);
/// - it ends right before no ASCII letter, digit, "_" or "-", so a letter of another script after
///   an ASCII top-level domain is no part of it.
const UNICODE_EMAIL: DetectorDefinition = DetectorDefinition {
    pattern: r"(?<!\p{Nd} (?=\p{Nd}))(?:(?<![\p{sc=Latin}\p{M}\p{Nd}._%+-])[\p{sc=Latin}\p{M}\p{Nd}._%+-]{1,64}|(?<![\p{M}\p{Nd}._%+-]|[^\P{L}\p{sc=Latin}])(?=[\p{M}\p{Nd}._%+-]{0,63}[^\P{L}\p{sc=Latin}])(?:[^\P{L}\p{sc=Latin}]|[\p{M}\p{Nd}._%+-]){1,64})@[\p{L}\p{M}\p{Nd}.-]{1,253}\.(?:[A-Za-z]{2,24}|[Xx][Nn]--(?=[A-Za-z0-9-]{0,58}[A-Za-z])[A-Za-z0-9-]{1,59}|[\p{L}\p{M}]{2,24})(?![A-Za-z0-9_-])",
    flags: "gu",
    prefilter: Some(UNICODE_EMAIL_PREFILTER),
    // The pattern takes no space, so what it finds in a text as a query string reads it is one of
    // the text's own runs of characters, which the same expression takes.
    plus_as_space_prefilter: Some(UNICODE_EMAIL_PREFILTER),
    ..EMAIL
};

/// A character beyond ASCII, then up to an address's name of anything but "@" and a space, then
/// "@"; or "@", then up to a domain and its top-level domain of the same, then a character beyond
/// ASCII: what a database search narrows by, since it cannot run Unicode classes as JavaScript
/// reads them. An ASCII address is narrowed by [`EMAIL`]'s expression.
const UNICODE_EMAIL_PREFILTER: &str = r"[^\x{0}-\x{7F}][^\x{40}\x{9}-\x{D}\x{20}]{0,64}\x{40}|\x{40}[^\x{40}\x{9}-\x{D}\x{20}]{0,280}[^\x{0}-\x{7F}]";

// PHONE NUMBERS.

/// ITU-T E.164 country calling codes that are in use. A "+" number whose first one to three digits
/// are none of these is no phone number.
const COUNTRY_CALLING_CODES: &[&str] = &[
    "1", "7", "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45",
    "46", "47", "48", "49", "51", "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63",
    "64", "65", "66", "81", "82", "84", "86", "90", "91", "92", "93", "94", "95", "98", "211",
    "212", "213", "216", "218", "220", "221", "222", "223", "224", "225", "226", "227", "228",
    "229", "230", "231", "232", "233", "234", "235", "236", "237", "238", "239", "240", "241",
    "242", "243", "244", "245", "246", "248", "249", "250", "251", "252", "253", "254", "255",
    "256", "257", "258", "260", "261", "262", "263", "264", "265", "266", "267", "268", "269",
    "290", "291", "297", "298", "299", "350", "351", "352", "353", "354", "355", "356", "357",
    "358", "359", "370", "371", "372", "373", "374", "375", "376", "377", "378", "380", "381",
    "382", "383", "385", "386", "387", "389", "420", "421", "423", "500", "501", "502", "503",
    "504", "505", "506", "507", "508", "509", "590", "591", "592", "593", "594", "595", "596",
    "597", "598", "599", "670", "672", "673", "674", "675", "676", "677", "678", "679", "680",
    "681", "682", "683", "685", "686", "687", "688", "689", "690", "691", "692", "850", "852",
    "853", "855", "856", "880", "886", "960", "961", "962", "963", "964", "965", "966", "967",
    "968", "970", "971", "972", "973", "974", "975", "976", "977", "992", "993", "994", "995",
    "996", "998",
];

/// Whether a number starts with a country's calling code.
pub fn has_country_calling_code(digits: JsStr<'_>) -> bool {
    COUNTRY_CALLING_CODES
        .iter()
        .any(|code| digits.starts_with(code))
}

/// A North American number without its leading 1.
fn national_digits(digits: JsStr<'_>) -> JsStr<'_> {
    if digits.len() == 11 && digits.starts_with("1") {
        digits.slice_from(1)
    } else {
        digits
    }
}

/// Numbers set aside for fiction and examples: North America's 555-0100 to 555-0199, and Ofcom's
/// drama ranges (07700 900000 to 900999, 020 7946 0000 to 0999).
pub fn is_test_phone_number(digits: JsStr<'_>) -> bool {
    let national = national_digits(digits);
    if national.len() == 10 && national.slice(3, 7) == "5550" {
        return (100..=199).contains(&number_of(national.slice(6, 10)));
    }
    // As a UK number is dialled at home, with its trunk prefix.
    let uk = if digits.starts_with("44") {
        digits.slice_from(2)
    } else if digits.starts_with("0") {
        digits.slice_from(1)
    } else {
        return false;
    };
    uk.starts_with("7700900") || uk.starts_with("2079460")
}

/// Every word that says a value may be a phone number: what raises the confidence of one of its
/// own shape beside it.
const PHONE_KEYWORDS: &[&str] = &[
    "phone",
    "telephone",
    "tel",
    "mobile",
    "cellphone",
    "sms",
    "whatsapp",
    "fax",
    "call",
    "cell",
    "contact",
];

/// The words a national number with no other shape needs beside it (#11496): one that names a phone
/// number by itself, or a phrase that does - "call me on 2012345678", "contact number:
/// 612345678".
const NATIONAL_PHONE_KEYWORDS: &[&str] = &[
    "phone",
    "telephone",
    "tel",
    "mobile",
    "cellphone",
    "sms",
    "whatsapp",
    "fax",
    "call me on",
    "call me at",
    "call us on",
    "call us at",
    "call back on",
    "call back at",
    "callback number",
    "call-back number",
    "contact number",
    "contact no",
    "contact #",
    "cell number",
    "cell no",
    "cell #",
];

/// Words that say a phone number only some of the time (#11496): "call started at 1732752000" is a
/// Unix time, "cell 104857600" a size in bytes, "contact 123456789" an id. Beside one of them a
/// number is one only when it is written as a national one is dialled, its trunk prefix first.
const PHONE_SOMETIMES_WORDS: &[&str] = &["call", "cell", "contact"];

/// Whether a "+" number starts with its calling code in parentheses, "(+44) 20 7946 0958": its ")"
/// closes the "(" before the "+" (`/^\+[1-9][0-9]{0,2}\)/`).
fn has_calling_code_in_parentheses(raw: JsStr<'_>) -> bool {
    let is_digit = |index: usize| raw.at(index).is_some_and(is_ascii_digit);
    raw.at(0) == Some(0x2b)
        && is_digit(1)
        && raw.at(1) != Some(0x30)
        && (2..=4)
            .find(|index| !is_digit(*index))
            .is_some_and(|index| raw.at(index) == Some(0x29))
}

/// Whether parentheses close what they open, and at most two separators stand together.
fn has_sane_separators(raw: JsStr<'_>) -> bool {
    let mut open = i32::from(has_calling_code_in_parentheses(raw));
    let mut separators = 0;
    for unit in raw.units() {
        match unit {
            0x28 => open += 1,
            0x29 => open -= 1,
            _ => {}
        }
        if open < 0 {
            return false;
        }
        separators = match unit {
            0x20 | 0xa0 | 0x2d | 0x2e => separators + 1,
            _ => 0,
        };
        if separators > 2 {
            return false;
        }
    }
    open == 0
}

/// A run of digits of a "+" number, and whether it is in parentheses.
struct PhoneGroup {
    digits: usize,
    in_parentheses: bool,
    /// The value of its digits, 1000 for more than three.
    value: i64,
}

fn phone_groups_of(raw: JsStr<'_>) -> Vec<PhoneGroup> {
    let mut groups: Vec<PhoneGroup> = Vec::new();
    let mut in_parentheses = has_calling_code_in_parentheses(raw);
    let mut is_inside_a_group = false;
    for (index, unit) in raw.units().iter().enumerate() {
        if is_ascii_digit(*unit) {
            if !is_inside_a_group {
                groups.push(PhoneGroup {
                    digits: 0,
                    in_parentheses,
                    value: 0,
                });
            }
            is_inside_a_group = true;
            if let Some(group) = groups.last_mut() {
                group.digits += 1;
                group.value = if group.digits <= 3 {
                    group.value * 10 + digit_at(raw, index)
                } else {
                    1000
                };
            }
            continue;
        }
        is_inside_a_group = false;
        match unit {
            0x28 => in_parentheses = true,
            0x29 => in_parentheses = false,
            _ => {}
        }
    }
    groups
}

/// A date in its ISO order, 2026-11-24: what a time zone's offset is written beside.
static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::built_in(
        "(?<![0-9])(?:19|20)[0-9]{2}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12][0-9]|3[01])(?![0-9])",
        "",
    )
});

/// Whether a "+" number is written as a phone number is (#11025).
///
/// A Phone Number scrub rule hides what this detector finds wherever the rule runs, with no word
/// around the value to weigh, so what it finds is held to the shapes people write a phone number
/// in:
///
/// - its groups are set apart by spaces, hyphens and parentheses, or by dots - two or more, beside
///   no hyphen: one dot is a decimal or a coordinate (+51.507217), and dots beside a hyphen are a
///   coordinate pair. Four groups of at most three digits up to 255, by dots alone, are an IPv4
///   address;
/// - a group of one digit comes right after the calling code (+33 1 23 45 67 89) or in parentheses
///   (+44 (0)20 7946 0958), and nowhere else: +1 2 3 4 5 6 7 8 is a count;
/// - no date is in it: +1 2026-11-24 is a time zone's offset and a date.
fn is_written_as_phone_number(raw: JsStr<'_>) -> bool {
    let dots = raw.units().iter().filter(|unit| **unit == 0x2e).count();
    if dots == 1 || (dots > 1 && raw.includes("-")) {
        return false;
    }
    let groups = phone_groups_of(raw);
    let is_digits_and_dots = raw.len() > 1
        && raw.starts_with("+")
        && raw
            .slice_from(1)
            .units()
            .iter()
            .all(|unit| is_ascii_digit(*unit) || *unit == 0x2e);
    if is_digits_and_dots
        && groups.len() == 4
        && groups
            .iter()
            .all(|group| group.digits <= 3 && group.value <= 255)
    {
        return false;
    }
    let has_lone_digit = groups
        .iter()
        .skip(2)
        .any(|group| group.digits == 1 && !group.in_parentheses);
    !has_lone_digit && !ISO_DATE.is_match(raw)
}

fn is_international_phone_number(digits: JsStr<'_>, raw: JsStr<'_>) -> bool {
    (8..=15).contains(&digits.len())
        && has_country_calling_code(digits)
        && !is_placeholder_digits(digits.slice_from(1))
        && has_sane_separators(raw)
        && is_written_as_phone_number(raw)
}

/// Whether a number is a North American one: the area code and the exchange start 2 to 9 and are
/// not N11 service codes (211, 311 ... 911).
fn is_valid_nanp(digits: JsStr<'_>) -> bool {
    let national = national_digits(digits);
    national.len() == 10
        && national.slice(1, 3) != "11"
        && national.slice(4, 6) != "11"
        && digit_at(national, 0) >= 2
        && digit_at(national, 3) >= 2
        && !is_placeholder_digits(digits)
}

fn is_uk_mobile(digits: JsStr<'_>) -> bool {
    digits.len() == 11 && !is_placeholder_digits(digits.slice_from(2))
}

fn is_not_placeholder(digits: JsStr<'_>) -> bool {
    !is_placeholder_digits(digits)
}

/// The runs of digits a number is written in.
fn digit_groups_of(raw: JsStr<'_>) -> Vec<JsStr<'_>> {
    raw.units()
        .split(|unit| !is_ascii_digit(*unit))
        .filter(|group| !group.is_empty())
        .map(JsStr::from)
        .collect()
}

fn is_year(group: JsStr<'_>) -> bool {
    group.len() == 4 && (group.starts_with("19") || group.starts_with("20"))
}

fn is_month(group: JsStr<'_>) -> bool {
    group.len() <= 2 && (1..=12).contains(&number_of(group))
}

fn is_day(group: JsStr<'_>) -> bool {
    group.len() <= 2 && (1..=31).contains(&number_of(group))
}

/// The digits of the area code in parentheses a number written in groups starts with.
fn area_code_in_parentheses(raw: JsStr<'_>) -> Option<JsStr<'_>> {
    if !raw.starts_with("(") {
        return None;
    }
    let close = raw.index_of(")", 0)?;
    let area = raw.slice(1, close);
    (!area.is_empty() && area.units().iter().all(|unit| is_ascii_digit(*unit))).then_some(area)
}

/// Whether a number written in groups is written as a national phone number is (#11493): 9 to 12
/// digits in all, and none of what only looks like one - a date, read year first or day first,
/// with a time or a count after it, an IPv4 address, a range of two numbers of one length
/// (10000-20000), a run of small counts no trunk prefix starts (10 20 30 40 50), a US Social
/// Security number's groups, a North American area code in parentheses, which the North American
/// detector reads - nor a placeholder.
pub fn is_written_as_national_phone_number(digits: JsStr<'_>, raw: JsStr<'_>) -> bool {
    if digits.len() < 9 || digits.len() > 12 || is_placeholder_digits(digits) {
        return false;
    }
    let groups = digit_groups_of(raw);
    let [first, second, rest @ ..] = groups.as_slice() else {
        return false;
    };
    let (first, second) = (*first, *second);
    if let Some(&third) = rest.first() {
        // A date: 2024-11-28 or 2024.11.28, and 28-11-2024 or 28.11.2024.
        if (is_year(first) && is_month(second) && is_day(third))
            || (is_day(first) && is_month(second) && is_year(third))
            || (is_month(first) && is_day(second) && is_year(third))
        {
            return false;
        }
        // A US Social Security number as it is written, three digits, two and four: an SSN's own
        // groups, which no country writes its numbers in. Read as a national number, an SSN a
        // phone word happened to be near was hidden as one before the SSN rule could mask it.
        if rest.len() == 1 && first.len() == 3 && second.len() == 2 && third.len() == 4 {
            return false;
        }
    }
    // A North American area code in parentheses, three digits with no trunk prefix: the North
    // American detector reads a number written so, and one written otherwise - (718) 487-63058 -
    // is no number. A country that writes its area code in parentheses without a trunk prefix
    // writes two digits, as Brazil's (11) 91234-5678.
    if area_code_in_parentheses(raw).is_some_and(|area| area.len() == 3 && !area.starts_with("0")) {
        return false;
    }
    // An IPv4 address: four groups of at most three digits, none over 255.
    if raw.includes(".")
        && groups.len() == 4
        && groups
            .iter()
            .all(|group| group.len() <= 3 && number_of(*group) <= 255)
    {
        return false;
    }
    // A range: two numbers of one length, no trunk prefix, joined by a hyphen.
    if rest.is_empty()
        && raw.includes("-")
        && first.len() == second.len()
        && !first.starts_with("0")
        && !second.starts_with("0")
    {
        return false;
    }
    // Counts of two digits each, which no national number's trunk prefix starts.
    first.starts_with("0") || groups.iter().any(|group| group.len() > 2)
}

fn is_trunk_national_phone_number(digits: JsStr<'_>, raw: JsStr<'_>) -> bool {
    digits.starts_with("0")
        && if digit_groups_of(raw).len() == 1 {
            !is_placeholder_digits(digits)
        } else {
            is_written_as_national_phone_number(digits, raw)
        }
}

const PHONE_NUMBER: DetectorDefinition = DetectorDefinition {
    quick_check: Some(QuickCheck::Digit),
    normalize: Some(digits_only),
    keywords: PHONE_KEYWORDS,
    confidence_without_context: DataConfidence::Medium,
    is_test_value: Some(TestValues::Check(is_test_phone_number)),
    ..DetectorDefinition::of("phone-number", "")
};

/// A national number, one only beside a word that names it.
const NATIONAL_PHONE_NUMBER: DetectorDefinition = DetectorDefinition {
    keywords: NATIONAL_PHONE_KEYWORDS,
    requires_context: true,
    context_before: 32,
    context_after: 8,
    ..PHONE_NUMBER
};

// POSTAL CODES.

fn is_us_zip(digits: JsStr<'_>) -> bool {
    digits.slice_to(5) != "00000"
}

// DATES OF BIRTH.

const BIRTH_KEYWORDS: &[&str] = &[
    "dob",
    "d.o.b",
    "date of birth",
    "birth",
    "born",
    "birthday",
    "geboren",
    "geburtsdatum",
    "naissance",
    "nacimiento",
    "nascimento",
    "nascita",
    "fodselsdato",
];

const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Whether a written date is a real one in a plausible birth year: from 1900 to this year. Reads
/// ISO (1985-03-12), day-first (12/03/1985, 12.03.1985), month-first (03/12/1985) and month names
/// (12 March 1985, March 12, 1985); an ambiguous numeric date counts when either reading is real.
pub fn is_plausible_birth_date(raw: JsStr<'_>) -> bool {
    let lower = raw.to_lower_case();
    // Runs of at most four digits, as /[0-9]{1,4}/g reads them.
    let numbers: Vec<i64> = digit_groups_of(raw)
        .into_iter()
        .flat_map(|group| group.units().chunks(4))
        .map(|run| number_of(JsStr::from(run)))
        .collect();
    let is_plausible_year = |year: i64| year >= 1900 && year <= this_year();
    let month = (1..)
        .zip(MONTH_NAMES)
        .find(|(_, name)| lower.as_js().includes(name))
        .map(|(month, _)| month);
    match (month, numbers.as_slice()) {
        (Some(month), &[first, second]) => {
            let (day, year) = if first > 31 {
                (second, first)
            } else {
                (first, second)
            };
            is_plausible_year(year) && is_real_date(year, month, day)
        }
        (_, &[first, second, third]) if first >= 1000 => {
            is_plausible_year(first) && is_real_date(first, second, third)
        }
        (_, &[first, second, third]) => {
            is_plausible_year(third)
                && (is_real_date(third, second, first) || is_real_date(third, first, second))
        }
        _ => false,
    }
}

/// A date of birth, one only beside a word that says so.
const BIRTH_DATE: DetectorDefinition = DetectorDefinition {
    quick_check: Some(QuickCheck::Digit),
    validate: Some(Validate::Value(is_plausible_birth_date)),
    keywords: BIRTH_KEYWORDS,
    requires_context: true,
    context_before: 40,
    context_after: 8,
    confidence_without_context: DataConfidence::Medium,
    ..DetectorDefinition::of("date-of-birth", "")
};

// IP ADDRESSES.

fn ipv4_of(address: JsStr<'_>) -> Option<Ipv4Addr> {
    address.to_string().parse().ok()
}

fn ipv6_of(address: JsStr<'_>) -> Option<Ipv6Addr> {
    address.to_string().parse().ok()
}

/// IPv4 addresses that point at no one: private, loopback, link-local, carrier-grade NAT,
/// multicast and reserved. GDPR counts an address as personal data because it can be tied to a
/// subscriber; these cannot.
fn is_public(address: Ipv4Addr) -> bool {
    !matches!(
        address.octets(),
        [0 | 10 | 127 | 224.., ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 168 | 0, ..]
            | [198, 18 | 19, ..]
    )
}

/// The ranges RFC 5737 sets aside for documentation.
fn is_documentation(address: Ipv4Addr) -> bool {
    matches!(
        address.octets(),
        [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _]
    )
}

fn is_ipv4_address_data(address: JsStr<'_>) -> bool {
    ipv4_of(address).is_some_and(|address| is_public(address) || is_documentation(address))
}

/// A documentation address: what a test writes to show a rule working.
pub fn is_documentation_ipv4(address: JsStr<'_>) -> bool {
    ipv4_of(address).is_some_and(is_documentation)
}

/// An IPv4 address written as IPv6, `::ffff:8.8.8.8`: judged as the IPv4 address it is.
fn mapped_ipv4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    address.to_ipv4_mapped()
}

/// Whether an IPv6 address names one host on the internet: none of the unspecified and loopback
/// addresses, link-local, unique-local, multicast or anything else under ::/16.
fn is_public_ipv6(address: Ipv6Addr) -> bool {
    let first = address.segments()[0];
    !(first == 0
        || first & 0xffc0 == 0xfe80
        || first & 0xfe00 == 0xfc00
        || first & 0xff00 == 0xff00)
}

/// 2001:db8::/32, however its groups are written.
fn is_documentation_ipv6(address: Ipv6Addr) -> bool {
    let [first, second, ..] = address.segments();
    first == 0x2001 && second == 0x0db8
}

/// An address with one group each side of "::" (2001::1, 2a00::1), as a server or a hand-assigned
/// address is often written (#10466), or with an IPv4 address after the "::". Every address the
/// internet routes is global unicast, 2000::/3, so written this way its first group is four
/// characters from 2000 to 3fff. Nothing else of three parts is: a clock (12:30:45) has no "::",
/// and a scope of a program (Abc::Def, dead::beef) is named by an identifier, which never starts
/// with a digit.
static ONE_GROUP_EACH_SIDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::built_in(
        r"^[23][0-9A-Fa-f]{3}::(?:[0-9A-Fa-f]{1,4}|[0-9]{1,3}(?:\.[0-9]{1,3}){3})$",
        "",
    )
});

/// Whether an IPv6 candidate is what the IP address type means: a public address, or one of the
/// documentation prefix (counted as a test value). An address has four parts or more, or one
/// global group each side of "::".
pub fn is_ipv6_address_data(address: JsStr<'_>) -> bool {
    if address.split(":").len() < 4 && !ONE_GROUP_EACH_SIDE.is_match(address) {
        return false;
    }
    ipv6_of(address).is_some_and(|address| match mapped_ipv4(address) {
        Some(ipv4) => is_public(ipv4) || is_documentation(ipv4),
        None => is_public_ipv6(address) || is_documentation_ipv6(address),
    })
}

/// A documentation address in IPv6: 2001:db8::/32, or ::ffff: and an RFC 5737 one.
pub fn is_documentation_ipv6_value(address: JsStr<'_>) -> bool {
    ipv6_of(address).is_some_and(|address| {
        mapped_ipv4(address).map_or_else(|| is_documentation_ipv6(address), is_documentation)
    })
}

/// An IP address, read however it is written. A candidate glued to an escape's digits as written
/// is taken as it always was: `99%2001::1` may be a percent sign glued to an address, and an IPv6
/// zone is written beside one.
const IP_ADDRESS: DetectorDefinition = DetectorDefinition {
    confidence_without_context: DataConfidence::Medium,
    specificity: 2,
    needs: ReadingNeeds {
        takes_what_is_glued_to_an_escape: true,
        ..ReadingNeeds::EVERY
    },
    ..DetectorDefinition::of("ip-address", "")
};

// DEVICES, PLACES AND VEHICLES.

fn normalize_mac(value: JsStr<'_>) -> JsString {
    let lower = value.to_lower_case();
    JsString::from(
        lower
            .units()
            .iter()
            .map(|unit| if *unit == 0x2d { 0x3a } else { *unit })
            .collect::<Vec<u16>>(),
    )
}

/// One separator throughout, and not all zeros or the broadcast address.
fn is_mac_address(normalized: JsStr<'_>, raw: JsStr<'_>) -> bool {
    raw.includes(":") != raw.includes("-")
        && normalized != "00:00:00:00:00:00"
        && normalized != "ff:ff:ff:ff:ff:ff"
}

fn in_lower_case(value: JsStr<'_>) -> JsString {
    value.to_lower_case()
}

/// A coordinate as a number; NaN, which is in no range, for what is none.
fn coordinate(text: JsStr<'_>) -> f64 {
    text.trim().to_string().parse().unwrap_or(f64::NAN)
}

/// A pair in the ranges of latitude and longitude, and not where they cross: nowhere anyone is.
fn is_coordinate_pair(normalized: JsStr<'_>) -> bool {
    let [latitude, longitude, ..] = normalized.split(",")[..] else {
        return false;
    };
    let (latitude, longitude) = (coordinate(latitude), coordinate(longitude));
    latitude.abs() <= 90.0 && longitude.abs() <= 180.0 && !(latitude == 0.0 && longitude == 0.0)
}

fn is_single_coordinate(normalized: JsStr<'_>) -> bool {
    coordinate(normalized).abs() <= 180.0
}

/// What a letter of a VIN counts as in its check digit; I, O and Q never appear.
fn vin_value(unit: u16) -> Option<i64> {
    Some(match unit {
        0x30..=0x39 => i64::from(unit) - 0x30,
        // A-H are 1 to 8, J-N 1 to 5, P 7, R 9, S-Z 2 to 9.
        0x41..=0x48 => i64::from(unit) - 0x40,
        0x4a..=0x4e => i64::from(unit) - 0x49,
        0x50 => 7,
        0x52 => 9,
        0x53..=0x5a => i64::from(unit) - 0x51,
        _ => return None,
    })
}

const VIN_WEIGHTS: [i64; 17] = [8, 7, 6, 5, 4, 3, 2, 10, 0, 9, 8, 7, 6, 5, 4, 3, 2];

/// The North American VIN check digit (position 9): letters transliterate to numbers, positions
/// carry fixed weights, and the sum modulo 11 is the check digit (10 written as X).
pub fn is_valid_vin(vin: JsStr<'_>) -> bool {
    let holds =
        |range: std::ops::RangeInclusive<u16>| vin.units().iter().any(|unit| range.contains(unit));
    if vin.len() != 17 || !holds(0x30..=0x39) || !holds(0x41..=0x5a) {
        return false;
    }
    let sum = vin
        .units()
        .iter()
        .zip(VIN_WEIGHTS)
        .try_fold(0, |sum, (unit, weight)| {
            Some(sum + vin_value(*unit)? * weight)
        });
    sum.is_some_and(|sum| match sum % 11 {
        10 => vin.at(8) == Some(0x58),
        check => digit_at(vin, 8) == check,
    })
}

/// Every contact detector, in the order the scanner runs them.
pub(super) const CONTACT_DETECTORS: &[DetectorDefinition] = &[
    EMAIL,
    UNICODE_EMAIL,
    // "+44 20 7946 0958", "+1 (415) 555-2671": a calling code and 7 to 14 digits, set apart by
    // spaces - a no-break space too, as typeset text writes them (#11025) - hyphens, dots and
    // parentheses.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["+"])),
        pattern: r"(?<![A-Za-z0-9+])\+[1-9][0-9 \u00A0().-]{6,22}[0-9](?![0-9])",
        validate: Some(Validate::Written(is_international_phone_number)),
        specificity: 2,
        ..PHONE_NUMBER
    },
    // North America written the way people write it: "(415) 555-2671", "415-555-2671",
    // "415.555.2671".
    DetectorDefinition {
        pattern: r"(?<![A-Za-z0-9])(?:\([2-9][0-9]{2}\)[ ]?|[2-9][0-9]{2}[-.])[2-9][0-9]{2}[-.][0-9]{4}(?![0-9])",
        validate: Some(Validate::Value(is_valid_nanp)),
        specificity: 2,
        ..PHONE_NUMBER
    },
    // A UK mobile: 07 and nine more digits, often as 07xxx xxxxxx.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["07"])),
        pattern: "(?<![A-Za-z0-9+])07[0-9]{3}[ ]?[0-9]{3}[ ]?[0-9]{3}(?![0-9])",
        validate: Some(Validate::Value(is_uk_mobile)),
        confidence_without_context: DataConfidence::Low,
        ..PHONE_NUMBER
    },
    // Any national number of 9 to 12 digits, only next to phone words.
    DetectorDefinition {
        pattern: "(?<![A-Za-z0-9+])0?[1-9][0-9]{8,11}(?![0-9])",
        validate: Some(Validate::Value(is_not_placeholder)),
        field_value_pattern: Some((r"^\+?[0-9][0-9 ().-]{6,22}[0-9]$", "")),
        ..NATIONAL_PHONE_NUMBER
    },
    // A national number in the groups people write it in (#11493): Tokyo's 03-1234-5678, Paris's
    // 06 12 34 56 78, Sydney's (02) 1234 5678. Two to five groups set apart by one kind of
    // separator throughout, or an area code in parentheses first. It ends before no other group of
    // it, so a group is never cut from a longer run.
    DetectorDefinition {
        pattern: r"(?<![A-Za-z0-9+./:-])(?:\(0?[1-9][0-9]{0,3}\)[ ]?[0-9]{2,8}(?:[ -][0-9]{2,8}){0,3}|[0-9]{2,5}(?:[ ][0-9]{2,8}){1,4}|[0-9]{2,5}(?:-[0-9]{2,8}){1,4}|[0-9]{2,5}(?:\.[0-9]{2,8}){1,4})(?![0-9]|[ .:/-][0-9])",
        validate: Some(Validate::Written(is_written_as_national_phone_number)),
        ..NATIONAL_PHONE_NUMBER
    },
    // A national number with its trunk prefix, beside a word that says a phone number only some of
    // the time (#11496): "call 020 7946 0958", and nothing of the kind in "cell 104857600".
    DetectorDefinition {
        pattern: r"(?<![A-Za-z0-9+./:-])(?:0[1-9][0-9]{8,11}|\(0[1-9][0-9]{0,3}\)[ ]?[0-9]{2,8}(?:[ -][0-9]{2,8}){0,3}|0[0-9]{1,4}(?:[ ][0-9]{2,8}){1,4}|0[0-9]{1,4}(?:-[0-9]{2,8}){1,4}|0[0-9]{1,4}(?:\.[0-9]{2,8}){1,4})(?![0-9]|[ .:/-][0-9])",
        validate: Some(Validate::Written(is_trunk_national_phone_number)),
        keywords: PHONE_SOMETIMES_WORDS,
        ..NATIONAL_PHONE_NUMBER
    },
    // A street address in the English-speaking style: a house number, a street name and a street
    // type. The street type is what keeps "12 apples" out.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        keywords: &[
            "address",
            "street",
            "ship to",
            "bill to",
            "deliver",
            "residence",
            "lives at",
        ],
        confidence_without_context: DataConfidence::Medium,
        is_test_value: Some(TestValues::Check(is_test_street_address)),
        field_value_pattern: Some(("^[0-9]{1,6}[A-Za-z]?[ ,].{3,120}$", "")),
        ..DetectorDefinition::of(
            "postal-address",
            r"(?<![A-Za-z0-9])[0-9]{1,6}[A-Za-z]?[ ](?:[A-Z][A-Za-z.'-]{1,24}[ ]){1,4}(?:Street|St|Avenue|Ave|Road|Rd|Boulevard|Blvd|Lane|Ln|Drive|Dr|Court|Ct|Way|Place|Pl|Terrace|Parkway|Pkwy|Highway|Hwy|Circle|Cir|Square|Sq|Trail|Close|Crescent|Grove|Gardens|Row|Mews)\.?(?![A-Za-z])",
        )
    },
    // "SW1A 1AA", "EC1A 1BB": a UK postcode with its space.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        keywords: &["postcode", "post code", "address", "zip"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of(
            "postal-code",
            "(?<![A-Za-z0-9])[A-Z]{1,2}[0-9][A-Z0-9]?[ ][0-9][A-BD-HJLNP-UW-Z]{2}(?![A-Za-z0-9])",
        )
    },
    // "K1A 0B1": a Canadian postal code; D, F, I, O, Q and U never appear.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        keywords: &["postal code", "postal", "address", "zip"],
        specificity: 2,
        ..DetectorDefinition::of(
            "postal-code",
            "(?<![A-Za-z0-9])[ABCEGHJ-NPRSTVXY][0-9][ABCEGHJ-NPRSTV-Z][ ]?[0-9][ABCEGHJ-NPRSTV-Z][0-9](?![A-Za-z0-9])",
        )
    },
    // A US ZIP or ZIP+4, only next to words that say so.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_us_zip)),
        keywords: &["zip", "zip code", "zipcode", "postal"],
        requires_context: true,
        context_before: 24,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[0-9]{5}(?:-[0-9]{4})?$", "")),
        ..DetectorDefinition::of(
            "postal-code",
            "(?<![0-9-])[0-9]{5}(?:-[0-9]{4})?(?![0-9-])",
        )
    },
    DetectorDefinition {
        pattern: "(?<![0-9])(?:(?:19|20)[0-9]{2}[-/.](?:0?[1-9]|1[0-2])[-/.](?:0?[1-9]|[12][0-9]|3[01])|(?:0?[1-9]|[12][0-9]|3[01])[-/.](?:0?[1-9]|[12][0-9]|3[01])[-/.](?:19|20)[0-9]{2})(?![0-9])",
        field_value_pattern: Some((
            "^(?:(?:19|20)[0-9]{2}[-/.][0-9]{1,2}[-/.][0-9]{1,2}(?:[T ][0-9:.Z+-]{0,30})?|[0-9]{1,2}[-/.][0-9]{1,2}[-/.](?:19|20)[0-9]{2})$",
            "",
        )),
        ..BIRTH_DATE
    },
    DetectorDefinition {
        pattern: r"(?<![A-Za-z0-9])(?:[0-9]{1,2}[ ](?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]{0,6}\.?[ ,]{1,2}(?:19|20)[0-9]{2}|(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]{0,6}\.?[ ][0-9]{1,2},?[ ](?:19|20)[0-9]{2})(?![A-Za-z0-9])",
        flags: "gi",
        ..BIRTH_DATE
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["."])),
        pattern: r"(?<![0-9.])(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}(?![0-9]|\.[0-9])",
        validate: Some(Validate::Value(is_ipv4_address_data)),
        keywords: &["ip", "address", "client", "remote", "forwarded", "src", "source"],
        negative_keywords: &["version", "v.", "build", "release", "oid"],
        is_test_value: Some(TestValues::Check(is_documentation_ipv4)),
        ..IP_ADDRESS
    },
    // An IPv6 address as telemetry writes it, never inside a longer run of hex digits and colons:
    // eight groups written out, groups with a "::", or one whose last 32 bits are an IPv4 address -
    // found whole, so it is hidden whole. Requiring seven colons when there is no "::" keeps clocks
    // and offsets out (#11709). In brackets with a port, the brackets and the port are left out,
    // and a zone too.
    //
    // Where it may start (#10936): never inside a word nor inside a longer run of groups and
    // colons, but right after a key's colon, as logfmt and syslog lines write one: peer
    // ip:2a00:1450::200e. A colon ends a key when the word before it holds a letter no hex group
    // has (g to z) or a "_" within its last 63 characters.
    //
    // One group each side of "::" is read apart: only a global group first, and only standing on
    // its own, so v1::api and Release_2024::Beta hold no address (#10466).
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&[":"])),
        pattern: r"(?<![0-9A-Za-z_]|(?<![G-Zg-z_][0-9A-Za-z_.-]{0,62}):)(?:(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}(?![0-9A-Fa-f:])|(?![0-9A-Fa-f]{1,4}::[0-9A-Fa-f]{1,4}(?![0-9A-Fa-f:]))(?:[0-9A-Fa-f]{1,4}:){1,7}:(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,5})?(?![0-9A-Fa-f:])|::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6})?(?![0-9A-Fa-f:])|(?:(?:[0-9A-Fa-f]{1,4}:){6}|(?:[0-9A-Fa-f]{1,4}:){1,5}:(?:[0-9A-Fa-f]{1,4}:){0,4}|::(?:[0-9A-Fa-f]{1,4}:){0,5})(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|(?<![A-Za-z_.])[23][0-9A-Fa-f]{3}::[0-9A-Fa-f]{1,4}(?![A-Za-z_:]))(?![0-9]|\.[0-9])",
        validate: Some(Validate::Value(is_ipv6_address_data)),
        keywords: &["ip", "address", "client", "remote", "forwarded", "ipv6"],
        is_test_value: Some(TestValues::Check(is_documentation_ipv6_value)),
        ..IP_ADDRESS
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&[":", "-"])),
        normalize: Some(normalize_mac),
        validate: Some(Validate::Written(is_mac_address)),
        keywords: &["mac", "hwaddr", "ether", "device", "bssid"],
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        ..DetectorDefinition::of(
            "mac-address",
            "(?<![0-9A-Fa-f:-])[0-9A-Fa-f]{2}([:-])[0-9A-Fa-f]{2}(?:[:-][0-9A-Fa-f]{2}){4}(?![0-9A-Fa-f:-])",
        )
    },
    // A UUID, an advertising ID only beside a word that says so. The zeroed one is what a device
    // reports when the person turned tracking off.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["-"])),
        normalize: Some(in_lower_case),
        keywords: &[
            "idfa",
            "gaid",
            "aaid",
            "adid",
            "advertising",
            "ad_id",
            "advertisingid",
        ],
        requires_context: true,
        context_before: 32,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        is_test_value: Some(TestValues::Samples(&[
            "00000000-0000-0000-0000-000000000000",
        ])),
        field_value_pattern: Some((
            "^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$",
            "",
        )),
        ..DetectorDefinition::of(
            "advertising-id",
            "(?<![0-9A-Fa-f-])[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}(?![0-9A-Fa-f-])",
        )
    },
    // A latitude and longitude pair with at least four decimals - about 11 metres, enough to find a
    // building.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["."])),
        validate: Some(Validate::Value(is_coordinate_pair)),
        keywords: &[
            "lat",
            "lng",
            "lon",
            "latitude",
            "longitude",
            "location",
            "coordinates",
            "geo",
            "gps",
        ],
        confidence_without_context: DataConfidence::Medium,
        ..DetectorDefinition::of(
            "geolocation",
            r"(?<![0-9.-])-?[0-9]{1,2}\.[0-9]{4,10}[ ]?,[ ]?-?[0-9]{1,3}\.[0-9]{4,10}(?![0-9])",
        )
    },
    // One coordinate, only beside a word that names it ("lat": 37.77493) or in a field named for
    // it.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["."])),
        validate: Some(Validate::Value(is_single_coordinate)),
        keywords: &["lat", "lng", "lon", "latitude", "longitude"],
        requires_context: true,
        context_before: 16,
        context_after: 2,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some((r"^-?[0-9]{1,3}\.[0-9]{4,10}$", "")),
        ..DetectorDefinition::of(
            "geolocation",
            r"(?<![0-9.-])-?[0-9]{1,3}\.[0-9]{4,10}(?![0-9])",
        )
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_valid_vin)),
        keywords: &["vin", "vehicle", "chassis", "car", "registration"],
        specificity: 2,
        ..DetectorDefinition::of(
            "vehicle-identification-number",
            "(?<![A-Za-z0-9])[A-HJ-NPR-Z0-9]{17}(?![A-Za-z0-9])",
        )
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn js(text: &str) -> JsString {
        JsString::from(text)
    }

    #[test]
    fn a_number_set_aside_for_examples_is_a_test_value() {
        for number in ["14155550100", "4155550199", "442079460958", "07700900123"] {
            assert!(is_test_phone_number(js(number).as_js()), "{number}");
        }
        for number in [
            "4155550200",
            "4155550099",
            "442079470958",
            "2079460958",
            "7700900123",
        ] {
            assert!(!is_test_phone_number(js(number).as_js()), "{number}");
        }
    }

    #[test]
    fn an_addresss_spellings_are_one_value() {
        let composed = normalize_email(js("JOS%C3%89@Example.com").as_js());
        assert_eq!(composed, "josé@example.com");
        assert_eq!(
            normalize_email(js("jose\u{301}@example.com").as_js()),
            composed
        );
        assert!(is_valid_email(composed.as_js()) && is_test_email(composed.as_js()));
        for refused in [
            "@a.com",
            ".a@b.com",
            "a..b@c.com",
            "a@b..com",
            "a@-b.com",
            "logo@2x.PNG",
        ] {
            assert!(!is_valid_email(js(refused).as_js()), "{refused}");
        }
    }

    #[test]
    fn a_calling_code_in_parentheses_closes_what_comes_before_it() {
        assert!(has_calling_code_in_parentheses(js("+44) 20").as_js()));
        assert!(has_calling_code_in_parentheses(js("+1)").as_js()));
        for other in ["+4455) 20", "+44 20", "+0) 2", "+", "+44"] {
            assert!(
                !has_calling_code_in_parentheses(js(other).as_js()),
                "{other}"
            );
        }
        assert!(has_sane_separators(js("+44) 20 7946").as_js()));
        assert!(!has_sane_separators(js("+44)) 20").as_js()));
        assert!(!has_sane_separators(js("+44 - - 20").as_js()));
    }
}
