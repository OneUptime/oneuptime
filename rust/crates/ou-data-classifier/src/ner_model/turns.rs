//! Round-robin turn tracking so every table, container, or object gets its turn at a content
//! scan's model time (Node's `Model/ModelTurns.ts`).

use super::budget::ModelStoreBudget;
use super::scan::{ModelScanContext, CONTENT_STORE_KEY};
use serde_json::{json, Map, Value};

/// Key of the model's turn inside a store's `contentScanState` JSON object.
pub const MODEL_TURN_STATE_KEY: &str = "model";

/// Longest table/container name stored as a resume marker.
const MAX_RESUME_NAME_LENGTH: usize = 512;

/// Reads where the model's turn should start in a store's next content scan (`readModelResumeAt`).
pub fn read_model_resume_at(state: Option<&Value>) -> Option<String> {
    let turn = state?.as_object()?.get(MODEL_TURN_STATE_KEY)?.as_object()?;
    let resume_at = turn.get("resumeAt")?.as_str()?;
    if !resume_at.is_empty() && resume_at.len() <= MAX_RESUME_NAME_LENGTH {
        Some(resume_at.to_string())
    } else {
        None
    }
}

/// Returns a copy of `state` updated with `resume_at`, or removing the model turn key when
/// `resume_at` is `None` or overlength (`withModelResumeAt`).
pub fn with_model_resume_at(state: Option<&Value>, resume_at: Option<&str>) -> Value {
    let mut next: Map<String, Value> = state
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    match resume_at {
        Some(name) if !name.is_empty() && name.len() <= MAX_RESUME_NAME_LENGTH => {
            next.insert(
                MODEL_TURN_STATE_KEY.to_string(),
                json!({ "resumeAt": name }),
            );
        }
        _ => {
            next.remove(MODEL_TURN_STATE_KEY);
        }
    }

    Value::Object(next)
}

/// Rotates `items` so scanning starts at `resume_at` (or the first item sorting after it if gone),
/// wrapping around to earlier items (`rotateForModel`).
pub fn rotate_for_model<T, F>(items: &[T], name_of: F, resume_at: Option<&str>) -> Vec<T>
where
    T: Clone,
    F: Fn(&T) -> &str,
{
    let Some(resume_at) = resume_at else {
        return items.to_vec();
    };
    if items.len() < 2 {
        return items.to_vec();
    }

    let start = items
        .iter()
        .position(|item| name_of(item) == resume_at)
        .or_else(|| items.iter().position(|item| name_of(item) > resume_at));

    match start {
        Some(idx) if idx > 0 => {
            let mut rotated = Vec::with_capacity(items.len());
            rotated.extend_from_slice(&items[idx..]);
            rotated.extend_from_slice(&items[..idx]);
            rotated
        }
        _ => items.to_vec(),
    }
}

/// Result of completing one item's turn (`ModelTurnTracker.end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelTurnEnd {
    pub had_text: bool,
    pub is_read_whole: bool,
}

/// Tracks which tables/containers the model finished whole during one scan and computes where the
/// next scan's turn starts (`ModelTurnTracker`).
#[derive(Debug)]
pub struct ModelTurnTracker {
    budget: Option<ModelStoreBudget>,
    previous: Option<String>,
    first: Option<String>,
    resume_at: Option<String>,
    read_before: usize,
    to_read_before: usize,
}

impl ModelTurnTracker {
    /// Creates a tracker for `model` starting from `previous` (from [`read_model_resume_at`]).
    pub fn new(model: Option<&ModelScanContext>, previous: Option<String>) -> Self {
        Self {
            budget: model.map(|m| m.budget.for_store(CONTENT_STORE_KEY)),
            previous,
            first: None,
            resume_at: None,
            read_before: 0,
            to_read_before: 0,
        }
    }

    /// Whether the model is active and turns are being tracked.
    pub fn is_turning(&self) -> bool {
        self.budget.is_some()
    }

    /// Call before handing an item's free text to the model.
    pub fn begin(&mut self) {
        if let Some(budget) = &self.budget {
            self.read_before = budget.values_read();
            self.to_read_before = budget.values_to_read();
        }
    }

    /// Call after an item finishes to record whether the model read all of its free text.
    pub fn end(&mut self, name: &str, next_name: Option<&str>) -> ModelTurnEnd {
        let Some(budget) = &self.budget else {
            return ModelTurnEnd {
                had_text: false,
                is_read_whole: true,
            };
        };

        let handed = budget.values_to_read().saturating_sub(self.to_read_before);
        let read = budget.values_read().saturating_sub(self.read_before);
        if handed == 0 {
            return ModelTurnEnd {
                had_text: false,
                is_read_whole: true,
            };
        }

        let is_first = self.first.is_none();
        if is_first {
            self.first = Some(name.to_string());
        }

        let is_read_whole = read >= handed;
        if !is_read_whole && self.resume_at.is_none() {
            self.resume_at = Some(
                if is_first {
                    next_name.unwrap_or(name)
                } else {
                    name
                }
                .to_string(),
            );
        }

        ModelTurnEnd {
            had_text: true,
            is_read_whole,
        }
    }

    /// Records an item the scan never reached (due to time/byte limits).
    pub fn not_reached(&mut self, name: &str) {
        if self.budget.is_some() && self.resume_at.is_none() {
            self.resume_at = Some(name.to_string());
        }
    }

    /// Where the next scan's model should start (`nextResumeAt`).
    pub fn next_resume_at(&self) -> Option<String> {
        let budget = self.budget.as_ref()?;
        if budget.unavailable_reason().is_some() {
            return self.previous.clone();
        }
        self.resume_at.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ner_model::budget::{BudgetScope, ModelBudget};
    use crate::ner_model::recognizer::UnavailableRecognizer;
    use std::sync::Arc;

    fn model_of(budget: ModelBudget) -> ModelScanContext {
        ModelScanContext {
            recognizer: Arc::new(UnavailableRecognizer::new("unused")),
            budget,
        }
    }

    fn hand(budget: &ModelBudget, to_read: usize, read: usize) {
        budget
            .for_store(CONTENT_STORE_KEY)
            .note_values(to_read, read);
    }

    #[test]
    fn read_and_write_model_resume_at_state() {
        let initial = json!({ "etags": { "a.csv": { "etag": "1" } } });
        let state = with_model_resume_at(Some(&initial), Some("public.orders"));
        assert_eq!(
            state,
            json!({
                "etags": { "a.csv": { "etag": "1" } },
                "model": { "resumeAt": "public.orders" }
            })
        );
        assert_eq!(
            read_model_resume_at(Some(&state)),
            Some("public.orders".to_string())
        );

        assert_eq!(with_model_resume_at(None, None), json!({}));
        assert_eq!(
            with_model_resume_at(
                Some(&json!({ "model": { "resumeAt": "public.orders" }, "x": 1 })),
                None
            ),
            json!({ "x": 1 })
        );

        let too_long = "x".repeat(513);
        for bad in [
            json!({ "model": "public.orders" }),
            json!({ "model": ["public.orders"] }),
            json!({ "model": { "resumeAt": 42 } }),
            json!({ "model": { "resumeAt": "" } }),
            json!({ "model": { "resumeAt": too_long } }),
        ] {
            assert_eq!(read_model_resume_at(Some(&bad)), None);
        }
        assert_eq!(
            with_model_resume_at(Some(&json!({})), Some(&too_long)),
            json!({})
        );
    }

    #[test]
    fn rotate_for_model_handles_exact_gone_and_edge_cases() {
        let tables = ["a.one", "a.two", "b.one", "b.two", "c.one"];
        let names = |r: Option<&str>| rotate_for_model(&tables, |s| *s, r);

        assert_eq!(
            names(Some("b.one")),
            vec!["b.one", "b.two", "c.one", "a.one", "a.two"]
        );
        assert_eq!(
            names(Some("c.one")),
            vec!["c.one", "a.one", "a.two", "b.one", "b.two"]
        );
        assert_eq!(names(None), tables);
        assert_eq!(names(Some("a.one")), tables);
        assert_eq!(
            names(Some("a.u")),
            vec!["b.one", "b.two", "c.one", "a.one", "a.two"]
        );
        assert_eq!(names(Some("zz.last")), tables);
        assert_eq!(
            rotate_for_model(&["only"], |s| *s, Some("only")),
            vec!["only"]
        );
        assert_eq!(
            rotate_for_model(&[] as &[&str], |s| *s, Some("x")),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn turn_tracker_matches_node_rules() {
        // Off: nothing turns.
        let mut off = ModelTurnTracker::new(None, Some("public.orders".to_string()));
        off.begin();
        assert_eq!(
            off.end("public.orders", None),
            ModelTurnEnd {
                had_text: false,
                is_read_whole: true
            }
        );
        off.not_reached("public.users");
        assert!(!off.is_turning());
        assert_eq!(off.next_resume_at(), None);

        // First partial table after a completed one becomes next resumeAt.
        let b1 = ModelBudget::for_scope(BudgetScope::Content);
        let m1 = model_of(b1.clone());
        let mut t1 = ModelTurnTracker::new(Some(&m1), None);
        t1.begin();
        hand(&b1, 4, 4);
        t1.end("public.a", Some("public.b"));
        t1.begin();
        assert_eq!(
            t1.end("public.empty", Some("public.b")),
            ModelTurnEnd {
                had_text: false,
                is_read_whole: true
            }
        );
        t1.begin();
        hand(&b1, 5, 2);
        assert_eq!(
            t1.end("public.b", Some("public.c")),
            ModelTurnEnd {
                had_text: true,
                is_read_whole: false
            }
        );
        t1.begin();
        hand(&b1, 3, 0);
        t1.end("public.c", Some("public.a"));
        assert_eq!(t1.next_resume_at(), Some("public.b".to_string()));

        // First table with text that couldn't finish passes turn to the next table.
        let b2 = ModelBudget::for_scope(BudgetScope::Content);
        let m2 = model_of(b2.clone());
        let mut t2 = ModelTurnTracker::new(Some(&m2), Some("public.big".to_string()));
        t2.begin();
        t2.end("public.ids", Some("public.big"));
        t2.begin();
        hand(&b2, 100, 40);
        t2.end("public.big", Some("public.next"));
        assert_eq!(t2.next_resume_at(), Some("public.next".to_string()));

        // Unavailable model keeps previous turn untouched.
        let b3 = ModelBudget::for_scope(BudgetScope::Content);
        let m3 = model_of(b3.clone());
        let mut t3 = ModelTurnTracker::new(Some(&m3), Some("public.c".to_string()));
        t3.begin();
        b3.for_store(CONTENT_STORE_KEY)
            .note_unavailable("the model could not start on this server", 3);
        t3.end("public.c", Some("public.a"));
        assert_eq!(t3.next_resume_at(), Some("public.c".to_string()));
    }
}
