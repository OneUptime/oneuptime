//! The few pieces of DER (ITU-T X.690) the certificate revocation check needs (`Der.ts`):
//! reading the certificates a TLS peer sends, the OCSP responses and CRLs an issuer
//! publishes, and writing one small OCSP request.
//!
//! Every byte read here came from the network: from the monitored server, or from whatever
//! answers at the address its certificate names. So nothing is trusted to be well formed:
//! each element's length is checked against the element that contains it, and a malformed
//! input is a [`DerParseError`]. Only what DER allows is accepted: no indefinite lengths, and
//! no high tag numbers (X.509, OCSP and CRLs never use them).

use chrono::{DateTime, Days, NaiveDate, TimeDelta, Utc};
use thiserror::Error;

/// Why bytes could not be read as the DER they should hold.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub(super) struct DerParseError(String);

impl DerParseError {
    pub(super) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

type Parsed<T> = Result<T, DerParseError>;

/// Identifier octets read or written here.
pub(super) mod tag {
    pub(crate) const BOOLEAN: u8 = 0x01;
    pub(crate) const INTEGER: u8 = 0x02;
    pub(crate) const BIT_STRING: u8 = 0x03;
    pub(crate) const OCTET_STRING: u8 = 0x04;
    pub(crate) const OBJECT_IDENTIFIER: u8 = 0x06;
    pub(crate) const ENUMERATED: u8 = 0x0a;
    pub(crate) const UTC_TIME: u8 = 0x17;
    pub(crate) const GENERALIZED_TIME: u8 = 0x18;
    pub(crate) const SEQUENCE: u8 = 0x30;
}

const CONSTRUCTED_BIT: u8 = 0x20;
const CONTEXT_SPECIFIC_CLASS: u8 = 0x80;
const CLASS_MASK: u8 = 0xc0;
const TAG_NUMBER_MASK: u8 = 0x1f;

/// The most children read from one element into a list. Only a CRL's entries come in larger
/// numbers, and those are walked one by one ([`Element::each_child`]).
const MAX_CHILDREN: usize = 4096;

/// Longer than any time value DER can hold; refused before it is looked at.
const MAX_TIME_LENGTH: usize = 32;

/// The largest object identifier arc read.
const MAX_ARC: u64 = 1 << 53;

/// One DER element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Element<'a> {
    /// The identifier octet: class, constructed bit and tag number.
    pub(super) tag: u8,
    /// The whole element, identifier and length included: what gets signed.
    pub(super) encoded: &'a [u8],
    /// Its content octets.
    pub(super) value: &'a [u8],
}

/// Reads the element `input` starts with, and answers what follows it.
fn read(input: &[u8]) -> Parsed<(Element<'_>, &[u8])> {
    let [tag, first_length_octet, after_first @ ..] = input else {
        return Err(DerParseError::new("Truncated DER element."));
    };
    if tag & TAG_NUMBER_MASK == TAG_NUMBER_MASK {
        return Err(DerParseError::new(
            "DER high tag numbers are not supported.",
        ));
    }
    let (length, content) = if first_length_octet & 0x80 == 0 {
        (usize::from(*first_length_octet), after_first)
    } else {
        let length_octets = usize::from(first_length_octet & 0x7f);
        if length_octets == 0 {
            return Err(DerParseError::new(
                "Indefinite lengths are not allowed in DER.",
            ));
        }
        // Four octets is already 4 GiB, far beyond anything read here.
        if length_octets > 4 {
            return Err(DerParseError::new("DER length is too long."));
        }
        let Some((octets, content)) = after_first.split_at_checked(length_octets) else {
            return Err(DerParseError::new("Truncated DER length."));
        };
        let length = octets
            .iter()
            .fold(0usize, |length, octet| (length << 8) | usize::from(*octet));
        (length, content)
    };
    let Some((value, rest)) = content.split_at_checked(length) else {
        return Err(DerParseError::new(
            "DER element runs past the end of what contains it.",
        ));
    };
    let encoded = input.get(..input.len() - rest.len()).unwrap_or(input);
    Ok((
        Element {
            tag: *tag,
            encoded,
            value,
        },
        rest,
    ))
}

/// The element `input` holds. Bytes after it are ignored.
pub(super) fn parse(input: &[u8]) -> Parsed<Element<'_>> {
    read(input).map(|(element, _)| element)
}

/// The children of an element, one by one.
#[derive(Debug, Clone)]
pub(super) struct Children<'a> {
    left: &'a [u8],
}

impl<'a> Iterator for Children<'a> {
    type Item = Parsed<Element<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left.is_empty() {
            return None;
        }
        match read(self.left) {
            Ok((element, rest)) => {
                self.left = rest;
                Some(Ok(element))
            }
            Err(error) => {
                self.left = &[];
                Some(Err(error))
            }
        }
    }
}

impl<'a> Element<'a> {
    pub(super) fn is_constructed(&self) -> bool {
        self.tag & CONSTRUCTED_BIT != 0
    }

    /// `[number]`, context-specific, primitive or constructed.
    pub(super) fn is_context(&self, number: u8) -> bool {
        self.tag & CLASS_MASK == CONTEXT_SPECIFIC_CLASS && self.tag & TAG_NUMBER_MASK == number
    }

    /// Whether it holds a time: UTCTime or GeneralizedTime.
    pub(super) fn is_time(&self) -> bool {
        matches!(self.tag, tag::UTC_TIME | tag::GENERALIZED_TIME)
    }

    /// Walks the children of a constructed element without collecting them: a CRL can list
    /// very many.
    pub(super) fn each_child(&self) -> Parsed<Children<'a>> {
        if !self.is_constructed() {
            return Err(DerParseError::new("Expected a constructed DER element."));
        }
        Ok(Children { left: self.value })
    }

    /// The children of a constructed element.
    pub(super) fn children(&self) -> Parsed<Vec<Element<'a>>> {
        let mut children = Vec::new();
        for child in self.each_child()? {
            if children.len() >= MAX_CHILDREN {
                return Err(DerParseError::new("DER element has too many children."));
            }
            children.push(child?);
        }
        Ok(children)
    }

    /// An object identifier, as dotted arcs.
    pub(super) fn object_identifier(&self) -> Parsed<String> {
        let content = self
            .expect(tag::OBJECT_IDENTIFIER, "Object identifier")?
            .value;
        if content.is_empty() {
            return Err(DerParseError::new("Empty object identifier."));
        }
        let mut arcs: Vec<u64> = Vec::new();
        let mut arc = 0u64;
        for (at, octet) in content.iter().enumerate() {
            if arc >= MAX_ARC >> 7 {
                return Err(DerParseError::new("Object identifier arc is too large."));
            }
            arc = (arc << 7) | u64::from(octet & 0x7f);
            if octet & 0x80 != 0 {
                if at + 1 == content.len() {
                    return Err(DerParseError::new("Truncated object identifier."));
                }
                continue;
            }
            if arcs.is_empty() {
                // The first subidentifier holds the first two arcs.
                let first = (arc / 40).min(2);
                arcs.extend([first, arc - first * 40]);
            } else {
                arcs.push(arc);
            }
            arc = 0;
        }
        Ok(arcs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("."))
    }

    /// An INTEGER's content octets in their shortest two's-complement form, so the same
    /// number compares equal however it was padded: a certificate, an OCSP response and a
    /// CRL each encode a serial number themselves.
    pub(super) fn integer(&self) -> Parsed<&'a [u8]> {
        let mut content = self.expect(tag::INTEGER, "Integer")?.value;
        if content.is_empty() {
            return Err(DerParseError::new("Empty integer."));
        }
        while let [first, second, ..] = content {
            let is_redundant = match first {
                0x00 => second & 0x80 == 0,
                0xff => second & 0x80 != 0,
                _ => false,
            };
            if !is_redundant {
                break;
            }
            content = content.get(1..).unwrap_or_default();
        }
        Ok(content)
    }

    /// A small non-negative INTEGER or ENUMERATED (`expected_tag`): a version, a status, a
    /// reason.
    pub(super) fn small_number(&self, expected_tag: u8) -> Parsed<u32> {
        let content = self.expect(expected_tag, "Number")?.value;
        match content {
            [] | [_, _, _, _, _, ..] => Err(DerParseError::new("Number is empty or too large.")),
            [first, ..] if first & 0x80 != 0 => Err(DerParseError::new(
                "Negative numbers are not expected here.",
            )),
            octets => Ok(octets
                .iter()
                .fold(0u32, |number, octet| (number << 8) | u32::from(*octet))),
        }
    }

    pub(super) fn boolean(&self) -> Parsed<bool> {
        match self.expect(tag::BOOLEAN, "Boolean")?.value {
            [octet] => Ok(*octet != 0),
            _ => Err(DerParseError::new("Boolean must be one octet.")),
        }
    }

    /// A BIT STRING's bits, as octets. Only whole octets are expected (keys and signatures),
    /// so any unused bits are refused.
    pub(super) fn bit_string(&self) -> Parsed<&'a [u8]> {
        match self.expect(tag::BIT_STRING, "Bit string")?.value {
            [] => Err(DerParseError::new("Empty bit string.")),
            [0, bits @ ..] => Ok(bits),
            _ => Err(DerParseError::new(
                "Bit string with unused bits is not expected.",
            )),
        }
    }

    /// An IA5String, a URI or anything else read as plain text.
    pub(super) fn text(&self) -> String {
        latin1(self.value)
    }

    /// A UTCTime or GeneralizedTime, which DER requires to be in UTC ("Z").
    pub(super) fn time(&self) -> Parsed<DateTime<Utc>> {
        if self.value.len() > MAX_TIME_LENGTH {
            return Err(DerParseError::new("Time value is too long."));
        }
        let text = latin1(self.value);
        let (year_digits, name) = match self.tag {
            tag::UTC_TIME => (2, "UTCTime"),
            tag::GENERALIZED_TIME => (4, "GeneralizedTime"),
            other => {
                return Err(DerParseError::new(format!(
                    "Expected a time, got DER tag 0x{other:x}."
                )))
            }
        };
        let Some(read) = TimeFields::of(self.value, year_digits) else {
            return Err(DerParseError::new(format!("Malformed {name} \"{text}\".")));
        };
        read.date()
            .ok_or_else(|| DerParseError::new(format!("Time \"{text}\" is out of range.")))
    }

    /// Itself, if its tag is `expected`.
    pub(super) fn expect(self, expected: u8, what: &str) -> Parsed<Self> {
        if self.tag == expected {
            return Ok(self);
        }
        Err(DerParseError::new(format!(
            "{what} has DER tag 0x{:x}, expected 0x{expected:x}.",
            self.tag
        )))
    }
}

/// The element a list should hold at `at`.
pub(super) fn at<'a>(elements: &[Element<'a>], at: usize, what: &str) -> Parsed<Element<'a>> {
    elements
        .get(at)
        .copied()
        .ok_or_else(|| DerParseError::new(format!("{what} is missing.")))
}

/// The element a list should hold at `at`, with the tag `expected`.
pub(super) fn expect_at<'a>(
    elements: &[Element<'a>],
    index: usize,
    expected: u8,
    what: &str,
) -> Parsed<Element<'a>> {
    at(elements, index, what)?.expect(expected, what)
}

fn latin1(octets: &[u8]) -> String {
    octets.iter().map(|octet| char::from(*octet)).collect()
}

/// A time's digits: `YYMMDDHHMM[SS]Z` or `YYYYMMDDHHMMSS[.fff]Z`.
#[derive(Debug, Clone, Copy)]
struct TimeFields {
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    milliseconds: u32,
}

impl TimeFields {
    fn of(value: &[u8], year_digits: usize) -> Option<Self> {
        let digits = value.strip_suffix(b"Z")?;
        let is_utc_time = year_digits == 2;
        let (digits, milliseconds) = match digits.iter().position(|c| matches!(c, b'.' | b',')) {
            Some(_) if is_utc_time => return None,
            Some(point) => {
                let fraction = digits.get(point + 1..)?;
                if !(1..=9).contains(&fraction.len()) {
                    return None;
                }
                // Validates every digit; a millisecond is the first three.
                number(fraction)?;
                let milliseconds = fraction
                    .iter()
                    .copied()
                    .chain(std::iter::repeat(b'0'))
                    .take(3)
                    .collect::<Vec<u8>>();
                (digits.get(..point)?, number(&milliseconds)?)
            }
            None => (digits, 0),
        };
        let (year, fields) = digits.split_at_checked(year_digits)?;
        // Only a UTCTime may leave its seconds out.
        if !(fields.len() == 10 || (is_utc_time && fields.len() == 8)) {
            return None;
        }
        let field = |at: usize| fields.get(at * 2..at * 2 + 2).map_or(Some(0), number);
        let year = number(year)?;
        Some(Self {
            // RFC 5280 section 4.1.2.5.1: 50-99 are 19xx, 00-49 are 20xx.
            year: match (is_utc_time, year) {
                (true, 50..) => 1900 + year,
                (true, _) => 2000 + year,
                (false, _) => year,
            },
            month: field(0)?,
            day: field(1)?,
            hour: field(2)?,
            minute: field(3)?,
            second: field(4)?,
            milliseconds,
        })
    }

    /// The moment they name. A day past its month's last one runs on into the next month,
    /// and a leap second into the next minute, as `Date.UTC` read them.
    fn date(self) -> Option<DateTime<Utc>> {
        if !(1..=12).contains(&self.month)
            || !(1..=31).contains(&self.day)
            || self.hour > 23
            || self.minute > 59
            || self.second > 60
        {
            return None;
        }
        let midnight = NaiveDate::from_ymd_opt(i32::try_from(self.year).ok()?, self.month, 1)?
            .checked_add_days(Days::new(u64::from(self.day - 1)))?
            .and_hms_opt(self.hour, self.minute, 0)?
            .and_utc();
        midnight.checked_add_signed(TimeDelta::milliseconds(
            i64::from(self.second) * 1000 + i64::from(self.milliseconds),
        ))
    }
}

/// A number written in decimal digits, and nothing else.
fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0u32, |number, digit| {
        let digit = digit.is_ascii_digit().then(|| u32::from(digit - b'0'))?;
        number.checked_mul(10)?.checked_add(digit)
    })
}

/// An element of `tag` holding `content`.
pub(super) fn encode(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(content.len() + 6);
    encoded.push(tag);
    match u8::try_from(content.len()) {
        Ok(short) if short < 0x80 => encoded.push(short),
        _ => {
            let length = content.len().to_be_bytes();
            let octets = length
                .get(length.iter().take_while(|octet| **octet == 0).count()..)
                .unwrap_or_default();
            // At most the 8 octets of a 64-bit length.
            encoded.push(0x80 | u8::try_from(octets.len()).unwrap_or(0x7f));
            encoded.extend_from_slice(octets);
        }
    }
    encoded.extend_from_slice(content);
    encoded
}

/// A SEQUENCE of `parts`, each encoded already.
pub(super) fn encode_sequence(parts: &[&[u8]]) -> Vec<u8> {
    encode(tag::SEQUENCE, &parts.concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn problem<T: std::fmt::Debug>(parsed: Parsed<T>) -> String {
        match parsed {
            Ok(read) => format!("read {read:?}"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn elements_are_read_with_short_and_long_lengths() -> TestResult {
        let short = parse(&[0x04, 0x03, 0xaa, 0xbb, 0xcc, 0xff])?;
        assert_eq!(short.tag, tag::OCTET_STRING);
        assert_eq!(short.value, [0xaa, 0xbb, 0xcc]);
        assert_eq!(short.encoded, [0x04, 0x03, 0xaa, 0xbb, 0xcc]);
        for length in [0x7f, 0x80, 0xff, 0x100, 70_000] {
            let written = encode(tag::OCTET_STRING, &vec![7; length]);
            let read = parse(&written)?;
            assert_eq!(read.value.len(), length);
            assert_eq!(read.encoded, written);
        }
        Ok(())
    }

    #[test]
    fn malformed_elements_are_refused_in_words() {
        for (input, why) in [
            (&[][..], "Truncated DER element."),
            (&[0x30], "Truncated DER element."),
            (
                &[0x30, 0x80, 0, 0],
                "Indefinite lengths are not allowed in DER.",
            ),
            (&[0x30, 0x85, 0, 0, 0, 0, 1, 0], "DER length is too long."),
            (&[0x30, 0x82, 0x01], "Truncated DER length."),
            (
                &[0x04, 0x05, 0x01],
                "DER element runs past the end of what contains it.",
            ),
            (
                &[0x1f, 0x01, 0x00],
                "DER high tag numbers are not supported.",
            ),
        ] {
            assert_eq!(problem(parse(input)), why, "{input:02x?}");
        }
    }

    #[test]
    fn children_stay_within_their_parent() -> TestResult {
        // SEQUENCE { INTEGER 1, NULL }
        let sequence = parse(&[0x30, 0x05, 0x02, 0x01, 0x01, 0x05, 0x00])?;
        let children = sequence.children()?;
        assert_eq!(children.len(), 2);
        assert_eq!(at(&children, 0, "Version")?.integer()?, [1]);
        assert_eq!(problem(at(&children, 2, "Version")), "Version is missing.");
        assert_eq!(
            problem(expect_at(&children, 1, tag::SEQUENCE, "Issuer")),
            "Issuer has DER tag 0x5, expected 0x30."
        );
        // The child claims four octets; the parent holds one more, the buffer more still.
        let overrun = parse(&[0x30, 0x03, 0x04, 0x04, 0x01, 0xff, 0xff, 0xff])?;
        assert_eq!(
            problem(overrun.children()),
            "DER element runs past the end of what contains it."
        );
        assert_eq!(
            problem(parse(&[0x04, 0x00])?.children()),
            "Expected a constructed DER element."
        );
        let many = encode(tag::SEQUENCE, &[0x05, 0x00].repeat(MAX_CHILDREN + 1));
        assert_eq!(
            problem(parse(&many)?.children()),
            "DER element has too many children."
        );
        assert_eq!(
            parse(&many)?.each_child()?.filter(Result::is_ok).count(),
            MAX_CHILDREN + 1
        );
        Ok(())
    }

    #[test]
    fn object_identifiers_are_read_as_dotted_arcs() -> TestResult {
        let oid = |content: &[u8]| {
            parse(&encode(tag::OBJECT_IDENTIFIER, content))
                .and_then(|element| element.object_identifier())
        };
        assert_eq!(oid(&[0x55, 0x1d, 0x1f])?, "2.5.29.31");
        assert_eq!(
            oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b])?,
            "1.2.840.113549.1.1.11"
        );
        assert_eq!(oid(&[0x27])?, "0.39");
        assert_eq!(oid(&[0x2b, 0x65, 0x70])?, "1.3.101.112");
        // 2.999.1: the first subidentifier takes two octets.
        assert_eq!(oid(&[0x88, 0x37, 0x01])?, "2.999.1");
        assert_eq!(problem(oid(&[])), "Empty object identifier.");
        assert_eq!(problem(oid(&[0x2b, 0x81])), "Truncated object identifier.");
        assert_eq!(
            problem(oid(&[
                0x2b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f
            ])),
            "Object identifier arc is too large."
        );
        Ok(())
    }

    #[test]
    fn integers_are_read_in_their_shortest_form() -> TestResult {
        let integer = |content: &[u8]| -> Parsed<Vec<u8>> {
            parse(&encode(tag::INTEGER, content))?
                .integer()
                .map(<[u8]>::to_vec)
        };
        assert_eq!(integer(&[0x00, 0x00, 0x7f])?, [0x7f]);
        // The zero that keeps a number positive stays.
        assert_eq!(integer(&[0x00, 0x80])?, [0x00, 0x80]);
        assert_eq!(integer(&[0xff, 0xff, 0x80])?, [0x80]);
        assert_eq!(integer(&[0x00])?, [0x00]);
        assert_eq!(problem(integer(&[])), "Empty integer.");
        assert_eq!(
            problem(parse(&[0x04, 0x01, 0x01])?.integer()),
            "Integer has DER tag 0x4, expected 0x2."
        );
        Ok(())
    }

    #[test]
    fn numbers_booleans_and_bit_strings_are_read() -> TestResult {
        let number = |content: &[u8]| {
            parse(&encode(tag::ENUMERATED, content))
                .and_then(|element| element.small_number(tag::ENUMERATED))
        };
        assert_eq!(number(&[0x06])?, 6);
        assert_eq!(number(&[0x01, 0x00])?, 256);
        assert_eq!(number(&[0x7f, 0xff, 0xff, 0xff])?, 0x7fff_ffff);
        assert_eq!(problem(number(&[])), "Number is empty or too large.");
        assert_eq!(
            problem(number(&[0, 0, 0, 0, 1])),
            "Number is empty or too large."
        );
        assert_eq!(
            problem(number(&[0x80])),
            "Negative numbers are not expected here."
        );

        assert!(parse(&[0x01, 0x01, 0xff])?.boolean()?);
        assert!(!parse(&[0x01, 0x01, 0x00])?.boolean()?);
        assert_eq!(
            problem(parse(&[0x01, 0x02, 0xff, 0xff])?.boolean()),
            "Boolean must be one octet."
        );

        assert_eq!(
            parse(&[0x03, 0x03, 0x00, 0xab, 0xcd])?.bit_string()?,
            [0xab, 0xcd]
        );
        assert_eq!(
            problem(parse(&[0x03, 0x02, 0x04, 0xf0])?.bit_string()),
            "Bit string with unused bits is not expected."
        );
        assert_eq!(
            problem(parse(&[0x03, 0x00])?.bit_string()),
            "Empty bit string."
        );
        Ok(())
    }

    #[test]
    fn times_are_read_as_node_read_them() -> TestResult {
        let time = |tag: u8, text: &str| {
            parse(&encode(tag, text.as_bytes()))
                .and_then(|element| element.time())
                .map(|at| at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        };
        for (tag, text, read) in [
            (tag::UTC_TIME, "261217083000Z", "2026-12-17T08:30:00.000Z"),
            // Its seconds may be left out, and 50 is 1950.
            (tag::UTC_TIME, "5001010000Z", "1950-01-01T00:00:00.000Z"),
            (tag::UTC_TIME, "491231235959Z", "2049-12-31T23:59:59.000Z"),
            (
                tag::GENERALIZED_TIME,
                "20261217083000Z",
                "2026-12-17T08:30:00.000Z",
            ),
            (
                tag::GENERALIZED_TIME,
                "20261217083000.1239Z",
                "2026-12-17T08:30:00.123Z",
            ),
            (
                tag::GENERALIZED_TIME,
                "20261217083000,5Z",
                "2026-12-17T08:30:00.500Z",
            ),
            // A leap second, and a day past its month's last one, run on.
            (
                tag::GENERALIZED_TIME,
                "20261231235960Z",
                "2027-01-01T00:00:00.000Z",
            ),
            (tag::UTC_TIME, "260231000000Z", "2026-03-03T00:00:00.000Z"),
        ] {
            assert_eq!(time(tag, text)?, read, "{text}");
        }
        for (tag, text, why) in [
            (
                tag::UTC_TIME,
                "261217083000+0100",
                "Malformed UTCTime \"261217083000+0100\".",
            ),
            (
                tag::UTC_TIME,
                "26121708300Z",
                "Malformed UTCTime \"26121708300Z\".",
            ),
            (
                tag::UTC_TIME,
                "261217083000.5Z",
                "Malformed UTCTime \"261217083000.5Z\".",
            ),
            (
                tag::GENERALIZED_TIME,
                "202612170830Z",
                "Malformed GeneralizedTime \"202612170830Z\".",
            ),
            (
                tag::GENERALIZED_TIME,
                "20261217083000.Z",
                "Malformed GeneralizedTime \"20261217083000.Z\".",
            ),
            (
                tag::GENERALIZED_TIME,
                "20261317083000Z",
                "Time \"20261317083000Z\" is out of range.",
            ),
            (
                tag::GENERALIZED_TIME,
                "20261200083000Z",
                "Time \"20261200083000Z\" is out of range.",
            ),
            (
                tag::UTC_TIME,
                "261217083000000000000000000000000",
                "Time value is too long.",
            ),
            (tag::INTEGER, "1", "Expected a time, got DER tag 0x2."),
        ] {
            assert_eq!(problem(time(tag, text)), why);
        }
        Ok(())
    }

    /// Whatever the bytes, reading them ends, in an element or in an error.
    #[test]
    fn arbitrary_bytes_are_read_or_refused() {
        use rand::{rngs::StdRng, Rng, RngCore, SeedableRng};
        fn walk(element: &Element<'_>, depth: usize) {
            let _ = (
                element.object_identifier(),
                element.integer(),
                element.small_number(element.tag),
                element.boolean(),
                element.bit_string(),
                element.time(),
                element.text(),
            );
            if depth < 8 {
                for child in element.children().unwrap_or_default() {
                    walk(&child, depth + 1);
                }
            }
        }
        let mut random = StdRng::seed_from_u64(14_623);
        for _ in 0..5_000 {
            let mut bytes = vec![0u8; random.gen_range(0..200)];
            random.fill_bytes(&mut bytes);
            if let Ok(element) = parse(&bytes) {
                walk(&element, 0);
            }
        }
    }
}
