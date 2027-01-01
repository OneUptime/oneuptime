//! A stored production review as its reader may read it (Node's
//! `Server/Utils/CodeRepository/ProductionReview/ProductionReviewReadFilter.ts`, with
//! `ProductionReviewUtil.keepReadableIncidents` / `keepReadableSensitiveData` and
//! `ProductionReviewSensitiveDataUtil.withoutProduction`, at `9d77202ce4e`).
//!
//! A review is worked out once and kept on its task's outcome, and the Code pages draw it from
//! there. An incident on it can be made private afterwards, or deleted; and what production knows
//! of a Sensitive data point is Data Security's. So a review is held to its reader when it is
//! read, wherever the Code API serves one (a list's row, a task's page and its turns):
//!
//! - the incidents it lists are asked of the incidents themselves, as the reader, in one read
//!   for the whole answer: each one the reader may not read leaves the review, with the counts
//!   and the points of OneUptime AI's read that rest on it;
//! - a reader who may not read all of Data Security's findings reads every Sensitive data point
//!   without what production knows of it, and with the severity its own sensitivity gives it;
//! - where that left something out, the outcome's sentence is written again from what is left.
//!
//! The comment already posted on the pull request is left alone: it was the code host's. The
//! reads it is held to - the incidents, and Data Security's findings, asked as the reader - are
//! Code's (`code_task::present::keep_reviews_for_reader`).

use std::collections::HashSet;
use std::sync::LazyLock;

use ou_code_host::kind::CodeRepositoryType;
use regex_automata::meta::Regex;
use serde_json::{json, Value};

use super::composer::summarize;
use super::report::ProductionReviewReport;
use super::sensitive_report::infrastructure_severity;
use super::task_context::reviewed_pull_request;
use crate::run_transcript::is_truthy;

/// `WORD_CHARACTER`: `/[\p{L}\p{N}_]/u`.
static WORD_CHARACTER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_]$").ok());

/// `isWordCharacter`, of one UTF-16 code unit as `charAt` gives it: a lone surrogate is none.
fn is_word_unit(unit: Option<u16>) -> bool {
    let Some(character) = unit.and_then(|unit| char::from_u32(u32::from(unit))) else {
        return false;
    };
    let mut buffer = [0u8; 4];
    WORD_CHARACTER
        .as_ref()
        .is_some_and(|word| word.is_match(character.encode_utf8(&mut buffer) as &str))
}

/// A value as JavaScript's `(value || "").toString()` reads an id.
fn id_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.as_f64().is_some_and(|n| n != 0.0) => {
            number.to_string()
        }
        Some(Value::Bool(true)) => "true".to_string(),
        _ => String::new(),
    }
}

fn items_of(report: &Value) -> Vec<Value> {
    report
        .get("incidents")
        .and_then(|incidents| incidents.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `getIncidentIds`: the incidents a review lists, by id in lower case, each once.
pub fn incident_ids(report: Option<&Value>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for incident in report.map(items_of).unwrap_or_default() {
        let id = id_text(incident.get("incidentId")).to_lowercase();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn number_or_zero(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .unwrap_or(0.0)
}

/// `restsOnAny`: a point of OneUptime AI's read rests on a hidden incident - it names it by id,
/// or, written before ids were kept, its text names a hidden incident's label as a word.
fn rests_on_any(point: &Value, hidden: &[Value], hidden_ids: &HashSet<String>) -> bool {
    if let Some(ids) = point.get("incidentIds").and_then(Value::as_array) {
        return ids
            .iter()
            .any(|id| hidden_ids.contains(&id_text(Some(id)).to_lowercase()));
    }
    let text: Vec<u16> = point
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase()
        .encode_utf16()
        .collect();
    hidden.iter().any(|incident| {
        let label = incident
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let label = trim_js(label).to_lowercase();
        if label.is_empty() || !label.chars().any(|character| character.is_ascii_digit()) {
            return false;
        }
        let label: Vec<u16> = label.encode_utf16().collect();
        let mut from = 0usize;
        while let Some(at) = index_of(&text, &label, from) {
            let before = at.checked_sub(1).map(|index| text[index]);
            let after = text.get(at + label.len()).copied();
            if !is_word_unit(before) && !is_word_unit(after) {
                return true;
            }
            from = at + 1;
        }
        false
    })
}

fn index_of(text: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > text.len() {
        return None;
    }
    (from..=text.len() - needle.len()).find(|&at| text[at..at + needle.len()] == *needle)
}

/// JavaScript's `String.prototype.trim`.
fn trim_js(text: &str) -> &str {
    text.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}')
}

/// `keepReadableIncidents`: the report with only the incidents the reader may read - every
/// other one leaves the list, the counts drop by the ones that left, and a point of OneUptime
/// AI's read that rests on one goes too. Whether anything was hidden.
pub fn keep_readable_incidents(report: &mut Value, is_readable: &dyn Fn(&str) -> bool) -> bool {
    let items = items_of(report);
    let hidden: Vec<Value> = items
        .iter()
        .filter(|incident| !is_readable(&id_text(incident.get("incidentId")).to_lowercase()))
        .cloned()
        .collect();
    if hidden.is_empty() {
        return false;
    }
    let hidden_ids: HashSet<String> = hidden
        .iter()
        .map(|incident| id_text(incident.get("incidentId")).to_lowercase())
        .collect();
    let hidden_open = hidden
        .iter()
        .filter(|incident| incident.get("isOpen").is_some_and(is_truthy))
        .count() as f64;
    let points: Vec<Value> = report
        .get("points")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|point| !rests_on_any(point, &hidden, &hidden_ids))
        .collect();
    let incidents = report.get("incidents");
    let total = (number_or_zero(incidents.and_then(|incidents| incidents.get("total")))
        - hidden.len() as f64)
        .max(0.0);
    let open = (number_or_zero(incidents.and_then(|incidents| incidents.get("open")))
        - hidden_open)
        .max(0.0);
    let kept: Vec<Value> = items
        .into_iter()
        .filter(|incident| {
            !hidden_ids.contains(&id_text(incident.get("incidentId")).to_lowercase())
        })
        .collect();
    if let Value::Object(report) = report {
        report.insert(
            "incidents".to_string(),
            json!({ "total": whole(total), "open": whole(open), "items": kept }),
        );
        report.insert("points".to_string(), Value::Array(points));
    }
    true
}

/// A count as JSON writes it: a whole number without its ".0".
fn whole(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

/// `withoutProduction`: a Sensitive data section as a reader who may not read Data Security's
/// findings reads it - every point without what production knows of it, and an infrastructure
/// point whose known store gave it its severity with the one its own sensitivity gives it.
/// Whether any point had any.
pub fn without_production(section: &mut Value) -> bool {
    let Some(points) = section.get_mut("points").and_then(Value::as_array_mut) else {
        return false;
    };
    if !points.iter().any(|point| point.get("production").is_some()) {
        return false;
    }
    for point in points.iter_mut() {
        let Some(point) = point.as_object_mut() else {
            continue;
        };
        let production = point.remove("production");
        let has_store = production
            .as_ref()
            .and_then(|production| production.get("store"))
            .is_some_and(is_truthy);
        if !has_store || point.get("kind").and_then(Value::as_str) != Some("Infrastructure") {
            continue;
        }
        let text = |key: &str| {
            point
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        if let Some(severity) = infrastructure_severity(&text("checkId"), &text("sensitivity")) {
            point.insert("severity".to_string(), json!(severity));
        }
    }
    true
}

/// `keepReadableSensitiveData`: whether anything was held back.
pub fn keep_readable_sensitive_data(report: &mut Value, can_read_data_security: bool) -> bool {
    if can_read_data_security {
        return false;
    }
    match report.get_mut("sensitiveData") {
        Some(section) if is_truthy(section) => without_production(section),
        _ => false,
    }
}

/// `keepOutcome`: an outcome with its review held to `readable_incident_ids` and to whether the
/// reader may read Data Security, and - where that left something out - the sentence a list
/// reads as what the review found written again from what is left, in the host's words.
pub fn keep_outcome(
    outcome: &mut Value,
    readable_incident_ids: &HashSet<String>,
    term: &str,
    can_read_data_security: bool,
) {
    let Some(Value::Object(outcome)) = Some(outcome) else {
        return;
    };
    let Some(report) = outcome
        .get_mut("productionReview")
        .filter(|report| is_truthy(report))
    else {
        return;
    };
    let hid_incidents = keep_readable_incidents(report, &|id| {
        readable_incident_ids.contains(&id.to_lowercase())
    });
    let hid_production = keep_readable_sensitive_data(report, can_read_data_security);
    if !hid_incidents && !hid_production {
        return;
    }
    // Written again from what is left - or, for a report this server cannot read, not at all:
    // the sentence was written from what is now hidden.
    match serde_json::from_value::<ProductionReviewReport>(report.clone()) {
        Ok(kept) => {
            outcome.insert("summary".to_string(), json!(summarize(&kept, term)));
        }
        Err(_) => {
            outcome.remove("summary");
        }
    }
}

/// `getTerm`: the host's word for the pull request a review task reviews.
pub fn term(task_context: Option<&Value>) -> &'static str {
    reviewed_pull_request(task_context)
        .map_or(CodeRepositoryType::GitHub, |reviewed| reviewed.provider)
        .pull_request_term()
}

#[cfg(test)]
mod tests;
