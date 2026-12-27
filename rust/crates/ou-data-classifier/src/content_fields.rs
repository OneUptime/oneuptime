//! What the fields of a store's records hold: the field half of Node's
//! `Server/Utils/DataSecurity/Content/ContentClassifier.ts`, and the location types of its
//! `DataSecurityScanTypes.ts`.
//!
//! The columns of a database's table, the fields of a search index's documents, the columns of a
//! CSV: structured data is classified field by field (`field_classifier`), so a location is a
//! field's path ("customers[].email", "public.users.ssn"). Beside what it finds, a scan learns from
//! the same fields:
//!
//! - every real value of a type a field holds with High confidence feeds the scan's fingerprints
//!   (`fingerprint`);
//! - fields named for passwords are checked for passwords kept as they are (`password_hashes`);
//! - a field no detector placed is described without its values, for OneUptime AI
//!   (`unplaced_fields`);
//! - the data types OneUptime AI drafted are counted in shadow (`shadow_count`);
//! - how many of the records hold sensitive data, at the least.
//!
//! Free text - a log, a note, an object that has no fields - is not read here.

use crate::data_confidence::DataConfidence;
use crate::field_classifier::{
    classify_field_with, FieldClassification, FieldOptions, ModelRecognitions, MAX_FIELD_VALUES,
};
use crate::field_collector::CollectedField;
use crate::field_name_hints::hinted_data_type_ids;
use crate::field_value::FieldValue;
use crate::fingerprint::FingerprintAccumulator;
use crate::js::{JsStr, JsString};
use crate::password_hashes::find_plaintext_password_fields;
use crate::shadow_count::{count_shadow_field, ShadowCounts, ShadowDetector};
use crate::text_scanner::{find_in, Scanner, TextScanOptions};
use crate::unplaced_fields::{
    describe_unplaced_field, UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// What kind of place a finding is in (`DataStoreLocationKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DataStoreLocationKind {
    /// A database or warehouse column: schema.table.column.
    Column,
    /// A field of JSON, CSV or a document: a dotted path.
    Field,
    /// Objects of one path pattern in a bucket, read as text: `exports/*/users-*.csv`.
    Object,
    /// A telemetry attribute: attributes.user.email.
    Attribute,
    /// A log body, an exception message or stack trace, a prompt.
    Body,
    /// Free text with no field structure.
    Text,
}

impl DataStoreLocationKind {
    /// Every kind.
    pub const ALL: [Self; 6] = [
        Self::Column,
        Self::Field,
        Self::Object,
        Self::Attribute,
        Self::Body,
        Self::Text,
    ];

    /// As a finding stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Column => "Column",
            Self::Field => "Field",
            Self::Object => "Object",
            Self::Attribute => "Attribute",
            Self::Body => "Body",
            Self::Text => "Text",
        }
    }

    /// The kind that is stored as `name`.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

impl fmt::Display for DataStoreLocationKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A telemetry record a finding's data was in, by what its table is keyed by and never by a value
/// of it (Node's `FindingSampleRecord.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingSampleRecord {
    /// When the record was written: ISO 8601, to the millisecond.
    pub time: String,
    /// Its trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Its span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
    /// Its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// A log line's own id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_id: Option<String>,
    /// The metric a data point is a point of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
}

/// What one location of a store holds (`LocationFindings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationFindings {
    /// Where it is.
    pub location: String,
    /// What kind of place that is.
    pub location_kind: DataStoreLocationKind,
    /// What was found there, one finding a data type.
    pub classifications: Vec<FieldClassification>,
    /// A telemetry scan's only: by data type, the records of the sample whose value here held it,
    /// the newest first. None for every other scan, which leaves a finding's kept records as they
    /// are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_records: Option<BTreeMap<String, Vec<FindingSampleRecord>>>,
}

/// How a store's fields are read.
#[derive(Clone, Copy)]
pub struct FieldsScan<'a> {
    /// The scan's detectors, with what the project turned off, allowed and added.
    pub scanner: &'a Scanner,
    /// What kind of place the fields are.
    pub location_kind: DataStoreLocationKind,
    /// What the names-and-addresses model found in the free-text fields' values, when it read them
    /// ([`crate::field_classifier::values_for_model`]).
    pub recognitions: Option<&'a dyn ModelRecognitions>,
    /// The drafts the scan runs in shadow, none for most scans.
    pub shadow_detectors: &'a [ShadowDetector],
}

impl<'a> FieldsScan<'a> {
    /// A scan of fields with no model and no drafts.
    pub fn new(scanner: &'a Scanner, location_kind: DataStoreLocationKind) -> Self {
        Self {
            scanner,
            location_kind,
            recognitions: None,
            shadow_detectors: &[],
        }
    }
}

impl fmt::Debug for FieldsScan<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FieldsScan")
            .field("location_kind", &self.location_kind)
            .field("has_recognitions", &self.recognitions.is_some())
            .field("shadow_detectors", &self.shadow_detectors.len())
            .finish_non_exhaustive()
    }
}

/// What the fields of some records hold (`FieldsClassification`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldsClassification {
    /// The fields that hold sensitive data, in the order they were given.
    pub locations: Vec<LocationFindings>,
    /// Fields named for passwords whose values are not hashes.
    pub plaintext_password_fields: Vec<String>,
    /// The largest share of one field's values, empty ones included, that a confident, real finding
    /// covers: how many records hold sensitive data, at the least.
    pub sensitive_share: f64,
    /// The fields no detector placed, described without their values: the first
    /// [`MAX_UNPLACED_FIELDS_PER_SCAN`].
    pub unplaced_fields: Vec<UnplacedField>,
    /// What each draft run in shadow would find in the fields - every field counted, placed or not,
    /// and no finding made. Empty for a scan that runs none.
    pub shadow_counts: ShadowCounts,
}

/// Whether a text holds a value the scan would report with some confidence
/// (`holdsSensitiveValue`).
#[cfg(any(test, feature = "testkit"))]
pub fn holds_sensitive_value(text: &str, scanner: &Scanner) -> bool {
    holds_sensitive_value_in(JsString::from(text).as_js(), scanner)
}

/// [`holds_sensitive_value`] of a text held as code units.
pub(crate) fn holds_sensitive_value_in(text: JsStr<'_>, scanner: &Scanner) -> bool {
    find_in(text, scanner, &TextScanOptions::default())
        .iter()
        .any(|found| !found.is_test_value && found.confidence.is_confident_enough())
}

/// Sketches the values of a field that holds these types with High confidence.
///
/// A field's confidence is its own evidence - most of its values are that type, and often its name
/// says so - so every real value of the type in it is a High match, though a bare SSN in a cell
/// would be Medium in free text. They are found again with the name hints the field was classified
/// with, since that keeps only counts.
fn fingerprint_field(
    field: &CollectedField,
    data_type_ids: &[&str],
    scanner: &Scanner,
    fingerprints: &mut FingerprintAccumulator,
) {
    let mut hinted = hinted_data_type_ids(field.path.as_js(), scanner.extra_hints());
    hinted.retain(|id| !scanner.is_disabled(id));
    let options = TextScanOptions {
        hinted_data_type_ids: &hinted,
        ..TextScanOptions::default()
    };
    let values = field.values.iter().take(MAX_FIELD_VALUES);
    for value in values.filter_map(FieldValue::to_scannable) {
        for found in find_in(value.as_js(), scanner, &options) {
            // A name a query parameter names is too common to fingerprint (#11034).
            if data_type_ids.contains(&found.data_type_id.as_str())
                && !found.is_test_value
                && !found.is_from_field_name
            {
                fingerprints.add(&found.data_type_id, &found.normalized, DataConfidence::High);
            }
        }
    }
}

/// What the fields of some records hold (`classifyCollectedFields`): each classified, its values
/// sketched into the scan's fingerprints, and described when no detector placed it.
pub fn classify_collected_fields(
    fields: &[CollectedField],
    scan: &FieldsScan<'_>,
    fingerprints: &mut FingerprintAccumulator,
) -> FieldsClassification {
    let names: Vec<String> = fields.iter().map(|field| field.path.to_string()).collect();
    let neighbours: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut all = FieldsClassification {
        // Passwords kept as they are have their own check: not asked about.
        plaintext_password_fields: find_plaintext_password_fields(fields)
            .iter()
            .map(JsString::to_string)
            .collect(),
        ..FieldsClassification::default()
    };
    for (field, name) in fields.iter().zip(&names) {
        if field.values.is_empty() {
            continue;
        }
        // The drafts run in shadow, each alone: counted, never found.
        count_shadow_field(
            &mut all.shadow_counts,
            scan.shadow_detectors,
            name,
            &field.values,
        );
        let classifications = classify_field_with(
            name,
            &field.values,
            scan.scanner,
            &FieldOptions {
                recognitions: scan.recognitions,
                ..FieldOptions::default()
            },
        );
        if classifications.is_empty() {
            // Not known to be safe either: described for OneUptime AI, never its values.
            if !all.plaintext_password_fields.contains(name)
                && all.unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN
            {
                all.unplaced_fields.extend(describe_unplaced_field(
                    name,
                    &field.values,
                    &neighbours,
                    scan.location_kind.as_str(),
                ));
            }
            continue;
        }
        let mut high_types: Vec<&str> = Vec::new();
        for classification in classifications
            .iter()
            .filter(|classification| classification.found.match_count > 0)
        {
            let confidence = classification.found.confidence;
            if confidence.is_confident_enough() {
                let share = classification.values_with_match as f64 / field.values.len() as f64;
                all.sensitive_share = all.sensitive_share.max(share.min(1.0));
            }
            if confidence == DataConfidence::High && !classification.found_by_name {
                high_types.push(&classification.found.data_type_id);
            }
        }
        if !high_types.is_empty() {
            fingerprint_field(field, &high_types, scan.scanner, fingerprints);
        }
        all.locations.push(LocationFindings {
            location: name.clone(),
            location_kind: scan.location_kind,
            classifications,
            sample_records: None,
        });
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(path: &str, values: &[&str]) -> CollectedField {
        CollectedField {
            path: JsString::from(path),
            values: values
                .iter()
                .map(|value| FieldValue::from(*value))
                .collect(),
        }
    }

    #[test]
    fn each_field_is_classified_sketched_or_described() {
        let fields = [
            field("users.email", &["ann@acme.io", "bob@acme.io", "", "x"]),
            field("users.password", &["sunflower 7", "tulip 8"]),
            field(
                "users.kundennr",
                &["K-100", "K-200", "K-300", "K-400", "K-500"],
            ),
            field("users.empty", &[]),
        ];
        let scan = FieldsScan::new(Scanner::built_in(), DataStoreLocationKind::Column);
        let mut fingerprints = FingerprintAccumulator::new("key");
        let found = classify_collected_fields(&fields, &scan, &mut fingerprints);
        let locations: Vec<&str> = found
            .locations
            .iter()
            .map(|location| location.location.as_str())
            .collect();
        // As Node's classifyCollectedFields answers: a password kept as it is is reported by its
        // own check, not as a finding, and two of the email field's four values are emails.
        assert_eq!(locations, ["users.email"]);
        assert_eq!(found.plaintext_password_fields, ["users.password"]);
        assert_eq!(found.sensitive_share, 0.5);
        let unplaced = found.unplaced_fields.first();
        assert_eq!(
            unplaced.map(|field| (field.location.as_str(), field.location_kind.as_str())),
            Some(("users.kundennr", "Column"))
        );
        assert!(found.shadow_counts.is_empty());
        assert_eq!(
            fingerprints.fingerprints().get("email-address"),
            Some(&crate::fingerprint::build_fingerprint(
                ["ann@acme.io", "bob@acme.io"],
                "key"
            ))
        );
    }

    #[test]
    fn a_text_holds_a_sensitive_value_only_when_it_is_a_real_one() {
        let holds = |text: &str| holds_sensitive_value(text, Scanner::built_in());
        assert!(holds("mail ann@acme.io"));
        assert!(!holds("mail ann@example.com"));
        assert!(!holds("nothing"));
    }

    #[test]
    fn a_kind_is_written_as_a_finding_stores_it() {
        for kind in DataStoreLocationKind::ALL {
            assert_eq!(serde_json::json!(kind), serde_json::json!(kind.to_string()));
        }
        let scan = FieldsScan::new(Scanner::built_in(), DataStoreLocationKind::Column);
        assert!(format!("{scan:?}").contains("FieldsScan"));
    }
}
