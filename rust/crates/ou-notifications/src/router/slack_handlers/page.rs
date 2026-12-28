//! `/oneuptime page` and its form in Slack (Node's `SlackPageActions`). What a page is, every
//! chat shares: [`crate::chat_pages`].
//!
//! ```text
//! /oneuptime page @nawaz The checkout API is throwing 500s
//! ```

use std::collections::{HashMap, HashSet};

use futures::future::join_all;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use uuid::Uuid;

use super::answer::SlackPlace;
use super::form::{input, modal, option, plain, text_box_of, Problems};
use super::form_origin::FormOrigin;
use crate::chat_members::{ChatMember, ChatRefusal};
use crate::chat_pages::{
    paging, ChatPage, ChatPages, Choice, MentionedMember, MentionedPerson, PageAsked, PageForm,
    PagePlace, PageText, SubmittedPage, OBSERVERS, RESPONDERS, SUBMIT_PAGE_ABOUT_INCIDENT,
};
use crate::chat_reader::{text_of, Row};
use crate::chat_record_forms::Opened;
use crate::router::workspace_common::chat_pages_of;
use crate::router::NotificationRouterState;
use crate::slack::typed_text::page_tokens;
use crate::slack::{build_slack_blocks, SlackBlockInput};

/// The form's callback id.
const SUBMIT_PAGE_SOMEONE: &str = "SubmitPageSomeone";

/// The form's fields: whom to page, the message, and what they are paged as.
const FIELDS: [&str; 3] = ["pageTargets", "pageMessage", "pageAs"];

/// The same fields of the form that Node opened from an incident's card.
const FIELDS_ABOUT_INCIDENT: [&str; 3] = [
    "incidentPageTargets",
    "incidentPageMessage",
    "incidentPageAs",
];

/// Pages whom `text` names, or opens the form. `text` is what was typed from "page" on, as Slack
/// sends it.
pub(super) async fn run_command(
    state: &NotificationRouterState,
    member: &ChatMember,
    place: &SlackPlace,
    text: &str,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::Slack) else {
        return Ok(());
    };
    let text = PageText::read(&page_tokens(text));
    let channel_id = place.sender.channel_id.as_deref().unwrap_or_default();
    let mentioned = mentioned_members(&pages, place, &text.people);
    let (subject, targets, names) = match pages.asked(&text, channel_id, mentioned).await? {
        PageAsked::Page {
            subject,
            targets,
            names,
        } => (subject, targets, names),
        PageAsked::Form(form) => return open(member, place, &form).await,
    };
    place.answer(&paging(&names, &subject)).await;
    let page = ChatPage {
        targets,
        message: &text.message,
        subject: &subject,
        as_observers: text.as_observers,
        place: place_of(place),
    };
    page_and_answer(&pages, place, page).await
}

async fn open(member: &ChatMember, place: &SlackPlace, form: &PageForm) -> Result<(), ChatRefusal> {
    let view = view_of(form, &place.sender.origin(member.project_id));
    place.open(&view, "page someone").await
}

/// Opens the form about an incident, from its card.
pub(super) async fn open_about_incident(
    state: &NotificationRouterState,
    member: &ChatMember,
    place: &SlackPlace,
    id: Uuid,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::Slack) else {
        return Ok(());
    };
    match pages.form_about_incident(id).await? {
        Opened::Form(form) => open(member, place, &form).await,
        Opened::Answer(answer) => {
            place.answer(&answer).await;
            Ok(())
        }
    }
}

/// A sent form, or what is wrong in it; none for another form. `value` is what it was opened
/// about.
pub(super) fn read_form(
    callback_id: &str,
    sent: &Row,
    value: String,
) -> Option<Result<SubmittedPage, Problems>> {
    let ([who, message, page_as], value) = match callback_id {
        SUBMIT_PAGE_SOMEONE => (FIELDS, value),
        SUBMIT_PAGE_ABOUT_INCIDENT => (FIELDS_ABOUT_INCIDENT, format!("incident:{value}")),
        _ => return None,
    };
    let picked = sent.get(who).and_then(Value::as_array);
    let picked = picked.into_iter().flatten().filter_map(Value::as_str);
    let submitted = SubmittedPage {
        picked: picked.map(str::to_owned).collect(),
        message: text_of(sent, message).unwrap_or_default().to_owned(),
        as_observers: text_of(sent, page_as) == Some(OBSERVERS.0),
        value,
    };
    Some(match submitted.problems() {
        Some(problems) => Err([(who, problems.who), (message, problems.message)]
            .into_iter()
            .filter_map(|(field, problem)| Some((field, problem?)))
            .collect()),
        None => Ok(submitted),
    })
}

/// Pages what a sent form says.
pub(super) async fn send(
    state: &NotificationRouterState,
    member: &ChatMember,
    place: &SlackPlace,
    submitted: &SubmittedPage,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::Slack) else {
        return Ok(());
    };
    let subject = pages.subject_of(submitted).await?;
    let page = ChatPage {
        targets: submitted.targets(),
        message: &submitted.message,
        subject: &subject,
        as_observers: submitted.as_observers,
        place: place_of(place),
    };
    page_and_answer(&pages, place, page).await
}

/// Who was mentioned, with what tells who they are in OneUptime. Slack is asked only for somebody
/// whose Slack account is not connected.
async fn mentioned_members(
    pages: &ChatPages<'_>,
    place: &SlackPlace,
    people: &[MentionedPerson],
) -> Result<Vec<MentionedMember>, ChatRefusal> {
    let ids: Vec<&str> = people.iter().map(|person| person.id.as_str()).collect();
    let connected = pages.connected_accounts(&ids).await?;
    let members = people.iter().map(|person| async {
        let connected_user_id = connected.get(&person.id).copied();
        let profile = match connected_user_id {
            Some(_) => None,
            None => {
                let profile = place.slack.users_info(&place.bot_token, &person.id).await;
                profile
                    .inspect_err(
                        |error| tracing::debug!(%error, "Slack did not say who a user is."),
                    )
                    .ok()
            }
        };
        let profile = profile.unwrap_or_default();
        MentionedMember {
            person: person.clone(),
            connected_user_id,
            email: profile.email,
            chat_name: profile.display_name,
        }
    });
    Ok(join_all(members).await)
}

/// Where the page's progress is shown.
fn place_of(place: &SlackPlace) -> Option<PagePlace<'_>> {
    Some(PagePlace {
        channel_id: place.sender.channel_id.as_deref()?,
        channel_name: place.sender.channel_name.as_deref().unwrap_or_default(),
        team_id: None,
        is_chat: false,
    })
}

async fn page_and_answer(
    pages: &ChatPages<'_>,
    place: &SlackPlace,
    page: ChatPage<'_>,
) -> Result<(), ChatRefusal> {
    if let Some(answer) = pages.page(page).await? {
        place.answer(&answer).await;
    }
    Ok(())
}

fn option_of(choice: &Choice) -> Value {
    option(&choice.label, &choice.value)
}

/// The form as a Slack modal.
fn view_of(form: &PageForm, origin: &FormOrigin) -> Value {
    let [who_field, message_field, page_as_field] = FIELDS;
    let mut opening: Vec<SlackBlockInput> = Vec::new();
    if let Some(heading) = &form.heading {
        opening.push(SlackBlockInput::Markdown(heading.as_str().to_owned()));
    }
    if !form.notes.is_empty() {
        let notes: Vec<MarkdownText> = form
            .notes
            .iter()
            .map(|note| FeedMarkdown::template(&["⚠️ ", ""], &[MarkdownArg::Text(note)]))
            .collect();
        let notes: Vec<MarkdownArg<'_>> = notes.iter().map(MarkdownArg::Markdown).collect();
        let notes = FeedMarkdown::join(&notes, "\n").into_string();
        opening.push(SlackBlockInput::Markdown(notes));
    }
    let mut blocks = build_slack_blocks(&opening, &HashMap::new(), true).blocks;

    let groups: Vec<Value> = form
        .groups
        .iter()
        .map(|group| {
            let options: Vec<Value> = group.choices.iter().map(option_of).collect();
            json!({ "label": plain(group.label), "options": options })
        })
        .collect();
    let mut who = json!({
        "type": "multi_static_select",
        "placeholder": plain(PageForm::WHO_PLACEHOLDER),
        "option_groups": groups,
    });
    let picked: HashSet<&str> = form.picked.iter().map(String::as_str).collect();
    let picked: Vec<Value> = form
        .groups
        .iter()
        .flat_map(|group| &group.choices)
        .filter(|choice| picked.contains(choice.value.as_str()))
        .map(option_of)
        .collect();
    // Slack refuses an empty list.
    if !picked.is_empty() {
        who["initial_options"] = json!(picked);
    }
    let hint = match form.not_shown() {
        0 => PageForm::WHO_HINT.to_owned(),
        1 => format!(
            "{} 1 more person isn't listed. @mention anyone to page them at once.",
            PageForm::WHO_HINT
        ),
        more => format!(
            "{} {more} more people aren't listed. @mention anyone to page them at once.",
            PageForm::WHO_HINT
        ),
    };
    blocks.push(input(
        who_field,
        PageForm::WHO_LABEL,
        Some(&hint),
        false,
        who,
    ));

    if let Some(as_observers) = form.as_observers {
        let (responders, observers) = (
            option(RESPONDERS.1, RESPONDERS.0),
            option(OBSERVERS.1, OBSERVERS.0),
        );
        let element = json!({
            "type": "static_select",
            "placeholder": plain(RESPONDERS.1),
            "options": [&responders, &observers],
            "initial_option": if as_observers { &observers } else { &responders },
        });
        let (label, hint) = (PageForm::PAGE_AS_LABEL, PageForm::PAGE_AS_HINT);
        blocks.push(input(page_as_field, label, Some(hint), false, element));
    }

    let message = text_box_of(
        PageForm::MESSAGE_PLACEHOLDER,
        true,
        form.max_message_length(),
        &form.message,
    );
    blocks.push(input(
        message_field,
        PageForm::MESSAGE_LABEL,
        Some(&form.message_hint),
        form.is_about_a_record(),
        message,
    ));

    modal(
        SUBMIT_PAGE_SOMEONE,
        PageForm::TITLE,
        PageForm::SUBMIT,
        &origin.write(&form.value),
        &blocks,
    )
}
