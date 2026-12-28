//! `page` typed to the bot in Microsoft Teams, and the card it opens (Node's
//! `MicrosoftTeamsPage`). What a page is, every chat shares: [`crate::chat_pages`].

use std::collections::HashMap;

use futures::future::join_all;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::{teams_action_of, value_of_press};
use crate::chat_members::{ChatMember, ChatRefusal};
use crate::chat_pages::{
    ChatPage, ChatPages, ChoiceKind, MentionedMember, MentionedPerson, PageAsked, PageForm,
    PagePlace, PageText, SubmittedPage, OBSERVERS, RESPONDERS, SUBMIT_PAGE_ABOUT_INCIDENT,
};
use crate::chat_record_forms::Opened;
use crate::router::workspace_common::chat_pages_of;
use crate::router::NotificationRouterState;
use crate::teams::answer_card::card_of;
use crate::teams::card_choices::{fit_lists, note};
use crate::teams::typed_text::page_tokens;
use crate::teams::TeamsMember;

/// What the card's button sends.
pub(super) const SUBMIT_PAGE_SOMEONE: &str = "SubmitPageSomeone";

/// The card's fields, and what it pages about. Node's cards have the same.
const WHO: &str = "pageTargets";
const MESSAGE: &str = "pageMessage";
const PAGE_AS: &str = "pageAs";
const ABOUT: &str = "pageAbout";

/// Whom to page, the message and what they are paged as, on the card that Node posted from an
/// incident's.
const FIELDS_ABOUT_INCIDENT: [&str; 3] = [
    "incidentPageTargets",
    "incidentPageMessage",
    "incidentPageAs",
];

/// Pages whom the message names, or posts the card that asks for what is missing.
pub(super) async fn run_command(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    member: &ChatMember,
    place: &TeamsPlace<'_>,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::MicrosoftTeams) else {
        return Ok(());
    };
    let text = PageText::read(&page_tokens(&message.activity));
    let channel_id = message.text_at("/channelData/channel/id");
    let mentioned = mentioned_members(&pages, place, &text.people);
    let asked = pages
        .asked(&text, channel_id.unwrap_or_default(), mentioned)
        .await?;
    match asked {
        PageAsked::Page {
            subject, targets, ..
        } => {
            let page = ChatPage {
                targets,
                message: &text.message,
                subject: &subject,
                as_observers: text.as_observers,
                place: None,
            };
            page_and_answer(message, &pages, place, page).await
        }
        PageAsked::Form(form) => post_form(place, &form).await,
    }
}

async fn post_form(place: &TeamsPlace<'_>, form: &PageForm) -> Result<(), ChatRefusal> {
    let posted = place.post_form(PageForm::TITLE, |size| card_of_form(form, size));
    posted.await.map_err(|error| {
        tracing::warn!(%error, "Microsoft Teams did not take the card to page someone.");
        ChatRefusal::Said(
            "Sorry, Microsoft Teams did not accept the form to page someone. @mention the people to page them at once."
                .to_owned(),
        )
    })
}

/// Posts the card that pages people about an incident, asked for on the incident's own card.
pub(super) async fn open_about_incident(
    state: &NotificationRouterState,
    member: &ChatMember,
    place: &TeamsPlace<'_>,
    id: Uuid,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::MicrosoftTeams) else {
        return Ok(());
    };
    match pages.form_about_incident(id).await? {
        Opened::Form(form) => post_form(place, &form).await,
        Opened::Answer(answer) => {
            place.answer(&answer, &[]).await;
            Ok(())
        }
    }
}

/// The card, sent. One left wrong is answered and stays; one that paged goes, so that nobody
/// pages with it twice.
pub(super) async fn submit_form(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    member: &ChatMember,
    place: &TeamsPlace<'_>,
    sent: &Map<String, Value>,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::MicrosoftTeams) else {
        return Ok(());
    };
    let submitted = submitted_page(sent);
    if let Some(problems) = submitted.problems() {
        let problems: Vec<String> = [problems.who, problems.message]
            .into_iter()
            .flatten()
            .collect();
        return Err(ChatRefusal::Said(problems.join(" ")));
    }
    let subject = pages.subject_of(&submitted).await?;
    let page = ChatPage {
        targets: submitted.targets(),
        message: &submitted.message,
        subject: &subject,
        as_observers: submitted.as_observers,
        place: None,
    };
    page_and_answer(message, &pages, place, page).await?;
    place.remove_pressed_card().await;
    Ok(())
}

/// The card's fields as Teams sends them. What was picked comes as "a,b,c".
fn submitted_page(sent: &Map<String, Value>) -> SubmittedPage {
    let field = |name: &str| sent.get(name).and_then(Value::as_str).unwrap_or_default();
    let ([who, message, page_as], value) =
        if teams_action_of(sent) == Some(SUBMIT_PAGE_ABOUT_INCIDENT) {
            let about = format!("incident:{}", value_of_press(sent));
            (FIELDS_ABOUT_INCIDENT, about)
        } else {
            ([WHO, MESSAGE, PAGE_AS], field(ABOUT).to_owned())
        };
    let picked = match sent.get(who) {
        Some(Value::Array(picked)) => picked.iter().filter_map(Value::as_str).collect(),
        _ => field(who).split(',').collect::<Vec<_>>(),
    };
    SubmittedPage {
        picked: picked
            .into_iter()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .collect(),
        message: field(message).to_owned(),
        as_observers: field(page_as) == OBSERVERS.0,
        value,
    }
}

/// Pages, shows the page where it was asked for, and tells the person what that does not show.
async fn page_and_answer(
    message: &TeamsMessage,
    pages: &ChatPages<'_>,
    place: &TeamsPlace<'_>,
    page: ChatPage<'_>,
) -> Result<(), ChatRefusal> {
    place.show_typing().await;
    let channel_id = message.text_at("/channelData/channel/id");
    let is_chat = message.is_in_a_chat();
    // A post to a channel names its team by the id Microsoft Graph has for it.
    let team_id = match channel_id {
        Some(_) if !is_chat => place.graph_team_id().await,
        _ => None,
    };
    let shown_at = if is_chat {
        Some(PagePlace {
            channel_id: message.conversation_id(),
            channel_name: "",
            team_id: None,
            is_chat,
        })
    } else {
        channel_id
            .zip(team_id.as_deref())
            .map(|(channel_id, team_id)| PagePlace {
                channel_id,
                channel_name: message
                    .text_at("/channelData/channel/name")
                    .unwrap_or_default(),
                team_id: Some(team_id),
                is_chat,
            })
    };
    let page = ChatPage {
        place: shown_at,
        ..page
    };
    if let Some(answer) = pages.page(page).await? {
        place.answer(&answer, &[]).await;
    }
    Ok(())
}

/// Who was mentioned, with what tells who they are in OneUptime: the account their Microsoft
/// Teams account is connected to, else the email address Teams has for them.
async fn mentioned_members(
    pages: &ChatPages<'_>,
    place: &TeamsPlace<'_>,
    people: &[MentionedPerson],
) -> Result<Vec<MentionedMember>, ChatRefusal> {
    let members = join_all(people.iter().map(|person| place.member(&person.id))).await;
    let members: Vec<TeamsMember> = members.into_iter().map(Option::unwrap_or_default).collect();
    let ids: Vec<&str> = members
        .iter()
        .filter_map(|member| member.aad_object_id.as_deref())
        .collect();
    let connected: HashMap<String, Uuid> = if ids.is_empty() {
        HashMap::new()
    } else {
        pages.connected_accounts(&ids).await?
    };
    Ok(people
        .iter()
        .zip(members)
        .map(|(person, member)| MentionedMember {
            person: person.clone(),
            connected_user_id: member
                .aad_object_id
                .and_then(|id| connected.get(&id).copied()),
            email: member.email,
            chat_name: member.name,
        })
        .collect())
}

/// What a choice's title starts with: a card has one list, without groups.
const fn choice_prefix(kind: ChoiceKind) -> &'static str {
    match kind {
        ChoiceKind::Schedule => "Schedule",
        ChoiceKind::Person => "Person",
        ChoiceKind::Team => "Team",
        ChoiceKind::Policy => "Policy",
    }
}

/// The form as a card of at most `size` bytes. Its longest lists are cut to fit.
fn card_of_form(form: &PageForm, size: usize) -> Value {
    let lengths = form.groups.iter().map(|group| group.choices.len());
    fit_lists(lengths.collect(), size, |shown| card_with(form, shown))
}

/// The card with the first of each kind's choices.
fn card_with(form: &PageForm, shown: &[usize]) -> Value {
    let text = |text: &str| json!({ "type": "TextBlock", "text": text, "wrap": true });
    let mut body = vec![json!({
        "type": "TextBlock", "text": PageForm::TITLE, "size": "Large", "weight": "Bolder",
    })];
    if let Some(heading) = &form.heading {
        let mut heading = text(heading.as_str());
        heading["spacing"] = json!("Small");
        body.push(heading);
    }
    for note in &form.notes {
        let note = FeedMarkdown::template(&["⚠️ ", ""], &[MarkdownArg::Text(note)]);
        body.push(text(note.as_str()));
    }

    let mut choices = Vec::new();
    let mut picked = Vec::new();
    let mut left_out = form.not_shown();
    for (group, shown) in form.groups.iter().zip(shown) {
        left_out += group.choices.len() - shown;
        for choice in group.choices.iter().take(*shown) {
            let title = format!("{} · {}", choice_prefix(group.kind), choice.label);
            choices.push(json!({ "title": title, "value": choice.value }));
            if form.picked.contains(&choice.value) {
                picked.push(choice.value.as_str());
            }
        }
    }
    let mut who = json!({
        "type": "Input.ChoiceSet",
        "id": WHO,
        "label": PageForm::WHO_LABEL,
        "placeholder": PageForm::WHO_PLACEHOLDER,
        "style": "compact",
        "isMultiSelect": true,
        "isRequired": true,
        "errorMessage": "Pick who to page.",
        "choices": choices,
    });
    if !picked.is_empty() {
        who["value"] = json!(picked.join(","));
    }
    body.extend([who, note(PageForm::WHO_HINT)]);
    if left_out > 0 {
        let choices = if left_out == 1 { "choice" } else { "choices" };
        body.push(note(&format!(
            "{left_out} more {choices} could not fit on this card. @mention a person to page them at once."
        )));
    }

    if let Some(as_observers) = form.as_observers {
        let value = if as_observers { OBSERVERS } else { RESPONDERS };
        let choices =
            [RESPONDERS, OBSERVERS].map(|(value, label)| json!({ "title": label, "value": value }));
        body.push(json!({
            "type": "Input.ChoiceSet",
            "id": PAGE_AS,
            "label": PageForm::PAGE_AS_LABEL,
            "style": "compact",
            "isMultiSelect": false,
            "value": value.0,
            "choices": choices,
        }));
        body.push(note(PageForm::PAGE_AS_HINT));
    }

    let mut message = json!({
        "type": "Input.Text",
        "id": MESSAGE,
        "label": PageForm::MESSAGE_LABEL,
        "placeholder": PageForm::MESSAGE_PLACEHOLDER,
        "isMultiline": true,
        "maxLength": form.max_message_length(),
    });
    let mut button = json!({ "action": SUBMIT_PAGE_SOMEONE });
    if form.is_about_a_record() {
        button[ABOUT] = json!(form.value);
    } else {
        message["isRequired"] = json!(true);
        message["errorMessage"] = json!("Write what the page is about.");
    }
    if !form.message.is_empty() {
        message["value"] = json!(cut_to_length(&form.message, form.max_message_length()));
    }
    body.extend([message, note(&form.message_hint)]);
    let submit = json!({
        "type": "Action.Submit",
        "title": PageForm::SUBMIT,
        "style": "positive",
        "data": button,
    });
    card_of(body, vec![submit])
}
