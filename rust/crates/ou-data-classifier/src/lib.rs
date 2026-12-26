//! What sensitive data a field or a text holds: Data Security's classifiers.
//!
//! A port of Node's `packages/Common/Utils/DataSecurity` and of the server helpers that work on the
//! same values (`packages/Common/Server/Utils/DataSecurity`), at `9d77202ce4e`, the last commit
//! with the Node server. Its answers are Node's: `tests/node_parity` holds the crate to fixtures
//! Node's own code wrote (`tests/fixtures`).
//!
//! - [`Scanner`]: a scan's detectors, compiled once - [`Scanner::built_in`] for the built-in ones,
//!   shared by the process, or [`Scanner::new`] with a project's own types, the types it turned
//!   off and the values it allows.
//! - [`find_sensitive_values`]: what a text holds, each match placed in UTF-16 code units as Node
//!   places it and judged by the words around it.
//! - [`classify_field`]: what a field holds, from its name and its values.
//! - [`content_fields::classify_collected_fields`]: what the fields of a store's records hold, with
//!   the scan's fingerprints, passwords kept as they are, the fields no detector placed and the
//!   drafts run in shadow.
//! - [`content_classifier::classify_content`]: what one object holds, from its name and its first
//!   bytes - CSV, TSV, JSON, JSON lines, key-value files, YAML, XML, HTML, DOCX, XLSX, PPTX, keys,
//!   free text, gzip.
//! - [`password_hashes`], [`fingerprint`], [`masking`], [`finding_tally`], [`unplaced_fields`],
//!   [`shadow_count`], [`code_words`], and [`detector_prefilter`]: the expressions a database
//!   search is narrowed by.
//!
//! Not here: non-Office ZIP archives are answered "not scanned"
//! ([`content_classifier`]); and a project's own pattern, someone's own regular expression, is
//! matched by what the caller passes in ([`CandidateFinder`]). The local names-and-addresses ONNX
//! NER model lives in [`ner_model`], reading only pinned local files with zero network I/O.
//!
//! No network I/O and no server crate; nothing of what is read leaves a scan but as a masked
//! sample. Everything a scan shares is `Send + Sync`.

pub mod code_words;
pub mod content_classifier;
pub mod content_fields;
pub mod context_words;
pub mod custom_data_type_detector;
pub mod data_confidence;
pub mod data_type_catalog;
pub mod detector;
pub mod detector_prefilter;
pub mod detectors;
pub mod digit_readings;
pub mod field_classifier;
pub mod field_collector;
pub mod field_name_hints;
pub mod field_value;
pub mod finding_tally;
pub mod fingerprint;
pub mod free_text_field_names;
pub mod fullwidth_forms;
pub mod index_mapping;
pub mod js;
pub mod json;
pub mod markup;
pub mod masking;
pub mod ner_model;
pub mod office_documents;
pub mod password_hashes;
pub mod path_pattern;
pub mod percent_decoded_text;
pub mod plus_as_space_text;
pub mod query_string_names;
pub mod recognized_entity;
pub mod regexp;
pub mod shadow_count;
pub mod text_readers;
pub mod text_readings;
pub mod text_scanner;
pub mod unplaced_fields;
pub mod validators;
pub mod zip_reader;

pub use custom_data_type_detector::CandidateFinder;
pub use field_classifier::{classify_field, FieldClassification};
pub use field_value::FieldValue;
pub use text_scanner::{find_sensitive_values, Scanner, ScannerOptions, TextMatch};

#[cfg(test)]
mod tests {
    /// What a server shares between its threads: made once, read by every scan at once.
    #[test]
    fn what_scans_share_is_send_and_sync() {
        fn shared<T: Send + Sync>() {}
        shared::<crate::Scanner>();
        shared::<crate::detector::DataTypeDetector>();
        shared::<crate::regexp::Regex>();
        shared::<crate::shadow_count::ShadowDetector>();
        shared::<crate::fingerprint::FingerprintAccumulator>();
        shared::<crate::FieldClassification>();
        shared::<crate::TextMatch>();
        shared::<crate::content_classifier::ContentClassification>();
        shared::<crate::ner_model::ModelBudget>();
        shared::<crate::ner_model::ModelStoreBudget>();
        shared::<crate::ner_model::ModelScanContext>();
        shared::<crate::ner_model::ModelRereads>();
        shared::<crate::ner_model::NameAddressRecognizer>();
        shared::<crate::ner_model::QuantizedBertNer>();
    }
}
