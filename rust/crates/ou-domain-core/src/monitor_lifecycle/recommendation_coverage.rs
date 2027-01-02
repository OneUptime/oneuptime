//! Which monitor of a project covers each recommendation a page asks about, so that what exists
//! already is not offered again (`MonitorRecommendationCoverageQuestions.ts`).

use crate::state::MonitorRecord;
use crate::DomainError;
use ou_model_hooks::js;
use ou_model_hooks::monitor_fingerprint::{monitor_steps, step_fingerprint};
use serde_json::{Map, Value};
use std::collections::HashMap;

const MAX_QUESTIONS: usize = 500;
const MAX_KEY_LENGTH: usize = 512;
const MAX_FINGERPRINTS: usize = 10;
const MAX_FINGERPRINT_LENGTH: usize = 20_000;

/// One recommendation a page asks about.
#[derive(Debug, Clone)]
pub struct RecommendationQuestion {
    /// What the page calls it in the answer.
    pub key: String,
    /// The type of the monitors that can cover it.
    pub monitor_type: String,
    /// What a monitor that covers it watches ([`step_fingerprint`]): the monitor it would make
    /// now first, then those it made in older versions.
    pub fingerprints: Vec<String>,
}

fn refused(problem: &str) -> DomainError {
    DomainError::BadData(problem.to_string())
}

/// The questions of `POST /monitor/recommendation-coverage`, or what is wrong with them.
pub fn parse_recommendation_questions(
    payload: &Map<String, Value>,
) -> Result<Vec<RecommendationQuestion>, DomainError> {
    let questions = payload
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            refused("Send questions as a list of the recommendations you are asking about.")
        })?;
    if questions.len() > MAX_QUESTIONS {
        return Err(refused("Ask about at most 500 recommendations at once."));
    }
    questions.iter().map(parse_question).collect()
}

fn parse_question(question: &Value) -> Result<RecommendationQuestion, DomainError> {
    let text = |field: &str| {
        question
            .get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let key = text("key")
        .filter(|key| js::length(key) <= MAX_KEY_LENGTH)
        .ok_or_else(|| {
            refused("Each recommendation asked about needs a key of at most 512 characters.")
        })?;
    let monitor_type = text("monitorType").ok_or_else(|| {
        refused("Each recommendation asked about needs the type of monitor that would cover it.")
    })?;
    let fingerprints = question
        .get("fingerprints")
        .and_then(Value::as_array)
        .filter(|texts| (1..=MAX_FINGERPRINTS).contains(&texts.len()))
        .and_then(|texts| texts.iter().map(read_fingerprint).collect())
        .ok_or_else(|| {
            refused("Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them.")
        })?;
    Ok(RecommendationQuestion {
        key,
        monitor_type,
        fingerprints,
    })
}

/// A fingerprint, or none for anything a page would not have written as one.
fn read_fingerprint(text: &Value) -> Option<String> {
    type Texts = Vec<String>;
    type Fingerprint = (String, String, Texts, Texts, Texts, Texts, Texts, Texts);
    let text = text
        .as_str()
        .filter(|text| js::length(text) <= MAX_FINGERPRINT_LENGTH)?;
    serde_json::from_str::<Fingerprint>(text).ok()?;
    Some(text.to_string())
}

/// Which monitor covers each question: the first it is shown with a step that watches what the
/// question asks about. Of the monitors it keeps nothing else, as what they check can be long.
#[derive(Debug)]
pub struct RecommendationCoverage<'a> {
    questions: &'a [RecommendationQuestion],
    /// For each type of monitor asked about, what is asked about it and the monitor that
    /// watches it.
    watched: HashMap<&'a str, HashMap<&'a str, Option<String>>>,
}

impl<'a> RecommendationCoverage<'a> {
    /// The coverage of `questions`, before any monitor is seen.
    pub fn of(questions: &'a [RecommendationQuestion]) -> Self {
        let mut watched: HashMap<&str, HashMap<&str, Option<String>>> = HashMap::new();
        for question in questions {
            let asked = question.fingerprints.iter();
            watched
                .entry(&question.monitor_type)
                .or_default()
                .extend(asked.map(|fingerprint| (fingerprint.as_str(), None)));
        }
        Self { questions, watched }
    }

    /// The types of the monitors that can cover a question.
    pub fn monitor_types(&self) -> Vec<&'a str> {
        self.watched.keys().copied().collect()
    }

    /// Takes in what `monitor` watches. Monitors come by name.
    pub fn see(&mut self, monitor: &MonitorRecord) {
        let Some(asked) = self.watched.get_mut(monitor.monitor_type.as_str()) else {
            return;
        };
        let steps = monitor_steps(monitor.monitor_steps.as_ref());
        for fingerprint in steps.iter().filter_map(step_fingerprint) {
            if let Some(covered_by) = asked.get_mut(fingerprint.as_str()) {
                covered_by.get_or_insert_with(|| monitor.id.clone());
            }
        }
    }

    /// The monitor that covers each question that has one, by the question's key.
    pub fn covered(&self) -> Map<String, Value> {
        self.questions
            .iter()
            .filter_map(|question| {
                let asked = self.watched.get(question.monitor_type.as_str())?;
                let monitor = question
                    .fingerprints
                    .iter()
                    .find_map(|fingerprint| asked.get(fingerprint.as_str())?.as_deref())?;
                Some((question.key.clone(), Value::from(monitor)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FINGERPRINT: &str = r#"["web-1","hostMonitor",[],[],[],[],[],[]]"#;

    fn asked(questions: Value) -> Result<Vec<RecommendationQuestion>, DomainError> {
        let mut payload = Map::new();
        payload.insert("questions".to_string(), questions);
        parse_recommendation_questions(&payload)
    }

    fn question(changes: Value) -> Value {
        let mut question =
            json!({ "key": "k", "monitorType": "Host", "fingerprints": [FINGERPRINT] });
        if let (Some(question), Value::Object(changes)) = (question.as_object_mut(), changes) {
            question.extend(changes);
        }
        question
    }

    #[test]
    fn questions_are_read_as_the_pages_send_them() -> Result<(), DomainError> {
        let key = "ü".repeat(MAX_KEY_LENGTH);
        let named = format!(
            r#"["{}","hostMonitor",[],[],[],[],[],[]]"#,
            "名".repeat(19_900)
        );
        let read = asked(json!([
            question(json!({ "key": key, "fingerprints": [FINGERPRINT, named] })),
            question(json!({ "fingerprints": vec![FINGERPRINT; MAX_FINGERPRINTS] })),
        ]))?;
        assert_eq!(read[0].key, key);
        assert_eq!(read[0].monitor_type, "Host");
        assert_eq!(read[0].fingerprints, [FINGERPRINT.to_string(), named]);
        assert_eq!(read[1].fingerprints.len(), MAX_FINGERPRINTS);
        assert!(asked(json!(vec![question(json!({})); MAX_QUESTIONS])).is_ok());
        Ok(())
    }

    #[test]
    fn a_question_that_cannot_be_read_is_refused_with_the_reason() {
        let refuses = |questions: Value, reason: &str| {
            let said = asked(questions.clone()).err().map(|e| e.to_string());
            let said = said.unwrap_or_default();
            assert!(said.contains(reason), "{questions}: {said}");
        };
        for no_list in [json!(null), json!({}), json!("k")] {
            refuses(no_list, "Send questions as a list of the recommendations");
        }
        let too_many = json!(vec![question(json!({})); MAX_QUESTIONS + 1]);
        refuses(too_many, "Ask about at most 500 recommendations at once.");
        refuses(json!([123]), "needs a key of at most 512 characters.");
        for key in [json!(null), json!(""), json!("x".repeat(513))] {
            let asked = json!([question(json!({ "key": key }))]);
            refuses(asked, "needs a key of at most 512 characters.");
        }
        for monitor_type in [json!(null), json!(""), json!(3)] {
            let asked = json!([question(json!({ "monitorType": monitor_type }))]);
            refuses(asked, "needs the type of monitor that would cover it.");
        }
        let too_long = format!(r#"["{}","",[],[],[],[],[],[]]"#, "x".repeat(20_000));
        for fingerprints in [
            json!(null),
            json!([]),
            json!(vec![FINGERPRINT; MAX_FINGERPRINTS + 1]),
            json!([42]),
            json!(["web-1"]),
            json!([r#"["web-1","hostMonitor",[],[]]"#]),
            json!([r#"["web-1","hostMonitor","","","","","",""]"#]),
            json!([FINGERPRINT, too_long]),
        ] {
            let asked = json!([question(json!({ "fingerprints": fingerprints }))]);
            refuses(asked, "needs between 1 and 10 fingerprints");
        }
    }
}
