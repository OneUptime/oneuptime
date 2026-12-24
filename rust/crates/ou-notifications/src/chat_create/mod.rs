//! Records created from a chat: an incident somebody declares there, and a maintenance event
//! they plan (Node's `MicrosoftTeamsCreateCommands`, and the create forms of
//! `SlackIncidentActions` and `SlackScheduledMaintenanceActions`).
//!
//! What a form lists, what a sent one makes and what is told of it are here, read and written as
//! the member. Each chat draws the form.

mod choices;
mod from_alert;
mod incident;
mod maintenance;
mod resources;

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{CreateBy, DbError};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};

use crate::chat_answers::ChatAnswer;
use crate::chat_members::{create_with, ChatRefusal};
use crate::chat_reader::{id_of, number_of, ChatReader, Row};
use crate::record_channels::record::dashboard_link;

pub(crate) use choices::ChoiceList;
#[cfg(test)]
pub(crate) use choices::ListChoice;
pub(crate) use incident::{
    IncidentForm, SubmittedIncident, MAX_TITLE_LENGTH as MAX_INCIDENT_TITLE_LENGTH,
};
pub(crate) use maintenance::{
    start_of, MaintenanceForm, SubmittedMaintenance,
    MAX_TITLE_LENGTH as MAX_MAINTENANCE_TITLE_LENGTH,
};
pub(crate) use resources::{Resource, MAX_PICKS};

/// What a form makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Creates {
    Incident,
    Maintenance,
}

impl Creates {
    /// Completes "the form to create ...".
    pub(crate) const fn what(self) -> &'static str {
        match self {
            Self::Incident => "an incident",
            Self::Maintenance => "a maintenance event",
        }
    }

    /// Completes "You do not have permission to ...".
    pub(crate) const fn action(self) -> &'static str {
        match self {
            Self::Incident => "declare an incident",
            Self::Maintenance => "create a maintenance event",
        }
    }

    /// Completes "Could not ...".
    const fn done(self) -> &'static str {
        match self {
            Self::Incident => "declare the incident",
            Self::Maintenance => "create the maintenance event",
        }
    }

    /// The lists a form goes without that is too large with them.
    pub(crate) const fn lists(self) -> &'static str {
        match self {
            Self::Incident => "monitors, labels and on-call policies",
            Self::Maintenance => "monitors and labels",
        }
    }

    const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Maintenance => "ScheduledMaintenance",
        }
    }

    /// Where the Dashboard asks the same.
    const fn page(self) -> &'static str {
        match self {
            Self::Incident => "incidents/create",
            Self::Maintenance => "scheduled-maintenance-events/create",
        }
    }
}

/// What a sent form made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Created {
    /// What everybody reads where the form was opened.
    pub(crate) confirmation: ChatAnswer,
    /// What only whoever sent it is told: what they picked and did not get.
    pub(crate) left_out: Option<ChatAnswer>,
}

impl ChatReader<'_> {
    /// Whether the member may make one: asked before a form is opened, and when it is sent.
    fn assert_creates(&self, creates: Creates) -> Result<(), ChatRefusal> {
        self.assert_may_create(creates.table(), creates.action())
    }

    /// Where the member can do the same in OneUptime.
    pub(crate) fn create_page(&self, creates: Creates) -> Option<String> {
        self.page(creates.page())
    }

    /// Why a form does not open whose lists could not be read.
    fn not_loaded(&self, creates: Creates, error: &DbError) -> ChatRefusal {
        let (what, product) = (creates.what(), self.product_name);
        tracing::error!(%error, "Could not read what a chat's form to create {what} lists.");
        let instead = instead(self.create_page(creates));
        ChatRefusal::Unavailable(format!(
            "Sorry, I couldn't open the form to create {what} because {product} could not load the lists it needs just now. Please try again in a minute, or create it in {product} {instead}"
        ))
    }

    /// Creates a record as the member. `beside` is what its hooks are told with it.
    async fn create(&self, creates: Creates, data: Row, beside: Row) -> Result<Row, ChatRefusal> {
        let mut create_by = CreateBy::new(data, self.member.props.clone());
        create_by.misc_data_props = beside;
        create_with(
            self.service,
            self.member,
            creates.table(),
            create_by,
            creates.done(),
        )
        .await
    }

    /// "✅ **Incident INC-43** created successfully. [View incident](link)"
    fn created_line(&self, creates: Creates, created: &Row) -> MarkdownText {
        let (stem, name, view, event_type) = match creates {
            Creates::Incident => (
                "incidentNumber",
                "Incident",
                "View incident",
                WorkspaceEventType::Incident,
            ),
            Creates::Maintenance => (
                "scheduledMaintenanceNumber",
                "Maintenance Event",
                "View maintenance event",
                WorkspaceEventType::ScheduledMaintenance,
            ),
        };
        let name = format!("{name} {}", number_of(created, stem));
        let line = FeedMarkdown::template(
            &["✅ **", "** created successfully."],
            &[MarkdownArg::Text(&name)],
        );
        let Some((base_url, id)) = self.base_url.zip(id_of(created)) else {
            return line;
        };
        let record = WorkspaceRecord::new(
            self.member.project_id.to_string(),
            event_type,
            id.to_string(),
        );
        let link = dashboard_link(base_url, &record);
        FeedMarkdown::template(
            &["", " [", "](", ")"],
            &[
                MarkdownArg::Markdown(&line),
                MarkdownArg::Text(view),
                MarkdownArg::Text(&link),
            ],
        )
    }
}

/// "instead: <link>", or "instead." without one.
pub(crate) fn instead(page: Option<String>) -> String {
    page.map_or_else(|| "instead.".to_owned(), |page| format!("instead: {page}"))
}

/// What was picked of a list. Slack sends a list of ids, Microsoft Teams all in one text.
fn picked(sent: &Row, field: &str) -> Vec<String> {
    let ids: Vec<&str> = match sent.get(field) {
        Some(Value::Array(ids)) => ids.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(ids)) => ids.split(',').collect(),
        _ => Vec::new(),
    };
    ids.into_iter()
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect()
}

/// Sets a list of a new record, when anything was picked of it.
fn set_list(record: &mut Row, list: &str, ids: &[String]) {
    if !ids.is_empty() {
        let ids: Vec<Value> = ids.iter().map(|id| json!({ "_id": id })).collect();
        record.insert(list.to_owned(), Value::Array(ids));
    }
}

/// The monitors a record is about, and the status they get. A status alone changes nothing.
fn set_monitors(record: &mut Row, monitors: &[String], status: Option<&String>) {
    set_list(record, "monitors", monitors);
    if let Some(status) = status.filter(|_| !monitors.is_empty()) {
        record.insert("changeMonitorStatusToId".to_owned(), json!(status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_are_read_as_each_chat_sends_them() {
        let sent = json!({ "slack": ["a", " b "], "teams": "a, b,,", "none": null });
        let sent = sent.as_object().cloned().unwrap_or_default();
        assert_eq!(picked(&sent, "slack"), ["a", "b"]);
        assert_eq!(picked(&sent, "teams"), ["a", "b"]);
        assert!(picked(&sent, "none").is_empty());
        assert!(picked(&sent, "missing").is_empty());
    }

    #[test]
    fn a_monitor_status_needs_monitors() {
        let status = "down".to_owned();
        let mut record = Row::new();
        set_monitors(&mut record, &[], Some(&status));
        assert!(record.is_empty());
        set_monitors(&mut record, &["web".to_owned()], Some(&status));
        assert_eq!(
            Value::Object(record),
            json!({ "monitors": [{ "_id": "web" }], "changeMonitorStatusToId": "down" })
        );
    }
}
