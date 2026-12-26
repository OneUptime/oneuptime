//! The forms a record's card opens in a chat: Add Note, Change State, Execute On-Call Policy, and
//! for an incident Change Severity, Assign Role and Edit Custom Fields (Node's
//! `WorkspaceNoteForm`, `WorkspaceExecuteOnCallPolicyForm`, `WorkspaceIncidentActions` and
//! `WorkspaceIncidentCustomFields`).
//!
//! What a form asks, what a sent one writes and what whoever sent it is told are the same in
//! every chat, and are here. Each chat draws the form, and reads what was typed and picked in it.
//!
//! Everything is read and written as the member the chat account is connected to. A form opens
//! only for somebody who may do what it does, which is asked again when it is sent.

mod custom_fields;
mod note;
mod policies;
mod role;
mod severity;
mod state;

use chrono::{DateTime, Utc};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) use note::{notes_of, public_notes_of};

use crate::chat_answers::{bold_link, ChatAnswer, PressedRecord};
use crate::chat_create::ListChoice;
use crate::chat_members::{
    assert_may_create, create_as_member, not_found_refusal, read_as_member, unreadable, ChatMember,
    ChatRecordKind, ChatRefusal,
};
use crate::chat_reader::{ChatReader, Row};
use crate::connect_requests::WorkspaceConnectRequestAgainKind;
use crate::public_note_approval::PublicNoteApprovalPresses;
use crate::record_channels::log::{log_button_press, PressedAt};
use crate::workspace_channel_members::join_names;

/// What a form does to a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordForm {
    Note,
    State,
    OnCallPolicies,
    Severity,
    Role,
    CustomFields,
}

impl RecordForm {
    /// The button that sends it.
    pub(crate) const fn submit(self) -> &'static str {
        match self {
            Self::Note | Self::State | Self::OnCallPolicies => "Submit",
            Self::Severity | Self::CustomFields => "Save",
            Self::Role => "Assign",
        }
    }
}

/// A button or a menu's entry that opens a form about a record, or the form itself when it is
/// sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FormPress {
    pub(crate) kind: ChatRecordKind,
    pub(crate) form: RecordForm,
    /// What the form is sent as.
    pub(crate) sends: &'static str,
    /// Whether it is the form that was sent.
    pub(crate) is_sent: bool,
}

/// Each form: the kind of record it is about, what opens it and what it is sent as (Node's
/// `SlackActionType`).
const FORMS: [(ChatRecordKind, RecordForm, &str, &str); 17] = {
    use ChatRecordKind::{Alert, AlertEpisode, Incident, IncidentEpisode, ScheduledMaintenance};
    use RecordForm::{CustomFields, Note, OnCallPolicies, Role, Severity, State};
    [
        (Incident, Note, "ViewAddIncidentNote", "SubmitIncidentNote"),
        (Alert, Note, "ViewAddAlertNote", "SubmitAlertNote"),
        (
            IncidentEpisode,
            Note,
            "ViewAddIncidentEpisodeNote",
            "SubmitIncidentEpisodeNote",
        ),
        (
            AlertEpisode,
            Note,
            "ViewAddAlertEpisodeNote",
            "SubmitAlertEpisodeNote",
        ),
        (
            ScheduledMaintenance,
            Note,
            "ViewAddScheduledMaintenanceNote",
            "SubmitScheduledMaintenanceNote",
        ),
        (
            Incident,
            State,
            "ViewChangeIncidentState",
            "SubmitChangeIncidentState",
        ),
        (
            Alert,
            State,
            "ViewChangeAlertState",
            "SubmitChangeAlertState",
        ),
        (
            IncidentEpisode,
            State,
            "ViewChangeIncidentEpisodeState",
            "SubmitChangeIncidentEpisodeState",
        ),
        (
            AlertEpisode,
            State,
            "ViewChangeAlertEpisodeState",
            "SubmitChangeAlertEpisodeState",
        ),
        (
            ScheduledMaintenance,
            State,
            "ViewChangeScheduledMaintenanceState",
            "SubmitChangeScheduledMaintenanceState",
        ),
        (
            Incident,
            OnCallPolicies,
            "ViewExecuteIncidentOnCallPolicy",
            "SubmitExecuteIncidentOnCallPolicy",
        ),
        (
            Alert,
            OnCallPolicies,
            "ViewExecuteAlertOnCallPolicy",
            "SubmitExecuteAlertOnCallPolicy",
        ),
        (
            IncidentEpisode,
            OnCallPolicies,
            "ViewExecuteIncidentEpisodeOnCallPolicy",
            "SubmitExecuteIncidentEpisodeOnCallPolicy",
        ),
        (
            AlertEpisode,
            OnCallPolicies,
            "ViewExecuteAlertEpisodeOnCallPolicy",
            "SubmitExecuteAlertEpisodeOnCallPolicy",
        ),
        (
            Incident,
            Severity,
            "ViewChangeIncidentSeverity",
            "SubmitChangeIncidentSeverity",
        ),
        (
            Incident,
            Role,
            "ViewAssignIncidentRole",
            "SubmitAssignIncidentRole",
        ),
        (
            Incident,
            CustomFields,
            "ViewEditIncidentCustomFields",
            "SubmitEditIncidentCustomFields",
        ),
    ]
};

/// How a sentence about a form names a kind of record.
const fn noun(kind: ChatRecordKind) -> &'static str {
    match kind {
        ChatRecordKind::ScheduledMaintenance => "maintenance event",
        _ => kind.noun(),
    }
}

impl FormPress {
    /// The form an action id is about, if it is one.
    pub(crate) fn of_action(action_id: &str) -> Option<Self> {
        let action_id = match action_id {
            // What the cards of this server carried before they had Node's ids.
            "AddIncidentNote" => "ViewAddIncidentNote",
            "AddAlertNote" => "ViewAddAlertNote",
            action_id => action_id,
        };
        FORMS.into_iter().find_map(|(kind, form, opens, sends)| {
            let is_sent = action_id == sends;
            (is_sent || action_id == opens).then_some(Self {
                kind,
                form,
                sends,
                is_sent,
            })
        })
    }

    /// What it does, after "You do not have permission to".
    pub(crate) fn action(&self) -> String {
        let noun = noun(self.kind);
        match self.form {
            RecordForm::Note => format!("add a note to this {noun}"),
            RecordForm::State => format!("change the state of this {noun}"),
            RecordForm::OnCallPolicies => format!("execute an on-call policy for this {noun}"),
            RecordForm::Severity => format!("change the severity of this {noun}"),
            RecordForm::Role => format!("assign a role on this {noun}"),
            RecordForm::CustomFields => format!("edit the custom fields of this {noun}"),
        }
    }

    /// What is pressed again to open it, and what that is called: a button of the record's card,
    /// or an entry of its menu.
    pub(crate) fn button(&self) -> (WorkspaceConnectRequestAgainKind, &'static str) {
        use WorkspaceConnectRequestAgainKind::{Button, MenuItem};
        match (self.form, self.kind) {
            (RecordForm::Note, ChatRecordKind::ScheduledMaintenance) => (MenuItem, "Add Note"),
            (RecordForm::Note, _) => (Button, "Add Note"),
            (RecordForm::State, ChatRecordKind::Incident) => (MenuItem, "Change Incident State"),
            (RecordForm::State, ChatRecordKind::Alert) => (MenuItem, "Change Alert State"),
            (RecordForm::State, ChatRecordKind::ScheduledMaintenance) => (MenuItem, "Change State"),
            (RecordForm::State, _) => (MenuItem, "Change Episode State"),
            // On the incidents' cards of older versions.
            (RecordForm::OnCallPolicies, ChatRecordKind::Incident) => {
                (Button, "Execute On-Call Policy")
            }
            (RecordForm::OnCallPolicies, _) => (MenuItem, "Execute On-Call Policy"),
            (RecordForm::Severity, _) => (MenuItem, "Change Severity"),
            (RecordForm::Role, _) => (MenuItem, "Assign Role"),
            (RecordForm::CustomFields, _) => (MenuItem, "Edit Custom Fields"),
        }
    }

    /// What Notification Logs call it.
    fn logged_as(&self) -> String {
        let record = match self.kind {
            ChatRecordKind::ScheduledMaintenance => "scheduled_maintenance".to_owned(),
            kind => kind.noun().replace(' ', "_"),
        };
        match self.form {
            RecordForm::Note => format!("add_{record}_note"),
            RecordForm::State => format!("change_{record}_state"),
            RecordForm::OnCallPolicies => format!("execute_{record}_on_call_policy"),
            RecordForm::Severity => format!("change_{record}_severity"),
            RecordForm::Role => format!("assign_{record}_role"),
            RecordForm::CustomFields => format!("edit_{record}_custom_fields"),
        }
    }

    /// What has to be corrected in a sent form first, as far as the form alone tells: what the
    /// project's own fields take is told by [`RecordForms::custom_field_problems`].
    pub(crate) fn problems(&self, sent: &Row) -> FormProblems {
        match self.form {
            RecordForm::Note => note::problems(sent),
            RecordForm::State => state::problems(sent),
            RecordForm::OnCallPolicies => policies::problems(sent),
            RecordForm::Severity => severity::problems(sent),
            RecordForm::Role => role::problems(sent),
            RecordForm::CustomFields => FormProblems::new(),
        }
    }
}

/// What is wrong with a sent form.
pub(crate) type FormProblems = Vec<FormProblem>;

/// What is wrong with a field of a sent form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormProblem {
    /// What the field is sent under.
    pub(crate) field: String,
    /// What the project calls it, when it is one of the project's own.
    pub(crate) name: Option<String>,
    /// What it is asked for.
    pub(crate) words: String,
}

/// A form, which each chat draws its own way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormView {
    /// At most 24 characters: a longer one is no title in Slack.
    pub(crate) title: &'static str,
    /// What is said over the fields.
    pub(crate) heading: Option<MarkdownText>,
    pub(crate) fields: Vec<FormField>,
    /// What is said under them.
    pub(crate) note: Option<MarkdownText>,
}

/// What a form asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormField {
    /// What it is sent under.
    pub(crate) name: String,
    pub(crate) label: String,
    /// What it shows while it is empty.
    pub(crate) placeholder: String,
    /// What is said under it.
    pub(crate) hint: Option<String>,
    pub(crate) is_optional: bool,
    pub(crate) asks: Asks,
}

/// How a field is filled in, and what it holds when the form opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asks {
    /// One line, or several.
    Text {
        is_multiline: bool,
        text: String,
    },
    Number(String),
    /// One of these.
    One {
        choices: Vec<FormChoice>,
        picked: Option<String>,
    },
    /// Any of these.
    Several {
        choices: Vec<FormChoice>,
        picked: Vec<String>,
    },
    /// A day, "2026-10-15".
    Day(Option<String>),
    /// A day and a time.
    Moment(Option<DateTime<Utc>>),
}

/// Something to pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormChoice {
    /// What is sent when it is picked.
    pub(crate) value: String,
    pub(crate) label: String,
}

impl FormChoice {
    fn new(value: impl ToString, label: impl Into<String>) -> Self {
        Self {
            value: value.to_string(),
            label: label.into(),
        }
    }
}

impl From<ListChoice> for FormChoice {
    fn from(choice: ListChoice) -> Self {
        Self::new(choice.id, choice.label)
    }
}

impl FormField {
    /// A field that has to be filled in.
    fn new(name: &str, label: &str, placeholder: &str, asks: Asks) -> Self {
        Self {
            name: name.to_owned(),
            label: label.to_owned(),
            placeholder: placeholder.to_owned(),
            hint: None,
            is_optional: false,
            asks,
        }
    }

    /// The same, with this said under it.
    fn hint(self, hint: &str) -> Self {
        let hint = (!hint.is_empty()).then(|| hint.to_owned());
        Self { hint, ..self }
    }
}

/// What a press that asks for a form is answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Opened<F = FormView> {
    Form(F),
    /// There is nothing left to do about the record: what is said instead.
    Answer(ChatAnswer),
}

/// What came of a form that was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FormSent {
    /// Nothing was written: these fields have to be corrected first.
    Wrong(FormProblems),
    /// Nothing was written, for the reason that is told.
    NotDone(ChatAnswer),
    /// Nothing had to be written: the record is as the form asks already.
    Unchanged(ChatAnswer),
    /// It is done, and the messages about the record show it: whoever sent the form has to be
    /// told only where they do not see those.
    Done(ChatAnswer),
    /// It is done, though not quite as asked.
    DoneBut(ChatAnswer),
}

/// The forms about records, for one member.
#[derive(Debug, Clone, Copy)]
pub struct RecordForms<'a> {
    pub pool: &'a PgPool,
    pub service: &'a PgService,
    pub member: &'a ChatMember,
    /// What the installation calls itself.
    pub product_name: &'a str,
    /// The server's own address, when it knows it.
    pub base_url: Option<&'a str>,
    /// Which products the server has on.
    pub products: Option<&'a ServerProducts>,
    /// What asks people to approve public notes.
    pub approvals: Option<&'a dyn PublicNoteApprovalPresses>,
}

impl<'a> RecordForms<'a> {
    /// The form about the record `id`.
    pub(crate) async fn open(&self, press: FormPress, id: Uuid) -> Result<Opened, ChatRefusal> {
        let form = self.about(press, id).await?;
        match press.form {
            RecordForm::Note => form.note_form().await.map(Opened::Form),
            RecordForm::State => form.state_form().await.map(Opened::Form),
            RecordForm::OnCallPolicies => form.policies_form().await,
            RecordForm::Severity => form.severity_form().await.map(Opened::Form),
            RecordForm::Role => form.role_form().await.map(Opened::Form),
            RecordForm::CustomFields => form.custom_fields_form().await.map(Opened::Form),
        }
    }

    /// What has to be corrected in the custom fields sent for the record `id`, as the project
    /// asks for them now.
    pub(crate) async fn custom_field_problems(
        &self,
        press: FormPress,
        id: Uuid,
        sent: &Row,
    ) -> Result<FormProblems, ChatRefusal> {
        let form = self.about(press, id).await?;
        form.custom_field_problems(sent).await
    }

    /// Does what a form that was sent asks of the record `id`. `pressed_at` is where, for
    /// Notification Logs.
    pub(crate) async fn submit(
        &self,
        press: FormPress,
        id: Uuid,
        sent: &Row,
        pressed_at: PressedAt<'_>,
    ) -> Result<FormSent, ChatRefusal> {
        let problems = press.problems(sent);
        if !problems.is_empty() {
            return Ok(FormSent::Wrong(problems));
        }
        let form = self.about(press, id).await?;
        let sent = match press.form {
            RecordForm::Note => form.send_note(sent).await,
            RecordForm::State => form.send_state(sent).await,
            RecordForm::OnCallPolicies => form.send_policies(sent).await,
            RecordForm::Severity => form.send_severity(sent).await,
            RecordForm::Role => form.send_role(sent).await,
            RecordForm::CustomFields => form.send_custom_fields(sent).await,
        }?;
        if matches!(sent, FormSent::Done(_) | FormSent::DoneBut(_)) {
            let record = Some((press.kind, id));
            log_button_press(
                self.pool,
                self.member,
                pressed_at,
                &press.logged_as(),
                record,
            )
            .await;
        }
        Ok(sent)
    }

    /// One form, when the products it is about are on.
    async fn about(&self, press: FormPress, id: Uuid) -> Result<FormAbout<'a>, ChatRefusal> {
        if let Some(products) = self.products {
            let runs = (press.form == RecordForm::OnCallPolicies).then_some(policies::RUNS);
            for table in runs.into_iter().chain([press.kind.table()]) {
                products
                    .assert_record_table_is_on(table)
                    .await
                    .map_err(|off| ChatRefusal::Said(off.to_string()))?;
            }
        }
        Ok(FormAbout {
            forms: *self,
            press,
            id,
        })
    }
}

/// One form about one record.
#[derive(Debug, Clone, Copy)]
struct FormAbout<'a> {
    forms: RecordForms<'a>,
    press: FormPress,
    id: Uuid,
}

impl<'a> FormAbout<'a> {
    fn reader(&self) -> ChatReader<'a> {
        let forms = self.forms;
        ChatReader {
            pool: forms.pool,
            service: forms.service,
            member: forms.member,
            product_name: forms.product_name,
            base_url: forms.base_url,
        }
    }

    /// The record as the member reads it, with `columns`; or why they may not.
    async fn read(&self, columns: &[&str], action: &str) -> Result<Row, ChatRefusal> {
        let RecordForms {
            pool,
            service,
            member,
            ..
        } = self.forms;
        read_as_member(
            service,
            pool,
            member,
            self.press.kind,
            self.id,
            columns,
            action,
        )
        .await
    }

    /// The record as an answer names it.
    async fn record(&self, action: &str) -> Result<PressedRecord, ChatRefusal> {
        let (pool, base_url) = (self.forms.pool, self.forms.base_url);
        let (project_id, kind) = (self.forms.member.project_id, self.press.kind);
        PressedRecord::read(pool, base_url, project_id, kind, self.id)
            .await
            .map_err(|error| unreadable(&error))?
            .ok_or_else(|| not_found_refusal(kind, action))
    }

    /// Whether the member may write `row`, asked without writing it.
    async fn may_create(&self, table: &str, row: Row, action: &str) -> Result<(), ChatRefusal> {
        assert_may_create(self.forms.service, self.forms.member, table, row, action).await
    }

    /// The row picked out of `table` in the form, as the member reads it now. `what` is "role".
    async fn picked(
        &self,
        table: &str,
        id: Uuid,
        columns: &[&str],
        what: &str,
    ) -> Result<Row, ChatRefusal> {
        let by_id = row_of([("_id", id_value(id))]);
        self.reader()
            .find(table, by_id, columns, ("name", "ASC"), 1)
            .await
            .map_err(|error| unreadable(&error))?
            .pop()
            .ok_or_else(|| self.not_available(what))
    }

    /// What is said of something picked that is gone, or out of the member's reach, by now.
    fn not_available(&self, what: &str) -> ChatRefusal {
        ChatRefusal::Said(format!(
            "Could not {}: the {what} you picked is not available to you in this project any more. Pick another one.",
            self.press.action()
        ))
    }

    /// Writes `row` as the member.
    async fn create(&self, table: &str, row: Row, action: &str) -> Result<Row, ChatRefusal> {
        let (service, member) = (self.forms.service, self.forms.member);
        create_as_member(service, member, table, row, Map::new(), action).await
    }
}

/// A row of these columns.
fn row_of<const N: usize>(columns: [(&str, Value); N]) -> Row {
    columns
        .into_iter()
        .map(|(column, value)| (column.to_owned(), value))
        .collect()
}

fn id_value(id: Uuid) -> Value {
    json!(id.to_string())
}

/// What was sent under the first of `names` that the form has, without the space around it.
fn text_in<'s>(sent: &'s Row, names: &[&str]) -> &'s str {
    names
        .iter()
        .find_map(|name| sent.get(*name)?.as_str())
        .unwrap_or_default()
        .trim()
}

/// The id picked in a field.
fn id_in(sent: &Row, names: &[&str]) -> Option<Uuid> {
    Uuid::try_parse(text_in(sent, names)).ok()
}

/// All that was picked in a field: a list or, as Microsoft Teams sends it, one text with commas
/// between.
fn picks_of(sent: Option<&Value>) -> Vec<&str> {
    let picks: Vec<&str> = match sent {
        Some(Value::Array(picks)) => picks.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(picks)) => picks.split(',').collect(),
        _ => Vec::new(),
    };
    picks
        .into_iter()
        .map(str::trim)
        .filter(|pick| !pick.is_empty())
        .collect()
}

fn problem(field: &str, words: &str) -> FormProblem {
    FormProblem {
        field: field.to_owned(),
        name: None,
        words: words.to_owned(),
    }
}

/// "**A**, **B** and **C**".
fn bold_names(names: &[impl AsRef<str>]) -> MarkdownText {
    let names = names.iter().map(|name| bold_link(name.as_ref(), None));
    join_names(&names.collect::<Vec<_>>())
}

/// Plain words as Markdown.
fn said(words: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(words)])
}
