//! How one data type is found in text (Node's `Detector.ts`).
//!
//! A detector is data, not code that loops: a pattern that finds candidates, an optional
//! normalizer and validator that decide whether a candidate is real, the words that confirm it
//! when they sit nearby, and how sure a validated candidate is on its own. `text_scanner` runs
//! every detector the same way, so what makes a finding - and what keeps one out - is the same
//! for a log line, a CSV cell and a field of a database row.
//!
//! Every built-in pattern is bounded (`{1,64}`, never `+` or `*`) and cannot match inside a
//! longer token: it starts and ends with a look-around or a literal that no token can continue,
//! so 4111111111111111 is not found inside 94111111111111111.

use crate::custom_data_type_detector::{CandidateFinder, CustomDataTypeValidator};
use crate::data_confidence::DataConfidence;
use crate::digit_readings::digit_value_of;
use crate::js::{JsStr, JsString};
use crate::regexp::Regex;
use crate::text_readings::ReadingNeeds;
use std::borrow::Cow;
use std::sync::Arc;

/// How far before a candidate its context words are looked for.
pub const CONTEXT_BEFORE: usize = 64;

/// How far after a candidate its context words are looked for.
pub const CONTEXT_AFTER: usize = 32;

/// Turns a candidate into the form it is validated, compared and counted in.
pub(crate) type Normalize = fn(JsStr<'_>) -> JsString;

/// Whether a candidate is real: a checksum, a range, a real date.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Validate {
    /// Told by its normalized value.
    Value(fn(JsStr<'_>) -> bool),
    /// Told by its normalized value and by the text as matched.
    Written(fn(JsStr<'_>, JsStr<'_>) -> bool),
}

/// A cheap test that rules out text that cannot hold a match, run before the pattern.
#[derive(Debug, Clone, Copy)]
pub(crate) enum QuickCheck {
    /// The text holds an ASCII digit (`hasDigit`).
    Digit,
    /// It holds one of these literals (`containsAny`).
    Holds(Literals),
}

/// The literals a text must hold for a detector to find anything in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Literals {
    pub(crate) any_of: &'static [&'static str],
    /// And one of these, when there are any.
    pub(crate) and_any_of: &'static [&'static str],
    /// Looked for in the text's lower case.
    pub(crate) lower_case: bool,
}

impl QuickCheck {
    /// One of these literals.
    pub(crate) const fn any_of(any_of: &'static [&'static str]) -> Self {
        Self::both(any_of, &[])
    }

    /// One of the first literals and one of the second.
    pub(crate) const fn both(
        any_of: &'static [&'static str],
        and_any_of: &'static [&'static str],
    ) -> Self {
        Self::Holds(Literals {
            any_of,
            and_any_of,
            lower_case: false,
        })
    }

    /// The same in the text's lower case.
    pub(crate) const fn in_lower_case(self) -> Self {
        match self {
            Self::Digit => Self::Digit,
            Self::Holds(literals) => Self::Holds(Literals {
                lower_case: true,
                ..literals
            }),
        }
    }
}

/// Which normalized values are known test and example values: counted apart, never findings.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TestValues {
    /// The ones a check says are.
    Check(fn(JsStr<'_>) -> bool),
    /// These samples, which agencies and documentation publish.
    Samples(&'static [&'static str]),
    /// A key that is a documented example or a placeholder
    /// ([`crate::detectors::secret::is_example_token`]), or that the check says is one.
    Tokens {
        prefixes: &'static [&'static str],
        other: Option<fn(JsStr<'_>) -> bool>,
    },
}

/// A built-in detector as its module writes it: what [`DataTypeDetector`] is compiled from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DetectorDefinition {
    /// The data type it finds (`data_type_catalog`).
    pub(crate) data_type_id: &'static str,
    pub(crate) quick_check: Option<QuickCheck>,
    /// Finds candidates: bounded, never inside a longer token.
    pub(crate) pattern: &'static str,
    /// Its flags; every one is global.
    pub(crate) flags: &'static str,
    /// The capture group that holds the value; the whole match for 0.
    pub(crate) value_group: usize,
    pub(crate) normalize: Option<Normalize>,
    /// A refused candidate is no finding at all.
    pub(crate) validate: Option<Validate>,
    /// Lower-case words that, near a candidate, say what it is. A field whose name matches one
    /// of the type's name hints counts the same.
    pub(crate) keywords: &'static [&'static str],
    /// Lower-case words that, near a candidate, say it is something else and drop its
    /// confidence a level.
    pub(crate) negative_keywords: &'static [&'static str],
    /// Whether a candidate counts only with context: nine digits are too common to be a routing
    /// number on their own.
    pub(crate) requires_context: bool,
    /// How sure a validated candidate is with nothing around it. Context raises it one level.
    pub(crate) confidence_without_context: DataConfidence,
    /// How much the detector's own rules prove, from 1 (a shape) to 3 (a checksum and a fixed
    /// prefix). When two types claim the same characters, the surer finding wins; on a tie the
    /// one its own words confirm, then the more specific detector.
    pub(crate) specificity: u8,
    pub(crate) is_test_value: Option<TestValues>,
    /// How far around a candidate this type's words are looked for, when the defaults reach too
    /// far.
    pub(crate) context_before: usize,
    pub(crate) context_after: usize,
    /// For a field whose name hints at this type: the shape a whole value of that field must
    /// have to count, when the value has nothing the pattern could find on its own - a column
    /// named `cvv` holding "123". Its source and its flags.
    pub(crate) field_value_pattern: Option<(&'static str, &'static str)>,
    pub(crate) needs: ReadingNeeds,
    /// What a database search narrows by for this detector, for a pattern
    /// `detector_prefilter` cannot write itself.
    pub(crate) prefilter: Option<&'static str>,
    /// The same for the text as a URL's query string reads it.
    pub(crate) plus_as_space_prefilter: Option<&'static str>,
}

impl DetectorDefinition {
    /// A detector of a type by a pattern, every other part at its default: Low on its own and of
    /// the least specific kind, read however it is written ([`ReadingNeeds::EVERY`]), as every
    /// built-in detector is.
    pub(crate) const fn of(data_type_id: &'static str, pattern: &'static str) -> Self {
        Self {
            data_type_id,
            quick_check: None,
            pattern,
            flags: "g",
            value_group: 0,
            normalize: None,
            validate: None,
            keywords: &[],
            negative_keywords: &[],
            requires_context: false,
            confidence_without_context: DataConfidence::Low,
            specificity: 1,
            is_test_value: None,
            context_before: CONTEXT_BEFORE,
            context_after: CONTEXT_AFTER,
            field_value_pattern: None,
            needs: ReadingNeeds::EVERY,
            prefilter: None,
            plus_as_space_prefilter: None,
        }
    }
}

/// Where a detector's candidates come from.
#[derive(Debug, Clone)]
pub(crate) enum Candidates {
    /// A pattern of this crate.
    Pattern(Regex),
    /// A project's own pattern, matched by what the caller passed in.
    Finder {
        finder: Arc<dyn CandidateFinder>,
        source: String,
        flags: String,
    },
}

/// Whether a candidate is real, for a built-in detector or a project's own.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Validator {
    BuiltIn(Validate),
    Custom(CustomDataTypeValidator),
}

/// A detector, compiled and ready to run. Cheap to clone, and shared by every scan.
#[derive(Debug, Clone)]
pub struct DataTypeDetector(pub(crate) Arc<CompiledDetector>);

#[derive(Debug)]
pub(crate) struct CompiledDetector {
    pub(crate) data_type_id: Cow<'static, str>,
    pub(crate) quick_check: Option<QuickCheck>,
    pub(crate) candidates: Candidates,
    pub(crate) value_group: usize,
    pub(crate) normalize: Option<Normalize>,
    pub(crate) validate: Option<Validator>,
    pub(crate) keywords: Vec<JsString>,
    pub(crate) negative_keywords: Vec<JsString>,
    pub(crate) requires_context: bool,
    pub(crate) confidence_without_context: DataConfidence,
    pub(crate) specificity: u8,
    pub(crate) is_test_value: Option<TestValues>,
    pub(crate) context_before: usize,
    pub(crate) context_after: usize,
    pub(crate) field_value_pattern: Option<Regex>,
    pub(crate) needs: ReadingNeeds,
    pub(crate) prefilter: Option<&'static str>,
    pub(crate) plus_as_space_prefilter: Option<&'static str>,
}

pub(crate) fn js_strings(words: &[&str]) -> Vec<JsString> {
    words.iter().map(|word| JsString::from(*word)).collect()
}

impl From<&DetectorDefinition> for DataTypeDetector {
    fn from(definition: &DetectorDefinition) -> Self {
        Self(Arc::new(CompiledDetector {
            data_type_id: Cow::Borrowed(definition.data_type_id),
            quick_check: definition.quick_check,
            candidates: Candidates::Pattern(Regex::built_in(definition.pattern, definition.flags)),
            value_group: definition.value_group,
            normalize: definition.normalize,
            validate: definition.validate.map(Validator::BuiltIn),
            keywords: js_strings(definition.keywords),
            negative_keywords: js_strings(definition.negative_keywords),
            requires_context: definition.requires_context,
            confidence_without_context: definition.confidence_without_context,
            specificity: definition.specificity,
            is_test_value: definition.is_test_value,
            context_before: definition.context_before,
            context_after: definition.context_after,
            field_value_pattern: definition
                .field_value_pattern
                .map(|(source, flags)| Regex::built_in(source, flags)),
            needs: definition.needs,
            prefilter: definition.prefilter,
            plus_as_space_prefilter: definition.plus_as_space_prefilter,
        }))
    }
}

impl PartialEq for DataTypeDetector {
    /// Whether both are the same compiled detector, as Node compares two objects.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl DataTypeDetector {
    /// The data type it finds: a built-in type's id, or `custom:` and the id of the row a
    /// project defined its own in.
    pub fn data_type_id(&self) -> &str {
        &self.0.data_type_id
    }

    /// The pattern its candidates come from, as it is written, and its flags.
    pub fn pattern(&self) -> (&str, &str) {
        match &self.0.candidates {
            Candidates::Pattern(regex) => (regex.source(), regex.flags()),
            Candidates::Finder { source, flags, .. } => (source, flags),
        }
    }

    /// Whether the pattern is one this crate compiled; a project's own is the caller's.
    #[cfg(any(test, feature = "testkit"))]
    pub fn is_compiled(&self) -> bool {
        match &self.0.candidates {
            Candidates::Pattern(regex) => regex.is_compiled(),
            Candidates::Finder { .. } => true,
        }
    }

    /// The capture group that holds the value; the whole match for 0.
    #[cfg(any(test, feature = "testkit"))]
    pub fn value_group(&self) -> usize {
        self.0.value_group
    }

    /// The lower-case words that, near a candidate, say what it is.
    pub fn keywords(&self) -> Vec<String> {
        self.0.keywords.iter().map(ToString::to_string).collect()
    }

    /// The lower-case words that, near a candidate, say it is something else.
    #[cfg(any(test, feature = "testkit"))]
    pub fn negative_keywords(&self) -> Vec<String> {
        self.0
            .negative_keywords
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Whether a candidate counts only with one of its words near it, or under a field's name
    /// for its type.
    pub fn requires_context(&self) -> bool {
        self.0.requires_context
    }

    /// How sure a validated candidate is with nothing around it.
    #[cfg(any(test, feature = "testkit"))]
    pub fn confidence_without_context(&self) -> DataConfidence {
        self.0.confidence_without_context
    }

    /// How much the detector's own rules prove, from 1 (a shape) to 3 (a checksum and a fixed
    /// prefix).
    pub fn specificity(&self) -> u8 {
        self.0.specificity
    }

    /// How far before and after a candidate its words are looked for.
    pub fn context_reach(&self) -> (usize, usize) {
        (self.0.context_before, self.0.context_after)
    }

    /// The shape a whole value of a field named for the type must have to count on its own: the
    /// pattern's source and flags.
    pub fn field_value_pattern(&self) -> Option<(&str, &str)> {
        self.0
            .field_value_pattern
            .as_ref()
            .map(|regex| (regex.source(), regex.flags()))
    }

    /// What it reads a text in, beside the text as written.
    pub fn needs(&self) -> ReadingNeeds {
        self.0.needs
    }

    /// Whether its quick check lets a text through: always, without one.
    pub fn passes_quick_check(&self, text: JsStr<'_>) -> bool {
        match self.0.quick_check {
            None => true,
            Some(QuickCheck::Digit) => has_digit(text),
            Some(QuickCheck::Holds(literals)) => {
                let lower = literals.lower_case.then(|| text.to_lower_case());
                let text = lower.as_ref().map_or(text, JsString::as_js);
                let holds = |any_of: &[&str]| any_of.iter().any(|literal| text.includes(literal));
                holds(literals.any_of)
                    && (literals.and_any_of.is_empty() || holds(literals.and_any_of))
            }
        }
    }

    /// Where its pattern matches in a text, before any check: each value's start and end, in order
    /// and at most as many as the scanner keeps.
    pub fn candidates_in(&self, text: JsStr<'_>) -> Vec<(usize, usize)> {
        crate::text_scanner::raw_candidates(self, text)
    }

    /// A value in the form it is validated, compared and counted in.
    pub fn normalize(&self, value: JsStr<'_>) -> JsString {
        self.0
            .normalize
            .map_or_else(|| JsString::from(value), |normalize| normalize(value))
    }

    /// Whether a candidate is real: its normalized value and the text as matched.
    pub fn validates(&self, normalized: JsStr<'_>, raw: JsStr<'_>) -> bool {
        match self.0.validate {
            None => true,
            Some(Validator::BuiltIn(Validate::Value(check))) => check(normalized),
            Some(Validator::BuiltIn(Validate::Written(check))) => check(normalized, raw),
            Some(Validator::Custom(validator)) => validator.accepts(normalized),
        }
    }

    /// Whether a normalized value is a known test or example value.
    pub fn is_test_value(&self, normalized: JsStr<'_>) -> bool {
        match self.0.is_test_value {
            None => false,
            Some(TestValues::Check(check)) => check(normalized),
            Some(TestValues::Samples(samples)) => {
                samples.iter().any(|sample| normalized == *sample)
            }
            Some(TestValues::Tokens { prefixes, other }) => {
                crate::detectors::secret::is_example_token(normalized, prefixes)
                    || other.is_some_and(|check| check(normalized))
            }
        }
    }

    /// Whether a field's whole value has the shape its type takes there (`matchesFieldShape`):
    /// for a field whose name hints a type and is all the context its values have - a `cvv`
    /// column of "123", a `user.phone` attribute of "020 1234 5678".
    ///
    /// The value as its detector normalizes it when it has the shape and passes the detector's
    /// validator, and none when not.
    pub fn field_shape(&self, value: JsStr<'_>) -> Option<JsString> {
        let shape = self.0.field_value_pattern.as_ref()?;
        if !shape.is_match(value) {
            return None;
        }
        let normalized = self.normalize(value);
        self.validates(normalized.as_js(), value)
            .then_some(normalized)
    }
}

/// A digit somewhere in the text: the quick check of every numeric type.
pub fn has_digit(text: JsStr<'_>) -> bool {
    text.units().iter().any(|unit| (0x30..=0x39).contains(unit))
}

/// Only the digits of a value, in ASCII: "4111 1111-1111 1111" becomes "4111111111111111", and
/// so does "４１１１ １１１１ １１１１ １１１１" - a digit of any script is read by its value (#10960).
pub fn digits_only(value: JsStr<'_>) -> JsString {
    JsString::from(
        value
            .units()
            .iter()
            .filter_map(|unit| digit_value_of(*unit).map(|digit| digit + 0x30))
            .collect::<Vec<u16>>(),
    )
}

/// Letters and digits only, in capitals: "ab 12-cd" becomes "AB12CD".
pub fn alphanumeric_upper(value: JsStr<'_>) -> JsString {
    JsString::from(
        value
            .units()
            .iter()
            .filter_map(|unit| match unit {
                0x30..=0x39 | 0x41..=0x5a => Some(*unit),
                0x61..=0x7a => Some(unit - 0x20),
                _ => None,
            })
            .collect::<Vec<u16>>(),
    )
}

/// Whether a run of digits is a placeholder rather than a number someone holds: one digit
/// repeated (000000000, 1111111111111111) or a straight run up or down (123456789, 987654321).
/// Every numeric detector refuses these.
pub fn is_placeholder_digits(digits: JsStr<'_>) -> bool {
    if digits.len() < 4 {
        return false;
    }
    // Each step from one character to the next, as JavaScript's remainder gives it: only for
    // digits do the last two of them come round.
    let steps = || {
        digits
            .units()
            .windows(2)
            .map(|pair| (i32::from(pair[0]) - 0x30, i32::from(pair[1]) - 0x30))
    };
    steps().all(|(previous, current)| current == previous)
        || steps().all(|(previous, current)| current == (previous + 1) % 10)
        || steps().all(|(previous, current)| current == (previous + 9) % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn js(text: &str) -> JsString {
        JsString::from(text)
    }

    #[test]
    fn a_value_is_reduced_to_its_digits_or_its_letters_and_digits() {
        assert_eq!(digits_only(js("４١1-a 2").as_js()), "4112");
        assert_eq!(alphanumeric_upper(js("ab 12-cé").as_js()), "AB12C");
        assert!(has_digit(js("a1").as_js()) && !has_digit(js("a٣").as_js()));
    }

    #[test]
    fn a_repeated_digit_and_a_straight_run_are_placeholders() {
        for placeholder in [
            "0000",
            "111111111",
            "123456789",
            "890123",
            "987654321",
            "3210987",
        ] {
            assert!(
                is_placeholder_digits(js(placeholder).as_js()),
                "{placeholder}"
            );
        }
        for real in ["000", "", "1235", "112233", "9876543210123"] {
            assert!(!is_placeholder_digits(js(real).as_js()), "{real}");
        }
    }

    #[test]
    fn quick_checks_and_detector_metadata_accessors_work() {
        let def_both = DetectorDefinition {
            quick_check: Some(QuickCheck::both(&["token"], &["secret"]).in_lower_case()),
            ..DetectorDefinition::of("test-both", "token")
        };
        let det = DataTypeDetector::from(&def_both);
        assert!(det.is_compiled());
        assert!(det.passes_quick_check(js("TOKEN and SECRET").as_js()));
        assert!(!det.passes_quick_check(js("TOKEN only").as_js()));
        assert!(matches!(
            QuickCheck::Digit.in_lower_case(),
            QuickCheck::Digit
        ));

        let def_digit = DetectorDefinition {
            quick_check: Some(QuickCheck::Digit),
            ..DetectorDefinition::of("test-digit", "[0-9]+")
        };
        let det_digit = DataTypeDetector::from(&def_digit);
        assert!(det_digit.passes_quick_check(js("id=42").as_js()));
        assert!(!det_digit.passes_quick_check(js("no digits").as_js()));
        assert!(det_digit.field_value_pattern().is_none());

        let def_plain = DetectorDefinition::of("test-plain", "abc");
        let det_plain = DataTypeDetector::from(&def_plain);
        assert!(det_plain.passes_quick_check(js("anything").as_js()));
        assert_eq!(det_plain.value_group(), 0);
        assert!(det_plain.keywords().is_empty());
        assert!(det_plain.negative_keywords().is_empty());
    }
}
