//! The forms that a record's card opens in Slack, and its Page Someone: how the forms are drawn as
//! Slack's modals, and what a sent one holds. What they ask and do is in
//! [`crate::chat_record_forms`].
//!
//! Slack waits three seconds, so that it is answered first: the form is opened, and what a sent
//! one asks is done, behind the request, as the member the Slack account is connected to in the
//! record's project. What is wrong in a form is said in it, and it stays open.
//!
//! What was done shows in the record's channel, so that nobody is told of it a second time. Only
//! whoever pressed on a message that nobody else sees is told, and whoever did not get all they
//! asked for.

use std::collections::HashSet;
use std::sync::Arc;

use axum::response::Response;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::fit_text_to_length;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::answer::{SlackPlace, SlackSender};
use super::form::{closes, fields_of, input, modal, option, select, stays_open, text_box_of};
use super::form_origin::FormOrigin;
use super::page;
use crate::chat_answers::{pressed_button, ChatAnswer};
use crate::chat_members::{ChatMember, ChatRecordKind, ChatRefusal, ChatWorkspace};
use crate::chat_pages::VIEW_PAGE_ABOUT_INCIDENT;
use crate::chat_reader::Row;
use crate::chat_record_forms::{
    Asks, FormChoice, FormField, FormPress, FormProblems, FormSent, FormView, Opened, RecordForm,
};
use crate::record_channels::log::PressedAt;
use crate::router::workspace_common::{
    database_of, member_of_press, product_name_of, record_forms_of,
};
use crate::router::NotificationRouterState;
use crate::workspace_app_outcomes::SlackRequestWorkspace;
use crate::workspace_bot_posts::{slack_blocks_of, PostBlock};

/// The longest text a field takes.
const MAX_TEXT_LENGTH: usize = 3_000;

/// The longest text that an empty field shows.
const MAX_PLACEHOLDER_LENGTH: usize = 150;

/// What is said of a form whose fields became others while it was filled in.
const FIELDS_CHANGED: &str = "Nothing was saved: the fields of the form changed while you filled it in. Please open it again.";

/// What somebody asks for on a record's card.
enum Asked {
    /// A form.
    Form(FormPress),
    /// What a form was sent for, with what is in it.
    Sent(FormPress, Row),
    /// The form that pages people about an incident.
    Page,
}

impl Asked {
    fn action_id(&self) -> &'static str {
        match self {
            Self::Form(press) | Self::Sent(press, _) => press.sends,
            Self::Page => VIEW_PAGE_ABOUT_INCIDENT,
        }
    }

    fn kind(&self) -> ChatRecordKind {
        match self {
            Self::Form(press) | Self::Sent(press, _) => press.kind,
            Self::Page => ChatRecordKind::Incident,
        }
    }
}

/// Opens the form that a button or a menu's entry of a record's card asks for; whether it is one.
/// `value` is the record's id.
pub(super) fn pressed(
    state: &Arc<NotificationRouterState>,
    sender: &SlackSender,
    action_id: &str,
    value: &str,
) -> bool {
    let asked = match FormPress::of_action(action_id) {
        Some(press) if !press.is_sent => Asked::Form(press),
        None if action_id == VIEW_PAGE_ABOUT_INCIDENT => Asked::Page,
        _ => return false,
    };
    run(state, sender.clone(), asked, value.to_owned());
    true
}

/// A sent form: it stays open with what is wrong in it, or closes, and what it asks is done. None
/// for another form.
pub(super) async fn form_sent(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    slack_user_id: &str,
    payload: &Value,
) -> Option<Response> {
    let text = |at: &str| payload.pointer(at).and_then(Value::as_str);
    let press = FormPress::of_action(text("/view/callback_id")?).filter(|press| press.is_sent)?;
    let (value, origin) = FormOrigin::read(text("/view/private_metadata").unwrap_or_default());
    let sender = SlackSender::of_form(workspace, slack_user_id, origin);
    let sent = fields_of(payload);
    let problems = match press.form {
        RecordForm::CustomFields => {
            let problems = custom_field_problems(state, &sender, press, &value, &sent).await;
            problems.unwrap_or_default()
        }
        _ => press.problems(&sent),
    };
    if !problems.is_empty() {
        let problems = problems.into_iter();
        let problems = problems.map(|problem| (problem.field, problem.words));
        return Some(stays_open(problems));
    }
    run(state, sender, Asked::Sent(press, sent), value);
    Some(closes())
}

/// What is wrong with the custom fields sent, which only the project's own fields tell. None when
/// that cannot be told here: whoever sent them learns why once the form is closed.
async fn custom_field_problems(
    state: &NotificationRouterState,
    sender: &SlackSender,
    press: FormPress,
    value: &str,
    sent: &Row,
) -> Option<FormProblems> {
    let (pool, _) = database_of(state)?;
    let id = record_id(value);
    let (member, _) = member_of(state, pool, sender, (press.kind, id), &press.action()).await;
    let member = member.ok()?;
    let forms = record_forms_of(state, &member)?;
    forms.custom_field_problems(press, id, sent).await.ok()
}

/// The record a press or a form names. What is no id names no record.
fn record_id(value: &str) -> Uuid {
    Uuid::try_parse(value.trim()).unwrap_or_default()
}

/// The member `sender` is in the project of the record, and that project.
async fn member_of(
    state: &NotificationRouterState,
    pool: &PgPool,
    sender: &SlackSender,
    record: (ChatRecordKind, Uuid),
    action: &str,
) -> (Result<ChatMember, ChatRefusal>, Option<Uuid>) {
    let workspace = ChatWorkspace::SlackRequest(&sender.workspace);
    let person = (workspace, sender.slack_user_id.as_str());
    member_of_press(state, pool, person, record, action).await
}

/// Does what was asked behind the request.
fn run(state: &Arc<NotificationRouterState>, sender: SlackSender, asked: Asked, value: String) {
    let state = Arc::clone(state);
    ou_runtime::requests::spawn(async move { act(&state, sender, &asked, &value).await });
}

/// Does what was asked, or tells `sender` why not.
async fn act(state: &NotificationRouterState, sender: SlackSender, asked: &Asked, value: &str) {
    let Some((pool, _)) = database_of(state) else {
        return;
    };
    let press = pressed_button(asked.action_id(), value, None, product_name_of(state));
    let id = record_id(value);
    let record = (asked.kind(), id);
    let (member, project_id) = member_of(state, pool, &sender, record, &press.purpose).await;
    let place = SlackPlace::of(state, sender, project_id).await;
    let done = match member {
        Ok(member) => run_as(state, &member, &place, asked, id).await,
        Err(refusal) => Err(refusal),
    };
    if let Err(refusal) = done {
        place.refuse(state, &refusal, &press, project_id).await;
    }
}

async fn run_as(
    state: &NotificationRouterState,
    member: &ChatMember,
    place: &SlackPlace,
    asked: &Asked,
    id: Uuid,
) -> Result<(), ChatRefusal> {
    let Some(forms) = record_forms_of(state, member) else {
        return Ok(());
    };
    match asked {
        Asked::Page => page::open_about_incident(state, member, place, id).await,
        Asked::Form(press) => match forms.open(*press, id).await? {
            Opened::Form(form) => {
                let origin = place.sender.origin(member.project_id);
                let view = view_of(&form, *press, &origin.write(&id.to_string()));
                place.open(&view, &press.action()).await
            }
            Opened::Answer(answer) => {
                place.answer(&answer).await;
                Ok(())
            }
        },
        Asked::Sent(press, sent) => {
            let pressed_at = PressedAt {
                workspace: WorkspaceType::Slack,
                channel_id: place.sender.channel_id.as_deref(),
            };
            let sent = forms.submit(*press, id, sent, pressed_at).await?;
            if let Some(answer) = answer_to(sent, place.sender.is_private) {
                place.answer(&answer).await;
            }
            Ok(())
        }
    }
}

/// What whoever sent a form is told; none where the record's channel shows it.
fn answer_to(sent: FormSent, is_private: bool) -> Option<ChatAnswer> {
    match sent {
        FormSent::Done(_) if !is_private => None,
        FormSent::Done(answer)
        | FormSent::DoneBut(answer)
        | FormSent::Unchanged(answer)
        | FormSent::NotDone(answer) => Some(answer),
        FormSent::Wrong(_) => Some(ChatAnswer::plain(FIELDS_CHANGED)),
    }
}

/// The form as a modal.
fn view_of(form: &FormView, press: FormPress, metadata: &str) -> Value {
    let heading = form.heading.as_ref();
    let heading = heading.map(|heading| PostBlock::Markdown(heading.as_str().to_owned()));
    let note = form.note.as_ref();
    let note = note.map(|note| PostBlock::Context(note.as_str().to_owned()));
    let mut blocks = slack_blocks_of(heading.as_slice());
    blocks.extend(form.fields.iter().filter_map(field));
    blocks.extend(slack_blocks_of(note.as_slice()));
    let submit = press.form.submit();
    modal(press.sends, form.title, submit, metadata, &blocks)
}

/// A field of the form. None for a list with nothing to pick, which Slack refuses.
fn field(field: &FormField) -> Option<Value> {
    let placeholder = fit_text_to_length(&field.placeholder, MAX_PLACEHOLDER_LENGTH, "…");
    // Slack takes nothing empty to begin with.
    let filled_in = |kind: &str, starts_with: &str, value: Option<Value>| {
        let mut element = json!({ "type": kind });
        if let Some(value) = value {
            element[starts_with] = value;
        }
        element
    };
    let element = match &field.asks {
        Asks::Text { is_multiline, text } => {
            text_box_of(&placeholder, *is_multiline, MAX_TEXT_LENGTH, text)
        }
        Asks::Number(text) => {
            let text = (!text.is_empty()).then(|| json!(text));
            let mut element = filled_in("number_input", "initial_value", text);
            element["is_decimal_allowed"] = json!(true);
            element
        }
        Asks::One { choices, picked } => list(false, &placeholder, choices, picked.as_slice())?,
        Asks::Several { choices, picked } => list(true, &placeholder, choices, picked)?,
        Asks::Day(day) => {
            let day = day.as_ref().map(|day| json!(day));
            filled_in("datepicker", "initial_date", day)
        }
        Asks::Moment(at) => {
            let seconds = at.map(|at| json!(at.timestamp()));
            filled_in("datetimepicker", "initial_date_time", seconds)
        }
    };
    let hint = field.hint.as_deref();
    Some(input(
        &field.name,
        &field.label,
        hint,
        field.is_optional,
        element,
    ))
}

/// A list, with what it opens with.
fn list(
    takes_several: bool,
    placeholder: &str,
    choices: &[FormChoice],
    picked: &[String],
) -> Option<Value> {
    if choices.is_empty() {
        return None;
    }
    let options: Vec<Value> = choices
        .iter()
        .map(|choice| option(&choice.label, &choice.value))
        .collect();
    let mut element = select(takes_several, placeholder, &options);
    let picked: HashSet<&str> = picked.iter().map(String::as_str).collect();
    let is_picked = |option: &&Value| {
        option["value"]
            .as_str()
            .is_some_and(|value| picked.contains(value))
    };
    let mut picked = options.iter().filter(is_picked).peekable();
    match (picked.peek(), takes_several) {
        (None, _) => {}
        (Some(first), false) => element["initial_option"] = json!(first),
        (Some(_), true) => element["initial_options"] = picked.cloned().collect(),
    }
    Some(element)
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use ou_markdown::FeedMarkdown;

    use super::*;

    fn asks(asks: Asks) -> FormField {
        FormField {
            name: "field".to_owned(),
            label: "A field".to_owned(),
            placeholder: "Pick".to_owned(),
            hint: None,
            is_optional: false,
            asks,
        }
    }

    fn element(field_asks: Asks) -> Value {
        let mut block = field(&asks(field_asks)).unwrap_or_default();
        block["element"].take()
    }

    fn choices(count: usize) -> Vec<FormChoice> {
        (0..count)
            .map(|number| FormChoice {
                value: format!("v{number}"),
                label: format!("Choice {number}"),
            })
            .collect()
    }

    #[test]
    fn a_form_is_drawn_with_what_it_opens_with() {
        let text = element(Asks::Text {
            is_multiline: true,
            text: "Kept".to_owned(),
        });
        assert_eq!(
            text,
            json!({
                "type": "plain_text_input",
                "action_id": "field",
                "multiline": true,
                "max_length": 3_000,
                "placeholder": { "type": "plain_text", "text": "Pick" },
                "initial_value": "Kept",
            })
        );
        assert_eq!(
            element(Asks::Number("4.5".to_owned())),
            json!({
                "type": "number_input",
                "action_id": "field",
                "is_decimal_allowed": true,
                "initial_value": "4.5",
            })
        );
        assert_eq!(
            element(Asks::Number(String::new())).get("initial_value"),
            None
        );
        assert_eq!(
            element(Asks::Day(Some("2026-10-15".to_owned()))),
            json!({ "type": "datepicker", "action_id": "field", "initial_date": "2026-10-15" })
        );
        let at = DateTime::from_timestamp(1_792_051_200, 0);
        assert_eq!(
            element(Asks::Moment(at)),
            json!({
                "type": "datetimepicker",
                "action_id": "field",
                "initial_date_time": 1_792_051_200,
            })
        );
        assert_eq!(
            element(Asks::Moment(None)),
            json!({ "type": "datetimepicker", "action_id": "field" })
        );
    }

    #[test]
    fn a_list_opens_with_what_is_picked_and_takes_no_empty_one() {
        let one = |picked: Option<&str>| {
            element(Asks::One {
                choices: choices(2),
                picked: picked.map(str::to_owned),
            })
        };
        assert_eq!(one(Some("v1"))["initial_option"]["value"], "v1");
        assert_eq!(one(None).get("initial_option"), None);
        // What is not offered any more is not picked.
        assert_eq!(one(Some("gone")).get("initial_option"), None);

        let several = element(Asks::Several {
            choices: choices(120),
            picked: vec!["v119".to_owned(), "v3".to_owned()],
        });
        let picked: Vec<&Value> = several["initial_options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|option| &option["value"])
            .collect();
        assert_eq!(picked, ["v3", "v119"]);
        assert_eq!(
            several["option_groups"][1]["options"]
                .as_array()
                .map(Vec::len),
            Some(20)
        );
        assert_eq!(
            field(&asks(Asks::Several {
                choices: Vec::new(),
                picked: Vec::new(),
            })),
            None
        );
    }

    #[test]
    fn a_form_says_what_it_is_about_over_its_fields_and_the_rest_under_them(
    ) -> Result<(), &'static str> {
        let said = |text: &str| Some(FeedMarkdown::as_markdown(text));
        let press = FormPress::of_action("ViewChangeIncidentSeverity");
        let press = press.ok_or("no such form")?;
        let view = view_of(
            &FormView {
                title: "Change Severity",
                heading: said("🚨 **INC-42** Checkout is down"),
                fields: vec![FormField {
                    hint: Some("h".repeat(2_100)),
                    is_optional: true,
                    ..asks(Asks::Number(String::new()))
                }],
                note: said("Leave a field empty to clear it."),
            },
            press,
            "42",
        );
        assert_eq!(view["callback_id"], "SubmitChangeIncidentSeverity");
        assert_eq!(view["private_metadata"], "42");
        assert_eq!(view["title"]["text"], "Change Severity");
        assert_eq!(view["submit"]["text"], "Save");
        let blocks = view["blocks"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<&Value> = blocks.iter().map(|block| &block["type"]).collect();
        assert_eq!(kinds, ["section", "input", "context"]);
        assert_eq!(
            blocks[0]["text"]["text"], "🚨 *INC-42* Checkout is down",
            "{blocks:#?}"
        );
        assert_eq!(blocks[1]["optional"], true);
        let hint = blocks[1]["hint"]["text"].as_str().unwrap_or_default();
        assert_eq!(hint.chars().count(), 2_000);
        Ok(())
    }

    #[test]
    fn what_the_channel_shows_is_told_only_where_nobody_else_looks() {
        let answer = || ChatAnswer::plain("Done.");
        assert_eq!(answer_to(FormSent::Done(answer()), false), None);
        assert_eq!(
            answer_to(FormSent::Done(answer()), true),
            Some(answer()),
            "on a message only they see"
        );
        for sent in [
            FormSent::DoneBut(answer()),
            FormSent::Unchanged(answer()),
            FormSent::NotDone(answer()),
        ] {
            assert_eq!(answer_to(sent, false), Some(answer()));
        }
        let changed = answer_to(FormSent::Wrong(FormProblems::new()), false);
        assert_eq!(changed, Some(ChatAnswer::plain(FIELDS_CHANGED)));
    }
}
