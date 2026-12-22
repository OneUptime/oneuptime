//! Scan-level integration of the names-and-addresses model (Node's `Model/ModelScan.ts` and
//! `Content/ContentClassifier.ts::classifyContentWithModel`).

use super::budget::{BudgetScope, ModelBudget};
use super::recognizer::{
    get_name_address_recognizer, recognize_as_written, CollectingRecognitions, EntityRecognizer,
    LoadOptions, RecognitionMap, RecognizerAvailability, UnavailableRecognizer,
};
use crate::content_classifier::{classify_content, ContentClassification, ContentScan};
use crate::field_classifier::values_for_model;
use crate::field_value::FieldValue;
use crate::fingerprint::FingerprintAccumulator;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

/// The store key used by single-store content scans (`CONTENT_STORE_KEY`).
pub const CONTENT_STORE_KEY: &str = "store";

/// Where the model is running, named in unavailable warnings (`ModelPlace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPlace {
    Server,
    Probe,
}

impl ModelPlace {
    /// Lowercase word interpolated into unavailable warnings (`"server"` or `"probe"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Probe => "probe",
        }
    }
}

/// Recognizer + budget carried through one content or telemetry scan (`ModelScanContext`).
#[derive(Clone)]
pub struct ModelScanContext {
    pub recognizer: Arc<dyn EntityRecognizer>,
    pub budget: ModelBudget,
}

impl fmt::Debug for ModelScanContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelScanContext")
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

/// One field's values offered to [`recognize_fields`] (`FieldForModel`).
pub struct FieldForModel<'a> {
    pub path: &'a str,
    pub values: &'a [FieldValue],
    /// Read even when short (log body, exception message, prompt).
    pub read_with_model: bool,
}

impl fmt::Debug for FieldForModel<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FieldForModel")
            .field("path", &self.path)
            .field("value_count", &self.values.len())
            .field("read_with_model", &self.read_with_model)
            .finish()
    }
}

/// Creates the model context for a scan using the process-wide recognizer (`createModelScanContext`).
pub fn create_model_scan_context(
    is_enabled: bool,
    scope: BudgetScope,
    place: ModelPlace,
) -> Option<ModelScanContext> {
    create_model_scan_context_with(is_enabled, scope, place, || {
        get_name_address_recognizer(LoadOptions::default())
    })
}

/// Creates the model context using an injected recognizer provider (for tests or custom loaders).
pub fn create_model_scan_context_with<F>(
    is_enabled: bool,
    scope: BudgetScope,
    place: ModelPlace,
    get_recognizer: F,
) -> Option<ModelScanContext>
where
    F: FnOnce() -> RecognizerAvailability,
{
    if !is_enabled {
        return None;
    }

    let recognizer: Arc<dyn EntityRecognizer> = match get_recognizer() {
        RecognizerAvailability::Available(recognizer) => recognizer,
        RecognizerAvailability::Unavailable { reason } => Arc::new(UnavailableRecognizer::new(
            format!("{reason} on this {}", place.as_str()),
        )),
    };

    Some(ModelScanContext {
        recognizer,
        budget: ModelBudget::for_scope(scope),
    })
}

/// Recognizes names and street addresses in `texts` within `store_key`'s budget (`recognizeTexts`).
///
/// Returns `None` when no model is active, when there are no non-blank texts, or when the model
/// stopped part-way (in which case the error is logged without any text value and recorded on the
/// store budget).
pub fn recognize_texts<I, S>(
    context: Option<&ModelScanContext>,
    store_key: &str,
    texts: I,
) -> Option<RecognitionMap>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let context = context?;
    let mut unique: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for text in texts {
        let s = text.as_ref();
        if s.trim().is_empty() {
            continue;
        }
        if seen.insert(s.to_string()) {
            unique.push(s.to_string());
        }
    }

    if unique.is_empty() {
        return None;
    }

    let budget = context.budget.for_store(store_key);
    match recognize_as_written(context.recognizer.as_ref(), &unique, &budget) {
        Ok(found) => {
            if found.is_empty() {
                None
            } else {
                Some(RecognitionMap::new(found))
            }
        }
        Err(_) => {
            tracing::error!(
                "DataSecurity: the names-and-addresses model stopped part-way through a scan."
            );
            budget.note_unavailable("the model stopped part-way through this scan", unique.len());
            None
        }
    }
}

/// Extracts values eligible for the model from `fields` (`values_for_model`) and runs
/// [`recognize_texts`] (`recognizeFields`).
pub fn recognize_fields(
    context: Option<&ModelScanContext>,
    store_key: &str,
    fields: &[FieldForModel<'_>],
) -> Option<RecognitionMap> {
    let context = context?;
    let mut texts: Vec<String> = Vec::new();
    for field in fields {
        texts.extend(values_for_model(
            field.path,
            field.values,
            field.read_with_model,
        ));
    }
    recognize_texts(Some(context), store_key, &texts)
}

/// Runs [`classify_content`] with the names-and-addresses model when `model` is `Some`
/// (`classifyContentWithModel`).
///
/// Pass 1 classifies content normally while recording every free-text value queried via
/// [`CollectingRecognitions`] and populating `fingerprints`. The model then reads those collected
/// texts under `CONTENT_STORE_KEY`. Only if the model finds at least one entity does Pass 2
/// re-classify with those recognitions (using a throwaway fingerprint accumulator so model
/// findings are never fingerprinted).
pub fn classify_content_with_model(
    name: &str,
    bytes: &[u8],
    is_truncated: bool,
    scan: &ContentScan<'_>,
    model: Option<&ModelScanContext>,
    fingerprints: &mut FingerprintAccumulator,
) -> ContentClassification {
    let Some(model) = model else {
        return classify_content(name, bytes, is_truncated, scan, fingerprints);
    };

    let collector = CollectingRecognitions::new();
    let first_scan = ContentScan {
        scanner: scan.scanner,
        recognitions: Some(&collector),
        shadow_detectors: scan.shadow_detectors,
    };
    let first = classify_content(name, bytes, is_truncated, &first_scan, fingerprints);

    let collected = collector.texts();
    let recognitions = recognize_texts(Some(model), CONTENT_STORE_KEY, &collected);
    let Some(recognitions) = recognitions.filter(RecognitionMap::has_entities) else {
        return first;
    };

    let second_scan = ContentScan {
        scanner: scan.scanner,
        recognitions: Some(&recognitions),
        shadow_detectors: scan.shadow_detectors,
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

/// Returns the model warnings recorded for `store_key`, or an empty vector when no model is active
/// (`getModelWarnings`).
pub fn get_model_warnings(context: Option<&ModelScanContext>, store_key: &str) -> Vec<String> {
    context.map_or_else(Vec::new, |ctx| ctx.budget.for_store(store_key).warnings())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_fields::DataStoreLocationKind;
    use crate::data_confidence::DataConfidence;
    use crate::field_classifier::{
        FieldClassification, MODEL_MAX_CHARACTERS_PER_FIELD, MODEL_MAX_VALUES_PER_FIELD,
    };
    use crate::ner_model::budget::{
        ModelStoreBudget, CONTENT_SCAN_MODEL_TIME_IN_MS, TELEMETRY_SCAN_MODEL_TIME_IN_MS,
    };
    use crate::recognized_entity::{RecognizedDataType, RecognizedEntity};
    use crate::text_scanner::Scanner;
    use std::collections::HashMap;
    use std::sync::Mutex;

    const ISSUE_SENTENCE: &str = "Refund approved for Maria Gonzalez, 14 Calle Mayor, Madrid";

    struct FakeRecognizer {
        given: Mutex<Vec<String>>,
        calls: Mutex<usize>,
        ms_per_text: f64,
        fail_with: Option<String>,
        phrases: Vec<(String, RecognizedDataType)>,
    }

    impl FakeRecognizer {
        fn default_phrases() -> Arc<Self> {
            Arc::new(Self {
                given: Mutex::new(Vec::new()),
                calls: Mutex::new(0),
                ms_per_text: 0.0,
                fail_with: None,
                phrases: vec![
                    ("Maria Gonzalez".to_string(), RecognizedDataType::PersonName),
                    (
                        "14 Calle Mayor".to_string(),
                        RecognizedDataType::PostalAddress,
                    ),
                ],
            })
        }

        fn with_ms(ms_per_text: f64) -> Arc<Self> {
            Arc::new(Self {
                ms_per_text,
                ..Arc::try_unwrap(Self::default_phrases()).unwrap_or_else(|_| unreachable!())
            })
        }

        fn failing(msg: &str) -> Arc<Self> {
            Arc::new(Self {
                given: Mutex::new(Vec::new()),
                calls: Mutex::new(0),
                ms_per_text: 0.0,
                fail_with: Some(msg.to_string()),
                phrases: Vec::new(),
            })
        }

        fn empty() -> Arc<Self> {
            Arc::new(Self {
                given: Mutex::new(Vec::new()),
                calls: Mutex::new(0),
                ms_per_text: 0.0,
                fail_with: None,
                phrases: Vec::new(),
            })
        }

        fn given(&self) -> Vec<String> {
            self.given.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        fn calls(&self) -> usize {
            *self.calls.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    impl EntityRecognizer for FakeRecognizer {
        fn recognize(
            &self,
            texts: &[String],
            budget: &ModelStoreBudget,
        ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
            *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            if let Some(err) = &self.fail_with {
                return Err(err.clone());
            }
            let mut found = HashMap::new();
            for text in texts {
                if !budget.can_spend() {
                    break;
                }
                self.given
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(text.clone());
                budget.charge(self.ms_per_text);
                let units: Vec<u16> = text.encode_utf16().collect();
                let mut entities = Vec::new();
                for (phrase, data_type) in &self.phrases {
                    let needle: Vec<u16> = phrase.encode_utf16().collect();
                    if let Some(pos) = units.windows(needle.len()).position(|w| w == needle) {
                        entities.push(RecognizedEntity {
                            data_type: *data_type,
                            start: pos,
                            end: pos + needle.len(),
                            score: 0.95,
                        });
                    }
                }
                found.insert(text.clone(), entities);
            }
            budget.note_values(texts.len(), found.len());
            Ok(found)
        }
    }

    fn context_of<R: EntityRecognizer + 'static>(
        recognizer: Arc<R>,
        store_limit_ms: f64,
    ) -> ModelScanContext {
        ModelScanContext {
            recognizer,
            budget: ModelBudget::new(1e9, store_limit_ms),
        }
    }

    fn note(index: usize) -> String {
        format!(
            "Customer note {index}: the courier rang twice and nobody answered the door, so the parcel went back to the depot. It goes out again tomorrow."
        )
    }

    #[test]
    fn disabled_scan_does_not_even_load_model() {
        let mut asked = false;
        let ctx =
            create_model_scan_context_with(false, BudgetScope::Content, ModelPlace::Server, || {
                asked = true;
                RecognizerAvailability::Unavailable {
                    reason: "never asked".to_string(),
                }
            });
        assert!(ctx.is_none());
        assert!(!asked);
    }

    #[test]
    fn enabled_scan_gets_scope_budget_and_unavailable_names_place() {
        let fake = FakeRecognizer::default_phrases();
        let content =
            create_model_scan_context_with(true, BudgetScope::Content, ModelPlace::Server, || {
                RecognizerAvailability::Available(Arc::clone(&fake) as Arc<dyn EntityRecognizer>)
            });
        let telemetry = create_model_scan_context_with(
            true,
            BudgetScope::Telemetry,
            ModelPlace::Server,
            || RecognizerAvailability::Available(fake),
        );
        assert_eq!(
            content.as_ref().map(|c| c.budget.limit_ms()),
            Some(CONTENT_SCAN_MODEL_TIME_IN_MS)
        );
        assert_eq!(
            telemetry.as_ref().map(|c| c.budget.limit_ms()),
            Some(TELEMETRY_SCAN_MODEL_TIME_IN_MS)
        );

        let unavailable =
            create_model_scan_context_with(true, BudgetScope::Content, ModelPlace::Probe, || {
                RecognizerAvailability::Unavailable {
                    reason: "the model's vocab.txt is not installed".to_string(),
                }
            });
        assert!(recognize_texts(unavailable.as_ref(), "store", [note(1).as_str()]).is_none());
        assert_eq!(
            get_model_warnings(unavailable.as_ref(), "store"),
            vec![
                "Names and street addresses in free text were not looked for: the model's vocab.txt is not installed on this probe."
            ]
        );
    }

    #[test]
    fn recognize_texts_dedupes_blanks_handles_mid_scan_failure_and_tracks_stores() {
        let fake = FakeRecognizer::default_phrases();
        let ctx = context_of(Arc::clone(&fake), 1e9);
        let found = recognize_texts(
            Some(&ctx),
            "store",
            [ISSUE_SENTENCE, ISSUE_SENTENCE, "   ", "Nothing to see here"],
        );
        assert_eq!(
            fake.given(),
            vec![
                ISSUE_SENTENCE.to_string(),
                "Nothing to see here".to_string()
            ]
        );
        assert_eq!(
            found
                .as_ref()
                .and_then(|f| f.get(ISSUE_SENTENCE))
                .map(<[_]>::len),
            Some(2)
        );
        assert_eq!(
            found
                .as_ref()
                .and_then(|f| f.get("Nothing to see here"))
                .map(<[_]>::len),
            Some(0)
        );
        assert!(found.as_ref().is_some_and(RecognitionMap::has_entities));

        let failing = FakeRecognizer::failing("Maria Gonzalez broke the model");
        let fctx = context_of(failing, 1e9);
        assert!(recognize_texts(Some(&fctx), "store", [ISSUE_SENTENCE]).is_none());
        let warnings = get_model_warnings(Some(&fctx), "store");
        assert_eq!(
            warnings,
            vec![
                "Names and street addresses in free text were not looked for: the model stopped part-way through this scan."
            ]
        );
        assert!(!warnings.join(" ").contains("Maria"));

        let slow = FakeRecognizer::with_ms(10.0);
        let sctx = context_of(slow, 15.0);
        let _ = recognize_texts(Some(&sctx), "logs:a", [note(1), note(2), note(3)]);
        let _ = recognize_texts(Some(&sctx), "logs:b", [note(4)]);
        assert_eq!(
            get_model_warnings(Some(&sctx), "logs:a"),
            vec![
                "Names and street addresses were looked for in 2 of 3 free-text values: this store's 1 second of model time ran out."
            ]
        );
        assert!(get_model_warnings(Some(&sctx), "logs:b").is_empty());
    }

    #[test]
    fn recognize_fields_respects_free_text_and_caps() {
        let fake = FakeRecognizer::default_phrases();
        let ctx = context_of(Arc::clone(&fake), 1e9);
        let n1 = note(1);
        let status_vals = [
            FieldValue::from("shipped"),
            FieldValue::from("pending"),
            FieldValue::from("shipped"),
        ];
        let note_vals = [
            FieldValue::from(n1.as_str()),
            FieldValue::from(ISSUE_SENTENCE),
            FieldValue::Null,
        ];
        let body_vals = [FieldValue::from(ISSUE_SENTENCE)];
        let email_vals = [FieldValue::from("a@example.com")];
        let found = recognize_fields(
            Some(&ctx),
            "store",
            &[
                FieldForModel {
                    path: "public.orders.status",
                    values: &status_vals,
                    read_with_model: false,
                },
                FieldForModel {
                    path: "public.orders.note",
                    values: &note_vals,
                    read_with_model: false,
                },
                FieldForModel {
                    path: "body",
                    values: &body_vals,
                    read_with_model: true,
                },
                FieldForModel {
                    path: "public.orders.email",
                    values: &email_vals,
                    read_with_model: false,
                },
            ],
        );
        assert_eq!(fake.given(), vec![n1, ISSUE_SENTENCE.to_string()]);
        assert_eq!(
            found
                .as_ref()
                .and_then(|f| f.get(ISSUE_SENTENCE))
                .map(<[_]>::len),
            Some(2)
        );
        assert!(found.as_ref().and_then(|f| f.get("shipped")).is_none());

        // Caps at MODEL_MAX_VALUES_PER_FIELD and MODEL_MAX_CHARACTERS_PER_FIELD.
        let fake_many = FakeRecognizer::default_phrases();
        let many_vals: Vec<FieldValue> =
            (0..300).map(|i| FieldValue::from(note(i % 150))).collect();
        let _ = recognize_fields(
            Some(&context_of(Arc::clone(&fake_many), 1e9)),
            "store",
            &[FieldForModel {
                path: "notes",
                values: &many_vals,
                read_with_model: false,
            }],
        );
        assert_eq!(fake_many.given().len(), MODEL_MAX_VALUES_PER_FIELD);

        let fake_long = FakeRecognizer::default_phrases();
        let essays: Vec<FieldValue> = (0..10)
            .map(|i| FieldValue::from(format!("{i} {}", "long free text ".repeat(800))))
            .collect();
        let _ = recognize_fields(
            Some(&context_of(Arc::clone(&fake_long), 1e9)),
            "store",
            &[FieldForModel {
                path: "essays",
                values: &essays,
                read_with_model: false,
            }],
        );
        let total_chars: usize = fake_long.given().iter().map(String::len).sum();
        assert!(fake_long.given().len() < 10);
        assert!(total_chars <= MODEL_MAX_CHARACTERS_PER_FIELD);
    }

    #[test]
    fn classify_content_with_model_covers_logs_csv_keys_fingerprints_and_budget() {
        let scanner = Scanner::built_in();
        let scan = ContentScan::new(scanner);
        let log = format!(
            "2026-11-24T10:00:01Z INFO checkout started for cart 4471\n\
             2026-11-24T10:00:02Z INFO {ISSUE_SENTENCE}\n\
             2026-11-24T10:00:03Z INFO payment captured"
        );

        let fake = FakeRecognizer::default_phrases();
        let mut fp = FingerprintAccumulator::new("test-project-key");
        let classification = classify_content_with_model(
            "logs/app-2026-11-24.log",
            log.as_bytes(),
            false,
            &scan,
            Some(&context_of(Arc::clone(&fake), 1e9)),
            &mut fp,
        );
        assert_eq!(
            classification.locations.first().map(|l| l.location_kind),
            Some(DataStoreLocationKind::Text)
        );
        let by_type: HashMap<&str, &FieldClassification> = classification
            .locations
            .first()
            .into_iter()
            .flat_map(|l| l.classifications.iter())
            .map(|c| (c.found.data_type_id.as_str(), c))
            .collect();
        assert_eq!(
            by_type.get("person-name").map(|c| (
                c.found.match_count,
                c.found.confidence,
                c.found_by_model
            )),
            Some((1, DataConfidence::Medium, true))
        );
        assert_eq!(
            by_type.get("postal-address").map(|c| c.found.match_count),
            Some(1)
        );
        assert_eq!(classification.records_with_sensitive, 1);
        assert_eq!(classification.record_count, 3);
        assert_eq!(fake.given(), vec![log.clone()]);

        // Model findings are never fingerprinted; detector fingerprints remain identical.
        let combined = format!("{ISSUE_SENTENCE}\nContact: alice@corp.example.org");
        let mut fp_with = FingerprintAccumulator::new("k");
        let mut fp_without = FingerprintAccumulator::new("k");
        let _ = classify_content_with_model(
            "notes.txt",
            combined.as_bytes(),
            false,
            &scan,
            Some(&context_of(FakeRecognizer::default_phrases(), 1e9)),
            &mut fp_with,
        );
        let _ = classify_content(
            "notes.txt",
            combined.as_bytes(),
            false,
            &scan,
            &mut fp_without,
        );
        assert!(!fp_with.fingerprints().contains_key("person-name"));
        assert_eq!(fp_with.fingerprints(), fp_without.fingerprints());

        // When model finds nothing, single classification pass and exact parity.
        let empty_fake = FakeRecognizer::empty();
        let mut fp_e = FingerprintAccumulator::new("k");
        let mut fp_p = FingerprintAccumulator::new("k");
        let email_text = "Contact: alice@corp.example.org\nfiller line\nfiller line\n";
        let res_m = classify_content_with_model(
            "notes.txt",
            email_text.as_bytes(),
            false,
            &scan,
            Some(&context_of(Arc::clone(&empty_fake), 1e9)),
            &mut fp_e,
        );
        let res_p = classify_content("notes.txt", email_text.as_bytes(), false, &scan, &mut fp_p);
        assert_eq!(res_m, res_p);
        assert_eq!(fp_e.fingerprints(), fp_p.fingerprints());
        assert_eq!(empty_fake.calls(), 1);

        // PEM certificates / keys are never given to the model.
        let pem_fake = FakeRecognizer::default_phrases();
        let pem =
            format!("-----BEGIN CERTIFICATE-----\n{ISSUE_SENTENCE}\n-----END CERTIFICATE-----");
        let mut fp_pem = FingerprintAccumulator::new("k");
        let _ = classify_content_with_model(
            "certs/server.pem",
            pem.as_bytes(),
            false,
            &scan,
            Some(&context_of(Arc::clone(&pem_fake), 1e9)),
            &mut fp_pem,
        );
        assert!(pem_fake.given().is_empty());

        // Budget exhaustion warning after first object.
        let slow = FakeRecognizer::with_ms(10.0);
        let model = context_of(slow, 10.0);
        let mut fp1 = FingerprintAccumulator::new("k");
        let mut fp2 = FingerprintAccumulator::new("k");
        let first = classify_content_with_model(
            "a.log",
            log.as_bytes(),
            false,
            &scan,
            Some(&model),
            &mut fp1,
        );
        let second_log = format!("{log}\nanother line");
        let second = classify_content_with_model(
            "b.log",
            second_log.as_bytes(),
            false,
            &scan,
            Some(&model),
            &mut fp2,
        );
        assert!(first.locations.iter().any(|l| l
            .classifications
            .iter()
            .any(|c| c.found.data_type_id == "person-name")));
        assert!(!second.locations.iter().any(|l| l
            .classifications
            .iter()
            .any(|c| c.found.data_type_id == "person-name")));
        assert_eq!(
            get_model_warnings(Some(&model), CONTENT_STORE_KEY),
            vec![
                "Names and street addresses were looked for in 1 of 2 free-text values: this store's 1 second of model time ran out."
            ]
        );
    }
}
