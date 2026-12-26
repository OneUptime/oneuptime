//! The forms that a record's message opens in Mattermost, as its interactive dialogs, and what a
//! sent one holds (Node's `MattermostActions` and `MattermostUtil.getDialog`). What they ask and do
//! is in [`crate::chat_record_forms`].
//!
//! A menu of a dialog picks one thing, so an on-call policy is executed at a time there. The forms
//! that a dialog has no fields for are offered in no message, whose View link opens the record.

use ou_markdown::fit_text_to_length;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::chat_members::{ChatRecordKind, ChatRefusal};
pub use crate::chat_record_forms::RecordForms;
use crate::chat_record_forms::{
    Asks, FormChoice, FormField, FormPress, FormSent, FormView, Opened, RecordForm,
};
use crate::mattermost_text::message_text;
use crate::record_channels::log::PressedAt;

/// The longest title of a dialog, name of a field and option of a menu, and the longest of the
/// texts that explain a field.
const MAX_TITLE: usize = 48;
const MAX_NAME: usize = 24;
const MAX_OPTION: usize = 75;
const MAX_EXPLANATION: usize = 150;

/// The longest text that a field with several lines takes.
const MAX_TEXT: usize = 3_000;

/// The most options of a menu.
const MAX_OPTIONS: usize = 100;

/// A form about a record that Mattermost draws.
#[derive(Debug, Clone, Copy)]
pub struct MattermostForm(FormPress);

/// What a button that asks for a form is answered with.
#[derive(Debug, Clone, PartialEq)]
pub enum MattermostOpened {
    /// The dialog, without the state that signs whom and what its submission is for.
    Dialog(Value),
    /// There is nothing left to do about the record: what is said instead.
    Answer(String),
}

/// What came of a form that was sent.
#[derive(Debug, Clone, PartialEq)]
pub enum MattermostSent {
    /// It stays open: what is wrong, by the names of the fields.
    Wrong(Map<String, Value>),
    /// It stays open: nothing was written, for this reason.
    NotDone(String),
    /// It closes, and whoever sent it is told this, where the record's channel does not show it.
    Done(Option<String>),
}

impl MattermostForm {
    /// The form that a button or an entry of a menu opens.
    pub fn opened_by(action_id: &str) -> Option<Self> {
        Self::of_action(action_id).filter(|form| !form.0.is_sent)
    }

    /// The form that is sent as this.
    pub fn sent_as(action_id: &str) -> Option<Self> {
        Self::of_action(action_id).filter(|form| form.0.is_sent)
    }

    fn of_action(action_id: &str) -> Option<Self> {
        let is_drawn = |press: &FormPress| match press.form {
            RecordForm::Note
            | RecordForm::State
            | RecordForm::OnCallPolicies
            | RecordForm::Severity => true,
            RecordForm::Role | RecordForm::CustomFields => false,
        };
        FormPress::of_action(action_id).filter(is_drawn).map(Self)
    }

    /// The kind of record it is about.
    pub fn kind(self) -> ChatRecordKind {
        self.0.kind
    }

    /// What it does, after "You do not have permission to".
    pub fn action(self) -> String {
        self.0.action()
    }

    /// What it is sent as.
    pub fn sends(self) -> &'static str {
        self.0.sends
    }

    /// The form about the record `id`.
    ///
    /// # Errors
    ///
    /// Why the member cannot do what it asks.
    pub async fn open(
        self,
        forms: &RecordForms<'_>,
        id: Uuid,
    ) -> Result<MattermostOpened, ChatRefusal> {
        Ok(match forms.open(self.0, id).await? {
            Opened::Form(view) => {
                MattermostOpened::Dialog(dialog_of(self.0, &view, forms.product_name))
            }
            Opened::Answer(answer) => MattermostOpened::Answer(message_text(&answer.markdown, &[])),
        })
    }

    /// Does what the form that was `sent` asks of the record `id`. `is_private` is whether it was
    /// opened from a direct message, where nothing shows what came of it.
    ///
    /// # Errors
    ///
    /// Why the member cannot do what it asks.
    pub async fn submit(
        self,
        forms: &RecordForms<'_>,
        id: Uuid,
        sent: &Map<String, Value>,
        pressed_at: PressedAt<'_>,
        is_private: bool,
    ) -> Result<MattermostSent, ChatRefusal> {
        Ok(match forms.submit(self.0, id, sent, pressed_at).await? {
            FormSent::Wrong(problems) => MattermostSent::Wrong(
                problems
                    .into_iter()
                    .map(|problem| (problem.field, json!(problem.words)))
                    .collect(),
            ),
            FormSent::NotDone(answer) => MattermostSent::NotDone(answer.text),
            FormSent::Done(_) if !is_private => MattermostSent::Done(None),
            FormSent::Done(answer) | FormSent::DoneBut(answer) | FormSent::Unchanged(answer) => {
                MattermostSent::Done(Some(message_text(&answer.markdown, &[])))
            }
        })
    }
}

/// How a dialog names what a form asks for, where a menu of it picks one, or it has less room.
fn in_a_dialog(form: RecordForm, field: &FormField) -> FormField {
    let (label, placeholder) = match form {
        RecordForm::State => ("State", "Select a state"),
        RecordForm::OnCallPolicies => ("On-Call Policy", "Select an on-call policy"),
        _ => (field.label.as_str(), field.placeholder.as_str()),
    };
    let hint = field.hint.as_ref();
    FormField {
        label: label.to_owned(),
        placeholder: placeholder.to_owned(),
        hint: hint.map(|hint| hint.replacen("Each policy", "The policy", 1)),
        ..field.clone()
    }
}

fn dialog_of(press: FormPress, view: &FormView, product_name: &str) -> Value {
    let fields = view.fields.iter();
    let fields: Vec<FormField> = fields.map(|field| in_a_dialog(press.form, field)).collect();
    let options = fields.iter().map(|field| choices_of(field).len());
    let introduction = [&view.heading, &view.note].into_iter().flatten();
    let mut introduction: Vec<String> = introduction
        .map(|words| words.as_str().to_owned())
        .collect();
    match options.map(|count| count.saturating_sub(MAX_OPTIONS)).sum() {
        0 => {}
        1 => introduction.push(format!(
            "1 more choice could not fit in this form: see {product_name}."
        )),
        more => introduction.push(format!(
            "{more} more choices could not fit in this form: see {product_name}."
        )),
    }
    let mut dialog = json!({
        "callback_id": press.sends,
        "title": cut(view.title, MAX_TITLE),
        "elements": fields.iter().filter_map(element).collect::<Vec<_>>(),
        "submit_label": press.form.submit(),
        "notify_on_cancel": false,
    });
    if !introduction.is_empty() {
        dialog["introduction_text"] = json!(message_text(&introduction.join("\n\n"), &[]));
    }
    dialog
}

/// A field of a dialog. None for one that a dialog does not have.
fn element(field: &FormField) -> Option<Value> {
    let mut element = json!({
        "name": field.name,
        "display_name": cut(&field.label, MAX_NAME),
        "optional": field.is_optional,
        "placeholder": cut(&field.placeholder, MAX_EXPLANATION),
    });
    if let Some(hint) = &field.hint {
        element["help_text"] = json!(cut(hint, MAX_EXPLANATION));
    }
    let picked = match &field.asks {
        Asks::Text { is_multiline, text } => {
            let (kind, longest) = if *is_multiline {
                ("textarea", MAX_TEXT)
            } else {
                ("text", MAX_EXPLANATION)
            };
            element["type"] = json!(kind);
            element["max_length"] = json!(longest);
            (!text.is_empty()).then(|| cut(text, longest))
        }
        Asks::One { picked, .. } => picked.clone(),
        Asks::Several { picked, .. } => picked.first().cloned(),
        Asks::Number(_) | Asks::Day(_) | Asks::Moment(_) => return None,
    };
    if let Asks::One { choices, .. } | Asks::Several { choices, .. } = &field.asks {
        let options = choices.iter().take(MAX_OPTIONS);
        element["type"] = json!("select");
        element["options"] = options
            .map(|choice| json!({ "text": cut(&choice.label, MAX_OPTION), "value": choice.value }))
            .collect();
    }
    if let Some(picked) = picked {
        element["default"] = json!(picked);
    }
    Some(element)
}

fn choices_of(field: &FormField) -> &[FormChoice] {
    match &field.asks {
        Asks::One { choices, .. } | Asks::Several { choices, .. } => choices,
        _ => &[],
    }
}

fn cut(text: &str, longest: usize) -> String {
    fit_text_to_length(text.trim(), longest, "…")
}

#[cfg(test)]
mod tests {
    use ou_markdown::FeedMarkdown;

    use super::*;

    type TestResult<T = ()> = Result<T, String>;

    fn form(action_id: &str) -> TestResult<FormPress> {
        let form = MattermostForm::opened_by(action_id);
        Ok(form.ok_or(format!("{action_id} opens no form"))?.0)
    }

    fn choices(count: usize) -> Vec<FormChoice> {
        (1..=count)
            .map(|number| FormChoice {
                value: format!("id-{number}"),
                label: format!("Choice {number}"),
            })
            .collect()
    }

    fn field(name: &str, label: &str, asks: Asks) -> FormField {
        FormField {
            name: name.to_owned(),
            label: label.to_owned(),
            placeholder: format!("Select {label}"),
            hint: None,
            is_optional: false,
            asks,
        }
    }

    #[test]
    fn a_dialog_asks_for_what_a_form_asks_for() -> TestResult {
        let note = field(
            "note",
            "Note",
            Asks::Text {
                is_multiline: true,
                text: String::new(),
            },
        );
        let view = FormView {
            title: "Add Private Note",
            heading: Some(FeedMarkdown::as_markdown("🔒 This incident is private.")),
            fields: vec![FormField {
                placeholder: "Note".to_owned(),
                hint: Some("Please type in plain text or markdown.".to_owned()),
                ..note
            }],
            note: None,
        };
        assert_eq!(
            dialog_of(form("AddIncidentNote")?, &view, "OneUptime"),
            json!({
                "callback_id": "SubmitIncidentNote",
                "title": "Add Private Note",
                "introduction_text": "🔒 This incident is private.",
                "elements": [{
                    "name": "note", "display_name": "Note", "optional": false,
                    "type": "textarea", "placeholder": "Note", "max_length": 3_000,
                    "help_text": "Please type in plain text or markdown.",
                }],
                "submit_label": "Submit",
                "notify_on_cancel": false,
            })
        );
        let view = FormView {
            title: "Change Severity",
            heading: None,
            fields: vec![field(
                "incidentSeverity",
                "Incident Severity",
                Asks::One {
                    choices: choices(2),
                    picked: Some("id-2".to_owned()),
                },
            )],
            note: None,
        };
        assert_eq!(
            dialog_of(form("ViewChangeIncidentSeverity")?, &view, "OneUptime"),
            json!({
                "callback_id": "SubmitChangeIncidentSeverity",
                "title": "Change Severity",
                "elements": [{
                    "name": "incidentSeverity", "display_name": "Incident Severity",
                    "optional": false, "type": "select",
                    "placeholder": "Select Incident Severity", "default": "id-2",
                    "options": [
                        { "text": "Choice 1", "value": "id-1" },
                        { "text": "Choice 2", "value": "id-2" },
                    ],
                }],
                "submit_label": "Save",
                "notify_on_cancel": false,
            })
        );
        Ok(())
    }

    #[test]
    fn a_menu_picks_one_policy_and_says_what_it_left_out() -> TestResult {
        let hint = "Each policy you pick pages its people about this alert.";
        let policies = Asks::Several {
            choices: choices(130),
            picked: Vec::new(),
        };
        let view = FormView {
            title: "Execute On-Call Policy",
            heading: None,
            fields: vec![FormField {
                hint: Some(hint.to_owned()),
                ..field("onCallPolicy", "On-Call Policies", policies)
            }],
            note: Some(FeedMarkdown::as_markdown("Showing the first 130 of 200.")),
        };
        let form = form("ViewExecuteAlertOnCallPolicy")?;
        let dialog = dialog_of(form, &view, "Acme Status");
        let asked = &dialog["elements"][0];
        assert_eq!(asked["display_name"], "On-Call Policy");
        assert_eq!(asked["placeholder"], "Select an on-call policy");
        assert_eq!(
            asked["help_text"],
            "The policy you pick pages its people about this alert."
        );
        assert_eq!(asked["options"].as_array().map(Vec::len), Some(100));
        assert_eq!(
            dialog["introduction_text"],
            "Showing the first 130 of 200.\n\n30 more choices could not fit in this form: see Acme Status."
        );
        Ok(())
    }

    #[test]
    fn a_form_without_fields_in_a_dialog_is_not_offered() {
        for action_id in ["ViewAssignIncidentRole", "ViewEditIncidentCustomFields"] {
            assert!(
                MattermostForm::opened_by(action_id).is_none(),
                "{action_id}"
            );
        }
        // What opens a form is not what it is sent as.
        assert!(MattermostForm::sent_as("ViewAddAlertNote").is_none());
        assert!(MattermostForm::opened_by("SubmitAlertNote").is_none());
        let sent = MattermostForm::sent_as("SubmitAlertNote");
        assert_eq!(
            sent.map(MattermostForm::action).as_deref(),
            Some("add a note to this alert")
        );
    }
}
