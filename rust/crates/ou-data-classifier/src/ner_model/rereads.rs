//! Re-reading a model-made finding's records after its scan (Node's `Model/ModelRereads.ts`).
//!
//! Used by Telemetry Finding Occurrences ("Show the records it was seen in"), Scrub Rule Proof,
//! and Code-Fix Leak Verification.

use super::budget::{BudgetScope, ModelBudget, ModelStoreBudget};
use super::recognizer::{
    get_name_address_recognizer, recognize_as_written, EntityRecognizer, LoadOptions,
    RecognizerAvailability,
};
use crate::field_classifier::ModelRecognitions;
use crate::field_value::FieldValue;
use crate::js::JsString;
use crate::recognized_entity::RecognizedEntity;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

/// Store key used for a re-read's single budget slice.
pub const REREAD_STORE_KEY: &str = "reread";

/// Holds the names-and-addresses model and accumulated recognitions for re-reading one finding's
/// records (`ModelRereads`).
pub struct ModelRereads {
    recognizer: Option<Arc<dyn EntityRecognizer>>,
    budget: ModelStoreBudget,
    found: HashMap<String, Vec<RecognizedEntity>>,
    given: HashSet<String>,
    reason: Option<String>,
}

impl fmt::Debug for ModelRereads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelRereads")
            .field("is_available", &self.is_available())
            .field("values_read", &self.values_read())
            .field("values_not_read", &self.values_not_read())
            .field("reason", &self.reason)
            .finish()
    }
}

impl ModelRereads {
    /// Builds a re-read session from an optional recognizer, unavailable reason, and budget.
    pub fn new(
        recognizer: Option<Arc<dyn EntityRecognizer>>,
        unavailable_reason: Option<String>,
        budget: Option<ModelBudget>,
    ) -> Self {
        let reason = if recognizer.is_some() {
            None
        } else {
            Some(
                unavailable_reason
                    .unwrap_or_else(|| "the model could not start on this server".to_string()),
            )
        };
        let store_budget = budget
            .unwrap_or_else(|| ModelBudget::for_scope(BudgetScope::Reread))
            .for_store(REREAD_STORE_KEY);
        Self {
            recognizer,
            budget: store_budget,
            found: HashMap::new(),
            given: HashSet::new(),
            reason,
        }
    }

    /// Creates a [`ModelRereads`] for a finding made by the model, or `None` for any other finding
    /// (`ModelRereads.forFinding`).
    pub fn for_finding(is_found_by_model: bool, budget: Option<ModelBudget>) -> Option<Self> {
        Self::for_finding_with(is_found_by_model, budget, || {
            get_name_address_recognizer(LoadOptions::default())
        })
    }

    /// Creates a [`ModelRereads`] using an injected recognizer provider (for tests).
    pub fn for_finding_with<F>(
        is_found_by_model: bool,
        budget: Option<ModelBudget>,
        get_recognizer: F,
    ) -> Option<Self>
    where
        F: FnOnce() -> RecognizerAvailability,
    {
        if !is_found_by_model {
            return None;
        }
        match get_recognizer() {
            RecognizerAvailability::Available(recognizer) => {
                Some(Self::new(Some(recognizer), None, budget))
            }
            RecognizerAvailability::Unavailable { reason } => Some(Self::new(
                None,
                Some(format!("{reason} on this server")),
                budget,
            )),
        }
    }

    /// Why the model cannot read here, or `None` when it is available.
    pub fn unavailable_reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Whether the model is available for reading.
    pub fn is_available(&self) -> bool {
        self.reason.is_none()
    }

    /// Whether the model's re-read time budget ran out before finishing all handed values.
    pub fn is_out_of_time(&self) -> bool {
        self.reason.is_none() && self.budget.ran_out_by().is_some()
    }

    /// Number of distinct values read whole.
    pub fn values_read(&self) -> usize {
        self.found.len()
    }

    /// Number of distinct values handed to the model that were not read whole.
    pub fn values_not_read(&self) -> usize {
        self.given.len().saturating_sub(self.found.len())
    }

    /// Hands `values` not yet seen to the model in order and retains recognized entities within
    /// the re-read time budget (`ModelRereads.read`).
    pub fn read<I, S>(&mut self, values: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut texts: Vec<String> = Vec::new();
        for value in values {
            let Some(scannable) = FieldValue::from(value.as_ref()).to_scannable() else {
                continue;
            };
            let text = scannable.to_string();
            if self.given.insert(text.clone()) {
                texts.push(text);
            }
        }

        if texts.is_empty() || self.reason.is_some() {
            return;
        }
        let Some(recognizer) = self.recognizer.as_ref() else {
            return;
        };

        if !self.budget.can_spend() {
            self.budget.note_values(texts.len(), 0);
            return;
        }

        match recognize_as_written(recognizer.as_ref(), &texts, &self.budget) {
            Ok(found) => {
                for (text, entities) in found {
                    self.found.insert(text, entities);
                }
            }
            Err(_) => {
                tracing::error!(
                    "DataSecurity: the names-and-addresses model stopped part-way through reading a finding's records again."
                );
                self.reason = Some("the model stopped part-way through this read".to_string());
            }
        }
    }

    /// Whether `value` (as a record holds it) was read whole by the model (`isRead`).
    pub fn is_read(&self, value: &str) -> bool {
        FieldValue::from(value)
            .to_scannable()
            .is_some_and(|text| self.found.contains_key(&text.to_string()))
    }

    /// Entities found in `value` placed at UTF-16 offsets in the raw (untrimmed) `value`, or
    /// `None` if `value` was not read (`entitiesIn`).
    pub fn entities_in(&self, value: &str) -> Option<Vec<RecognizedEntity>> {
        let scannable = FieldValue::from(value).to_scannable()?;
        let entities = self.found.get(&scannable.to_string())?;
        let raw_js = JsString::from(value);
        let offset = raw_js
            .as_js()
            .len()
            .saturating_sub(raw_js.as_js().trim_start().len());
        Some(
            entities
                .iter()
                .map(|entity| RecognizedEntity {
                    data_type: entity.data_type,
                    start: entity.start + offset,
                    end: entity.end + offset,
                    score: entity.score,
                })
                .collect(),
        )
    }
}

impl ModelRecognitions for ModelRereads {
    fn recognized_in(&self, text: &str) -> Option<&[RecognizedEntity]> {
        self.found.get(text).map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ner_model::budget::REREAD_MODEL_TIME_IN_MS;
    use crate::recognized_entity::RecognizedDataType;
    use std::sync::Mutex;

    const ISSUE_SENTENCE: &str = "Refund approved for Maria Gonzalez, 14 Calle Mayor, Madrid";

    struct FakeRecognizer {
        given: Mutex<Vec<String>>,
        calls: Mutex<usize>,
        ms_per_text: f64,
        fail: bool,
    }

    impl FakeRecognizer {
        fn new(ms_per_text: f64, fail: bool) -> Arc<Self> {
            Arc::new(Self {
                given: Mutex::new(Vec::new()),
                calls: Mutex::new(0),
                ms_per_text,
                fail,
            })
        }
    }

    impl EntityRecognizer for FakeRecognizer {
        fn recognize(
            &self,
            texts: &[String],
            budget: &ModelStoreBudget,
        ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
            *self.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            if self.fail {
                return Err(format!("could not read {ISSUE_SENTENCE}"));
            }
            let mut out = HashMap::new();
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
                for (phrase, dt) in [
                    ("Maria Gonzalez", RecognizedDataType::PersonName),
                    ("14 Calle Mayor", RecognizedDataType::PostalAddress),
                ] {
                    let needle: Vec<u16> = phrase.encode_utf16().collect();
                    if let Some(pos) = units.windows(needle.len()).position(|w| w == needle) {
                        entities.push(RecognizedEntity {
                            data_type: dt,
                            start: pos,
                            end: pos + needle.len(),
                            score: 0.95,
                        });
                    }
                }
                out.insert(text.clone(), entities);
            }
            budget.note_values(texts.len(), out.len());
            Ok(out)
        }
    }

    #[test]
    fn only_model_made_findings_get_rereads_and_unavailable_names_server() {
        let fake = FakeRecognizer::new(0.0, false);
        assert!(ModelRereads::for_finding_with(false, None, || {
            RecognizerAvailability::Available(Arc::clone(&fake) as Arc<dyn EntityRecognizer>)
        })
        .is_none());
        assert_eq!(*fake.calls.lock().unwrap_or_else(|e| e.into_inner()), 0);

        let unavailable =
            ModelRereads::for_finding_with(true, None, || RecognizerAvailability::Unavailable {
                reason: "the model's model_quantized.onnx is not installed".to_string(),
            });
        assert_eq!(
            unavailable.as_ref().map(ModelRereads::is_available),
            Some(false)
        );
        assert_eq!(
            unavailable
                .as_ref()
                .and_then(ModelRereads::unavailable_reason),
            Some("the model's model_quantized.onnx is not installed on this server")
        );

        let b = ModelBudget::for_scope(BudgetScope::Reread);
        assert_eq!(b.limit_ms(), REREAD_MODEL_TIME_IN_MS);
        assert_eq!(b.store_limit_ms(), REREAD_MODEL_TIME_IN_MS);
    }

    #[test]
    fn reads_trims_dedupes_places_entities_and_respects_budget_and_failure() {
        let fake = FakeRecognizer::new(0.0, false);
        let mut rereads = ModelRereads::new(
            Some(Arc::clone(&fake) as Arc<dyn EntityRecognizer>),
            None,
            None,
        );

        let padded = format!("\t  {ISSUE_SENTENCE}  ");
        rereads.read([padded.as_str(), ISSUE_SENTENCE, "", "   "]);
        rereads.read([ISSUE_SENTENCE]);

        assert_eq!(
            *fake.given.lock().unwrap_or_else(|e| e.into_inner()),
            vec![ISSUE_SENTENCE.to_string()]
        );
        assert_eq!(rereads.values_read(), 1);
        assert_eq!(rereads.values_not_read(), 0);
        assert!(rereads.is_read(ISSUE_SENTENCE));
        assert!(rereads.is_read(&padded));
        assert!(!rereads.is_read(""));

        let units: Vec<u16> = padded.encode_utf16().collect();
        let extracted: Vec<String> = rereads
            .entities_in(&padded)
            .unwrap_or_default()
            .into_iter()
            .map(|e| String::from_utf16_lossy(&units[e.start..e.end]))
            .collect();
        assert_eq!(extracted, vec!["Maria Gonzalez", "14 Calle Mayor"]);
        assert!(rereads.entities_in("never read").is_none());

        // Budget exhaustion stops calling recognizer on subsequent reads.
        let slow = FakeRecognizer::new(400.0, false);
        let mut timed = ModelRereads::new(
            Some(Arc::clone(&slow) as Arc<dyn EntityRecognizer>),
            None,
            Some(ModelBudget::new(1000.0, 1000.0)),
        );
        let values: Vec<String> = (0..6)
            .map(|i| format!("Line {i}: {ISSUE_SENTENCE}"))
            .collect();
        timed.read(&values);
        assert_eq!(timed.values_read(), 3);
        assert_eq!(timed.values_not_read(), 3);
        assert!(timed.is_out_of_time());
        let calls_after_first = *slow.calls.lock().unwrap_or_else(|e| e.into_inner());
        timed.read(["extra1", "extra2"]);
        assert_eq!(
            *slow.calls.lock().unwrap_or_else(|e| e.into_inner()),
            calls_after_first
        );
        assert_eq!(timed.values_not_read(), 5);

        // Mid-read failure marks unavailable and stops asking recognizer.
        let failing = FakeRecognizer::new(0.0, true);
        let mut bad = ModelRereads::new(
            Some(Arc::clone(&failing) as Arc<dyn EntityRecognizer>),
            None,
            None,
        );
        bad.read([ISSUE_SENTENCE]);
        bad.read(["another value"]);
        assert!(!bad.is_available());
        assert_eq!(
            bad.unavailable_reason(),
            Some("the model stopped part-way through this read")
        );
        assert_eq!(*failing.calls.lock().unwrap_or_else(|e| e.into_inner()), 1);
        assert_eq!(bad.values_not_read(), 2);
    }
}
