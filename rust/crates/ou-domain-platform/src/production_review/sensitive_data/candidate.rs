//! One thing a Sensitive data rule found in a pull request (Node's
//! `ProductionReview/SensitiveData/SensitiveDataCandidate.ts` at `9d77202ce4e`).
//!
//! The rules (telemetry writes, infrastructure, migrations) each find candidates in the diff; the
//! section keeps the strongest of them, says what production knows of each and hands them to
//! OneUptime AI to word. A candidate holds only what the diff shows - a file, a line, a name -
//! and what OneUptime's own catalogs say of it.

use std::cmp::Ordering;
use std::collections::HashMap;

use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakJson, ProductionReviewLeakProductionJson,
    ProductionReviewLeakSuggestionJson, SensitiveDataColumn, SensitiveDataLeakKind,
    SensitiveDataSink, SENSITIVE_DATA_LIMITS,
};
use ou_data_classifier::js::is_js_white_space;
use ou_database_agent::js::utf16_prefix;
use sha2::{Digest, Sha256};

use super::names::NamedDataType;
use crate::data_security::checks::check_of;
use crate::data_security::risk::{Sensitivity, Severity};

/// A candidate (`SensitiveDataCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveDataCandidate {
    pub kind: SensitiveDataLeakKind,
    pub check_id: String,
    pub sink: Option<SensitiveDataSink>,
    pub column: Option<SensitiveDataColumn>,
    pub path: String,
    /// The line of the file after the change, and that line's text.
    pub line: u64,
    pub line_text: String,
    pub subject: String,
    pub where_: Option<String>,
    pub value: Option<String>,
    pub is_whole_object: bool,
    pub data_types: Vec<NamedDataType>,
    pub sensitivity: Sensitivity,
    pub is_blocking: bool,
    /// OneUptime's own sentence for the point, and for its fix, in English.
    pub text: String,
    pub fix: String,
    pub suggestion: Option<ProductionReviewLeakSuggestionJson>,
    /// Telemetry: where production would keep what the line writes, as a telemetry finding
    /// names it - "attributes.user.email", "body".
    pub location: Option<String>,
    /// Infrastructure: the resource's type, and the names it is known by in the diff.
    pub resource_type: Option<String>,
    pub resource_names: Option<Vec<String>>,
    /// Infrastructure: whether the sensitivity is the store's own data's.
    pub is_store_known: Option<bool>,
}

impl SensitiveDataCandidate {
    /// A candidate of `kind` with nothing else said yet.
    pub fn new(kind: SensitiveDataLeakKind, check_id: &str, path: &str) -> Self {
        Self {
            kind,
            check_id: check_id.to_string(),
            sink: None,
            column: None,
            path: path.to_string(),
            line: 0,
            line_text: String::new(),
            subject: String::new(),
            where_: None,
            value: None,
            is_whole_object: false,
            data_types: Vec::new(),
            sensitivity: Sensitivity::Public,
            is_blocking: false,
            text: String::new(),
            fix: String::new(),
            suggestion: None,
            location: None,
            resource_type: None,
            resource_names: None,
            is_store_known: None,
        }
    }
}

/// `severityOf`: the severity a candidate's check gives its sensitivity, as Data Security's own
/// issue would have it - Low for one the check would not raise at all.
pub fn severity_of(check_id: &str, sensitivity: Sensitivity) -> Severity {
    check_of(check_id)
        .and_then(|check| check.severity_on(sensitivity))
        .unwrap_or(Severity::Low)
}

/// `severityRank`.
pub fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Critical => 3,
        Severity::High => 2,
        Severity::Medium => 1,
        Severity::Low => 0,
    }
}

/// `compareCandidates`: the candidates in the order a review lists them - what can fail the
/// check first, then the most severe, then as the files list them (a stable sort keeps that).
pub fn compare_candidates(a: &SensitiveDataCandidate, b: &SensitiveDataCandidate) -> Ordering {
    if a.is_blocking != b.is_blocking {
        return if a.is_blocking {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    severity_rank(severity_of(&b.check_id, b.sensitivity))
        .cmp(&severity_rank(severity_of(&a.check_id, a.sensitivity)))
}

/// `normalizedText`: a line as its key reads it - its words, white space made one, lower case.
fn normalized_text(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_space = false;
    for character in text.chars() {
        let is_space = u16::try_from(u32::from(character)).is_ok_and(is_js_white_space);
        if is_space {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(character);
            in_space = false;
        }
    }
    collapsed
        .trim_matches(|character: char| {
            u16::try_from(u32::from(character)).is_ok_and(is_js_white_space)
        })
        .to_lowercase()
}

/// `keyOf`: a candidate's key - the same leak keeps it across pushes: the file, the check, the
/// name and what it sits in, and which of those it is in the file. 16 hex characters of a
/// SHA-256.
pub fn key_of(candidate: &SensitiveDataCandidate, occurrence: usize) -> String {
    let joined = [
        candidate.path.clone(),
        candidate.kind.as_str().to_string(),
        candidate.check_id.clone(),
        normalized_text(&candidate.subject),
        normalized_text(candidate.where_.as_deref().unwrap_or_default()),
        occurrence.to_string(),
    ]
    .join("\u{0}");
    let digest = hex::encode(Sha256::digest(joined.as_bytes()));
    digest[..16].to_string()
}

/// What [`to_leak_point`] makes a point of.
#[derive(Debug)]
pub struct LeakPointInput<'a> {
    pub candidate: &'a SensitiveDataCandidate,
    /// The sensitivity a known store gives it: its severity's.
    pub known_sensitivity: Option<Sensitivity>,
    pub is_blocking: Option<bool>,
    pub is_fail_on: bool,
    pub occurrences: &'a mut HashMap<String, usize>,
    pub production: Option<ProductionReviewLeakProductionJson>,
}

fn is_empty_production(production: &ProductionReviewLeakProductionJson) -> bool {
    production.held_before.is_none()
        && production.masked_at_ingest_by.is_none()
        && production.store.is_none()
        && production.table.is_none()
}

/// `toLeakPoint`: a candidate as the point a review keeps - its key (the nth candidate of the
/// same key told apart by `occurrences`), its sensitivity as the diff shows it, its severity and
/// whether it can fail the check as what the project knows decided them (the rule's own when
/// it knows nothing), whether it fails the check, and what production knows of it, set apart.
pub fn to_leak_point(input: LeakPointInput<'_>) -> ProductionReviewLeakJson {
    let candidate = input.candidate;
    let sensitivity = candidate.sensitivity;
    let severity_sensitivity = input.known_sensitivity.unwrap_or(sensitivity);
    let is_blocking = input.is_blocking.unwrap_or(candidate.is_blocking);
    let base_key = key_of(candidate, 0);
    let occurrence = input.occurrences.get(&base_key).copied().unwrap_or(0);
    input.occurrences.insert(base_key.clone(), occurrence + 1);
    ProductionReviewLeakJson {
        key: if occurrence == 0 {
            base_key
        } else {
            key_of(candidate, occurrence)
        },
        kind: candidate.kind.as_str().to_string(),
        check_id: candidate.check_id.clone(),
        sink: candidate.sink.map(|sink| sink.as_str().to_string()),
        column: candidate.column.map(|column| column.as_str().to_string()),
        path: candidate.path.clone(),
        line: candidate.line,
        subject: candidate.subject.clone(),
        where_: candidate.where_.clone().filter(|where_| !where_.is_empty()),
        value: candidate.value.clone().filter(|value| !value.is_empty()),
        is_whole_object: candidate.is_whole_object.then_some(true),
        data_type_ids: candidate
            .data_types
            .iter()
            .map(|named| named.id.clone())
            .collect(),
        data_type_names: candidate
            .data_types
            .iter()
            .map(|named| named.name.clone())
            .collect(),
        sensitivity: sensitivity.as_str().to_string(),
        severity: severity_of(&candidate.check_id, severity_sensitivity)
            .as_str()
            .to_string(),
        is_blocking,
        fails_check: input.is_fail_on && is_blocking,
        text: utf16_prefix(&candidate.text, SENSITIVE_DATA_LIMITS.max_text_length).to_string(),
        fix: utf16_prefix(&candidate.fix, SENSITIVE_DATA_LIMITS.max_fix_length).to_string(),
        is_ai_worded: false,
        suggestion: candidate.suggestion.clone(),
        production: input
            .production
            .filter(|production| !is_empty_production(production)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        subject: &str,
        is_blocking: bool,
        sensitivity: Sensitivity,
    ) -> SensitiveDataCandidate {
        SensitiveDataCandidate {
            subject: subject.to_string(),
            where_: Some("logger.info".to_string()),
            is_blocking,
            sensitivity,
            text: "x".repeat(500),
            fix: "Leave it out.".to_string(),
            ..SensitiveDataCandidate::new(
                SensitiveDataLeakKind::Telemetry,
                "sensitive-data-in-telemetry",
                "src/a.ts",
            )
        }
    }

    #[test]
    fn a_key_is_the_same_for_the_same_leak_however_it_is_spaced() {
        let a = candidate("user.email", false, Sensitivity::Confidential);
        let b = SensitiveDataCandidate {
            subject: "  USER.email ".to_string(),
            where_: Some("logger.\t info".to_string()),
            ..a.clone()
        };
        let c = SensitiveDataCandidate {
            where_: Some("logger.info".to_string()),
            ..b.clone()
        };
        assert_eq!(key_of(&a, 0).len(), 16);
        assert_ne!(key_of(&a, 0), key_of(&b, 0));
        assert_eq!(key_of(&a, 0), key_of(&c, 0));
        assert_ne!(key_of(&a, 0), key_of(&a, 1));
    }

    #[test]
    fn a_point_is_counted_by_its_key_and_held_to_its_limits() {
        let mut occurrences = HashMap::new();
        let first = candidate("email", true, Sensitivity::Restricted);
        let point = to_leak_point(LeakPointInput {
            candidate: &first,
            known_sensitivity: None,
            is_blocking: None,
            is_fail_on: true,
            occurrences: &mut occurrences,
            production: Some(ProductionReviewLeakProductionJson::default()),
        });
        let again = to_leak_point(LeakPointInput {
            candidate: &first,
            known_sensitivity: Some(Sensitivity::Internal),
            is_blocking: Some(false),
            is_fail_on: true,
            occurrences: &mut occurrences,
            production: Some(ProductionReviewLeakProductionJson {
                masked_at_ingest_by: Some("Emails".to_string()),
                ..ProductionReviewLeakProductionJson::default()
            }),
        });
        assert_eq!(point.key, key_of(&first, 0));
        assert_eq!(again.key, key_of(&first, 1));
        assert!(point.fails_check && !again.fails_check);
        assert_eq!(point.text.len(), 400);
        assert_eq!(point.sensitivity, "Restricted");
        assert_eq!(point.severity, "High");
        assert_eq!(again.sensitivity, "Restricted");
        assert_eq!(again.severity, "Low");
        assert_eq!(point.production, None);
        assert!(again.production.is_some());
        assert_eq!(point.where_.as_deref(), Some("logger.info"));
    }

    #[test]
    fn what_can_fail_comes_first_then_the_most_severe() {
        let mut candidates = vec![
            candidate("a", false, Sensitivity::Internal),
            candidate("b", false, Sensitivity::Restricted),
            candidate("c", true, Sensitivity::Confidential),
            candidate("d", false, Sensitivity::Restricted),
        ];
        candidates.sort_by(compare_candidates);
        let order: Vec<&str> = candidates
            .iter()
            .map(|candidate| candidate.subject.as_str())
            .collect();
        assert_eq!(order, vec!["c", "b", "d", "a"]);
        assert_eq!(
            severity_of("no-such-check", Sensitivity::Restricted),
            Severity::Low
        );
    }
}
