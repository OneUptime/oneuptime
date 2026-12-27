//! What an incident and an alert differ in. The two are twins: Ask AI declares, moves, links
//! and writes in both the same way, so each action is written once and asks here for its
//! tables, its columns and its words.

use ou_db_pg::{DatabaseRequestType, PgRow};
use ou_model_hooks::state_order::{StateListDefinition, ALERT_STATE, INCIDENT_STATE};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{bad_data, columns, read_one, required_id, table_of};
use crate::investigation_card::SubjectKind;
use crate::setup_actions::{ActionFailure, SetupActionContext};

/// An incident or an alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subject {
    Incident,
    Alert,
}

/// The words of a title: with the record named, and without.
#[derive(Debug, Clone, Copy)]
pub(super) struct TitleWords {
    pub(super) named: &'static str,
    pub(super) unnamed: &'static str,
}

/// What one of the two is called, where it is kept, and what its cards say.
#[derive(Debug)]
pub(super) struct SubjectInfo {
    /// Its table, which is also what its cards call it.
    pub(super) table: &'static str,
    /// Its name in a sentence, and the value its sentences are filled with.
    pub(super) noun: &'static str,
    /// The name with its article.
    pub(super) a_noun: &'static str,
    /// The argument that names one.
    pub(super) id_argument: &'static str,
    /// The read the model finds one with.
    pub(super) query_tool: &'static str,
    pub(super) number_column: &'static str,
    pub(super) prefixed_number_column: &'static str,
    pub(super) severity_table: &'static str,
    pub(super) severity_column: &'static str,
    pub(super) state_column: &'static str,
    pub(super) timeline_table: &'static str,
    pub(super) timeline_state_column: &'static str,
    pub(super) note_table: &'static str,
    /// The page a chip and a card open.
    view: &'static str,
    /// The columns that tell its project's states apart.
    pub(super) states: StateListDefinition,
    pub(super) no_severities: &'static str,
    /// Where a state of the project is added.
    pub(super) state_settings: &'static str,
    pub(super) link_tool: &'static str,
    pub(super) create_title: &'static str,
    pub(super) acknowledge_title: TitleWords,
    pub(super) resolve_title: TitleWords,
    pub(super) link_title: TitleWords,
    pub(super) note_title: TitleWords,
    pub(super) investigate_title: &'static str,
    pub(super) created_card: &'static str,
    pub(super) acknowledged_card: &'static str,
    pub(super) resolved_card: &'static str,
    pub(super) note_line: &'static str,
    pub(super) created_citation: &'static str,
    pub(super) linked_citation: &'static str,
    pub(super) in_state_citation: &'static str,
    pub(super) note_citation: &'static str,
    /// The record, named in a chip's sentence.
    pub(super) citation: &'static str,
}

static INCIDENT: SubjectInfo = SubjectInfo {
    table: "Incident",
    noun: "incident",
    a_noun: "an incident",
    id_argument: "incidentId",
    query_tool: "query_incidents",
    number_column: "incidentNumber",
    prefixed_number_column: "incidentNumberWithPrefix",
    severity_table: "IncidentSeverity",
    severity_column: "incidentSeverityId",
    state_column: "currentIncidentStateId",
    timeline_table: "IncidentStateTimeline",
    timeline_state_column: "incidentStateId",
    note_table: "IncidentInternalNote",
    view: "IncidentView",
    states: INCIDENT_STATE,
    no_severities: "No incident severities are configured for this project. Add one in Incidents > Settings > States & Severities > Incident Severity first.",
    state_settings: "Incidents > Settings > States & Severities > Incident State",
    link_tool: "add_incident_affected_resources",
    create_title: "Create incident: {{title}}",
    acknowledge_title: TitleWords {
        named: "Acknowledge incident {{incident}}",
        unnamed: "Acknowledge incident",
    },
    resolve_title: TitleWords {
        named: "Resolve incident {{incident}}",
        unnamed: "Resolve incident",
    },
    link_title: TitleWords {
        named: "Link incident {{incident}} to affected resources",
        unnamed: "Link this incident to affected resources",
    },
    note_title: TitleWords {
        named: "Add private internal note to incident {{incident}}",
        unnamed: "Add private internal note to incident",
    },
    investigate_title: "Start AI investigation for incident {{incident}}",
    created_card: "Incident created",
    acknowledged_card: "Incident acknowledged",
    resolved_card: "Incident resolved",
    note_line: "Private note added, only for people who can see the incident",
    created_citation: "Created incident {{incident}}",
    linked_citation: "Linked incident {{incident}}",
    in_state_citation: "{{state}} incident {{incident}}",
    note_citation: "Internal note on incident {{incident}}",
    citation: "Incident {{incident}}",
};

static ALERT: SubjectInfo = SubjectInfo {
    table: "Alert",
    noun: "alert",
    a_noun: "an alert",
    id_argument: "alertId",
    query_tool: "query_alerts",
    number_column: "alertNumber",
    prefixed_number_column: "alertNumberWithPrefix",
    severity_table: "AlertSeverity",
    severity_column: "alertSeverityId",
    state_column: "currentAlertStateId",
    timeline_table: "AlertStateTimeline",
    timeline_state_column: "alertStateId",
    note_table: "AlertInternalNote",
    view: "AlertView",
    states: ALERT_STATE,
    no_severities: "No alert severities are configured for this project. Add one in Alerts > Settings > States & Severities > Alert Severity first.",
    state_settings: "Alerts > Settings > States & Severities > Alert State",
    link_tool: "add_alert_affected_resources",
    create_title: "Create alert: {{title}}",
    acknowledge_title: TitleWords {
        named: "Acknowledge alert {{alert}}",
        unnamed: "Acknowledge alert",
    },
    resolve_title: TitleWords {
        named: "Resolve alert {{alert}}",
        unnamed: "Resolve alert",
    },
    link_title: TitleWords {
        named: "Link alert {{alert}} to affected resources",
        unnamed: "Link this alert to affected resources",
    },
    note_title: TitleWords {
        named: "Add private internal note to alert {{alert}}",
        unnamed: "Add private internal note to alert",
    },
    investigate_title: "Start AI investigation for alert {{alert}}",
    created_card: "Alert created",
    acknowledged_card: "Alert acknowledged",
    resolved_card: "Alert resolved",
    note_line: "Private note added, only for people who can see the alert",
    created_citation: "Created alert {{alert}}",
    linked_citation: "Linked alert {{alert}}",
    in_state_citation: "{{state}} alert {{alert}}",
    note_citation: "Internal note on alert {{alert}}",
    citation: "Alert {{alert}}",
};

impl Subject {
    pub(super) fn info(self) -> &'static SubjectInfo {
        match self {
            Self::Incident => &INCIDENT,
            Self::Alert => &ALERT,
        }
    }

    /// The record as an investigation is about it.
    pub(super) fn kind(self) -> SubjectKind {
        match self {
            Self::Incident => SubjectKind::Incident,
            Self::Alert => SubjectKind::Alert,
        }
    }

    /// The page of this one, which a chip and a card open.
    pub(super) fn view(self, id: Uuid) -> Value {
        let info = self.info();
        let mut params = Map::new();
        params.insert(info.id_argument.to_string(), json!(id.to_string()));
        json!({ "type": info.view, "params": params })
    }

    /// The one a call has to name.
    pub(super) fn named_in(self, args: &Map<String, Value>) -> Result<Uuid, ActionFailure> {
        let info = self.info();
        required_id(
            args,
            info.id_argument,
            format!(
                "{} is required. Use {} to find it first.",
                info.id_argument, info.query_tool
            ),
        )
    }

    /// The record as the person reads it: its numbers and its title, and `more`.
    pub(super) async fn read(
        self,
        ctx: &SetupActionContext,
        id: Uuid,
        more: &[&str],
    ) -> Result<Record, ActionFailure> {
        let info = self.info();
        let mut select = columns(&[
            "_id",
            info.number_column,
            info.prefixed_number_column,
            "title",
        ]);
        select.extend(columns(more));
        let row = read_one(ctx, info.table, id, &select, &ctx.props)
            .await?
            .ok_or_else(|| {
                bad_data(format!(
                    "{} not found (or you do not have access to it).",
                    info.table
                ))
            })?;
        Ok(Record {
            subject: self,
            id,
            row,
        })
    }
}

/// An incident or an alert that was read, by the names a person knows it by.
#[derive(Debug, Clone)]
pub(super) struct Record {
    pub(super) subject: Subject,
    pub(super) id: Uuid,
    pub(super) row: PgRow,
}

impl Record {
    /// Its number.
    pub(super) fn number(&self) -> Option<i64> {
        number_in(&self.row, self.subject.info().number_column)
    }

    /// `#12`, as an answer to the model and a chip say it.
    pub(super) fn plain_number(&self) -> String {
        self.number()
            .map_or_else(|| "#".to_string(), |number| format!("#{number}"))
    }

    /// `INC-12`, or `#12` in a project whose numbers have no prefix.
    pub(super) fn shown_number(&self) -> String {
        let info = self.subject.info();
        shown_number(&self.row, info.prefixed_number_column, info.number_column)
            .unwrap_or_else(|| "#".to_string())
    }

    pub(super) fn title(&self) -> &str {
        self.row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// The heading of the card an action on it leaves: `INC-12 · Checkout is down`.
    pub(super) fn heading(&self) -> String {
        format!("{} · {}", self.shown_number(), self.title())
    }

    /// Refuses who may read it but not change it, as an update of it would.
    pub(super) async fn may_be_changed(
        &self,
        ctx: &SetupActionContext,
    ) -> Result<bool, ActionFailure> {
        let found = ctx
            .service
            .find_one_updatable_by_id(
                table_of(self.subject.info().table)?,
                self.id,
                &columns(&["_id"]),
                &ctx.props,
            )
            .await?;
        Ok(found.is_some())
    }

    /// Changes it as the person; one they may read but not change is refused with why.
    pub(super) async fn change(
        &self,
        ctx: &SetupActionContext,
        change: PgRow,
    ) -> Result<(), ActionFailure> {
        let table = table_of(self.subject.info().table)?;
        let changed = ctx
            .service
            .update_one_by_id(table, self.id, change, None, &ctx.props)
            .await?;
        if changed == 0 {
            return Err(ctx
                .service
                .get_unwritten_by_id_error(table, self.id, &ctx.props, DatabaseRequestType::Update)
                .await
                .into());
        }
        Ok(())
    }
}

/// A whole number a row holds.
pub(super) fn number_in(row: &PgRow, column: &str) -> Option<i64> {
    let value = row.get(column)?;
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

/// How a person knows a numbered record: by its number with the project's prefix, else `#12`.
pub(super) fn shown_number(row: &PgRow, prefixed: &str, number: &str) -> Option<String> {
    row.get(prefixed)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| number_in(row, number).map(|number| format!("#{number}")))
}
