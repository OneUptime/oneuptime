//! A row of OneUptime Health > Instance Logs (`InstanceHealthLog`), as the server
//! writes one (Node's `InstanceHealthLogService.create` with `InstanceHealthLogWords`,
//! #12803): its sentence in English in `message`, as the server's log says it, and the
//! template and values it was written from (`messageTemplate`, `messageValues`), which
//! the Admin Dashboard writes in its reader's language. Rows are only added, never
//! changed.
//!
//! A value is text or a number, drawn as it is; a term (`{translatableTerm,
//! inSentence}`, [`term`]), translated with the sentence; or a sentence of its own
//! (`{template, values}`, such as [`who`]), written first.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::health_catalogue::{catalogue, fill_template};

/// An entry of Instance Logs, as it is written.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceHealthLogEntry {
    /// What it records (`InstanceHealthLogEventType`), such as `"LogLevelRaised"`.
    pub event_type: &'static str,
    /// How it went (`InstanceHealthLogStatus`): `"Succeeded"` or `"Failed"`.
    pub status: &'static str,
    /// Its sentence: one of `InstanceHealthLogWords`' templates.
    pub template: String,
    /// The values that fill it (`getInstanceHealthLogColumns`).
    pub values: Map<String, Value>,
    /// What it is about, for the master admin who opens it.
    pub metadata: Value,
    /// When what it records was over, where it is.
    pub completed_at: Option<DateTime<Utc>>,
}

impl InstanceHealthLogEntry {
    /// Its sentence in English (`getInstanceHealthLogEnglish`): its `message`, and the
    /// line the server's log says.
    pub fn message(&self) -> String {
        english(&self.template, &self.values)
    }

    /// Adds it to Instance Logs, with a time-ordered id as the model's are
    /// (`@TimeOrderedIds()`).
    ///
    /// # Errors
    ///
    /// When PostgreSQL does not take it.
    pub async fn write(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "InstanceHealthLog"
               ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
                "messageTemplate", "messageValues", "metadata", "completedAt", "createdByActorType")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8, 'System')"#,
        )
        .bind(Uuid::now_v7())
        .bind(self.event_type)
        .bind(self.status)
        .bind(self.message())
        .bind(&self.template)
        .bind(Value::Object(self.values.clone()))
        .bind(&self.metadata)
        .bind(self.completed_at)
        .execute(pool)
        .await
        .map(|_| ())
    }
}

/// Who did it, as a sentence starts with them (`getInstanceHealthLogWho`): master admin
/// `<id>`, or a master admin when the server could not name them.
pub fn who(user_id: Option<&str>) -> Value {
    let catalogue = catalogue();
    match user_id.filter(|id| !id.is_empty()) {
        Some(user_id) => json!({
            "template": catalogue.word("instanceHealthLogWho.masterAdmin"),
            "values": { "userId": user_id },
        }),
        None => json!({ "template": catalogue.word("instanceHealthLogWho.aMasterAdmin") }),
    }
}

/// A term, translated with the sentence it goes into (`getInstanceHealthLogTerm`):
/// `in_sentence` for one cased for the middle of a sentence.
pub fn term(text: &str, in_sentence: bool) -> Value {
    json!({ "translatableTerm": text, "inSentence": in_sentence })
}

/// `template` filled in English (`getInstanceHealthLogEnglish`): text and numbers as
/// they are, a term as an English sentence writes it, a sentence of its own written
/// first, and any other value left out.
pub fn english(template: &str, values: &Map<String, Value>) -> String {
    let values: BTreeMap<String, String> = values
        .iter()
        .map(|(name, value)| (name.clone(), english_value(value)))
        .collect();
    fill_template(template, &values)
}

fn english_value(value: &Value) -> String {
    let Value::Object(object) = value else {
        return match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => String::new(),
        };
    };
    if let Some(template) = object.get("template").and_then(Value::as_str) {
        let values = object
            .get("values")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return english(template, &values);
    }
    match object.get("translatableTerm").and_then(Value::as_str) {
        Some(text) if object.get("inSentence").and_then(Value::as_bool) == Some(true) => {
            in_sentence(text)
        }
        Some(text) => text.trim().to_string(),
        None => String::new(),
    }
}

/// A term as the middle of an English sentence writes it (`toSentenceTerm`): each word
/// in lower case, but for a part that keeps its own - one with a capital after its first
/// letter, as an acronym (`API`) or a name (`OneUptime`) has. Translator's list of
/// proper nouns that keep their capital (`Kubernetes`, `Slack`) names none of the terms
/// Instance Logs is written with, so it is not kept here.
fn in_sentence(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            word.split('-')
                .map(|part| {
                    if part.chars().skip(1).any(char::is_uppercase) {
                        part.to_string()
                    } else {
                        part.to_lowercase()
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn who_did_it_is_a_sentence_of_its_own() {
        assert_eq!(
            who(Some("admin-1")),
            json!({ "template": "Master admin {{userId}}", "values": { "userId": "admin-1" } })
        );
        assert_eq!(who(None), json!({ "template": "A master admin" }));
        assert_eq!(who(Some("")), json!({ "template": "A master admin" }));
    }

    #[test]
    fn a_sentence_is_written_in_english_as_node_writes_it() {
        let filled = english(
            "{{who}} raised the log level of {{service}} to {{level}} in {{minutes}} minutes{{nothing}}.",
            &values(json!({
                "who": who(Some("admin-1")),
                "service": term("the global Runner", true),
                "level": "DEBUG",
                "minutes": 15,
                "nothing": null,
            })),
        );
        assert_eq!(
            filled,
            "Master admin admin-1 raised the log level of the global runner to DEBUG in 15 minutes."
        );
        // A term not cased for a sentence goes in as it is written, trimmed.
        assert_eq!(
            english(
                "ran {{action}}",
                &values(json!({ "action": term(" Turn on pruning ", false) }))
            ),
            "ran Turn on pruning"
        );
    }

    #[test]
    fn a_term_in_a_sentence_keeps_only_the_capitals_of_its_own() {
        assert_eq!(in_sentence("the global Runner"), "the global runner");
        assert_eq!(in_sentence("API Keys"), "API keys");
        assert_eq!(
            in_sentence("OneUptime  Health-Check"),
            "OneUptime health-check"
        );
        assert_eq!(in_sentence("the telemetry writer"), "the telemetry writer");
    }
}
