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
    let fingerprints: Vec<Vec<String>> = question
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
        fingerprints: fingerprints.concat(),
    })
}

/// A fingerprint, or none for anything a page would not have written as one. Where a number in
/// it is read as another one here, its text with that number follows, which a monitor's step has.
fn read_fingerprint(text: &Value) -> Option<Vec<String>> {
    type Texts = Vec<String>;
    type Fingerprint = (String, String, Texts, Texts, Texts, Texts, Texts, Texts);
    let text = text
        .as_str()
        .filter(|text| js::length(text) <= MAX_FINGERPRINT_LENGTH)?;
    let mut fingerprint: Fingerprint = serde_json::from_str(text).ok()?;
    let conditions = &mut fingerprint.6;
    let asked = conditions.clone();
    for condition in conditions.iter_mut() {
        let parts: Vec<String> = condition.split('|').map(number_as_read).collect();
        *condition = parts.join("|");
    }
    let mut texts = vec![text.to_string()];
    if *conditions != asked {
        conditions.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        texts.push(serde_json::to_string(&fingerprint).ok()?);
    }
    Some(texts)
}

/// A number that JavaScript wrote, as it is once it was read from JSON here. That can lose the
/// last of 17 digits: `0.1 * 1.1`, or 0.11000000000000001, is 0.11 in a monitor's steps.
fn number_as_read(text: &str) -> String {
    let written = |number: f64| js::to_string(&Value::from(number));
    match (text.parse(), serde_json::from_str(text)) {
        (Ok(exact), Ok(read)) if written(exact) == text => written(read),
        _ => text.to_string(),
    }
}

/// The monitor that covers each question that has one, by the question's key: the first of
/// `monitors`, which come by name, with a step that watches what the question asks about.
pub fn compute_recommendation_coverage(
    questions: &[RecommendationQuestion],
    monitors: &[MonitorRecord],
) -> Map<String, Value> {
    let mut watched: HashMap<&str, HashMap<String, &str>> = HashMap::new();
    for monitor in monitors {
        let of_type = watched.entry(&monitor.monitor_type).or_default();
        let steps = monitor_steps(monitor.monitor_steps.as_ref());
        for fingerprint in steps.iter().filter_map(step_fingerprint) {
            of_type.entry(fingerprint).or_insert(&monitor.id);
        }
    }
    questions
        .iter()
        .filter_map(|question| {
            let of_type = watched.get(question.monitor_type.as_str())?;
            let monitor = question
                .fingerprints
                .iter()
                .find_map(|fingerprint| of_type.get(fingerprint))?;
            Some((question.key.clone(), Value::from(*monitor)))
        })
        .collect()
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
