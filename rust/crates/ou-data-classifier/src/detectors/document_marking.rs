//! Documents that say what they are (Node's `DocumentMarkingDetectors.ts`).
//!
//! Contracts, board papers and legal advice are marked by the people who write them -
//! "Attorney-Client Privileged", "Strictly Confidential", "Internal Use Only" - and that marking
//! is the most reliable signal a scanner has about a document it cannot otherwise understand. The
//! word "confidential" on its own is far too common (privacy policies, footers), so only the
//! phrases a marking uses count.

use crate::data_confidence::DataConfidence;
use crate::detector::{DetectorDefinition, QuickCheck};

/// A marking: a phrase in any case, its own proof.
const fn marking(
    data_type_id: &'static str,
    words: &'static [&'static str],
    confidence_without_context: DataConfidence,
    pattern: &'static str,
) -> DetectorDefinition {
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(words).in_lower_case()),
        flags: "gi",
        confidence_without_context,
        specificity: 2,
        ..DetectorDefinition::of(data_type_id, pattern)
    }
}

/// Every document marking detector, in the order the scanner runs them.
pub(super) const DOCUMENT_MARKING_DETECTORS: &[DetectorDefinition] = &[
    marking(
        "privileged-document",
        &["privilege", "work product"],
        DataConfidence::High,
        "(?<![A-Za-z])(?:attorney[- ]client privileged?|privileged (?:and|&) confidential|legally privileged|privileged communication|attorney work product)(?![A-Za-z])",
    ),
    DetectorDefinition {
        negative_keywords: &["privacy policy", "terms of service", "we keep"],
        ..marking(
            "confidential-document",
            &["confidential", "trade secret"],
            DataConfidence::Medium,
            "(?<![A-Za-z])(?:strictly confidential|highly confidential|company confidential|confidential information|trade secret|confidential[ :-]{1,3}do not (?:distribute|share|forward|copy))(?![A-Za-z])",
        )
    },
    marking(
        "internal-document",
        &["internal", "distribut"],
        DataConfidence::Medium,
        "(?<![A-Za-z])(?:internal use only|for internal use|internal only|not for (?:external )?distribution|do not distribute)(?![A-Za-z])",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marking_helper_builds_case_insensitive_detector_definition() {
        let def = marking(
            "custom-marking",
            &["confidential"],
            DataConfidence::High,
            "strictly confidential",
        );
        assert_eq!(def.data_type_id, "custom-marking");
        assert_eq!(def.flags, "gi");
        assert_eq!(def.specificity, 2);
        assert!(def.quick_check.is_some());
    }
}
