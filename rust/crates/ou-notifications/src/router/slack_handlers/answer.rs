//! Where somebody who presses or writes in Slack is answered: where they did it, and only them
//! (Node's `SlackActionAnswer`).

use std::collections::HashMap;

use serde_json::json;

use crate::chat_answers::ChatAnswer;
use crate::slack::{build_slack_blocks, escape_slack_text, SlackBlockInput, SlackClient};

/// Where somebody pressed or wrote, and how Slack lets OneUptime answer there.
#[derive(Debug, Clone)]
pub(super) struct SlackPlace {
    pub(super) slack: SlackClient,
    /// The project's.
    pub(super) bot_token: String,
    pub(super) slack_user_id: String,
    pub(super) channel_id: Option<String>,
    pub(super) thread_ts: Option<String>,
    /// The request's own address for answers. It reaches the channel whether or not OneUptime is
    /// in it.
    pub(super) response_url: Option<String>,
}

impl SlackPlace {
    /// Answers in the first way Slack takes: at the request's own address, in the channel and
    /// thread, by direct message. What was done stands, answered or not.
    pub(super) async fn answer(&self, answer: &ChatAnswer) {
        let markdown = [SlackBlockInput::Markdown(answer.markdown.clone())];
        let built = build_slack_blocks(&markdown, &HashMap::new(), false);
        let token = self.bot_token.as_str();
        if let Some(url) = &self.response_url {
            let payload = json!({
                "response_type": "ephemeral",
                "replace_original": false,
                "text": escape_slack_text(&answer.text),
                "blocks": built.blocks,
            });
            match self.slack.post_response_url(url, &payload).await {
                Ok(()) => return,
                Err(error) => tracing::debug!(%error, "Slack took no answer at its own address."),
            }
        }
        if let Some(channel) = &self.channel_id {
            let sent = self
                .slack
                .chat_post_ephemeral(
                    token,
                    channel,
                    &self.slack_user_id,
                    &answer.text,
                    Some(&built.blocks),
                    self.thread_ts.as_deref(),
                )
                .await;
            match sent {
                Ok(_) => return,
                Err(error) => tracing::debug!(%error, "Slack took no answer in the channel."),
            }
        }
        let sent = self
            .slack
            .chat_post_message(token, &self.slack_user_id, &answer.text, &built, None)
            .await;
        if let Err(error) = sent {
            tracing::warn!(%error, "Could not answer somebody in Slack.");
        }
    }
}
