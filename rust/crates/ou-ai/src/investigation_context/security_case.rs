//! The security case behind an investigated incident (Node's `SecurityCaseIncidentContext`): a
//! case, or a playbook's step, can declare an incident, and then the outage may be the impact of an
//! attack. Its title and what it is about were written by a rule, a connected product or the
//! attacker, so they are quoted. A case that names a record one of the incident's readers may not
//! see is left out.
//!
//! Without having declared the incident, an open case may still name a host or a cluster that the
//! incident affects: those are told as well ([`crate::investigation_facts`]).

use std::fmt::Write as _;

use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Map, Value};

use super::linked_infrastructure::KINDS;
use super::{of_related, Reads, Subject};
use crate::ai_memory::{id_at, read_or_nothing, text_at, MemoryReader, MemorySubjectKind};
use crate::investigation_facts::{installed_investigation_facts, NamingSecurityCase};
use crate::prompt_text::field;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The most cases named, and the most entities of one.
const MAX_CASES: u32 = 3;
const MAX_ENTITIES: usize = 10;
const MAX_VALUE_LENGTH: usize = 300;
/// What a case can be about (`SecurityEntityType`), apart from "Other".
const ENTITY_TYPES: [&str; 9] = [
    "User",
    "Host",
    "IP Address",
    "Domain",
    "URL",
    "File Hash",
    "Process",
    "Data Store",
    "Container",
];

/// The section; empty for an alert, and for an incident that no case declared.
pub(super) async fn section(reads: &Reads<'_>, subject: &Subject) -> Result<String, DbError> {
    if subject.kind != MemorySubjectKind::Incident {
        return Ok(String::new());
    }
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(reads.project_id.to_string()));
    query.insert("incidentId".to_string(), json!(subject.id.to_string()));
    let select = json!({
        "_id": true, "caseNumberWithPrefix": true, "title": true, "entities": true,
        "detectionCount": true, "aiVerdict": true,
        "securityCaseStatus": { "name": true }, "securityCasePriority": { "name": true },
    });
    let cases = read_or_nothing(
        reads.db,
        "SecurityCase",
        query,
        select.as_object().cloned().unwrap_or_default(),
        Some(("createdAt", "DESC")),
        MAX_CASES,
        MemoryReader::Audience(reads.audience),
    )
    .await?;
    Ok(write(&cases))
}

/// The open cases that name what the incident affects; empty for an alert, and where none does.
pub(super) async fn naming_section(reads: &Reads<'_>, subject: &Subject) -> Result<String, String> {
    let facts = installed_investigation_facts();
    let Some(facts) = facts.filter(|_| subject.kind == MemorySubjectKind::Incident) else {
        return Ok(String::new());
    };
    let cases = facts.security_cases_naming(subject.id, reads.audience);
    Ok(write_naming(&cases.await?))
}

/// `buildNamingSection`.
fn write_naming(cases: &[NamingSecurityCase]) -> String {
    if cases.is_empty() {
        return String::new();
    }
    let mut text = "\n\n## Open security cases naming what this incident affects\nThese open security cases name a host or cluster this incident affects: the outage may be an attack's impact, or the attack may explain it. Read them with query_security_cases (securityCaseId).".to_string();
    for case in cases {
        let or_unknown = |name: &Option<String>| {
            let name = name.as_deref().filter(|name| !name.is_empty());
            name.map_or_else(|| "unknown".to_string(), quoted)
        };
        let named: Vec<String> = case
            .resources
            .iter()
            .map(|resource| {
                let mut kinds = KINDS.iter();
                let kind = kinds.find(|kind| kind.model == resource.kind);
                format!(
                    "the {} {} (resourceId \"{}\")",
                    kind.map_or("resource", |kind| kind.in_sentence),
                    quoted(&resource.name),
                    resource.id
                )
            })
            .collect();
        let _ = write!(
            text,
            "\n- {} (securityCaseId \"{}\") {} - status {}, priority {}, naming {}.",
            Some(case.number.as_str())
                .filter(|number| !number.is_empty())
                .unwrap_or("Security case"),
            case.id,
            quoted(&case.title),
            or_unknown(&case.status_name),
            or_unknown(&case.priority_name),
            named.join(", ")
        );
    }
    text
}

/// `buildContextSection`.
fn write(cases: &[PgRow]) -> String {
    if cases.is_empty() {
        return String::new();
    }
    let mut text = "\n\n## The security case behind this incident\nA security case declared this incident: the incident may be the impact of an attack. Read each case and its detections with query_security_cases (securityCaseId), and the events behind it with search_security_events.".to_string();
    for case in cases {
        let named = |relation: &str| {
            let related = of_related(case, relation).next();
            let name = related.and_then(|related| text_at(related, "name"));
            name.filter(|name| !name.is_empty())
                .map_or_else(|| "unknown".to_string(), quoted)
        };
        let _ = write!(
            text,
            "\n- {} (securityCaseId \"{}\") {} - status {}, priority {}, {} detection(s)",
            text_at(case, "caseNumberWithPrefix").unwrap_or("Security case"),
            id_at(case, "_id").unwrap_or_default(),
            quoted(text_at(case, "title").unwrap_or_default()),
            named("securityCaseStatus"),
            named("securityCasePriority"),
            case.get("detectionCount")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
        );
        let about = entities(case);
        if !about.is_empty() {
            let _ = write!(text, ", about {}", about.join(", "));
        }
        if let Some(verdict) = text_at(case, "aiVerdict").filter(|verdict| !verdict.is_empty()) {
            let _ = write!(text, ". OneUptime AI's triage read it as: {verdict}");
        }
        text.push('.');
    }
    text
}

/// What the case is about, each with its type (`readSecurityEntities`).
fn entities(case: &PgRow) -> Vec<String> {
    let entities = case.get("entities").and_then(Value::as_array);
    entities
        .into_iter()
        .flatten()
        .filter_map(|entity| {
            let value = entity.get("value")?.as_str()?;
            let kind = entity
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let kind = ENTITY_TYPES.into_iter().find(|known| *known == kind);
            (!value.trim().is_empty())
                .then(|| format!("{} {}", kind.unwrap_or("Other"), quoted(value)))
        })
        .take(MAX_ENTITIES)
        .collect()
}

/// A value from outside the project, on one line and quoted: its secrets are hidden, its
/// addresses, names and hashes are not, since they are what the case is about (`securityValue`).
fn quoted(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let keeps_observables = RedactionOptions {
        keep_security_observables: true,
    };
    let redacted =
        ToolResultSerializer::redact_and_omit_embedded_data(&words.join(" "), keeps_observables);
    json!(field(Some(&redacted.text), MAX_VALUE_LENGTH, None)).to_string()
}
