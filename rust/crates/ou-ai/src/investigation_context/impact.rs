//! What the users of an investigated record rely on (Node's `InvestigationImpactContext`): the
//! SLOs linked to it or counting one of its monitors, as their evaluation last measured them. Its
//! report opens with whom the outage hurts, and an SLO named here need not be looked for among all
//! of the project's. An SLO that one of the record's readers may not see is never named.

use std::collections::HashSet;
use std::fmt::Write as _;

use ou_db_pg::{DbError, PgRow};
use ou_model_hooks::service_hours::ServiceHours;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{id_and_name, iso, of_related, Reads, Subject};
use crate::ai_memory::{any_of, id_at, read_or_nothing, text_at, time_at, MemoryReader};
use crate::prompt_text::field;

/// The most SLOs named.
const MAX_SLOS: usize = 5;
/// The most monitors of an incident its SLOs are looked up by.
const MAX_MONITORS: usize = 25;
const MAX_NAME_LENGTH: usize = 200;

/// The "# Impact" section; empty for a record with no monitor and no SLO.
pub(super) async fn section(reads: &Reads<'_>, subject: &Subject) -> Result<String, DbError> {
    let monitors = &subject.monitors[..subject.monitors.len().min(MAX_MONITORS)];
    let monitor_ids: Vec<Uuid> = monitors.iter().map(|(id, _)| *id).collect();
    let linked = slos(reads, "_id", &subject.slos).await?;
    let counting = slos(reads, "monitors", &monitor_ids).await?;
    let has_more = linked.len() > MAX_SLOS || counting.len() > MAX_SLOS;
    let mut seen = HashSet::new();
    let mut slos: Vec<PgRow> = linked.into_iter().chain(counting).collect();
    slos.retain(|slo| id_at(slo, "_id").is_some_and(|id| seen.insert(id)));
    let has_more = has_more || slos.len() > MAX_SLOS;
    slos.truncate(MAX_SLOS);
    Ok(write(subject, monitors, &slos, has_more))
}

/// The enabled SLOs that name one of `ids` in `column`, by name, one more than are named.
async fn slos(reads: &Reads<'_>, column: &str, ids: &[Uuid]) -> Result<Vec<PgRow>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(reads.project_id.to_string()));
    query.insert("isEnabled".to_string(), json!(true));
    query.insert("isArchived".to_string(), json!(false));
    query.insert(column.to_string(), any_of(ids));
    let select = json!({
        "_id": true, "name": true, "targetPercentage": true, "windowType": true,
        "windowDays": true, "serviceHours": true, "serviceHoursTimezone": true,
        "currentSliPercentage": true, "errorBudgetRemainingPercentage": true,
        "currentBurnRate": true, "sloStatus": true, "lastEvaluatedAt": true,
        "monitors": { "_id": true, "name": true },
    });
    read_or_nothing(
        reads.db,
        "ServiceLevelObjective",
        query,
        select.as_object().cloned().unwrap_or_default(),
        Some(("name", "ASC")),
        u32::try_from(MAX_SLOS + 1).unwrap_or(u32::MAX),
        MemoryReader::Audience(reads.audience),
    )
    .await
}

/// The section's text (`buildContextSection`).
fn write(subject: &Subject, monitors: &[(Uuid, String)], slos: &[PgRow], has_more: bool) -> String {
    if monitors.is_empty() && slos.is_empty() {
        return String::new();
    }
    let this = format!("this {}", subject.kind.as_str());
    let mut text = "\n\n# Impact\n".to_string();
    if slos.is_empty() {
        let _ = writeln!(text, "No SLO of this project counts {this}'s monitors, and none is linked to it: say so in the report's SLOs line.");
    } else {
        let _ = writeln!(text, "The SLOs that count {this}, as the SLO evaluation last measured them (query_slos with an sloId reads one in full, with its burn-rate rules):");
        for slo in slos {
            let _ = writeln!(text, "- {}", describe(slo, subject, monitors, &this));
        }
        if has_more {
            let _ = writeln!(
                text,
                "- (more SLOs count {this} than the {MAX_SLOS} listed; query_slos lists the rest)"
            );
        }
    }
    let _ = write!(text, "Count the users and the services {this} hurts from the telemetry, and say in each line of the report's Impact section what you counted and over which window.");
    text
}

/// One SLO: its name and id, why it is listed, and how it stands (`describeSlo`).
fn describe(slo: &PgRow, subject: &Subject, monitors: &[(Uuid, String)], this: &str) -> String {
    let quoted = |name: &str| Value::String(field(Some(name), MAX_NAME_LENGTH, None)).to_string();
    let id = id_at(slo, "_id").unwrap_or_default();
    let mut why: Vec<String> = Vec::new();
    if subject.slos.contains(&id) {
        why.push(format!("linked to {this}"));
    }
    let counted: Vec<String> = of_related(slo, "monitors")
        .filter_map(id_and_name)
        .filter_map(|(counted, _)| monitors.iter().find(|(ours, _)| *ours == counted))
        .filter(|(_, name)| !name.is_empty())
        .map(|(_, name)| quoted(name))
        .collect();
    if !counted.is_empty() {
        why.push(format!("counts monitor {}", counted.join(", ")));
    }

    let window = match text_at(slo, "windowType") {
        Some("Calendar Month") => "the calendar month".to_string(),
        _ => {
            let days = slo.get("windowDays").and_then(Value::as_i64).unwrap_or(30);
            format!("a rolling {days} days")
        }
    };
    let window = match ServiceHours::timezone_of(slo) {
        Some(timezone) => format!("the service hours ({timezone}) of {window}"),
        None => window,
    };
    let target = number_at(slo, "targetPercentage").map(rounded);
    let mut facts: Vec<String> = Vec::new();
    match (number_at(slo, "currentSliPercentage").map(rounded), &target) {
        (Some(now), Some(target)) => {
            facts.push(format!("{now}% against its {target}% target over {window}"));
        }
        (Some(now), None) => facts.push(format!("{now}% over {window}")),
        (None, Some(target)) => {
            facts.push(format!(
                "a {target}% target over {window}, not measured yet"
            ));
        }
        (None, None) => {}
    }
    if let Some(left) = number_at(slo, "errorBudgetRemainingPercentage") {
        facts.push(format!("{}% of its error budget left", rounded(left)));
    }
    if let Some(rate) = number_at(slo, "currentBurnRate") {
        facts.push(format!("burning its budget at {}x", rounded(rate)));
    }
    if let Some(at) = time_at(slo, "lastEvaluatedAt") {
        facts.push(format!("measured {}", iso(at)));
    }
    let standing: Vec<String> = [
        text_at(slo, "sloStatus").unwrap_or_default().to_string(),
        facts.join(", "),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();

    let mut line = format!(
        "SLO {} (sloId: {id})",
        quoted(text_at(slo, "name").unwrap_or_default())
    );
    if !why.is_empty() {
        let _ = write!(line, ", {}", why.join(" and "));
    }
    if !standing.is_empty() {
        let _ = write!(line, ": {}", standing.join(" - "));
    }
    line
}

/// The number `row` holds in `key`, also when the database hands it over as text.
fn number_at(row: &PgRow, key: &str) -> Option<f64> {
    let value = row.get(key)?;
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|number: &f64| number.is_finite())
}

/// With at most two decimals.
fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}
