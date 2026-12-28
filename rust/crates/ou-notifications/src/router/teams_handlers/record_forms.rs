//! The forms that a record's card opens in Microsoft Teams, and its Page Someone: how the forms are
//! drawn as cards, and what a sent one holds (Node's `MicrosoftTeamsIncidentMoreActions`, and the
//! actions of each kind of record). What they ask and do is in [`crate::chat_record_forms`].
//!
//! Anybody in a conversation can send a card that was posted there, so that whoever sends it is
//! asked for their permissions, and not whoever it was posted for. Teams shows nothing under a
//! field, and nothing to one person alone: what is wrong in a card and what came of it are both
//! said in the conversation, to whoever sent it. A card that did what it asks is taken away, so that
//! nobody sends it twice. One left wrong stays, to be corrected and sent again.

use std::collections::HashMap;

use chrono::SecondsFormat;
use ou_config::js;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{
    FeedMarkdown, MarkdownArg, MarkdownText, MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::{page, teams_action_of, value_of_press};
use crate::chat_answers::{pressed_button, ChatAnswer};
use crate::chat_members::{ChatMember, ChatRecordKind, ChatRefusal};
use crate::chat_pages::{SUBMIT_PAGE_ABOUT_INCIDENT, VIEW_PAGE_ABOUT_INCIDENT};
use crate::chat_reader::Row;
use crate::chat_record_forms::{
    Asks, FormChoice, FormField, FormPress, FormProblem, FormSent, FormView, Opened, RecordForm,
};
use crate::record_channels::log::PressedAt;
use crate::router::workspace_common::{
    database_of, member_of_press, product_name_of, record_forms_of,
};
use crate::router::NotificationRouterState;
use crate::teams::answer_card::card_of;
use crate::teams::card_choices::{fit_lists, note};
use crate::teams::time_zone::CardZone;

/// The longest text a field takes.
const MAX_TEXT_LENGTH: usize = 3_000;

/// A card asks for a moment in two fields, which are sent under its name and these.
const DAY: &str = "__date";
const TIME: &str = "__time";

/// What the button carries of the zone the times are asked in.
const TIMEZONE: &str = "timezone";

/// What somebody asks for on a record's card.
#[derive(Debug, Clone, Copy)]
enum Asked {
    /// A form, or what a sent one says.
    Form(FormPress),
    /// The card that pages people about an incident.
    Page,
    /// That card, as Node posted it, sent.
    PageSent,
}

impl Asked {
    fn pressed(action_id: &str) -> Option<Self> {
        match action_id {
            VIEW_PAGE_ABOUT_INCIDENT => Some(Self::Page),
            SUBMIT_PAGE_ABOUT_INCIDENT => Some(Self::PageSent),
            _ => FormPress::of_action(action_id).map(Self::Form),
        }
    }

    fn kind(self) -> ChatRecordKind {
        match self {
            Self::Form(press) => press.kind,
            Self::Page | Self::PageSent => ChatRecordKind::Incident,
        }
    }
}

/// Does what a button of a record's card asks for, or a card that one opened; whether `press` is
/// of such a button.
pub(super) async fn answer(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    press: &Map<String, Value>,
) -> bool {
    let action_id = teams_action_of(press).unwrap_or_default();
    let Some(asked) = Asked::pressed(action_id) else {
        return false;
    };
    let Some((pool, _)) = database_of(state) else {
        return true;
    };
    let Some(mut place) = TeamsPlace::of(state, message).await else {
        return true;
    };
    let value = value_of_press(press);
    // What is no id names no record.
    let id = Uuid::try_parse(value.trim()).unwrap_or_default();
    let again = pressed_button(action_id, value, None, product_name_of(state));
    let person = (message.workspace(), message.sender_id());
    let record = (asked.kind(), id);
    let (member, project_id) = member_of_press(state, pool, person, record, &again.purpose).await;
    place.project_id = project_id;
    let done = match member {
        Ok(member) => act(state, message, &member, &place, asked, id, press).await,
        Err(refusal) => Err(refusal),
    };
    if let Err(refusal) = done {
        place.refuse(&refusal, &again, project_id).await;
    }
    true
}

/// Does what was asked, as the member who asked it.
async fn act(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    member: &ChatMember,
    place: &TeamsPlace<'_>,
    asked: Asked,
    id: Uuid,
    pressed: &Map<String, Value>,
) -> Result<(), ChatRefusal> {
    let press = match asked {
        Asked::Page => return page::open_about_incident(state, member, place, id).await,
        Asked::PageSent => {
            return page::submit_form(state, message, member, place, pressed).await;
        }
        Asked::Form(press) => press,
    };
    let Some(forms) = record_forms_of(state, member) else {
        return Ok(());
    };
    let zone = CardZone::of(&message.activity, pressed.get(TIMEZONE));
    if !press.is_sent {
        match forms.open(press, id).await? {
            Opened::Form(view) => {
                let card = FormCard {
                    press,
                    id,
                    view: &view,
                    zone,
                    product_name: forms.product_name,
                };
                card.post(place).await?;
            }
            Opened::Answer(answer) => {
                place.answer(&answer, &[]).await;
            }
        }
        return Ok(());
    }
    let pressed_at = PressedAt {
        workspace: WorkspaceType::MicrosoftTeams,
        channel_id: Some(message.conversation_id()),
    };
    let fields = fields_of(pressed, zone);
    let sent = forms.submit(press, id, &fields, pressed_at).await?;
    let (answer, is_done) = match sent {
        FormSent::Wrong(problems) => (to_correct(press.form, &problems), false),
        FormSent::NotDone(answer) => (answer, false),
        FormSent::Unchanged(answer) | FormSent::Done(answer) | FormSent::DoneBut(answer) => {
            (answer, true)
        }
    };
    place.answer(&answer, &[]).await;
    if is_done {
        place.remove_pressed_card().await;
    }
    Ok(())
}

/// What a card's button says: Node's word, which is not always the one of its other chats.
const fn submit_of(form: RecordForm) -> &'static str {
    match form {
        RecordForm::State => "Change",
        RecordForm::OnCallPolicies => "Execute",
        form => form.submit(),
    }
}

/// The fields of a sent card as the forms read them: a moment is one of them.
fn fields_of(sent: &Map<String, Value>, zone: CardZone) -> Row {
    let text = |name: String| {
        let text = sent.get(&name).and_then(Value::as_str);
        text.unwrap_or_default().trim()
    };
    let mut fields = Row::new();
    for (name, value) in sent {
        let moment = name.strip_suffix(DAY).or_else(|| name.strip_suffix(TIME));
        let Some(moment) = moment else {
            fields.insert(name.clone(), value.clone());
            continue;
        };
        let (day, time) = (
            text(format!("{moment}{DAY}")),
            text(format!("{moment}{TIME}")),
        );
        let at = match (day, time) {
            ("", "") => json!(""),
            // A day alone begins at midnight. A time alone is no moment, which the field says.
            (day, "") => moment_of(zone, day, "00:00"),
            (day, time) => moment_of(zone, day, time),
        };
        fields.insert(moment.to_owned(), at);
    }
    fields
}

fn moment_of(zone: CardZone, day: &str, time: &str) -> Value {
    match zone.moment(day, time) {
        Some(at) => json!(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        None => json!(format!("{day} {time}")),
    }
}

/// What whoever sent a card is told of what they have to correct: "Pick a role and pick a person,
/// then press Assign again."
fn to_correct(form: RecordForm, problems: &[FormProblem]) -> ChatAnswer {
    let submit = submit_of(form);
    let of_fields: Option<Vec<MarkdownText>> = problems
        .iter()
        .map(|problem| {
            let parts = [
                MarkdownArg::Text(problem.name.as_deref()?),
                MarkdownArg::Text(&problem.words),
            ];
            Some(FeedMarkdown::template(&["**", "**: ", ""], &parts))
        })
        .collect();
    if let Some(of_fields) = of_fields {
        let lines: Vec<MarkdownArg<'_>> = of_fields.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&lines, None);
        let start = format!("Nothing was saved. Fix these, then press {submit} again:\n\n");
        return ChatAnswer {
            markdown: FeedMarkdown::template(&[&start, ""], &[MarkdownArg::Markdown(&list)])
                .into_string(),
            text: "Nothing was saved: some fields need fixing".to_owned(),
        };
    }
    let problems = problems.iter().enumerate();
    let asked: Vec<String> = problems
        .map(|(index, problem)| {
            let words = problem.words.trim_end_matches('.');
            let mut letters = words.chars();
            match letters.next() {
                Some(first) if index > 0 => format!("{}{}", first.to_lowercase(), letters.as_str()),
                _ => words.to_owned(),
            }
        })
        .collect();
    ChatAnswer::plain(&format!(
        "{}, then press {submit} again.",
        asked.join(" and ")
    ))
}

/// A form as a card.
struct FormCard<'a> {
    press: FormPress,
    /// The record it is about.
    id: Uuid,
    view: &'a FormView,
    /// The zone of whoever opened it, for its times.
    zone: CardZone,
    product_name: &'a str,
}

impl FormCard<'_> {
    async fn post(&self, place: &TeamsPlace<'_>) -> Result<(), ChatRefusal> {
        let posted = place.post_form(self.view.title, |size| self.within(size));
        posted.await.map_err(|error| {
            let action = self.press.action();
            tracing::warn!(%error, "Microsoft Teams did not take the card to {action}.");
            ChatRefusal::Unavailable(format!(
                "Sorry, I couldn't open the form to {action}: Microsoft Teams did not accept it. You can do it in {} instead.",
                self.product_name
            ))
        })
    }

    /// The card in at most `size` bytes.
    fn within(&self, size: usize) -> Value {
        // A card with none of its choices asks for nothing.
        let [.., smallest, _] = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
        let size = size.max(smallest);
        let fields = &self.view.fields;
        // A field of the project's own is asked for whole or not at all: what is picked in one, and
        // is not among its choices, would be saved as cleared.
        if self.press.form == RecordForm::CustomFields {
            return fit_lists(vec![fields.len()], size, |shown| {
                let shown = shown.first().copied().unwrap_or_default();
                self.card(fields.iter().take(shown).map(|field| (field, usize::MAX)))
            });
        }
        let lengths = fields.iter().map(|field| choices_of(field).len());
        fit_lists(lengths.collect(), size, |shown| {
            self.card(fields.iter().zip(shown.iter().copied()))
        })
    }

    /// The card with these fields, each with as many of its choices.
    fn card<'f>(&self, fields: impl Iterator<Item = (&'f FormField, usize)>) -> Value {
        let view = self.view;
        let mut body = vec![json!({
            "type": "TextBlock", "text": view.title, "size": "Large", "weight": "Bolder",
            "wrap": true,
        })];
        body.extend(
            view.heading.as_ref().map(
                |heading| json!({ "type": "TextBlock", "text": heading.as_str(), "wrap": true }),
            ),
        );
        let words = self.words_for_empty_fields();
        let (mut fields_shown, mut choices_left_out) = (0, 0);
        for (field, shown) in fields {
            fields_shown += 1;
            choices_left_out += choices_of(field).len().saturating_sub(shown);
            body.extend(self.elements(field, shown, words.get(&field.name)));
        }
        let left_out = match choices_left_out {
            0 => None,
            1 => Some("1 more choice could not fit on this card".to_owned()),
            more => Some(format!("{more} more choices could not fit on this card")),
        };
        let product = said(self.product_name);
        body.extend(left_out.map(|left_out| note(&format!("{left_out}: see {product}."))));
        match view.fields.len() - fields_shown {
            0 => {}
            1 => body.push(note(&format!(
                "1 more field doesn't fit on this card: edit it in {product}."
            ))),
            more => body.push(note(&format!(
                "{more} more fields don't fit on this card: edit them in {product}."
            ))),
        }
        body.extend(view.note.as_ref().map(|under| note(under.as_str())));
        let mut sends = json!({ "action": self.press.sends, "actionValue": self.id });
        // The times are read where they were shown, whoever sends the card.
        if let CardZone::Named(_) = self.zone {
            let moments = view.fields.iter();
            if moments
                .map(|field| &field.asks)
                .any(|asks| matches!(asks, Asks::Moment(_)))
            {
                sends[TIMEZONE] = json!(self.zone.name());
            }
        }
        let submit = json!({
            "type": "Action.Submit",
            "title": submit_of(self.press.form),
            "style": "positive",
            "data": sends,
        });
        card_of(body, vec![submit])
    }

    /// What each field that has to be filled in is asked for when it is left empty.
    fn words_for_empty_fields(&self) -> HashMap<String, String> {
        let names = self.view.fields.iter().map(|field| field.name.clone());
        let empty: Row = names.map(|name| (name, json!(""))).collect();
        let problems = self.press.problems(&empty).into_iter();
        problems
            .map(|problem| (problem.field, problem.words))
            .collect()
    }

    /// A field, and what is said under it.
    fn elements(&self, field: &FormField, shown: usize, when_empty: Option<&String>) -> Vec<Value> {
        let input = |kind: &str, value: Option<Value>| {
            let mut input = json!({ "type": kind, "id": field.name, "label": field.label });
            if !field.placeholder.is_empty() {
                input["placeholder"] = json!(field.placeholder);
            }
            if let Some(value) = value {
                input["value"] = value;
            }
            if !field.is_optional {
                input["isRequired"] = json!(true);
                if let Some(words) = when_empty {
                    input["errorMessage"] = json!(words);
                }
            }
            input
        };
        let list = |choices: &[FormChoice], picked: &[String], takes_several: bool| {
            let choices = &choices[..shown.min(choices.len())];
            let is_offered = |pick: &&String| choices.iter().any(|choice| &choice.value == *pick);
            let picked: Vec<&str> = picked
                .iter()
                .filter(is_offered)
                .map(String::as_str)
                .collect();
            let value = (!picked.is_empty()).then(|| json!(picked.join(",")));
            let choices: Vec<Value> = choices
                .iter()
                .map(|choice| json!({ "title": choice.label, "value": choice.value }))
                .collect();
            let mut list = input("Input.ChoiceSet", value);
            list["style"] = json!("compact");
            list["isMultiSelect"] = json!(takes_several);
            list["choices"] = json!(choices);
            list
        };
        let mut elements = match &field.asks {
            Asks::Text { is_multiline, text } => {
                let value = (!text.is_empty()).then(|| json!(text));
                let mut box_of_text = input("Input.Text", value);
                box_of_text["isMultiline"] = json!(is_multiline);
                box_of_text["maxLength"] = json!(MAX_TEXT_LENGTH);
                vec![box_of_text]
            }
            Asks::Number(text) => {
                let number = text.parse().ok().map(js::json_number);
                vec![input("Input.Number", number)]
            }
            Asks::One { choices, picked } => vec![list(choices, picked.as_slice(), false)],
            Asks::Several { choices, picked } => vec![list(choices, picked, true)],
            Asks::Day(day) => vec![input("Input.Date", day.as_ref().map(|day| json!(day)))],
            Asks::Moment(at) => {
                let (day, time) = at.map(|at| self.zone.day_and_time(at)).unzip();
                let mut day = input("Input.Date", day.map(|day| json!(day)));
                day["id"] = json!(format!("{}{DAY}", field.name));
                let mut time = input("Input.Time", time.map(|time| json!(time)));
                time["id"] = json!(format!("{}{TIME}", field.name));
                time["label"] = json!(format!("Time in {}", self.zone.name()));
                vec![day, time]
            }
        };
        let hint = field.hint.as_deref();
        elements.extend(hint.map(|hint| note(said(hint).as_str())));
        elements
    }
}

fn choices_of(field: &FormField) -> &[FormChoice] {
    match &field.asks {
        Asks::One { choices, .. } | Asks::Several { choices, .. } => choices,
        _ => &[],
    }
}

/// Plain words as Markdown.
fn said(words: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(words)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, asks: Asks) -> FormField {
        FormField {
            name: name.to_owned(),
            label: name.to_owned(),
            placeholder: String::new(),
            hint: None,
            is_optional: true,
            asks,
        }
    }

    fn choices(count: usize) -> Vec<FormChoice> {
        (0..count)
            .map(|number| FormChoice {
                value: format!("00000000-0000-0000-0000-{number:012}"),
                label: format!("Choice {number}"),
            })
            .collect()
    }

    type TestResult<T = ()> = Result<T, String>;

    fn press(action_id: &str) -> TestResult<FormPress> {
        FormPress::of_action(action_id).ok_or(format!("{action_id} opens no form"))
    }

    fn view(title: &'static str, fields: Vec<FormField>) -> FormView {
        FormView {
            title,
            heading: Some(FeedMarkdown::as_markdown("🚨 **INC-42** Checkout is down")),
            fields,
            note: None,
        }
    }

    fn card(action_id: &str, view: &FormView, size: usize) -> TestResult<Value> {
        let new_york = json!("America/New_York");
        let card = FormCard {
            press: press(action_id)?,
            id: Uuid::from_u128(7),
            view,
            zone: CardZone::of(&json!({}), Some(&new_york)),
            product_name: "OneUptime",
        };
        Ok(card.within(size))
    }

    const ROOMY: usize = 40 * 1024;

    #[test]
    fn a_card_asks_for_what_a_form_asks_for() -> TestResult {
        let asks_for_a_note = view(
            "Add Note",
            vec![
                FormField {
                    placeholder: "Select Note Type".to_owned(),
                    is_optional: false,
                    ..field(
                        "noteType",
                        Asks::One {
                            choices: vec![FormChoice {
                                value: "public".to_owned(),
                                label: "Public Note".to_owned(),
                            }],
                            picked: None,
                        },
                    )
                },
                FormField {
                    hint: Some("Type *plain* text.".to_owned()),
                    is_optional: false,
                    ..field(
                        "note",
                        Asks::Text {
                            is_multiline: true,
                            text: String::new(),
                        },
                    )
                },
            ],
        );
        assert_eq!(
            card("ViewAddIncidentNote", &asks_for_a_note, ROOMY)?,
            json!({
                "type": "AdaptiveCard",
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "version": "1.5",
                "body": [
                    {
                        "type": "TextBlock", "text": "Add Note",
                        "size": "Large", "weight": "Bolder", "wrap": true,
                    },
                    {
                        "type": "TextBlock", "text": "🚨 **INC-42** Checkout is down",
                        "wrap": true,
                    },
                    {
                        "type": "Input.ChoiceSet", "id": "noteType", "label": "noteType",
                        "placeholder": "Select Note Type", "style": "compact",
                        "isMultiSelect": false, "isRequired": true,
                        "errorMessage": "Pick a note type.",
                        "choices": [{ "title": "Public Note", "value": "public" }],
                    },
                    {
                        "type": "Input.Text", "id": "note", "label": "note",
                        "isMultiline": true, "maxLength": 3_000, "isRequired": true,
                        "errorMessage": "Type a note.",
                    },
                    {
                        "type": "TextBlock", "text": r"Type \*plain\* text.", "wrap": true,
                        "isSubtle": true, "size": "Small", "spacing": "Small",
                    },
                ],
                "actions": [{
                    "type": "Action.Submit", "title": "Submit", "style": "positive",
                    "data": {
                        "action": "SubmitIncidentNote",
                        "actionValue": "00000000-0000-0000-0000-000000000007",
                    },
                }],
            })
        );
        Ok(())
    }

    #[test]
    fn a_field_opens_with_what_it_holds() -> TestResult {
        let view = view(
            "Edit Custom Fields",
            vec![
                field("users", Asks::Number("1200.5".to_owned())),
                field("none", Asks::Number(String::new())),
                field(
                    "regions",
                    Asks::Several {
                        choices: choices(3),
                        picked: choices(2).into_iter().map(|choice| choice.value).collect(),
                    },
                ),
                field("due", Asks::Day(Some("2026-10-15".to_owned()))),
                field("called", Asks::Moment("2026-10-15T02:30:00Z".parse().ok())),
                field("ended", Asks::Moment(None)),
            ],
        );
        let card = card("ViewEditIncidentCustomFields", &view, ROOMY)?;
        let body = card["body"].as_array().cloned().unwrap_or_default();
        let fields: Vec<[&Value; 4]> = body[2..]
            .iter()
            .map(|field| ["type", "id", "label", "value"].map(|key| &field[key]))
            .collect();
        let both = "00000000-0000-0000-0000-000000000000,00000000-0000-0000-0000-000000000001";
        assert_eq!(
            fields,
            [
                [
                    &json!("Input.Number"),
                    &json!("users"),
                    &json!("users"),
                    &json!(1200.5)
                ],
                [
                    &json!("Input.Number"),
                    &json!("none"),
                    &json!("none"),
                    &Value::Null
                ],
                [
                    &json!("Input.ChoiceSet"),
                    &json!("regions"),
                    &json!("regions"),
                    &json!(both)
                ],
                [
                    &json!("Input.Date"),
                    &json!("due"),
                    &json!("due"),
                    &json!("2026-10-15")
                ],
                // On the clocks of whoever opened it.
                [
                    &json!("Input.Date"),
                    &json!("called__date"),
                    &json!("called"),
                    &json!("2026-10-14")
                ],
                [
                    &json!("Input.Time"),
                    &json!("called__time"),
                    &json!("Time in America/New_York"),
                    &json!("22:30")
                ],
                [
                    &json!("Input.Date"),
                    &json!("ended__date"),
                    &json!("ended"),
                    &Value::Null
                ],
                [
                    &json!("Input.Time"),
                    &json!("ended__time"),
                    &json!("Time in America/New_York"),
                    &Value::Null
                ],
            ]
        );
        assert_eq!(
            card["actions"][0]["data"],
            json!({
                "action": "SubmitEditIncidentCustomFields",
                "actionValue": "00000000-0000-0000-0000-000000000007",
                "timezone": "America/New_York",
            })
        );
        assert_eq!(card["actions"][0]["title"], "Save");
        let is_required = |field: &Value| field.get("isRequired").is_some();
        assert!(!body.iter().any(is_required), "{card:#}");
        Ok(())
    }

    #[test]
    fn a_card_that_is_too_large_loses_choices_or_whole_fields_and_says_so() -> TestResult {
        let last_said = |card: &Value| {
            let body = card["body"].as_array().cloned().unwrap_or_default();
            body.last()
                .map(|last| last["text"].clone())
                .unwrap_or_default()
        };
        let several = Asks::Several {
            choices: choices(400),
            picked: Vec::new(),
        };
        let policies = view(
            "Execute On-Call Policy",
            vec![field("onCallPolicy", several)],
        );
        for size in MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES {
            let card = card("ViewExecuteAlertOnCallPolicy", &policies, size)?;
            let shown = card["body"][2]["choices"].as_array().map(Vec::len);
            let shown = shown.unwrap_or_default();
            assert!((50..400).contains(&shown), "{shown} in {size}");
            let left_out = 400 - shown;
            assert_eq!(
                last_said(&card),
                json!(format!(
                    "{left_out} more choices could not fit on this card: see OneUptime."
                ))
            );
            assert_eq!(card["actions"][0]["title"], "Execute");
        }
        // Those that fit are asked for with every choice they have.
        let regions = |name: &str| {
            let picked = choices(100).pop().map(|choice| choice.value);
            let choices = choices(100);
            field(name, Asks::One { choices, picked })
        };
        let fields = ["a", "b", "c", "d", "e"].map(regions);
        let fields = view("Edit Custom Fields", fields.into_iter().collect());
        let card = card("ViewEditIncidentCustomFields", &fields, ROOMY)?;
        let body = card["body"].as_array().cloned().unwrap_or_default();
        let lists: Vec<usize> = body
            .iter()
            .filter_map(|field| Some(field["choices"].as_array()?.len()))
            .collect();
        assert!((1..5).contains(&lists.len()), "{lists:?}");
        assert!(lists.iter().all(|list| *list == 100), "{lists:?}");
        let said = last_said(&card);
        let said = said.as_str().unwrap_or_default();
        assert!(said.contains(" more field"), "{said}");
        assert!(said.ends_with("in OneUptime."), "{said}");
        Ok(())
    }

    #[test]
    fn a_day_and_a_time_are_one_moment() {
        let new_york = CardZone::of(&json!({}), Some(&json!("America/New_York")));
        for (day, time, moment) in [
            ("2026-10-14", "22:30", "2026-10-15T02:30:00.000Z"),
            ("2026-10-14", "", "2026-10-14T04:00:00.000Z"),
            ("", "", ""),
            ("", "22:30", " 22:30"),
        ] {
            let sent = json!({
                "action": "SubmitEditIncidentCustomFields",
                "called__date": day, "called__time": time, "users": 12,
            });
            let sent = sent.as_object().cloned().unwrap_or_default();
            assert_eq!(
                Value::Object(fields_of(&sent, new_york)),
                json!({
                    "action": "SubmitEditIncidentCustomFields", "called": moment, "users": 12,
                })
            );
        }
    }

    #[test]
    fn whoever_left_something_out_is_told_what_to_do_next() -> TestResult {
        let told = |action_id: &str, sent: &Value| -> TestResult<String> {
            let press = press(action_id)?;
            let sent = sent.as_object().cloned().unwrap_or_default();
            Ok(to_correct(press.form, &press.problems(&sent)).text)
        };
        for (action_id, sent, said) in [
            (
                "SubmitIncidentNote",
                json!({ "noteType": "", "note": " " }),
                "Pick a note type and type a note, then press Submit again.",
            ),
            (
                "SubmitChangeAlertState",
                json!({}),
                "Pick a state, then press Change again.",
            ),
            (
                "SubmitExecuteIncidentOnCallPolicy",
                json!({ "onCallPolicy": "" }),
                "Pick at least one on-call policy, then press Execute again.",
            ),
            (
                "SubmitChangeIncidentSeverity",
                json!({}),
                "Pick a severity, then press Save again.",
            ),
            (
                "SubmitAssignIncidentRole",
                json!({}),
                "Pick a role and pick a person, then press Assign again.",
            ),
        ] {
            assert_eq!(told(action_id, &sent)?, said);
        }
        let problem = |name: &str, words: &str| FormProblem {
            field: "customField_1".to_owned(),
            name: Some(name.to_owned()),
            words: words.to_owned(),
        };
        let problems = [
            problem("Users *", "Enter a number."),
            problem("Due", "Pick a date."),
        ];
        let answer = to_correct(RecordForm::CustomFields, &problems);
        assert_eq!(
            answer.markdown,
            "Nothing was saved. Fix these, then press Save again:\n\n- **Users \\***: Enter a number.\n- **Due**: Pick a date."
        );
        assert_eq!(answer.text, "Nothing was saved: some fields need fixing");
        Ok(())
    }
}
