//! What the app shows and says by itself in Slack: its Home tab, a welcome where people write to
//! it, a hello in a channel it is added to, and the help to whoever writes it "help" (Node's
//! `SlackHome`, `SlackMessagesWelcome`, `SlackWelcome` and `SlackDirectMessageHelp`).
//!
//! All of it is done behind the request, which Slack waits three seconds for.

use std::sync::Arc;
use std::time::Duration;

use ou_crypto::sha256_hex;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use uuid::Uuid;

use super::commands;
use super::questions::slack_bot_user_id_for_project;
use crate::chat_commands::{parse, ChatCommand, CommandInput, CommandStyle, SLACK_COMMAND};
use crate::chat_home::connect_blocks;
use crate::chat_members::{connected_projects, member_in_workspace, ChatRefusal, ChatWorkspace};
use crate::router::workspace_common::{
    bot_token_of, database_of, product_name_of, slack_bot_token_for_workspace,
    slack_client_for_state,
};
use crate::router::NotificationRouterState;
use crate::slack::{BuiltSlackBlocks, SlackError};
use crate::slack_home::HomeReader;
use crate::workspace_app_outcomes::SlackRequestWorkspace;
use crate::workspace_bot_posts::{slack_blocks_of, PostBlock, PostButton};

/// Somebody is welcomed once, for as long as the cache remembers.
const WELCOMED_FOR: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// A channel the app was added to again gets its hello once a day.
const GREETED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest hash of a view that is taken for one.
const MAX_HASH_LENGTH: usize = 200;

/// A text of an event, when it is there and not empty.
fn text_at(event: &Value, at: &str) -> Option<String> {
    let text = event.pointer(at)?.as_str()?;
    (!text.is_empty()).then(|| text.to_owned())
}

/// Somebody opened the app (`app_home_opened`): its Home tab is drawn, and its Messages tab
/// welcomes them the first time.
pub(super) fn opened(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    event: &Value,
) {
    let Some(person) = text_at(event, "/user") else {
        return;
    };
    let (state, workspace) = (Arc::clone(state), workspace.clone());
    match text_at(event, "/tab").as_deref() {
        None | Some("home") => {
            let hash = text_at(event, "/view/hash").filter(|hash| hash.len() <= MAX_HASH_LENGTH);
            ou_runtime::requests::spawn(async move {
                draw(&state, &workspace, &person, None, hash.as_deref()).await;
            });
        }
        Some("messages") => {
            ou_runtime::requests::spawn(async move {
                welcome(&state, &workspace, &person).await;
            });
        }
        Some(_) => {}
    }
}

/// Somebody picked another project in the menu of their Home tab.
pub(super) fn switch(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    slack_user_id: &str,
    project_id: Uuid,
) {
    let (state, workspace) = (Arc::clone(state), workspace.clone());
    let person = slack_user_id.to_owned();
    ou_runtime::requests::spawn(async move {
        draw(&state, &workspace, &person, Some(project_id), None).await;
    });
}

fn home_reader_of(state: &NotificationRouterState) -> Option<HomeReader<'_>> {
    let (pool, service) = database_of(state)?;
    Some(HomeReader {
        pool,
        service,
        auth: state.auth_resolver.as_deref(),
        product_name: product_name_of(state),
        dashboard_url: state.broken_notice.dashboard_url.as_deref(),
    })
}

/// Draws somebody's Home tab, switched to `chosen`. With the `hash` of the one they opened, only
/// in its place: whatever was drawn since is newer, such as the project they switched to.
async fn draw(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    slack_user_id: &str,
    chosen: Option<Uuid>,
    hash: Option<&str>,
) {
    let Some(reader) = home_reader_of(state) else {
        return;
    };
    let workspace = ChatWorkspace::SlackRequest(workspace);
    let Some(tab) = reader.home_tab(workspace, slack_user_id, chosen).await else {
        return;
    };
    let Some(bot_token) = bot_token_of(state, tab.project_id, "Slack").await else {
        return;
    };
    let slack = slack_client_for_state(state);
    let drawn = slack.views_publish(&bot_token, slack_user_id, &tab.view, hash);
    match drawn.await {
        Ok(_) => {}
        Err(SlackError::Api { code, .. }) if hash.is_some() && code == "hash_conflict" => {}
        Err(error) => tracing::warn!(%error, "Could not draw somebody's Home tab in Slack."),
    }
}

/// Under what a hello is remembered, which names nobody.
fn key_of(what: &str, team_id: &str, id: &str) -> String {
    let whom = json!([team_id, id]).to_string();
    format!("{what}-{}", sha256_hex(whom.as_bytes()))
}

async fn welcome(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    slack_user_id: &str,
) {
    let key = key_of(
        "slack-messages-tab-welcome",
        &workspace.team_id,
        slack_user_id,
    );
    let (seen, cache) = (&state.seen_slack_events, state.cache.as_deref());
    if !seen.is_first(cache, &key, WELCOMED_FOR).await {
        return;
    }
    let workspace = ChatWorkspace::SlackRequest(workspace);
    if !say_welcome(state, workspace, slack_user_id).await {
        seen.forget(cache, &key).await;
    }
}

/// Welcomes somebody by direct message; whether they were.
async fn say_welcome(
    state: &NotificationRouterState,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
) -> bool {
    let Some(reader) = home_reader_of(state) else {
        return false;
    };
    let (pool, product_name) = (reader.pool, reader.product_name);
    let projects = connected_projects(pool, workspace)
        .await
        .unwrap_or_default();
    let Some(first) = projects.first() else {
        return false;
    };
    let member = member_in_workspace(pool, reader.auth, workspace, slack_user_id).await;
    let mut blocks = welcome_blocks(product_name).to_vec();
    match &member {
        Ok(_) | Err(ChatRefusal::Said(_)) => {}
        Err(ChatRefusal::NotConnected) => {
            let why = FeedMarkdown::template(
                &[
                    "🔗 **Connect your Slack account** first, so ",
                    " can act as you, with your permissions in the project.",
                ],
                &[MarkdownArg::Text(product_name)],
            );
            let connect_url = reader.connect_url(&projects);
            blocks.extend(connect_blocks(
                WorkspaceType::Slack,
                product_name,
                &why,
                connect_url.as_deref(),
            ));
        }
        Err(ChatRefusal::Unavailable(_)) => return false,
    }
    let project_id = member.map_or(*first, |member| member.project_id);
    let Some(bot_token) = bot_token_of(state, project_id, "Slack").await else {
        return false;
    };
    let text = format!(
        "Hi, I'm {product_name}. Type {SLACK_COMMAND} help to see what I can do, or send me a question here."
    );
    post(state, &bot_token, (slack_user_id, None), &blocks, &text).await
}

fn welcome_blocks(product_name: &str) -> [PostBlock; 2] {
    let help = help_command();
    let product = MarkdownArg::Text(product_name);
    [
        FeedMarkdown::template(
            &[
                "👋 **Hi, I'm ",
                ".** I post your incidents, alerts and scheduled maintenance in Slack, page whoever is on call, and let you acknowledge, resolve and add notes without leaving Slack.",
            ],
            &[product],
        ),
        FeedMarkdown::template(
            &[
                "Here's how to start:\n- Type ",
                " to see the commands: declare an incident, page someone or see who is on call.\n- Open the **Home** tab for your on-call shifts and the open incidents and alerts.\n- Send me a message here to ask ",
                " AI about your incidents, monitors, logs and traces.",
            ],
            &[MarkdownArg::Markdown(&help), product],
        ),
    ]
    .map(|text| PostBlock::Markdown(text.into_string()))
}

fn help_command() -> MarkdownText {
    let style = CommandStyle::Slack(SLACK_COMMAND);
    style.typed(&style.usage(ChatCommand::Help.name()))
}

/// Posts to a channel or to somebody's direct messages, or in a thread there; whether Slack took
/// it.
async fn post(
    state: &NotificationRouterState,
    bot_token: &str,
    (channel, thread_ts): (&str, Option<&str>),
    blocks: &[PostBlock],
    text: &str,
) -> bool {
    let blocks = slack_blocks_of(blocks);
    let built = BuiltSlackBlocks {
        blocks_without_images: blocks.clone(),
        blocks,
    };
    let slack = slack_client_for_state(state);
    let sent = slack.chat_post_message(bot_token, channel, text, &built, thread_ts);
    sent.await
        .inspect_err(|error| tracing::warn!(%error, "Could not say hello or help in Slack."))
        .is_ok()
}

/// Somebody joined a channel (`member_joined_channel`). When it is the app, added by a person,
/// it says hello there.
pub(super) fn joined_a_channel(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    event: &Value,
) {
    let (Some(joined), Some(channel_id), Some(inviter)) = (
        text_at(event, "/user"),
        text_at(event, "/channel"),
        text_at(event, "/inviter"),
    ) else {
        return;
    };
    if joined == inviter {
        return;
    }
    let (state, workspace) = (Arc::clone(state), workspace.clone());
    ou_runtime::requests::spawn(async move {
        say_hello(&state, &workspace, &joined, &channel_id).await;
    });
}

async fn say_hello(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    joined: &str,
    channel_id: &str,
) {
    let Some((pool, _)) = database_of(state) else {
        return;
    };
    let projects = connected_projects(pool, ChatWorkspace::SlackRequest(workspace)).await;
    let projects = projects.unwrap_or_default();
    let Some(first) = projects.first() else {
        return;
    };
    // The app is in the workspace once, however many projects it is connected to.
    let is_the_app = slack_bot_user_id_for_project(pool, *first).await.as_deref() == Some(joined);
    if !is_the_app {
        return;
    }
    let Some(bot_token) = bot_token_of(state, *first, "Slack").await else {
        return;
    };
    let key = key_of("slack-channel-welcome", &workspace.team_id, channel_id);
    let (seen, cache) = (&state.seen_slack_events, state.cache.as_deref());
    if !seen.is_first(cache, &key, GREETED_FOR).await {
        return;
    }
    let dashboard_url = state.broken_notice.dashboard_url.as_deref();
    let product_name = product_name_of(state);
    let blocks = hello_blocks(product_name, &projects, dashboard_url);
    let text = format!(
        "Hi, I'm {product_name}. Mention me with a question, or type {SLACK_COMMAND} help."
    );
    post(state, &bot_token, (channel_id, None), &blocks, &text).await;
}

/// The hello, with where its notifications are set up when it is told of which project.
fn hello_blocks(
    product_name: &str,
    projects: &[Uuid],
    dashboard_url: Option<&str>,
) -> Vec<PostBlock> {
    let help = help_command();
    let product = MarkdownArg::Text(product_name);
    let mut blocks: Vec<PostBlock> = [
        FeedMarkdown::template(
            &[
                "👋 **Hi, I'm ",
                ".** @mention me with a question about your incidents, monitors, logs and traces, or type ",
                " to declare an incident, page someone or see who is on call.",
            ],
            &[product, MarkdownArg::Markdown(&help)],
        ),
        FeedMarkdown::template(
            &[
                "To post incidents, alerts or scheduled maintenance here, add a notification rule in ",
                " under **Incidents → Workspace → Slack**.",
            ],
            &[product],
        ),
    ]
    .into_iter()
    .map(|text| PostBlock::Markdown(text.into_string()))
    .collect();
    if let ([project_id], Some(dashboard_url)) = (projects, dashboard_url) {
        let dashboard_url = dashboard_url.trim_end_matches('/');
        let rules = format!("{dashboard_url}/{project_id}/incidents/workspace-connection-slack");
        blocks.push(PostBlock::Buttons(vec![PostButton {
            title: "Set up notifications".to_owned(),
            action_id: "OpenInOneUptime".to_owned(),
            value: String::new(),
            url: Some(rules),
            is_primary: false,
        }]));
    }
    blocks
}

/// Whether a direct message only asks for the help: "help", "/help" or "/oneuptime help".
pub(super) fn is_help(message: &str) -> bool {
    let typed = message.trim();
    if typed.is_empty() {
        return false;
    }
    let after_command = typed
        .split_at_checked(SLACK_COMMAND.len())
        .filter(|(command, rest)| {
            command.eq_ignore_ascii_case(SLACK_COMMAND)
                && (rest.is_empty() || rest.starts_with(' '))
        })
        .map(|(_, rest)| rest);
    let typed = after_command
        .or_else(|| typed.strip_prefix('/'))
        .unwrap_or(typed);
    matches!(parse(typed), CommandInput::Command(ChatCommand::Help, _))
}

/// Answers a direct message that asks for the help in its thread. It reads nothing of a project,
/// so whoever has not connected their account has it too.
pub(super) fn send_help(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    channel_id: &str,
    thread_ts: &str,
) {
    let (state, workspace) = (Arc::clone(state), workspace.clone());
    let (channel_id, thread_ts) = (channel_id.to_owned(), thread_ts.to_owned());
    ou_runtime::requests::spawn(async move {
        let Some((pool, _)) = database_of(&state) else {
            return;
        };
        let workspace = ChatWorkspace::SlackRequest(&workspace);
        let bot_token = slack_bot_token_for_workspace(pool, &state, workspace).await;
        let Some(bot_token) = bot_token else {
            return;
        };
        let help = commands::help(SLACK_COMMAND, product_name_of(&state));
        let thread = (channel_id.as_str(), Some(thread_ts.as_str()));
        let blocks = [PostBlock::Markdown(help.markdown)];
        post(&state, &bot_token, thread, &blocks, &help.text).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_message_asks_for_the_help() {
        for message in [
            "help",
            " Help! ",
            "?",
            "/help",
            "/oneuptime",
            "/OneUptime help",
            "/oneuptime  help",
        ] {
            assert!(is_help(message), "{message}");
        }
        for message in [
            "",
            "  ",
            "help me find slow queries",
            "/oneuptime oncall",
            "/oneuptimes",
            "is the 🚨 help page down?",
        ] {
            assert!(!is_help(message), "{message}");
        }
    }

    #[test]
    fn a_hello_leads_to_the_rules_of_the_only_project() {
        let project = Uuid::from_u128(7);
        let dashboard = Some("https://ou.test/dashboard/");
        let button = |projects: &[Uuid], dashboard_url| {
            let blocks = hello_blocks("Acme Ops", projects, dashboard_url);
            blocks.into_iter().find_map(|block| match block {
                PostBlock::Buttons(buttons) => buttons.into_iter().find_map(|button| button.url),
                _ => None,
            })
        };
        assert_eq!(
            button(&[project], dashboard),
            Some(format!(
                "https://ou.test/dashboard/{project}/incidents/workspace-connection-slack"
            ))
        );
        assert_eq!(button(&[project, Uuid::from_u128(8)], dashboard), None);
        assert_eq!(button(&[project], None), None);
    }
}
