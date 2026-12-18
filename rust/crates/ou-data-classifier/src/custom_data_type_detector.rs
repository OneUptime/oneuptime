//! A project's own data type: an employee ID, a policy number, a project code (Node's
//! `CustomDataTypeDetector.ts`).
//!
//! A person describes it the way the built-in types are described - a pattern, the words that
//! confirm it, the field names that hint at it, and optionally a checksum it must pass - and it
//! is scanned exactly like them.
//!
//! The pattern is someone's own regular expression, so it is never run by this crate's matcher:
//! the caller passes in what matches it in time in line with the text whatever the pattern is
//! ([`CandidateFinder`]), the one that checked the pattern when it was saved.

use crate::data_confidence::DataConfidence;
use crate::detector::{
    digits_only, js_strings, Candidates, CompiledDetector, DataTypeDetector, Validator,
    CONTEXT_AFTER, CONTEXT_BEFORE,
};
use crate::js::{JsStr, JsString};
use crate::text_readings::ReadingNeeds;
use crate::validators::{iban_mod97, luhn, verhoeff};
use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

/// What a project's own data type is keyed by: this and the id of the row it is defined in, so
/// one can never collide with a built-in type's id (Node's `CustomDataTypeId.ts`).
pub const CUSTOM_DATA_TYPE_ID_PREFIX: &str = "custom:";

/// The id of a project's own data type, from the row it is defined in.
pub fn custom_data_type_id(row_id: &str) -> String {
    format!("{CUSTOM_DATA_TYPE_ID_PREFIX}{row_id}")
}

/// Whether an id is a project's own data type's.
pub fn is_custom_data_type_id(data_type_id: &str) -> bool {
    data_type_id.starts_with(CUSTOM_DATA_TYPE_ID_PREFIX)
}

/// Finds where a project's own pattern matches.
///
/// Any closure that takes a text and gives byte ranges is one. The matches come in order, as
/// `matchAll` gives them; a range that is empty, outside the text or inside a character is left
/// out.
pub trait CandidateFinder: Send + Sync {
    /// The byte ranges of the pattern's matches in a text.
    fn find_candidates(&self, text: &str) -> Vec<Range<usize>>;
}

impl<F> CandidateFinder for F
where
    F: Fn(&str) -> Vec<Range<usize>> + Send + Sync,
{
    fn find_candidates(&self, text: &str) -> Vec<Range<usize>> {
        self(text)
    }
}

impl fmt::Debug for dyn CandidateFinder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("CandidateFinder")
    }
}

/// The checksum a value of a project's own type must pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CustomDataTypeValidator {
    /// None.
    #[default]
    None,
    /// Luhn, over the value's digits.
    Luhn,
    /// ISO 7064 MOD 97-10 as IBANs use it, over the value's letters and digits.
    Mod97,
    /// Verhoeff, over the value's digits.
    Verhoeff,
    /// A name this version does not know, as a newer one may store: it checks nothing, yet the
    /// type counts as checked - Medium without its words, specificity 2 - since Node asks only
    /// whether a validator other than "None" is named.
    Unknown,
}

impl CustomDataTypeValidator {
    /// Every validator a form offers, in the order it lists them.
    pub const ALL: [Self; 4] = [Self::None, Self::Luhn, Self::Mod97, Self::Verhoeff];

    /// As the row stores it; "Unknown" for a name this version does not know.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Luhn => "Luhn",
            Self::Mod97 => "Mod97",
            Self::Verhoeff => "Verhoeff",
            Self::Unknown => "Unknown",
        }
    }

    /// The validator a row names: none for no name, an empty one or "None", and
    /// [`Self::Unknown`] for a name this version does not know.
    pub fn read(name: &str) -> Self {
        if name.is_empty() {
            return Self::None;
        }
        Self::ALL
            .into_iter()
            .find(|validator| validator.as_str() == name)
            .unwrap_or(Self::Unknown)
    }

    /// Whether a value passes.
    pub fn accepts(self, value: JsStr<'_>) -> bool {
        match self {
            Self::None | Self::Unknown => true,
            Self::Luhn => luhn(digits_only(value).as_js()),
            Self::Mod97 => iban_mod97(crate::detector::alphanumeric_upper(value).as_js()),
            Self::Verhoeff => verhoeff(digits_only(value).as_js()),
        }
    }
}

/// A project's own data type as it is stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomDataTypeDefinition {
    /// [`CUSTOM_DATA_TYPE_ID_PREFIX`] and the row's id ([`custom_data_type_id`]).
    pub data_type_id: String,
    /// The pattern; a type with none is found by its field names alone.
    pub pattern: Option<String>,
    /// The pattern's `i` flag.
    pub ignore_case: bool,
    /// The words that confirm it nearby.
    pub keywords: Vec<String>,
    /// Whether a value counts only beside one of them.
    pub requires_keyword: bool,
    /// The field names that hint at it.
    pub name_hints: Vec<String>,
    /// The checksum a value must pass.
    pub validator: CustomDataTypeValidator,
}

/// The detector a project's own type runs as (`compileCustomDataType`), or none when it has no
/// pattern, or one that cannot run: a stored pattern that no longer compiles scans nothing
/// rather than failing the scan.
///
/// `compile` takes the pattern and its flags (`g`, or `gi`) and gives what finds its matches, or
/// none when the pattern cannot run.
pub fn compile_custom_data_type(
    definition: &CustomDataTypeDefinition,
    compile: impl FnOnce(&str, &str) -> Option<Arc<dyn CandidateFinder>>,
) -> Option<DataTypeDetector> {
    let pattern = definition
        .pattern
        .as_deref()
        .filter(|pattern| !JsString::from(*pattern).as_js().trim().is_empty())?;
    let flags = if definition.ignore_case { "gi" } else { "g" };
    let finder = compile(pattern, flags)?;
    let keywords: Vec<String> = definition
        .keywords
        .iter()
        .map(|keyword| {
            JsString::from(keyword.as_str())
                .as_js()
                .trim()
                .to_lower_case()
                .to_string()
        })
        .filter(|keyword| !keyword.is_empty())
        .collect();
    let keywords: Vec<&str> = keywords.iter().map(String::as_str).collect();
    let is_checked = definition.validator != CustomDataTypeValidator::None;
    Some(DataTypeDetector(Arc::new(CompiledDetector {
        data_type_id: Cow::Owned(definition.data_type_id.clone()),
        quick_check: None,
        candidates: Candidates::Finder {
            finder,
            source: pattern.to_string(),
            flags: flags.to_string(),
        },
        value_group: 0,
        normalize: None,
        validate: Some(Validator::Custom(definition.validator)),
        requires_context: definition.requires_keyword && !keywords.is_empty(),
        keywords: js_strings(&keywords),
        negative_keywords: Vec::new(),
        confidence_without_context: if is_checked {
            DataConfidence::Medium
        } else {
            DataConfidence::Low
        },
        specificity: if is_checked { 2 } else { 1 },
        is_test_value: None,
        context_before: CONTEXT_BEFORE,
        context_after: CONTEXT_AFTER,
        field_value_pattern: None,
        needs: ReadingNeeds::default(),
        prefilter: None,
        plus_as_space_prefilter: None,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition() -> CustomDataTypeDefinition {
        CustomDataTypeDefinition {
            data_type_id: custom_data_type_id("1"),
            pattern: Some("EMP-[0-9]{4}".to_string()),
            ..CustomDataTypeDefinition::default()
        }
    }

    fn finder(_: &str, _: &str) -> Option<Arc<dyn CandidateFinder>> {
        Some(Arc::new(|_: &str| vec![Range { start: 0, end: 3 }]))
    }

    #[test]
    fn a_type_is_compiled_from_how_a_person_describes_it() {
        let plain = compile_custom_data_type(&definition(), finder);
        assert_eq!(
            plain.map(|detector| (
                detector.data_type_id().to_string(),
                detector.pattern().1.to_string(),
                detector.requires_context(),
                detector.confidence_without_context(),
                detector.specificity(),
            )),
            Some((
                "custom:1".to_string(),
                "g".to_string(),
                false,
                DataConfidence::Low,
                1
            ))
        );
        let checked = compile_custom_data_type(
            &CustomDataTypeDefinition {
                ignore_case: true,
                keywords: vec![" Badge ".to_string(), " ".to_string()],
                requires_keyword: true,
                validator: CustomDataTypeValidator::Luhn,
                ..definition()
            },
            finder,
        );
        assert_eq!(
            checked.map(|detector| (
                detector.pattern().1.to_string(),
                detector.keywords(),
                detector.requires_context(),
                detector.confidence_without_context(),
                detector.specificity(),
            )),
            Some((
                "gi".to_string(),
                vec!["badge".to_string()],
                true,
                DataConfidence::Medium,
                2
            ))
        );
        // A validator this version does not know counts as one, as in Node.
        let unknown = compile_custom_data_type(
            &CustomDataTypeDefinition {
                validator: CustomDataTypeValidator::read("Other"),
                ..definition()
            },
            finder,
        );
        assert_eq!(
            unknown.map(|detector| (
                detector.confidence_without_context(),
                detector.specificity()
            )),
            Some((DataConfidence::Medium, 2))
        );
    }

    #[test]
    fn a_type_with_no_pattern_that_runs_has_no_detector() {
        let without = CustomDataTypeDefinition {
            pattern: Some(" \n".to_string()),
            ..definition()
        };
        assert!(compile_custom_data_type(&without, finder).is_none());
        assert!(compile_custom_data_type(&definition(), |_, _| None).is_none());
    }

    #[test]
    fn a_validator_reads_the_value_however_it_is_written() {
        let accepts = |validator: CustomDataTypeValidator, value: &str| {
            validator.accepts(JsString::from(value).as_js())
        };
        assert!(accepts(
            CustomDataTypeValidator::Luhn,
            "E-4111 1111 1111 1111"
        ));
        assert!(!accepts(
            CustomDataTypeValidator::Luhn,
            "E-4111 1111 1111 1112"
        ));
        assert!(accepts(
            CustomDataTypeValidator::Mod97,
            "gb82 west 1234 5698 7654 32"
        ));
        assert!(accepts(CustomDataTypeValidator::Verhoeff, "ID 2363"));
        assert!(accepts(CustomDataTypeValidator::None, "anything"));
        for validator in CustomDataTypeValidator::ALL {
            assert_eq!(CustomDataTypeValidator::read(validator.as_str()), validator);
        }
        // A name this version does not know checks nothing, as no name does.
        assert_eq!(
            CustomDataTypeValidator::read("Other"),
            CustomDataTypeValidator::Unknown
        );
        assert!(accepts(CustomDataTypeValidator::Unknown, "anything"));
        assert_eq!(
            CustomDataTypeValidator::read(""),
            CustomDataTypeValidator::None
        );
        assert!(is_custom_data_type_id("custom:x") && !is_custom_data_type_id("iban"));
    }
}
