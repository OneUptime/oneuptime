//! Moving an incident or an alert on: acknowledging it, resolving it, and changing an
//! incident's severity.
//!
//! Acknowledging and resolving write the row of its state timeline that the Dashboard's state
//! panel writes, as the person: held to their permission to change its state, their labels and
//! owners, and credited to them.

use ou_db_pg::PgRow;
use ou_model_hooks::state_order::{built_in_row, reached_built_in, StateListRow};
use serde_json::{json, Map, Value};

use super::new_records::{read_severities, severity_called};
use super::subject::{Record, Subject};
use super::{answer, bad_data, create_as_person, name_of, project_states, signed_in};
use crate::setup_actions::cards::{ActionCard, LinePart};
use crate::setup_actions::words::{text, Sentence};
use crate::setup_actions::{arg_string, ActionFailure, ActionResult, SetupActionContext};

const ACKNOWLEDGED: &str = "isAcknowledgedState";
const RESOLVED: &str = "isResolvedState";

/// Where a record is moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Move {
    Acknowledge,
    Resolve,
}

impl Move {
    fn flag(self) -> &'static str {
        match self {
            Self::Acknowledge => ACKNOWLEDGED,
            Self::Resolve => RESOLVED,
        }
    }

    /// What the record is afterwards.
    fn moved(self) -> &'static str {
        match self {
            Self::Acknowledge => "Acknowledged",
            Self::Resolve => "Resolved",
        }
    }

    /// The move that would change nothing, for a record that stands where this one leads or
    /// further on. A record in a state that is none of the project's stands nowhere.
    fn is_made_by(
        self,
        subject: Subject,
        states: &[StateListRow],
        current: Option<&str>,
    ) -> Option<&'static str> {
        let current = current?;
        let state = states
            .iter()
            .find(|state| state.id.eq_ignore_ascii_case(current))?;
        let reached = reached_built_in(&subject.info().states, states, state);
        let has = |flag: &str| state.has(flag) || reached == Some(flag);
        if has(RESOLVED) {
            Some("resolved")
        } else if self == Self::Acknowledge && has(ACKNOWLEDGED) {
            Some("acknowledged")
        } else {
            None
        }
    }
}

pub(super) async fn execute(
    subject: Subject,
    to: Move,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let info = subject.info();
    let id = subject.named_in(args)?;
    signed_in(ctx, &format!("change the {}", info.noun))?;
    let record = subject.read(ctx, id, &[info.state_column]).await?;
    let states = project_states(subject, ctx).await?;
    let current = record
        .row
        .get(info.state_column)
        .and_then(ou_db_pg::relation_id::read);
    if let Some(stage) = to.is_made_by(subject, &states, current.as_deref()) {
        return Err(bad_data(format!("{} is already {stage}.", info.table)));
    }
    let state = built_in_row(&states, to.flag()).ok_or_else(|| {
        bad_data(format!(
            "{} state not found for this project. Please add {} state from settings.",
            to.moved(),
            to.moved().to_lowercase()
        ))
    })?;
    let mut change = PgRow::new();
    change.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    change.insert(info.id_argument.to_string(), json!(id.to_string()));
    change.insert(info.timeline_state_column.to_string(), json!(state.id));
    create_as_person(ctx, info.timeline_table, change).await?;
    Ok(moved(&record, to))
}

fn moved(record: &Record, to: Move) -> ActionResult {
    let info = record.subject.info();
    let number = record.plain_number();
    let state = to.moved();
    let (title, line) = match to {
        Move::Acknowledge => (info.acknowledged_card, "Now acknowledged"),
        Move::Resolve => (info.resolved_card, "Now resolved"),
    };
    answer(
        &[format!(
            "{} {number} (\"{}\") is now {state}.",
            info.table,
            record.title()
        )],
        &[
            ("id", json!(record.id.to_string())),
            (info.number_column, json!(record.number())),
            ("title", json!(record.title())),
            ("newState", json!(state)),
        ],
        Sentence::of(
            info.in_state_citation,
            vec![("state", text(state)), (info.noun, text(number))],
        ),
        Some(record.subject.view(record.id)),
        ActionCard {
            title,
            heading: record.heading(),
            kind: info.table,
            line: vec![LinePart::Sentence(Sentence::plain(line))],
            facts: None,
            link: Some(record.subject.view(record.id)),
            test_page: None,
        },
    )
}

/// Changes an incident's severity to the one of the project's that is named.
pub(super) async fn change_severity(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let subject = Subject::Incident;
    let info = subject.info();
    let id = subject.named_in(args)?;
    let named =
        arg_string(args, "severityName").ok_or_else(|| bad_data("severityName is required."))?;
    let incident = subject.read(ctx, id, &[]).await?;
    let severities = read_severities(subject, ctx).await?;
    let severity = severity_called(&severities, named).ok_or_else(|| {
        let names: Vec<&str> = severities
            .iter()
            .map(name_of)
            .filter(|name| !name.is_empty())
            .collect();
        let available = if names.is_empty() {
            "none configured".to_string()
        } else {
            names.join(", ")
        };
        bad_data(format!(
            "No incident severity named \"{named}\". Available severities: {available}."
        ))
    })?;
    let mut change = PgRow::new();
    change.insert(
        info.severity_column.to_string(),
        severity.get("_id").cloned().unwrap_or_default(),
    );
    incident.change(ctx, change).await?;

    let severity = name_of(severity);
    let number = incident.plain_number();
    Ok(answer(
        &[format!("Changed incident {number} severity to {severity}.")],
        &[
            (info.number_column, json!(incident.number())),
            ("newSeverity", json!(severity)),
        ],
        Sentence::of(
            "Incident {{incident}} → {{severity}}",
            vec![("incident", text(number)), ("severity", text(severity))],
        ),
        Some(subject.view(id)),
        ActionCard {
            title: "Severity changed",
            heading: incident.heading(),
            kind: info.table,
            line: vec![LinePart::Sentence(Sentence::of(
                "Severity: {{severity}}",
                vec![("severity", text(severity))],
            ))],
            facts: None,
            link: Some(subject.view(id)),
            test_page: None,
        },
    ))
}

#[cfg(test)]
#[path = "states_tests.rs"]
mod tests;
