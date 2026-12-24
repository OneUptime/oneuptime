//! `/oneuptime page` and its form in Slack (Node's `SlackPageActions`). What a page is, every
//! chat shares: [`crate::chat_pages`].
//!
//! ```text
//! /oneuptime page @nawaz The checkout API is throwing 500s
//! ```
//!
//! Slack waits three seconds, so it is answered first: the page is made behind the request, as
//! the member the Slack account is connected to, and they are told where they asked.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::future::join_all;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

use super::answer::SlackPlace;
use super::form_origin::FormOrigin;
use crate::chat_answers::ChatAnswer;
use crate::chat_members::{
    member_in_project, member_in_workspace, ChatMember, ChatRefusal, ChatWorkspace,
};
use crate::chat_pages::{
    is_ready, paged_names, paging, resolved_since, targets_of, ChatPage, ChatPages, Choice,
    MentionedMember, MentionedPerson, PageForm, PagePlace, PageText, SubmittedPage, OBSERVERS,
    RESPONDERS,
};
use crate::on_call_pages::OBSERVERS_NEED_A_RECORD;
use crate::router::workspace_common::{
    bot_token_of, chat_pages_of, database_of, slack_bot_token_for_workspace, slack_client_for_state,
};
use crate::router::NotificationRouterState;
use crate::slack::typed_text::page_tokens;
use crate::slack::{build_slack_blocks, SlackBlockInput};
use crate::workspace_app_outcomes::SlackRequestWorkspace;

/// The form's callback id.
pub(super) const SUBMIT_PAGE_SOMEONE: &str = "SubmitPageSomeone";

/// The form's fields.
const WHO: &str = "pageTargets";
const MESSAGE: &str = "pageMessage";
const PAGE_AS: &str = "pageAs";

/// `/oneuptime page`, as somebody ran it.
#[derive(Debug)]
pub(super) struct PageCommand {
    /// What follows the command, from "page" on.
    pub(super) text: String,
    pub(super) slack_user_id: String,
    pub(super) channel_id: Option<String>,
    pub(super) channel_name: Option<String>,
    pub(super) response_url: Option<String>,
    /// Opens a form, for three seconds.
    pub(super) trigger_id: Option<String>,
}

/// Runs the command behind the request. Slack shows nothing of its own for the empty answer.
pub(super) fn run_command(
    state: Arc<NotificationRouterState>,
    member: ChatMember,
    command: PageCommand,
) -> Response {
    ou_runtime::requests::spawn(async move {
        let Some(bot_token) = bot_token_of(&state, member.project_id, "Slack").await else {
            tracing::warn!(project_id = %member.project_id, "No Slack bot to answer a page with.");
            return;
        };
        let place = SlackPlace {
            slack: slack_client_for_state(&state),
            bot_token,
            slack_user_id: command.slack_user_id.clone(),
            channel_id: command.channel_id.clone(),
            thread_ts: None,
            response_url: command.response_url.clone(),
        };
        if let Err(refusal) = command.run(&state, &member, &place).await {
            refuse(&place, &refusal).await;
        }
    });
    StatusCode::OK.into_response()
}

/// The form, submitted: a field left wrong is said in the form, which stays open; else the form
/// closes and the page goes out.
pub(super) fn submit_form(
    state: Arc<NotificationRouterState>,
    workspace: SlackRequestWorkspace,
    slack_user_id: &str,
    payload: &Value,
) -> Response {
    let metadata = payload
        .pointer("/view/private_metadata")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (value, origin) = FormOrigin::read(metadata);
    let submitted = submitted_page(payload, value);
    if let Some(problems) = submitted.problems() {
        let errors: Map<String, Value> = [(WHO, problems.who), (MESSAGE, problems.message)]
            .into_iter()
            .filter_map(|(field, problem)| Some((field.to_owned(), json!(problem?))))
            .collect();
        return Json(json!({ "response_action": "errors", "errors": errors })).into_response();
    }
    let slack_user_id = slack_user_id.to_owned();
    ou_runtime::requests::spawn(async move {
        page_submitted(&state, &workspace, slack_user_id, &submitted, origin).await;
    });
    Json(json!({ "response_action": "clear" })).into_response()
}

/// A form's fields as Slack sends them.
fn submitted_page(payload: &Value, value: String) -> SubmittedPage {
    let field =
        |name: &str, at: &str| payload.pointer(&format!("/view/state/values/{name}/{name}/{at}"));
    let picked = field(WHO, "selected_options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| Some(option.get("value")?.as_str()?.to_owned()))
        .collect();
    let message = field(MESSAGE, "value").and_then(Value::as_str);
    let page_as = field(PAGE_AS, "selected_option/value").and_then(Value::as_str);
    SubmittedPage {
        picked,
        message: message.unwrap_or_default().to_owned(),
        as_observers: page_as == Some(OBSERVERS.0),
        value,
    }
}

async fn page_submitted(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    slack_user_id: String,
    submitted: &SubmittedPage,
    origin: FormOrigin,
) {
    let Some((pool, _)) = database_of(state) else {
        return;
    };
    let workspace = ChatWorkspace::SlackRequest(workspace);
    let auth = state.auth_resolver.as_deref();
    let (member, bot_token) = match origin.project_id {
        Some(project_id) => (
            member_in_project(pool, auth, workspace, project_id, &slack_user_id).await,
            bot_token_of(state, project_id, "Slack").await,
        ),
        None => (
            member_in_workspace(pool, auth, workspace, &slack_user_id).await,
            slack_bot_token_for_workspace(pool, state, workspace).await,
        ),
    };
    let Some(bot_token) = bot_token else {
        tracing::warn!("No Slack bot to answer a submitted page with.");
        return;
    };
    let place = SlackPlace {
        slack: slack_client_for_state(state),
        bot_token,
        slack_user_id,
        channel_id: origin.channel_id,
        thread_ts: origin.thread_ts,
        response_url: None,
    };
    let paged = match member {
        Ok(member) => page_of_form(state, &member, &place, submitted).await,
        Err(refusal) => Err(refusal),
    };
    if let Err(refusal) = paged {
        refuse(&place, &refusal).await;
    }
}

async fn page_of_form(
    state: &NotificationRouterState,
    member: &ChatMember,
    place: &SlackPlace,
    submitted: &SubmittedPage,
) -> Result<(), ChatRefusal> {
    let Some(pages) = chat_pages_of(state, member, WorkspaceType::Slack) else {
        return Ok(());
    };
    pages.assert_may_start().await?;
    let subject = pages.about_value(&submitted.value).await?;
    if submitted.is_about_a_record() && subject.record().is_none() {
        return Err(ChatRefusal::Said(resolved_since(&subject)));
    }
    pages.assert_may_page(&subject).await?;
    let page = ChatPage {
        targets: submitted.targets(),
        message: &submitted.message,
        subject: &subject,
        as_observers: submitted.as_observers,
        place: place_of(place, None),
    };
    page_and_answer(&pages, place, page).await
}

impl PageCommand {
    async fn run(
        &self,
        state: &NotificationRouterState,
        member: &ChatMember,
        place: &SlackPlace,
    ) -> Result<(), ChatRefusal> {
        let Some(pages) = chat_pages_of(state, member, WorkspaceType::Slack) else {
            return Ok(());
        };
        let text = PageText::read(&page_tokens(&self.text));
        pages.assert_may_start().await?;
        let channel_id = self.channel_id.as_deref().unwrap_or_default();
        let subject = pages.about_channel(channel_id).await?;
        if text.as_observers && subject.record().is_none() {
            return Err(ChatRefusal::Said(OBSERVERS_NEED_A_RECORD.to_owned()));
        }
        pages.assert_may_page(&subject).await?;
        let (people, groups) = tokio::try_join!(
            async {
                let mentioned = mentioned_members(&pages, place, &text.people).await?;
                pages.people(&mentioned).await
            },
            pages.groups(&text.groups),
        )?;
        if !is_ready(&text, &people, &groups, &subject) {
            let form = pages.form(&text, &people, &groups, &subject).await?;
            return self.open(place, member, &form, pages.product_name).await;
        }
        let names = paged_names(&people, &groups);
        place.answer(&paging(&names, &subject)).await;
        let page = ChatPage {
            targets: targets_of(&people, &groups),
            message: &text.message,
            subject: &subject,
            as_observers: text.as_observers,
            place: place_of(place, self.channel_name.as_deref()),
        };
        page_and_answer(&pages, place, page).await
    }

    async fn open(
        &self,
        place: &SlackPlace,
        member: &ChatMember,
        form: &PageForm,
        product_name: &str,
    ) -> Result<(), ChatRefusal> {
        let origin = FormOrigin {
            channel_id: self.channel_id.clone(),
            thread_ts: None,
            project_id: Some(member.project_id),
        };
        let too_late = || {
            ChatRefusal::Said(format!(
                "{product_name} couldn't open the form to page someone in time. Please run the command again."
            ))
        };
        let trigger_id = self.trigger_id.as_deref().ok_or_else(too_late)?;
        let view = view_of(form, &origin);
        match place
            .slack
            .views_open(&place.bot_token, trigger_id, &view)
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                tracing::debug!(%error, "Slack did not open the form to page someone.");
                Err(too_late())
            }
        }
    }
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
fn place_of<'a>(place: &'a SlackPlace, channel_name: Option<&'a str>) -> Option<PagePlace<'a>> {
    Some(PagePlace {
        channel_id: place.channel_id.as_deref()?,
        channel_name: channel_name.unwrap_or_default(),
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

async fn refuse(place: &SlackPlace, refusal: &ChatRefusal) {
    let why = refusal.text(ChatWorkspace::Slack(""));
    place.answer(&ChatAnswer::plain(&why)).await;
}

fn plain(text: &str) -> Value {
    json!({ "type": "plain_text", "text": text })
}

fn option(label: &str, value: &str) -> Value {
    json!({ "text": plain(label), "value": value })
}

fn option_of(choice: &Choice) -> Value {
    option(&choice.label, &choice.value)
}

/// A field of the form.
fn input(name: &str, label: &str, hint: &str, is_optional: bool, mut element: Value) -> Value {
    element["action_id"] = json!(name);
    json!({
        "type": "input",
        "block_id": name,
        "optional": is_optional,
        "label": plain(label),
        "hint": plain(hint),
        "element": element,
    })
}

/// The form as a Slack modal.
fn view_of(form: &PageForm, origin: &FormOrigin) -> Value {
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
    blocks.push(input(WHO, PageForm::WHO_LABEL, &form.who_hint, false, who));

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
        blocks.push(input(PAGE_AS, label, hint, false, element));
    }

    let max_length = form.max_message_length();
    let mut message = json!({
        "type": "plain_text_input",
        "multiline": true,
        "placeholder": plain(PageForm::MESSAGE_PLACEHOLDER),
        "max_length": max_length,
    });
    if !form.message.is_empty() {
        message["initial_value"] = json!(ou_markdown::cut_to_length(&form.message, max_length));
    }
    blocks.push(input(
        MESSAGE,
        PageForm::MESSAGE_LABEL,
        &form.message_hint,
        form.is_about_a_record(),
        message,
    ));

    json!({
        "type": "modal",
        "callback_id": SUBMIT_PAGE_SOMEONE,
        "private_metadata": origin.write(&form.value),
        "title": plain(PageForm::TITLE),
        "submit": plain(PageForm::SUBMIT),
        "close": plain("Cancel"),
        "blocks": blocks,
    })
}
