//! What people ask OneUptime for in Slack, and what becomes of it: the words typed after
//! `/oneuptime`, the app's shortcuts, the buttons of its Home tab, and the forms these open
//! (Node's `SlackCommandActions`). The words are Microsoft Teams' too
//! ([`crate::chat_commands`]).
//!
//! Slack waits three seconds, so that it is answered first: what was asked is done behind the
//! request, as the member the Slack account is connected to, and they are told where they asked.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::Value;
use sqlx::PgPool;

use super::answer::{to_the_presser, SlackPlace, SlackSender};
use super::form::{closes, fields_of, stays_open};
use super::form_origin::FormOrigin;
use super::{create, page, respond_to_slack_slash_question};
use crate::chat_answers::ChatAnswer;
use crate::chat_commands::{
    one_line_title, parse, ChatCommand, CommandInput, CommandStyle, SLACK_COMMAND,
};
use crate::chat_create::{Creates, SubmittedIncident, SubmittedMaintenance};
use crate::chat_incident::{names_an_incident, AskedIncident};
use crate::chat_members::{
    connected_projects, member_in_project, member_in_workspace, ChatMember, ChatRefusal,
    ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use crate::chat_pages::SubmittedPage;
use crate::chat_reader::ChatReader;
use crate::connect_requests::{ConnectPress, WorkspaceConnectRequestAgainKind};
use crate::router::workspace_common::{
    chat_reader_of, database_of, product_name_of, CHAT_AI_NOT_AVAILABLE,
};
use crate::router::{parse_form_params, NotificationRouterState};
use crate::slack::typed_text::plain_text;
use crate::slack_home::{DECLARE_INCIDENT, PAGE_SOMEONE, SCHEDULE_MAINTENANCE, WHO_IS_ON_CALL};
use crate::workspace_app_outcomes::SlackRequestWorkspace;
use crate::workspace_bot_posts::slack_blocks_of;

/// What an older Home's button to declare an incident sends.
const OLDER_DECLARE_INCIDENT: &str = "NewIncident";

/// What somebody asks for.
#[derive(Debug)]
pub(super) enum Asked {
    /// `incident`, with the number or the title typed after it.
    Incident(String),
    /// The form that declares an incident, with its title, also in the channel of another.
    DeclareIncident(String),
    /// The form that plans a maintenance event, with its title.
    Maintenance(String),
    OnCall,
    /// `page`, with all that was typed, as Slack sends it.
    Page(String),
    /// The forms, sent.
    IncidentSent(SubmittedIncident),
    MaintenanceSent(SubmittedMaintenance),
    PageSent(SubmittedPage),
}

/// What they asked with, and use again once their account is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Means {
    /// OneUptime's command: "/oneuptime".
    Command(String),
    /// A command of an older app, which does one thing: "/incident".
    OwnCommand(String),
    /// A shortcut or a button, by its title.
    Button(&'static str),
}

impl Asked {
    /// What a button of the Home tab asks for, with its title. A menu of shortcuts sends the
    /// same.
    fn pressed(action_id: &str) -> Option<(Self, &'static str)> {
        Some(match action_id {
            DECLARE_INCIDENT | OLDER_DECLARE_INCIDENT => {
                (Self::DeclareIncident(String::new()), "Declare incident")
            }
            SCHEDULE_MAINTENANCE => (Self::Maintenance(String::new()), "Schedule maintenance"),
            PAGE_SOMEONE => (Self::Page(String::new()), "Page someone"),
            WHO_IS_ON_CALL => (Self::OnCall, "Who's on call"),
            _ => return None,
        })
    }

    fn product(&self) -> ProductKey {
        match self {
            Self::Incident(_) | Self::DeclareIncident(_) | Self::IncidentSent(_) => {
                ProductKey::Incidents
            }
            Self::Maintenance(_) | Self::MaintenanceSent(_) => ProductKey::ScheduledMaintenance,
            Self::OnCall | Self::Page(_) | Self::PageSent(_) => ProductKey::OnCall,
        }
    }

    /// What somebody connects their account for, and what they do again once they have.
    fn press(&self, means: &Means) -> ConnectPress {
        use WorkspaceConnectRequestAgainKind::{Button, Command};
        let (purpose, words) = match self {
            Self::Incident(typed) if names_an_incident(typed) => (
                "see this incident",
                format!("{} {}", ChatCommand::Incident.name(), typed.trim()),
            ),
            Self::Incident(_) | Self::DeclareIncident(_) | Self::IncidentSent(_) => (
                Creates::Incident.action(),
                ChatCommand::Incident.name().to_owned(),
            ),
            Self::Maintenance(_) | Self::MaintenanceSent(_) => (
                Creates::Maintenance.action(),
                ChatCommand::Maintenance.name().to_owned(),
            ),
            Self::OnCall => ("see who is on call", ChatCommand::OnCall.name().to_owned()),
            Self::Page(_) | Self::PageSent(_) => {
                ("page someone", ChatCommand::Page.name().to_owned())
            }
        };
        let press = ConnectPress::to(purpose);
        match means {
            Means::Command(command) => press.again(Command, &format!("{command} {words}")),
            Means::OwnCommand(command) => press.again(Command, command),
            Means::Button(title) => press.again(Button, title),
        }
    }

    /// Does it, as the member who asked.
    async fn run(
        &self,
        state: &NotificationRouterState,
        reader: &ChatReader<'_>,
        place: &SlackPlace,
        means: &Means,
    ) -> Result<(), ChatRefusal> {
        match self {
            Self::Incident(typed) => {
                let style = CommandStyle::Slack(match means {
                    Means::Command(command) => command,
                    _ => SLACK_COMMAND,
                });
                let channel_id = place.sender.channel_id.as_deref().unwrap_or_default();
                let asked = reader.asked_incident(typed, channel_id, style).await;
                match asked.map_err(|error| unread("this incident", reader, &error))? {
                    AskedIncident::Card(incident) => {
                        let blocks = slack_blocks_of(&incident.blocks);
                        place.show(&blocks, &incident.text).await;
                    }
                    AskedIncident::NotFound(answer) => {
                        place.answer(&answer).await;
                    }
                    AskedIncident::Form(title) => {
                        create::open_incident(reader, place, &title).await?;
                    }
                }
            }
            Self::DeclareIncident(title) => create::open_incident(reader, place, title).await?,
            Self::Maintenance(title) => create::open_maintenance(reader, place, title).await?,
            Self::OnCall => {
                let answer = reader.on_call_now().await;
                let answer = answer.map_err(|error| unread("who is on call", reader, &error))?;
                place.answer(&answer).await;
            }
            Self::Page(text) => page::run_command(state, reader.member, place, text).await?,
            Self::IncidentSent(sent) => create::declare(reader, place, sent).await?,
            Self::MaintenanceSent(sent) => create::plan(reader, place, sent).await?,
            Self::PageSent(sent) => page::send(state, reader.member, place, sent).await?,
        }
        Ok(())
    }
}

fn unread(what: &str, reader: &ChatReader<'_>, error: &DbError) -> ChatRefusal {
    tracing::error!(%error, "Could not read {what} for a command in Slack.");
    ChatRefusal::Unavailable(format!(
        "{} couldn't read {what} just now. Please try again in a minute.",
        reader.product_name
    ))
}

/// The member `sender` acts as: in the project that what they used is of, or else in the one
/// they connected their account in last.
pub(super) async fn member_of(
    state: &NotificationRouterState,
    pool: &PgPool,
    sender: &SlackSender,
) -> Result<ChatMember, ChatRefusal> {
    let auth = state.auth_resolver.as_deref();
    let workspace = ChatWorkspace::SlackRequest(&sender.workspace);
    let person = sender.slack_user_id.as_str();
    match sender.project_id {
        Some(project_id) => member_in_project(pool, auth, workspace, project_id, person).await,
        None => member_in_workspace(pool, auth, workspace, person).await,
    }
}

/// Does what was asked behind the request.
fn run(state: &Arc<NotificationRouterState>, sender: SlackSender, asked: Asked, means: Means) {
    let state = Arc::clone(state);
    ou_runtime::requests::spawn(async move { act(&state, sender, &asked, &means).await });
}

async fn act(state: &NotificationRouterState, sender: SlackSender, asked: &Asked, means: &Means) {
    let Some((pool, _)) = database_of(state) else {
        return;
    };
    let is_on = match &state.server_products {
        Some(products) => products.assert_product_is_on(asked.product()).await,
        None => Ok(()),
    };
    let member = match is_on {
        Ok(()) => member_of(state, pool, &sender).await,
        Err(off) => Err(ChatRefusal::Said(off.to_string())),
    };
    let project_id = match &member {
        Ok(member) => Some(member.project_id),
        Err(_) => sender.project_id,
    };
    let place = SlackPlace::of(state, sender, project_id).await;
    let done = match &member {
        Ok(member) => match chat_reader_of(state, member) {
            Some(reader) => asked.run(state, &reader, &place, means).await,
            None => return,
        },
        Err(refusal) => Err(refusal.clone()),
    };
    if let Err(refusal) = done {
        let press = asked.press(means);
        place.refuse(state, &refusal, &press, project_id).await;
    }
}

/// An answer that goes back with the request, to whoever sent it.
fn at_once(answer: &ChatAnswer) -> Response {
    Json(to_the_presser(answer)).into_response()
}

/// A field of a sent form that is there and not blank.
fn field(form: &BTreeMap<String, Vec<String>>, name: &str) -> Option<String> {
    let value = form.get(name)?.first()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn sender_of_command(form: &BTreeMap<String, Vec<String>>) -> SlackSender {
    let field = |name: &str| field(form, name);
    SlackSender {
        workspace: SlackRequestWorkspace {
            team_id: field("team_id").unwrap_or_default(),
            enterprise_id: field("enterprise_id"),
            is_enterprise_install: field("is_enterprise_install").as_deref() == Some("true"),
        },
        slack_user_id: field("user_id").unwrap_or_default(),
        channel_id: field("channel_id"),
        channel_name: field("channel_name"),
        response_url: field("response_url"),
        trigger_id: field("trigger_id"),
        ..SlackSender::default()
    }
}

/// `POST /api/slack/command`
pub(crate) async fn handle_slack_command(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let command = field(&form, "command").unwrap_or_else(|| SLACK_COMMAND.to_owned());
    let sent = field(&form, "text").unwrap_or_default();
    let typed = plain_text(&sent);
    let (style, product_name) = (CommandStyle::Slack(&command), product_name_of(&state));
    let asked = match parse(&typed) {
        // Both read nothing of a project, so a workspace connected to none has them too.
        CommandInput::Command(ChatCommand::Help, _) => {
            return at_once(&help(&command, product_name));
        }
        CommandInput::Misspelt(misspelt) => {
            return at_once(&style.misspelling_answer(&misspelt, product_name));
        }
        CommandInput::Command(ChatCommand::Ask, question) | CommandInput::Question(question) => {
            Err(question)
        }
        CommandInput::Command(ChatCommand::Incident, typed) => Ok(Asked::Incident(typed.into())),
        CommandInput::Command(ChatCommand::Maintenance, title) => {
            Ok(Asked::Maintenance(one_line_title(title)))
        }
        CommandInput::Command(ChatCommand::OnCall, _) => Ok(Asked::OnCall),
        CommandInput::Command(ChatCommand::Page, _) => Ok(Asked::Page(sent.clone())),
    };
    let Some((pool, _)) = database_of(&state) else {
        return at_once(&ChatAnswer::plain(TRY_AGAIN_MESSAGE));
    };
    let sender = sender_of_command(&form);
    let workspace = ChatWorkspace::SlackRequest(&sender.workspace);
    match connected_projects(pool, workspace).await {
        Ok(projects) if projects.is_empty() => {
            return at_once(&workspace_not_connected(product_name));
        }
        Ok(_) => {}
        Err(refusal) => return at_once(&ChatAnswer::plain(&refusal.text(workspace))),
    }
    match asked {
        Ok(asked) => {
            run(&state, sender, asked, Means::Command(command));
            // Slack shows nothing of its own for an empty answer.
            StatusCode::OK.into_response()
        }
        Err(question) => ask(&state, pool, sender, &command, question).await,
    }
}

/// A question for OneUptime AI, typed after the command.
async fn ask(
    state: &Arc<NotificationRouterState>,
    pool: &PgPool,
    sender: SlackSender,
    command: &str,
    question: &str,
) -> Response {
    let Some(chat_ai) = state.chat_ai.clone() else {
        return at_once(&ChatAnswer::plain(CHAT_AI_NOT_AVAILABLE));
    };
    match member_of(state, pool, &sender).await {
        Ok(member) => {
            respond_to_slack_slash_question(
                state,
                chat_ai,
                member,
                command,
                question.to_owned(),
                sender.channel_id,
                sender.response_url,
            )
            .await
        }
        Err(refusal) => {
            let press = ConnectPress::to(&format!("ask {} AI", product_name_of(state)))
                .again(WorkspaceConnectRequestAgainKind::Question, "");
            let state = Arc::clone(state);
            ou_runtime::requests::spawn(async move {
                let place = SlackPlace::of(&state, sender, None).await;
                place.refuse(&state, &refusal, &press, None).await;
            });
            StatusCode::OK.into_response()
        }
    }
}

/// A command of an older app, which Slack sends as a press: what follows it is its form's title.
/// None for anything else.
pub(super) fn older_command(
    state: &Arc<NotificationRouterState>,
    form: &BTreeMap<String, Vec<String>>,
) -> Option<Response> {
    let command = field(form, "command")?;
    let title = one_line_title(&plain_text(&field(form, "text").unwrap_or_default()));
    let asked = match command.as_str() {
        DECLARE_INCIDENT => Asked::DeclareIncident(title),
        SCHEDULE_MAINTENANCE => Asked::Maintenance(title),
        _ => return None,
    };
    run(
        state,
        sender_of_command(form),
        asked,
        Means::OwnCommand(command),
    );
    Some(StatusCode::OK.into_response())
}

/// Does what a shortcut of the app's asks; whether it is one.
pub(super) fn shortcut(
    state: &Arc<NotificationRouterState>,
    sender: SlackSender,
    callback_id: &str,
) -> bool {
    let (asked, title) = match callback_id {
        DECLARE_INCIDENT => (Asked::DeclareIncident(String::new()), "Create New Incident"),
        SCHEDULE_MAINTENANCE => (Asked::Maintenance(String::new()), "Create Scheduled Event"),
        _ => return false,
    };
    run(state, sender, asked, Means::Button(title));
    true
}

/// Does what a button of the Home tab asks; whether it is one. `value` is the button's: an older
/// Home told its project there.
pub(super) fn home_button(
    state: &Arc<NotificationRouterState>,
    sender: &SlackSender,
    action_id: &str,
    value: &str,
) -> bool {
    let Some((asked, title)) = Asked::pressed(action_id) else {
        return false;
    };
    let mut sender = sender.clone();
    sender.project_id = sender.project_id.or_else(|| value.trim().parse().ok());
    run(state, sender, asked, Means::Button(title));
    true
}

/// A sent form of these commands: what is wrong in it is said in the form, which stays open.
/// Else it closes, and what it asks is done. None for another form.
pub(super) fn form_sent(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    slack_user_id: &str,
    payload: &Value,
) -> Option<Response> {
    let text = |at: &str| payload.pointer(at).and_then(Value::as_str);
    let callback_id = text("/view/callback_id")?;
    let (value, origin) = FormOrigin::read(text("/view/private_metadata").unwrap_or_default());
    let fields = fields_of(payload);
    let asked = match callback_id {
        create::SUBMIT_INCIDENT => Ok(Asked::IncidentSent(SubmittedIncident::read(
            &fields, &value,
        ))),
        create::SUBMIT_MAINTENANCE => create::read_maintenance(&fields).map(Asked::MaintenanceSent),
        page::SUBMIT_PAGE_SOMEONE => page::read_form(&fields, value).map(Asked::PageSent),
        _ => return None,
    };
    let asked = match asked {
        Ok(asked) => asked,
        Err(problems) => return Some(stays_open(problems)),
    };
    let sender = SlackSender::of_form(workspace, slack_user_id, origin);
    let means = Means::Command(SLACK_COMMAND.to_owned());
    run(state, sender, asked, means);
    Some(closes())
}

/// The commands, and an example of one and of a question.
pub(super) fn help(command: &str, product_name: &str) -> ChatAnswer {
    let style = CommandStyle::Slack(command);
    let command_code = style.typed(command);
    let mut lines = vec![
        FeedMarkdown::template(
            &["👋 **Here's what ", " can do**"],
            &[MarkdownArg::Markdown(&command_code)],
        ),
        MarkdownText::default(),
    ];
    lines.extend(style.command_lines(&[], product_name));
    lines.extend([
        MarkdownText::default(),
        FeedMarkdown::template(
            &[
                "For example: ",
                ". Anything else after ",
                " is a question for ",
                " AI too, such as ",
                "",
            ],
            &[
                MarkdownArg::Markdown(&style.typed(&style.usage("incident Checkout is down"))),
                MarkdownArg::Markdown(&command_code),
                MarkdownArg::Text(product_name),
                MarkdownArg::Markdown(&style.typed(&style.usage("which monitors are down?"))),
            ],
        ),
    ]);
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    ChatAnswer {
        markdown: FeedMarkdown::join(&lines, "\n").into_string(),
        text: format!("Here's what {command} can do: {}", ChatCommand::names()),
    }
}

fn workspace_not_connected(product_name: &str) -> ChatAnswer {
    ChatAnswer::plain(&format!(
        "This Slack workspace is not connected to a {product_name} project yet. A Project Admin can connect it in {product_name} under Project Settings → Workspace → Slack."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect_requests::WorkspaceConnectRequestAgain;

    fn asked_again(asked: &Asked, means: &Means) -> (String, String) {
        let ConnectPress { purpose, again, .. } = asked.press(means);
        let again = again.and_then(|WorkspaceConnectRequestAgain { label, .. }| label);
        (purpose, again.unwrap_or_default())
    }

    #[test]
    fn whoever_connects_knows_what_to_do_again() {
        let command = Means::Command(SLACK_COMMAND.to_owned());
        for (asked, purpose, again) in [
            (
                Asked::Incident("INC-42".to_owned()),
                "see this incident",
                "/oneuptime incident INC-42",
            ),
            (
                Asked::Incident("Checkout is down".to_owned()),
                "declare an incident",
                "/oneuptime incident",
            ),
            (
                Asked::Maintenance(String::new()),
                "create a maintenance event",
                "/oneuptime maintenance",
            ),
            (Asked::OnCall, "see who is on call", "/oneuptime oncall"),
            (
                Asked::Page("page <@U1>".to_owned()),
                "page someone",
                "/oneuptime page",
            ),
        ] {
            assert_eq!(
                asked_again(&asked, &command),
                (purpose.to_owned(), again.to_owned())
            );
        }
        let form = || Asked::DeclareIncident(String::new());
        let own = Means::OwnCommand("/incident".to_owned());
        assert_eq!(asked_again(&form(), &own).1, "/incident");
        let shortcut = Means::Button("Create New Incident");
        assert_eq!(asked_again(&form(), &shortcut).1, "Create New Incident");
    }

    #[test]
    fn the_help_names_the_command_as_the_workspace_runs_it() {
        let help = help("/ops", "Acme Ops");
        let lines: Vec<&str> = help.markdown.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("👋 **Here's what `/ops` can do**")
        );
        for line in [
            "- `/ops incident [title or number]`: declare an incident, or act on one by its number",
            "- `/ops oncall`: see who is on call right now",
            "For example: `/ops incident Checkout is down`. Anything else after `/ops` is a question for Acme Ops AI too, such as `/ops which monitors are down?`",
        ] {
            assert!(lines.contains(&line), "{line} {lines:#?}");
        }
        assert_eq!(
            help.text,
            "Here's what /ops can do: incident, maintenance, oncall, page, ask, help"
        );
    }
}
