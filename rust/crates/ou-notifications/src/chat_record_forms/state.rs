//! Change State: into any later state that is offered on the record, which the card's buttons do
//! not name.

use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::state_changes::state_tables;
use serde_json::json;

use super::{
    id_in, id_value, noun, problem, row_of, said, unreadable, Asks, FormAbout, FormChoice,
    FormField, FormProblems, FormSent, FormView,
};
use crate::chat_answers::{bold_link, ChatAnswer};
use crate::chat_members::{ChatRecordKind, ChatRefusal};
use crate::chat_reader::{id_of, text_of, Row};

/// The names the state is sent under: each kind of record has its own in Slack and in Microsoft
/// Teams, and Mattermost one for all.
const FIELDS: [&str; 6] = [
    "incidentState",
    "alertState",
    "episodeState",
    "scheduledMaintenanceState",
    "stateId",
    "state",
];

/// The most states a form lists.
const MAX_STATES: usize = 1_000;

/// How the form of a kind of record speaks of its states.
struct Words {
    title: &'static str,
    field: &'static str,
    label: &'static str,
    /// The states, in a sentence.
    states: &'static str,
}

const fn words_of(kind: ChatRecordKind) -> Words {
    match kind {
        ChatRecordKind::Alert => Words {
            title: "Change Alert State",
            field: "alertState",
            label: "Alert State",
            states: "alert states",
        },
        ChatRecordKind::AlertEpisode => Words {
            title: "Change Episode State",
            field: "episodeState",
            label: "Episode State",
            states: "alert states",
        },
        ChatRecordKind::IncidentEpisode => Words {
            title: "Change Episode State",
            field: "episodeState",
            label: "Episode State",
            states: "incident states",
        },
        ChatRecordKind::ScheduledMaintenance => Words {
            title: "Change Maintenance State",
            field: "scheduledMaintenanceState",
            label: "Scheduled Maintenance State",
            states: "scheduled maintenance states",
        },
        ChatRecordKind::Incident | ChatRecordKind::SecurityCase => Words {
            title: "Change Incident State",
            field: "incidentState",
            label: "Incident State",
            states: "incident states",
        },
    }
}

pub(super) fn problems(sent: &Row) -> FormProblems {
    if id_in(sent, &FIELDS).is_some() {
        return FormProblems::new();
    }
    let asked = FIELDS.iter().find(|name| sent.contains_key(**name));
    vec![problem(asked.unwrap_or(&"state"), "Pick a state.")]
}

impl FormAbout<'_> {
    pub(super) async fn state_form(&self) -> Result<FormView, ChatRefusal> {
        let action = self.press.action();
        self.read(&[], &action).await?;
        let (table, [timeline, key, _]) = self.states()?;
        let row = row_of([(key, id_value(self.id))]);
        self.may_create(timeline, row, &action).await?;
        let words = words_of(self.press.kind);
        // Offered for a new pick: never an archived one.
        let offered = row_of([("isArchived", json!(false))]);
        let states = self
            .reader()
            .find(
                table,
                offered,
                &["_id", "name"],
                ("order", "ASC"),
                MAX_STATES,
            )
            .await
            .map_err(|error| unreadable(&error))?;
        let states: Vec<FormChoice> = states
            .iter()
            .filter_map(|state| Some(FormChoice::new(id_of(state)?, text_of(state, "name")?)))
            .collect();
        if states.is_empty() {
            return Err(ChatRefusal::Said(format!(
                "No {} are available to you in this project. Ask a Project Admin for access to them.",
                words.states
            )));
        }
        let record = self.record(&action).await?;
        let project_states = record
            .states(self.forms.service)
            .await
            .map_err(|error| unreadable(&error))?;
        // A state for some labels alone is no choice for a record without them.
        let not_offered = record
            .states_not_offered(self.forms.service)
            .await
            .map_err(|error| unreadable(&error))?;
        let later: Vec<FormChoice> = states
            .into_iter()
            .filter(|state| project_states.may_move(record.state_id.as_deref(), &state.value))
            .filter(|state| !not_offered.contains(&state.value.to_lowercase()))
            .collect();
        if later.is_empty() {
            return Err(ChatRefusal::Said(format!(
                "There is no later state to move this {} to.",
                noun(self.press.kind)
            )));
        }
        let asks = Asks::One {
            choices: later,
            picked: None,
        };
        let placeholder = format!("Select {}", words.label);
        Ok(FormView {
            title: words.title,
            heading: None,
            fields: vec![FormField::new(words.field, words.label, &placeholder, asks)],
            note: None,
        })
    }

    /// The table of the states and, for the record's state timeline, its table and there the
    /// columns of the record and of the state.
    fn states(&self) -> Result<(&'static str, [&'static str; 3]), ChatRefusal> {
        state_tables(self.press.kind.event_type())
            .ok_or_else(|| ChatRefusal::Said("The state of this cannot be changed.".to_owned()))
    }

    pub(super) async fn send_state(&self, sent: &Row) -> Result<FormSent, ChatRefusal> {
        let action = self.press.action();
        let Some(state_id) = id_in(sent, &FIELDS) else {
            return Ok(FormSent::Wrong(problems(sent)));
        };
        self.read(&[], &action).await?;
        let record = self.record(&action).await?;
        let (_, [timeline, key, state_column]) = self.states()?;
        let row = row_of([(key, id_value(self.id)), (state_column, id_value(state_id))]);
        self.create(timeline, row, &action).await?;
        // It is done: a name that cannot be read is no reason to say it is not.
        let states = record.states(self.forms.service).await.unwrap_or_default();
        let name = states
            .get(&state_id.to_string())
            .map(|state| state.name)
            .filter(|name| !name.is_empty());
        let state = match &name {
            Some(name) => bold_link(name, None),
            None => said("its new state"),
        };
        Ok(FormSent::Done(ChatAnswer {
            markdown: FeedMarkdown::template(
                &["➡️ You moved ", " to ", "."],
                &[
                    MarkdownArg::Markdown(&record.name),
                    MarkdownArg::Markdown(&state),
                ],
            )
            .into_string(),
            text: format!(
                "You moved {} to {}",
                record.label,
                name.as_deref().unwrap_or("its new state")
            ),
        }))
    }
}
