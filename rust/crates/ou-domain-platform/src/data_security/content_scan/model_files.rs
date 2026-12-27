//! Pinned manifest check and async tokio-offloaded helpers for Data Security's local
//! names-and-addresses NER model (`ou_data_classifier::ner_model`).

use crate::data_security::content_scan::setup::ScanSetup;
use ou_config::EnvSource;
use ou_data_classifier::content_classifier::{
    classify_content, ContentClassification, ContentScan,
};
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::ner_model::{
    create_model_scan_context_with, get_name_address_recognizer, recognize_fields, recognize_texts,
    BudgetScope, CollectingRecognitions, EntityRecognizer, FieldForModel, LoadOptions, ModelBudget,
    ModelPlace, ModelRereads, ModelScanContext, RecognitionMap, CONTENT_STORE_KEY,
};
use ou_data_classifier::shadow_count::ShadowDetector;
use ou_data_classifier::Scanner;
use std::sync::Arc;

pub use ou_data_classifier::ner_model::manifest::{
    check_model_files, model_directory, sha256_file, ModelFilesCheck, PinnedModelFile,
    CONFIG_FILE_NAME, DEFAULT_MODEL_DIRECTORY, MODEL_DIRECTORY_VARIABLE, MODEL_FILE_NAME,
    MODEL_LICENCE, MODEL_NAME, PINNED_MODEL_FILES, VOCABULARY_FILE_NAME,
};

/// Checks `directory` for the pinned model files and returns the exact `ScanWarnings.ts` sentence
/// explaining why free-text names-and-addresses NER could not run on this server.
pub fn server_model_unavailable_warning(directory: &str) -> String {
    match check_model_files(directory) {
        ModelFilesCheck::NotReady { reason } => {
            format!("Names and street addresses in free text were not looked for: {reason} on this server.")
        }
        ModelFilesCheck::Ready { .. } => {
            "Names and street addresses in free text were not looked for: the model could not start on this server."
                .to_string()
        }
    }
}

/// Lazily initializes a [`ModelScanContext`] for a server scan on Tokio's blocking thread pool so
/// SHA-256 verification and ONNX loading never block async worker threads.
pub async fn create_server_model_context(
    is_enabled: bool,
    scope: BudgetScope,
    env: Option<&EnvSource>,
) -> Option<ModelScanContext> {
    if !is_enabled {
        return None;
    }
    let dir = model_directory(env);
    tokio::task::spawn_blocking(move || {
        create_model_scan_context_with(true, scope, ModelPlace::Server, || {
            get_name_address_recognizer(LoadOptions {
                directory: Some(dir),
                idle_release: None,
            })
        })
    })
    .await
    .ok()
    .flatten()
}

/// Creates a [`ModelRereads`] for a model-made finding on Tokio's blocking thread pool.
///
/// When `setup.model` is already populated (for example by a deterministic test using a synthetic
/// mini-ONNX model), reuses its recognizer directly under a fresh `BudgetScope::Reread` budget;
/// otherwise loads the process-wide pinned recognizer.
pub async fn server_model_rereads_for_setup(
    is_found_by_model: bool,
    setup: &ScanSetup,
) -> Option<ModelRereads> {
    if !is_found_by_model {
        return None;
    }
    if let Some(ctx) = &setup.model {
        let recognizer: Arc<dyn EntityRecognizer> = Arc::clone(&ctx.recognizer);
        return Some(ModelRereads::new(
            Some(recognizer),
            None,
            Some(ModelBudget::for_scope(BudgetScope::Reread)),
        ));
    }
    tokio::task::spawn_blocking(|| ModelRereads::for_finding(true, None))
        .await
        .ok()
        .flatten()
}

/// Runs [`ModelRereads::read`] on Tokio's blocking thread pool.
pub async fn model_rereads_read_async(
    mut model: ModelRereads,
    values: Vec<String>,
) -> ModelRereads {
    tokio::task::spawn_blocking(move || {
        model.read(&values);
        model
    })
    .await
    .unwrap_or_else(|_| ModelRereads::new(None, None, None))
}

/// Runs [`recognize_texts`] on Tokio's blocking thread pool.
pub async fn recognize_texts_async(
    model: Option<&ModelScanContext>,
    store_key: &str,
    texts: Vec<String>,
) -> Option<RecognitionMap> {
    let model = model?.clone();
    if texts.is_empty() {
        return None;
    }
    let key = store_key.to_string();
    tokio::task::spawn_blocking(move || recognize_texts(Some(&model), &key, &texts))
        .await
        .ok()
        .flatten()
}

/// Runs [`recognize_fields`] on Tokio's blocking thread pool for owned field tuples
/// `(path, values, read_with_model)`.
pub async fn recognize_fields_async(
    model: Option<&ModelScanContext>,
    store_key: &str,
    fields: Vec<(String, Vec<FieldValue>, bool)>,
) -> Option<RecognitionMap> {
    let model = model?.clone();
    if fields.is_empty() {
        return None;
    }
    let key = store_key.to_string();
    tokio::task::spawn_blocking(move || {
        let borrowed: Vec<FieldForModel<'_>> = fields
            .iter()
            .map(|(path, values, read_with_model)| FieldForModel {
                path: path.as_str(),
                values: values.as_slice(),
                read_with_model: *read_with_model,
            })
            .collect();
        recognize_fields(Some(&model), &key, &borrowed)
    })
    .await
    .ok()
    .flatten()
}

/// Async counterpart of [`ou_data_classifier::ner_model::classify_content_with_model`] that runs
/// the CPU-bound BERT inference step on Tokio's blocking thread pool while keeping Pass 1 / Pass 2
/// regex classification zero-copy.
pub async fn classify_content_with_model_async(
    name: &str,
    bytes: &[u8],
    is_truncated: bool,
    scanner: &Scanner,
    shadow_detectors: &[ShadowDetector],
    model: Option<&ModelScanContext>,
    fingerprints: &mut FingerprintAccumulator,
) -> ContentClassification {
    let Some(model) = model else {
        let scan = ContentScan {
            scanner,
            recognitions: None,
            shadow_detectors,
        };
        return classify_content(name, bytes, is_truncated, &scan, fingerprints);
    };

    let (first, collected) = {
        let collector = CollectingRecognitions::new();
        let first_scan = ContentScan {
            scanner,
            recognitions: Some(&collector),
            shadow_detectors,
        };
        let first = classify_content(name, bytes, is_truncated, &first_scan, fingerprints);
        let collected = collector.texts();
        (first, collected)
    };

    let recognitions = recognize_texts_async(Some(model), CONTENT_STORE_KEY, collected).await;
    let Some(recognitions) = recognitions.filter(RecognitionMap::has_entities) else {
        return first;
    };

    let second_scan = ContentScan {
        scanner,
        recognitions: Some(&recognitions),
        shadow_detectors,
    };
    let mut throwaway_fingerprints = FingerprintAccumulator::new("");
    classify_content(
        name,
        bytes,
        is_truncated,
        &second_scan,
        &mut throwaway_fingerprints,
    )
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;
    use crate::data_security::content_scan::setup::{ScanLimits, ScanSetup};
    use chrono::{Duration, Utc};
    use ou_data_classifier::ner_model::{
        build_synthetic_test_model_files, load_name_address_recognizer_unverified,
    };
    use ou_data_classifier::ScannerOptions;
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;
    use uuid::Uuid;

    pub(crate) const SYNTHETIC_VOCAB: &[&str] = &[
        "[PAD]",
        "[UNK]",
        "[CLS]",
        "[SEP]",
        "[MASK]",
        "Ticket",
        "for",
        "Maria",
        "Gonzalez",
        "at",
        "14",
        "Calle",
        "Mayor",
        ",",
        "order",
        "delivered",
        "Alice",
        "Vance",
        "22",
        "Avenida",
        "Prado",
        "by",
        "support",
        "team",
        "[REDACTED]",
    ];

    struct TempModelDir(PathBuf);

    impl Drop for TempModelDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn synthetic_test_recognizer(
    ) -> Result<Arc<dyn EntityRecognizer>, Box<dyn std::error::Error>> {
        let dir = TempModelDir(
            std::env::temp_dir().join(format!("ou-ds-ner-test-{}", Uuid::new_v4().simple())),
        );
        std::fs::create_dir_all(&dir.0)?;
        let (config, onnx, vocab) = build_synthetic_test_model_files(
            SYNTHETIC_VOCAB,
            &["Maria", "Alice"],
            &["Gonzalez", "Vance"],
            &["14", "22"],
            &["Calle", "Mayor", "Avenida", "Prado"],
        );
        std::fs::write(dir.0.join(CONFIG_FILE_NAME), config)?;
        std::fs::write(dir.0.join(MODEL_FILE_NAME), onnx)?;
        std::fs::write(dir.0.join(VOCABULARY_FILE_NAME), vocab)?;
        let recognizer = load_name_address_recognizer_unverified(&dir.0, None)
            .map_err(|err| format!("failed to load synthetic ONNX model: {err}"))?;
        Ok(recognizer)
    }

    pub(crate) fn synthetic_test_model_context(
        scan_limit_ms: f64,
        store_limit_ms: f64,
    ) -> Result<ModelScanContext, Box<dyn std::error::Error>> {
        let recognizer = synthetic_test_recognizer()?;
        Ok(ModelScanContext {
            recognizer,
            budget: ModelBudget::new(scan_limit_ms, store_limit_ms),
        })
    }

    pub(crate) fn synthetic_test_model_rereads(
        budget_ms: f64,
    ) -> Result<ModelRereads, Box<dyn std::error::Error>> {
        let recognizer = synthetic_test_recognizer()?;
        Ok(ModelRereads::new(
            Some(recognizer),
            None,
            Some(ModelBudget::new(budget_ms, budget_ms)),
        ))
    }

    pub(crate) fn synthetic_test_scan_setup(model: Option<ModelScanContext>) -> ScanSetup {
        ScanSetup {
            scanner: Scanner::new(ScannerOptions::default()),
            limits: ScanLimits {
                max_objects: 100,
                max_bytes_per_object: 65_536,
                max_bytes_total: 10_000_000,
                max_rows_per_table: 100,
                max_tables: 100,
                deadline: Utc::now() + Duration::minutes(5),
            },
            fingerprint_key: "test-fp-key".to_string(),
            custom_types: HashMap::new(),
            keeps_masked_samples: true,
            interval_in_hours: 24,
            wants_model: true,
            wants_telemetry_model: true,
            model,
            is_telemetry_scan_enabled: true,
            telemetry_sample_size: 500,
            custom_detectors: Vec::new(),
            disabled_data_type_ids: HashSet::new(),
            allowed_values: HashSet::new(),
            extra_hints: Vec::new(),
            shadow_detectors: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;
    use crate::data_security::content_scan::object_store::{
        sample_object_store, Listed, ObjectStoreListPage, ObjectStoreObject, ObjectStoreReader,
    };
    use async_trait::async_trait;
    use chrono::Utc;
    use ou_data_classifier::ScannerOptions;
    use serde_json::{Map, Value};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct MemoryObjectStore {
        objects: Vec<(ObjectStoreObject, Vec<u8>)>,
        reads: AtomicUsize,
    }

    #[async_trait]
    impl ObjectStoreReader for MemoryObjectStore {
        fn description(&self) -> &str {
            "s3://synthetic-ner-bucket"
        }

        async fn sign_in(&self) -> Result<(), String> {
            Ok(())
        }

        async fn list_objects(
            &self,
            _listed: Listed<'_>,
            next_token: Option<&str>,
            _max_keys: usize,
        ) -> Result<ObjectStoreListPage, String> {
            if next_token.is_some() {
                return Ok(ObjectStoreListPage::default());
            }
            Ok(ObjectStoreListPage {
                objects: self.objects.iter().map(|(o, _)| o.clone()).collect(),
                ..ObjectStoreListPage::default()
            })
        }

        async fn read_object_start(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let bytes = self
                .objects
                .iter()
                .find(|(o, _)| o.key == key)
                .map(|(_, b)| b.as_slice())
                .ok_or_else(|| format!("missing object {key}"))?;
            Ok(bytes[..bytes.len().min(max_bytes)].to_vec())
        }
    }

    #[test]
    fn missing_model_directory_emits_exact_node_warning() {
        let missing = "/nonexistent-oneuptime-model-dir-test";
        assert_eq!(
            server_model_unavailable_warning(missing),
            "Names and street addresses in free text were not looked for: the model's model_quantized.onnx is not installed on this server."
        );
    }

    #[tokio::test]
    async fn classify_content_with_model_async_finds_person_names_and_street_addresses_in_free_text(
    ) -> TestResult {
        let model = synthetic_test_model_context(60_000.0, 60_000.0)?;
        let scanner = Scanner::new(ScannerOptions::default());
        let mut fingerprints = FingerprintAccumulator::new("test-fp-key");
        let body = b"Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered\nTicket for Alice Vance at 22 Avenida Prado, order delivered\n";

        let classified = classify_content_with_model_async(
            "support.log",
            body,
            false,
            &scanner,
            &[],
            Some(&model),
            &mut fingerprints,
        )
        .await;

        assert!(classified.warnings.is_empty());
        let all_classifications: Vec<_> = classified
            .locations
            .iter()
            .flat_map(|l| l.classifications.iter())
            .collect();
        assert!(
            all_classifications
                .iter()
                .any(|c| c.found.data_type_id == "person-name" && c.found_by_model),
            "expected model-backed person-name finding in {:?}",
            classified.locations
        );
        assert!(
            all_classifications
                .iter()
                .any(|c| c.found.data_type_id == "postal-address" && c.found_by_model),
            "expected model-backed postal-address finding in {:?}",
            classified.locations
        );
        let serialized = serde_json::to_string(&classified)?;
        assert!(!serialized.contains("Maria Gonzalez"));
        assert!(!serialized.contains("14 Calle Mayor"));
        let fp = fingerprints.fingerprints();
        assert!(!fp.contains_key("person-name"));
        assert!(!fp.contains_key("postal-address"));
        Ok(())
    }

    #[tokio::test]
    async fn sample_object_store_runs_synthetic_onnx_model_and_tracks_model_pending() -> TestResult
    {
        let log_a = b"Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered\n".to_vec();
        let log_b = b"Ticket for Alice Vance at 22 Avenida Prado, order delivered\n".to_vec();
        let now = Utc::now();
        let reader = MemoryObjectStore {
            objects: vec![
                (
                    ObjectStoreObject {
                        key: "logs/a.log".to_string(),
                        size_in_bytes: log_a.len() as u64,
                        last_modified: Some(now),
                        etag: Some("\"etag-a\"".to_string()),
                    },
                    log_a,
                ),
                (
                    ObjectStoreObject {
                        key: "logs/b.log".to_string(),
                        size_in_bytes: log_b.len() as u64,
                        last_modified: Some(now),
                        etag: Some("\"etag-b\"".to_string()),
                    },
                    log_b,
                ),
            ],
            reads: AtomicUsize::new(0),
        };

        // 1. Generous model budget: finds both person-name and postal-address with zero warnings.
        let model = synthetic_test_model_context(60_000.0, 60_000.0)?;
        let setup = synthetic_test_scan_setup(Some(model));
        let first = sample_object_store(&reader, &[], None, &setup).await;
        assert!(first.is_complete);
        assert!(first.warnings.is_empty(), "warnings: {:?}", first.warnings);
        assert!(first.locations.iter().any(|l| {
            l.classifications
                .iter()
                .any(|c| c.found.data_type_id == "person-name" && c.found_by_model)
        }));
        assert!(first.locations.iter().any(|l| {
            l.classifications
                .iter()
                .any(|c| c.found.data_type_id == "postal-address" && c.found_by_model)
        }));
        let state_map: &Map<String, Value> = first
            .next_state
            .as_ref()
            .ok_or("expected next_state from object store scan")?;
        assert!(state_map
            .get("etags")
            .and_then(Value::as_object)
            .and_then(|e| e.get("logs/a.log"))
            .and_then(Value::as_object)
            .and_then(|entry| entry.get("modelPending"))
            .is_none());

        // 2. Simulate a prior scan where logs/b.log had modelPending: true (model budget ran out):
        //    unchanged etag on logs/a.log is skipped, while logs/b.log is re-read!
        let mut prev_state = state_map.clone();
        if let Some(etags) = prev_state.get_mut("etags").and_then(Value::as_object_mut) {
            if let Some(entry_b) = etags.get_mut("logs/b.log").and_then(Value::as_object_mut) {
                entry_b.insert("modelPending".to_string(), Value::Bool(true));
            }
        }
        let reads_before = reader.reads.load(Ordering::SeqCst);
        let second_model = synthetic_test_model_context(60_000.0, 60_000.0)?;
        let second_setup = synthetic_test_scan_setup(Some(second_model));
        let second = sample_object_store(&reader, &[], Some(&prev_state), &second_setup).await;
        let reads_delta = reader.reads.load(Ordering::SeqCst) - reads_before;
        assert_eq!(reads_delta, 1, "only modelPending object should be re-read");
        assert_eq!(second.read_log, vec!["logs/b.log".to_string()]);
        assert!(second.locations.iter().any(|l| {
            l.classifications
                .iter()
                .any(|c| c.found.data_type_id == "person-name" && c.found_by_model)
        }));

        // 3. Exhausted budget emits the exact Node time-limit warning via get_model_warnings.
        let zero_budget_model = synthetic_test_model_context(0.0, 0.0)?;
        let zero_setup = synthetic_test_scan_setup(Some(zero_budget_model));
        let limited = sample_object_store(&reader, &[], None, &zero_setup).await;
        assert!(
            limited.warnings.iter().any(|w| w
                == "Names and street addresses were looked for in 0 of 2 free-text values: the scan's 1 second of model time ran out."),
            "expected exact model budget warning in {:?}",
            limited.warnings
        );
        let _ = HashMap::<String, Value>::new();
        Ok(())
    }
}
