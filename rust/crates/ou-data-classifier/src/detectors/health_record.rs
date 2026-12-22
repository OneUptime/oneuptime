//! Health records: the identifiers and codes of a patient's care (Node's
//! `HealthRecordDetectors.ts`).
//!
//! Unlike national health numbers ([`super::health_identifier`]), record numbers, member IDs and
//! clinical codes have no shape of their own - a medical record number is whatever a hospital's
//! system issues, and "E11.9" reads like a version number until a diagnosis is mentioned. So each
//! of these counts only beside the words that name it, close by, or in a field named for it.

use crate::data_confidence::DataConfidence;
use crate::detector::{
    alphanumeric_upper, digits_only, is_placeholder_digits, DetectorDefinition, QuickCheck,
    Validate,
};
use crate::js::JsStr;

fn is_not_placeholder(normalized: JsStr<'_>) -> bool {
    !is_placeholder_digits(digits_only(normalized).as_js())
}

/// Every health record detector, in the order the scanner runs them.
pub(super) const HEALTH_RECORD_DETECTORS: &[DetectorDefinition] = &[
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &[
            "mrn",
            "medical record",
            "patient id",
            "patient number",
            "chart number",
            "record number",
            "ehr",
        ],
        requires_context: true,
        context_before: 24,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[A-Z]{0,3}-?[0-9]{5,12}$", "")),
        ..DetectorDefinition::of(
            "medical-record-number",
            "(?<![A-Za-z0-9-])[A-Z]{0,3}[0-9]{5,12}(?![A-Za-z0-9-])",
        )
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &[
            "member id",
            "policy number",
            "insurance id",
            "subscriber id",
            "group number",
            "health plan",
            "beneficiary",
        ],
        requires_context: true,
        context_before: 24,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[A-Z0-9]{2,4}-?[0-9]{4,14}$", "")),
        ..DetectorDefinition::of(
            "health-plan-id",
            "(?<![A-Za-z0-9-])[A-Z0-9]{2,4}-?[0-9]{4,14}(?![A-Za-z0-9-])",
        )
    },
    // An ICD-10 code: a letter (never U, which WHO reserves), two characters, and up to four more
    // after a dot - E11.9, J45.909, S72.001A. Not the start of a longer dotted token: E11.91234 or
    // a version A12.3.4.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        keywords: &[
            "icd",
            "icd-10",
            "icd10",
            "diagnosis",
            "dx",
            "condition",
            "diagnosed",
        ],
        requires_context: true,
        context_before: 32,
        context_after: 8,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some((r"^[A-TV-Z][0-9][0-9AB](?:\.?[0-9A-TV-Z]{1,4})?$", "")),
        ..DetectorDefinition::of(
            "diagnosis-code",
            r"(?<![A-Za-z0-9.])[A-TV-Z][0-9][0-9AB](?:\.[0-9A-TV-Z]{1,4})?(?![A-Za-z0-9]|\.[A-Za-z0-9])",
        )
    },
    // A National Drug Code in one of its three 10-digit layouts.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        keywords: &["ndc", "drug", "medication", "prescription", "rx"],
        requires_context: true,
        context_before: 32,
        context_after: 8,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[0-9]{4,5}-?[0-9]{3,4}-?[0-9]{1,2}$", "")),
        ..DetectorDefinition::of(
            "drug-code",
            "(?<![0-9-])(?:[0-9]{4}-[0-9]{4}-[0-9]{2}|[0-9]{5}-[0-9]{3}-[0-9]{2}|[0-9]{5}-[0-9]{4}-[0-9])(?![0-9-])",
        )
    },
];
