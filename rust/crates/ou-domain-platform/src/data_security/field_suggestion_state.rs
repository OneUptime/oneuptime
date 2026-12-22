//! A store's fields no detector placed, and what OneUptime AI said of them
//! (`DataStore.fieldSuggestionState`, Node's `Server/Utils/DataSecurity/FieldSuggestionState.ts`
//! at `9d77202ce4e`).

use super::ai::facts::sha256_hex;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_data_classifier::unplaced_fields::{
    read_unplaced_fields, unplaced_field_signature, UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN,
};
use ou_database_agent::js::utf16_prefix;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// How long an answer stands before the field is asked about again
/// (`FIELD_ANSWER_LIFETIME_IN_DAYS`).
pub const FIELD_ANSWER_LIFETIME_IN_DAYS: i64 = 30;
/// The most answers a store keeps, newest first (`MAX_FIELD_ANSWERS`).
pub const MAX_FIELD_ANSWERS: usize = 500;
/// The longest reason a stored answer keeps (`MAX_STORED_REASON_LENGTH`).
const MAX_STORED_REASON_LENGTH: usize = 300;

/// Known `DataStoreLocationKind` values accepted when reading pending unplaced fields.
const LOCATION_KINDS: &[&str] = &[
    "Column",
    "Field",
    "Object",
    "File",
    "Log attribute",
    "Log body",
    "Span attribute",
    "Span event",
    "Exception",
    "AI prompt",
    "AI completion",
    "Metric",
    "Session",
];

/// One standing answer for an unplaced field (`FieldAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldAnswer {
    /// When OneUptime AI answered, as an ISO date.
    pub at: String,
    /// The data type it named; `None` when it named none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_type_id: Option<String>,
    /// Why it named that type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Stored `DataStore.fieldSuggestionState` (`FieldSuggestionState`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldSuggestionState {
    /// Fields the last scan could not place.
    pub pending: Vec<UnplacedField>,
    /// When the scan that left the pending fields finished, as an ISO date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned_at: Option<String>,
    /// OneUptime AI's answers keyed by [`get_field_answer_key`].
    pub answers: BTreeMap<String, FieldAnswer>,
}

/// `getFieldAnswerKey`: first 32 hex chars of SHA-256 of `unplaced_field_signature(field)`.
pub fn get_field_answer_key(field: &UnplacedField) -> String {
    sha256_hex(&unplaced_field_signature(field))[..32].to_string()
}

fn read_iso_date(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    if text.len() > 40 {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|_| text.to_string())
}

fn read_answer(value: &Value) -> Option<FieldAnswer> {
    let raw = value.as_object()?;
    let at = read_iso_date(raw.get("at"))?;
    let mut answer = FieldAnswer {
        at,
        data_type_id: None,
        reason: None,
    };
    if let Some(id) = raw
        .get("dataTypeId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 100)
    {
        answer.data_type_id = Some(id.to_string());
        if let Some(reason) = raw.get("reason").and_then(Value::as_str) {
            answer.reason = Some(utf16_prefix(reason, MAX_STORED_REASON_LENGTH).to_string());
        }
    }
    Some(answer)
}

/// `readFieldSuggestionState`: defensive reader for `DataStore.fieldSuggestionState`.
pub fn read_field_suggestion_state(value: Option<&Value>) -> FieldSuggestionState {
    let Some(raw) = value.and_then(Value::as_object) else {
        return FieldSuggestionState::default();
    };
    let mut answers = BTreeMap::new();
    if let Some(raw_answers) = raw.get("answers").and_then(Value::as_object) {
        for (key, entry) in raw_answers {
            if answers.len() >= MAX_FIELD_ANSWERS {
                break;
            }
            if !key.is_empty() && key.len() <= 64 {
                if let Some(answer) = read_answer(entry) {
                    answers.insert(key.clone(), answer);
                }
            }
        }
    }
    let pending = raw
        .get("pending")
        .map(|pending| read_unplaced_fields(pending, |kind| LOCATION_KINDS.contains(&kind)))
        .unwrap_or_default();
    FieldSuggestionState {
        pending,
        scanned_at: read_iso_date(raw.get("scannedAt")),
        answers,
    }
}

/// `keepStandingAnswers`: answers still standing at `now`, newest [`MAX_FIELD_ANSWERS`] kept.
pub fn keep_standing_answers(
    answers: &BTreeMap<String, FieldAnswer>,
    now: DateTime<Utc>,
) -> BTreeMap<String, FieldAnswer> {
    let oldest = now - Duration::days(FIELD_ANSWER_LIFETIME_IN_DAYS);
    let mut standing: Vec<(&String, &FieldAnswer, i64)> = answers
        .iter()
        .filter_map(|(key, answer)| {
            let at = DateTime::parse_from_rfc3339(&answer.at)
                .ok()?
                .with_timezone(&Utc);
            (at >= oldest && at <= now).then_some((key, answer, at.timestamp_millis()))
        })
        .collect();
    standing.sort_by_key(|a| std::cmp::Reverse(a.2));
    standing
        .into_iter()
        .take(MAX_FIELD_ANSWERS)
        .map(|(k, v, _)| (k.clone(), v.clone()))
        .collect()
}

/// `toStoredFieldSuggestionState`: serializes state cleanly for `DataStore.fieldSuggestionState`.
pub fn to_stored_field_suggestion_state(state: &FieldSuggestionState) -> Value {
    let mut map = Map::new();
    let pending: Vec<&UnplacedField> = state
        .pending
        .iter()
        .take(MAX_UNPLACED_FIELDS_PER_SCAN)
        .collect();
    map.insert("pending".to_string(), json!(pending));
    map.insert("answers".to_string(), json!(state.answers));
    if let Some(scanned_at) = &state.scanned_at {
        map.insert("scannedAt".to_string(), json!(scanned_at));
    }
    Value::Object(map)
}

/// `withPendingFields`: replaces `pending` after a scan while preserving standing `answers`.
pub fn with_pending_fields(
    previous: Option<&Value>,
    pending: &[UnplacedField],
    scanned_at: DateTime<Utc>,
) -> Value {
    let prev = read_field_suggestion_state(previous);
    let next = FieldSuggestionState {
        pending: pending.to_vec(),
        scanned_at: Some(scanned_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        answers: keep_standing_answers(&prev.answers, scanned_at),
    };
    to_stored_field_suggestion_state(&next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_data_classifier::unplaced_fields::UnplacedValueShape;

    #[test]
    fn keeps_standing_answers_and_replaces_pending() {
        let now = Utc::now();
        let fresh = (now - Duration::days(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
        let expired = (now - Duration::days(45)).to_rfc3339_opts(SecondsFormat::Millis, true);
        let prev = json!({
            "pending": [],
            "answers": {
                "k1": { "at": fresh, "dataTypeId": "email", "reason": "looks like email" },
                "k2": { "at": expired, "dataTypeId": "phone" }
            }
        });
        let field = UnplacedField {
            location: "public.users.policy_no".to_string(),
            location_kind: "Column".to_string(),
            neighbours: vec!["email".to_string()],
            shapes: vec![UnplacedValueShape {
                shape: "AA-999999".to_string(),
                share: 1.0,
            }],
            value_count: 10,
            average_length: 9.0,
        };
        let next_json = with_pending_fields(Some(&prev), &[field], now);
        let next = read_field_suggestion_state(Some(&next_json));
        assert_eq!(next.pending.len(), 1);
        assert!(next.answers.contains_key("k1"));
        assert!(!next.answers.contains_key("k2"));
    }
}
