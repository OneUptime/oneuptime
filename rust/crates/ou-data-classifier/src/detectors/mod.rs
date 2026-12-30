//! Every built-in detector, in the order the scanner runs them (Node's `Detectors/Index.ts`).
//!
//! Secrets first: they are the most damaging finding and their literal prefixes make them the
//! cheapest to rule out. A data type may have several detectors (a card number grouped and
//! ungrouped, a phone number in each national format); the scanner counts them as one type.

pub mod contact;
mod document_marking;
pub mod financial;
mod government_id;
mod health_identifier;
mod health_record;
pub mod secret;

use crate::detector::DataTypeDetector;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

static BUILT_IN_DETECTORS: LazyLock<Vec<DataTypeDetector>> = LazyLock::new(|| {
    [
        secret::SECRET_DETECTORS,
        financial::FINANCIAL_DETECTORS,
        government_id::GOVERNMENT_ID_DETECTORS,
        health_identifier::HEALTH_IDENTIFIER_DETECTORS,
        health_record::HEALTH_RECORD_DETECTORS,
        contact::CONTACT_DETECTORS,
        document_marking::DOCUMENT_MARKING_DETECTORS,
    ]
    .into_iter()
    .flatten()
    .map(DataTypeDetector::from)
    .collect()
});

static DETECTORS_BY_TYPE: LazyLock<HashMap<&'static str, Vec<DataTypeDetector>>> =
    LazyLock::new(|| {
        let mut by_type: HashMap<&'static str, Vec<DataTypeDetector>> = HashMap::new();
        for detector in BUILT_IN_DETECTORS.iter() {
            by_type
                .entry(detector.data_type_id())
                .or_default()
                .push(detector.clone());
        }
        by_type
    });

/// Every built-in detector, compiled once for the process.
pub fn built_in_detectors() -> &'static [DataTypeDetector] {
    &BUILT_IN_DETECTORS
}

/// The built-in detectors of a data type, none for a type found from field names alone.
pub fn built_in_detectors_of(data_type_id: &str) -> &'static [DataTypeDetector] {
    DETECTORS_BY_TYPE
        .get(data_type_id)
        .map_or(&[], Vec::as_slice)
}

/// This year, in UTC: what a year of birth or of issue may not be after.
fn this_year() -> i64 {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs() / 86_400).ok())
        .unwrap_or(0);
    year_of(days)
}

/// The year a day is in, counted from 1 January 1970.
fn year_of(days: i64) -> i64 {
    // Counted from 1 March 2000, so a leap day ends its year: 400 years are 146,097 days.
    let days = days - 11_017;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // January and February are of the year after.
    2000 + era * 400 + year_of_era + i64::from(day_of_year >= 306)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_pattern_compiles() {
        assert_eq!(built_in_detectors().len(), 148);
        for detector in built_in_detectors() {
            let (pattern, flags) = detector.pattern();
            assert!(
                detector.is_compiled(),
                "{}: /{pattern}/{flags}",
                detector.data_type_id()
            );
            assert!(detector
                .0
                .field_value_pattern
                .as_ref()
                .is_none_or(crate::regexp::Regex::is_compiled));
        }
    }

    /// Text a detector reads is untrusted: whatever it holds, every pattern takes steps in line
    /// with its length. Each text repeats what many patterns' repeats read, so a pattern tries a
    /// match at every place and backs out of it.
    #[test]
    fn every_pattern_reads_a_text_made_to_take_long_in_time_in_line_with_it() {
        let units = [
            "a", "1", "A1", "a.", "1-", "1 ", "a@", "+1", "a-", "1/", "=", "a_", "ab12", "\u{661}",
            "%41", "a+b", "1.", "a:", "x=", "\\", "aA0+/", "0x", "  ", "a@a.", "1,1",
        ];
        for detector in built_in_detectors() {
            let crate::detector::Candidates::Pattern(pattern) = &detector.0.candidates else {
                continue;
            };
            for unit in units {
                let work = |times: usize| {
                    pattern.work_to_find_all(crate::js::JsString::from(unit.repeat(times)).as_js())
                };
                let (few, many) = (work(500), work(2_000));
                // Four times the text, about four times the steps: a square would take sixteen.
                assert!(
                    many <= 6 * few.max(100),
                    "{} on {unit:?}: {few} steps, then {many}",
                    detector.data_type_id()
                );
            }
        }
    }

    /// The states the matcher remembers once a text costs it too much change none of its matches.
    #[test]
    fn remembering_what_came_to_nothing_changes_no_match() {
        let texts = [
            "Contact ann@acme.io or +44 20 7946 0958 about card 4111 1111 1111 1111, SSN 078-05-1120.",
            "IBAN GB82 WEST 1234 5698 7654 32, BIC DEUTDEFF500, routing 021000021, ip 8.8.8.8 and ::1",
            "a.b.c@d.e.f a@a@a.a 1-2-3-4-5-6-7-8-9 +1 (415) 555-0132 x 2026-10-27 12/03/1985 ٣٤٥٦٧٨",
            "password=hunter2 token: abcd1234efgh5678ijkl secret_key = 'x' &sig=abcd%2Bef%3D== sv=2020-01-01",
        ];
        let mut checked = 0;
        for detector in built_in_detectors() {
            let crate::detector::Candidates::Pattern(pattern) = &detector.0.candidates else {
                continue;
            };
            for text in texts.iter().map(|text| text.repeat(3)).chain(
                ["a", "1", "a.", "1-", "1 ", "a@", "+1", "a1-_."]
                    .iter()
                    .map(|unit| unit.repeat(300)),
            ) {
                let text = crate::js::JsString::from(text);
                let free: Vec<(usize, usize)> = pattern
                    .find_iter(text.as_js())
                    .map(|found| (found.start, found.end))
                    .collect();
                assert_eq!(
                    free,
                    pattern.spans_remembering(text.as_js()),
                    "{} on {:?}",
                    detector.data_type_id(),
                    text.to_string()
                );
                checked += 1;
            }
        }
        assert!(checked > 1_000);
    }

    #[test]
    fn a_types_detectors_are_found_by_its_id() {
        assert_eq!(built_in_detectors_of("phone-number").len(), 6);
        assert_eq!(built_in_detectors_of("credit-card-number").len(), 3);
        assert!(built_in_detectors_of("person-name").is_empty());
        assert!(built_in_detectors_of("custom:1").is_empty());
    }

    #[test]
    fn a_day_is_in_its_year() {
        for (days, year) in [
            (0, 1970),
            (364, 1970),
            (365, 1971),
            (-1, 1969),
            (11_016, 2000),
            (11_017, 2000),
            (11_322, 2000),
            (11_323, 2001),
            (20_818, 2026),
            (20_819, 2027),
            (47_481, 2099),
            (47_482, 2100),
        ] {
            assert_eq!(year_of(days), year, "{days}");
        }
        assert!(this_year() >= 2026);
    }
}
