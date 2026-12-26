//! Where somebody who presses or writes in Slack is answered: where they did it, and only them
//! (Node's `SlackActionAnswer` and `SlackConnectPrompt`).

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::fit_text_to_length;
use serde_json::{json, Value};
use uuid::Uuid;

use super::form;
use super::form_origin::FormOrigin;
use crate::chat_answers::{connect_button, connect_prompt, ChatAnswer};
use crate::chat_members::{connected_projects, ChatRefusal, ChatWorkspace};
use crate::connect_requests::{
    connect_link, ConnectLink, ConnectPress, WorkspaceConnectRequestData,
    WorkspaceConnectRequestSlackPlace,
};
use crate::router::workspace_common::{
    bot_token_of, database_of, name_of_one_of, product_name_of, slack_bot_token_for_workspace,
    slack_client_for_state,
};
use crate::router::NotificationRouterState;
use crate::slack::{escape_slack_text, BuiltSlackBlocks, SlackClient};
use crate::workspace_app_outcomes::SlackRequestWorkspace;
use crate::workspace_bot_posts::{slack_blocks_of, PostBlock};

/// The longest title a window takes.
const MAX_WINDOW_TITLE_LENGTH: usize = 24;

/// An answer as a request's own address takes it: for whoever sent the request, beside the message
/// they pressed in.
pub(super) fn to_the_presser(answer: &ChatAnswer) -> Value {
    beside_the_message(&answer.slack_blocks().blocks, &answer.text)
}

fn beside_the_message(blocks: &[Value], text: &str) -> Value {
    json!({
        "response_type": "ephemeral",
        "replace_original": false,
        "text": escape_slack_text(text),
        "blocks": blocks,
    })
}

/// Who pressed, wrote or sent something in Slack, and where.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SlackSender {
    pub(super) workspace: SlackRequestWorkspace,
    pub(super) slack_user_id: String,
    pub(super) channel_id: Option<String>,
    pub(super) channel_name: Option<String>,
    pub(super) thread_ts: Option<String>,
    /// Whether they pressed on a message that only they see.
    pub(super) is_private: bool,
    /// The request's own address for answers. It reaches the channel whether or not OneUptime is
    /// in it.
    pub(super) response_url: Option<String>,
    /// Opens a form, for three seconds.
    pub(super) trigger_id: Option<String>,
    /// Whether there is no message to answer beside: on the Home tab, and in Slack's menu of
    /// shortcuts.
    pub(super) has_no_message: bool,
    /// The project it is for, where what they used tells it.
    pub(super) project_id: Option<Uuid>,
}

impl SlackSender {
    /// Who pressed a button or picked a shortcut.
    pub(super) fn of_press(workspace: &SlackRequestWorkspace, payload: &Value) -> Self {
        let text = |at: &str| {
            let text = payload.pointer(at)?.as_str()?;
            (!text.is_empty()).then(|| text.to_owned())
        };
        let is_home = text("/view/type").as_deref() == Some("home");
        let metadata = text("/view/private_metadata").unwrap_or_default();
        let (_, origin) = FormOrigin::read(&metadata);
        Self {
            workspace: workspace.clone(),
            slack_user_id: text("/user/id").unwrap_or_default(),
            channel_id: text("/channel/id").or(origin.channel_id),
            channel_name: text("/channel/name"),
            thread_ts: text("/container/thread_ts")
                .or_else(|| text("/message/thread_ts"))
                .or(origin.thread_ts),
            is_private: payload.pointer("/container/is_ephemeral") == Some(&Value::Bool(true)),
            response_url: text("/response_url"),
            trigger_id: text("/trigger_id"),
            has_no_message: is_home || text("/type").as_deref() == Some("shortcut"),
            project_id: origin.project_id,
        }
    }

    /// Who sent a form: it is answered where it was opened.
    pub(super) fn of_form(
        workspace: &SlackRequestWorkspace,
        slack_user_id: &str,
        origin: FormOrigin,
    ) -> Self {
        Self {
            workspace: workspace.clone(),
            slack_user_id: slack_user_id.to_owned(),
            channel_id: origin.channel_id,
            thread_ts: origin.thread_ts,
            is_private: origin.is_private,
            project_id: origin.project_id,
            ..Self::default()
        }
    }

    /// What a form they open here for a project carries of it.
    pub(super) fn origin(&self, project_id: Uuid) -> FormOrigin {
        FormOrigin {
            channel_id: self.channel_id.clone(),
            thread_ts: self.thread_ts.clone(),
            project_id: Some(project_id),
            is_private: self.is_private,
        }
    }
}

/// How Slack lets OneUptime answer them there.
#[derive(Debug, Clone)]
pub(super) struct SlackPlace {
    pub(super) slack: SlackClient,
    /// The project's.
    pub(super) bot_token: String,
    product_name: String,
    pub(super) sender: SlackSender,
}

impl SlackPlace {
    /// They are answered by the bot of `project_id`, or else of the first project the workspace
    /// is connected to.
    pub(super) async fn of(
        state: &NotificationRouterState,
        sender: SlackSender,
        project_id: Option<Uuid>,
    ) -> Self {
        let workspace = ChatWorkspace::SlackRequest(&sender.workspace);
        let bot_token = match (project_id, database_of(state)) {
            (Some(project_id), _) => bot_token_of(state, project_id, "Slack").await,
            (None, Some((pool, _))) => slack_bot_token_for_workspace(pool, state, workspace).await,
            (None, None) => None,
        };
        if bot_token.is_none() {
            // The request's own address may still take an answer.
            tracing::warn!("No Slack bot to answer somebody with.");
        }
        Self {
            slack: slack_client_for_state(state),
            bot_token: bot_token.unwrap_or_default(),
            product_name: product_name_of(state).to_owned(),
            sender,
        }
    }

    /// Answers them alone; whether Slack took the answer. What was done stands either way.
    pub(super) async fn answer(&self, answer: &ChatAnswer) -> bool {
        self.show(&answer.slack_blocks().blocks, &answer.text).await
    }

    /// Shows them blocks in the first way Slack takes: at the request's own address, in the
    /// channel and thread, in a window, by direct message. `text` is the same for a notification.
    pub(super) async fn show(&self, blocks: &[Value], text: &str) -> bool {
        let (token, sender) = (self.bot_token.as_str(), &self.sender);
        if let Some(url) = &sender.response_url {
            let payload = beside_the_message(blocks, text);
            match self.slack.post_response_url(url, &payload).await {
                Ok(()) => return true,
                Err(error) => tracing::debug!(%error, "Slack took no answer at its own address."),
            }
        }
        if let Some(channel) = &sender.channel_id {
            let sent = self
                .slack
                .chat_post_ephemeral(
                    token,
                    channel,
                    &sender.slack_user_id,
                    text,
                    Some(blocks),
                    sender.thread_ts.as_deref(),
                )
                .await;
            match sent {
                Ok(_) => return true,
                Err(error) => tracing::debug!(%error, "Slack took no answer in the channel."),
            }
        }
        if let Some(trigger_id) = sender.trigger_id.as_ref().filter(|_| sender.has_no_message) {
            match self
                .slack
                .views_open(token, trigger_id, &self.window(blocks))
                .await
            {
                Ok(_) => return true,
                Err(error) => tracing::debug!(%error, "Slack opened no window for an answer."),
            }
        }
        let built = BuiltSlackBlocks {
            blocks: blocks.to_vec(),
            blocks_without_images: blocks.to_vec(),
        };
        let sent = self
            .slack
            .chat_post_message(token, &sender.slack_user_id, text, &built, None)
            .await;
        sent.inspect_err(|error| tracing::warn!(%error, "Could not answer somebody in Slack."))
            .is_ok()
    }

    fn window(&self, blocks: &[Value]) -> Value {
        let title = fit_text_to_length(&self.product_name, MAX_WINDOW_TITLE_LENGTH, "…");
        json!({
            "type": "modal",
            "title": form::plain(&title),
            "close": form::plain("Close"),
            "blocks": blocks,
        })
    }

    /// Tells everybody in the channel. False without one, and where Slack does not take it.
    pub(super) async fn tell_the_channel(&self, answer: &ChatAnswer) -> bool {
        let Some(channel) = &self.sender.channel_id else {
            return false;
        };
        let thread_ts = self.sender.thread_ts.as_deref();
        let sent = self
            .slack
            .chat_post_message(
                &self.bot_token,
                channel,
                &answer.text,
                &answer.slack_blocks(),
                thread_ts,
            )
            .await;
        sent.inspect_err(|error| tracing::debug!(%error, "Slack took no message for the channel."))
            .is_ok()
    }

    /// Opens a form for what they did, which Slack takes for three seconds. `action` completes
    /// "the form to ...".
    pub(super) async fn open(&self, view: &Value, action: &str) -> Result<(), ChatRefusal> {
        let too_late = || {
            ChatRefusal::Said(format!(
                "{} couldn't open the form to {action} in time. Please try again.",
                self.product_name
            ))
        };
        let trigger_id = self.sender.trigger_id.as_deref().ok_or_else(too_late)?;
        let opened = self
            .slack
            .views_open(&self.bot_token, trigger_id, view)
            .await;
        opened.map(drop).map_err(|error| {
            tracing::warn!(%error, "Slack did not open the form to {action}.");
            too_late()
        })
    }

    /// Tells why something was not done, and returns the words. Whoever has not connected their
    /// account is asked to connect it for `press`, in `project_id` or else in the first project
    /// the workspace has.
    pub(super) async fn refuse(
        &self,
        state: &NotificationRouterState,
        refusal: &ChatRefusal,
        press: &ConnectPress,
        project_id: Option<Uuid>,
    ) -> String {
        if *refusal == ChatRefusal::NotConnected {
            if let Some((blocks, text)) = self.connect_prompt(state, press, project_id).await {
                self.show(&blocks, &text).await;
                return text;
            }
        }
        let workspace = ChatWorkspace::SlackRequest(&self.sender.workspace);
        let why = ChatAnswer::plain(&refusal.text(workspace));
        self.answer(&why).await;
        why.text
    }

    /// What asks them to connect their account. None in a workspace connected to no project.
    async fn connect_prompt(
        &self,
        state: &NotificationRouterState,
        press: &ConnectPress,
        project_id: Option<Uuid>,
    ) -> Option<(Vec<Value>, String)> {
        let (pool, _) = database_of(state)?;
        let workspace = ChatWorkspace::SlackRequest(&self.sender.workspace);
        let projects = connected_projects(pool, workspace)
            .await
            .unwrap_or_default();
        let project_id = project_id.or_else(|| projects.first().copied())?;
        let project_name = name_of_one_of(pool, &projects, project_id).await;
        let link = self.link_to_connect(state, press, project_id).await;
        let prompt = connect_prompt(
            WorkspaceType::Slack,
            press,
            &link,
            &self.product_name,
            project_name.as_deref(),
        );
        let mut blocks = vec![PostBlock::Markdown(prompt.markdown)];
        let button = link
            .url()
            .map(|url| connect_button(WorkspaceType::Slack, url));
        blocks.extend(button);
        Some((slack_blocks_of(&blocks), prompt.text))
    }

    /// Where they connect their account in a project, for `press`.
    async fn link_to_connect(
        &self,
        state: &NotificationRouterState,
        press: &ConnectPress,
        project_id: Uuid,
    ) -> ConnectLink {
        let workspace = WorkspaceType::Slack;
        let sender = &self.sender;
        let team_id = sender.workspace.team_id.trim();
        let request = WorkspaceConnectRequestData {
            workspace_type: workspace.as_str().to_owned(),
            project_id: project_id.to_string(),
            workspace_user_id: sender.slack_user_id.clone(),
            purpose: press.purpose.clone(),
            pending_action: press.pending_action.clone(),
            again: press.again.clone(),
            slack: Some(WorkspaceConnectRequestSlackPlace {
                team_id: (!team_id.is_empty()).then(|| team_id.to_owned()),
                channel_id: sender.channel_id.clone(),
                thread_ts: sender.thread_ts.clone(),
                response_url: sender.response_url.clone(),
                direct_message_channel_id: None,
            }),
            teams: None,
        };
        let dashboard_url = state.broken_notice.dashboard_url.as_deref();
        connect_link(state.cache.as_deref(), dashboard_url, workspace, request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_tells_where_it_was_made() {
        let workspace = SlackRequestWorkspace {
            team_id: "T0ACME".to_owned(),
            ..SlackRequestWorkspace::default()
        };
        let project_id = Uuid::from_u128(7);
        let on_a_message = json!({
            "type": "block_actions",
            "user": { "id": "U0ADA" },
            "channel": { "id": "C0OPS", "name": "ops" },
            "container": { "type": "message", "is_ephemeral": true, "thread_ts": "1.2" },
            "response_url": "https://hooks.slack.com/actions/1",
            "trigger_id": "the-trigger",
        });
        let sender = SlackSender::of_press(&workspace, &on_a_message);
        let expected = SlackSender {
            workspace: workspace.clone(),
            slack_user_id: "U0ADA".to_owned(),
            channel_id: Some("C0OPS".to_owned()),
            channel_name: Some("ops".to_owned()),
            thread_ts: Some("1.2".to_owned()),
            is_private: true,
            response_url: Some("https://hooks.slack.com/actions/1".to_owned()),
            trigger_id: Some("the-trigger".to_owned()),
            has_no_message: false,
            project_id: None,
        };
        assert_eq!(sender, expected);
        // A form opened there is sent from there.
        let origin = sender.origin(project_id);
        let sent = SlackSender::of_form(&workspace, "U0ADA", origin);
        let expected = SlackSender {
            channel_name: None,
            response_url: None,
            trigger_id: None,
            project_id: Some(project_id),
            ..expected
        };
        assert_eq!(sent, expected);

        let shown_for = FormOrigin {
            project_id: Some(project_id),
            ..FormOrigin::default()
        };
        let on_the_home = json!({
            "type": "block_actions",
            "user": { "id": "U0ADA" },
            "view": { "type": "home", "private_metadata": shown_for.write("") },
        });
        let home = SlackSender::of_press(&workspace, &on_the_home);
        assert!(home.has_no_message);
        assert_eq!(home.project_id, Some(project_id));
        let shortcut = json!({ "type": "shortcut", "user": { "id": "U0ADA" } });
        let shortcut = SlackSender::of_press(&workspace, &shortcut);
        assert!(shortcut.has_no_message);
        assert_eq!(shortcut.project_id, None);
    }
}
