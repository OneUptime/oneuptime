//! A cost report posted in the Slack and Microsoft Teams channels it names, as the project's
//! bot (`CloudCostReportSender.getChatBlocks` and `postInChannel`): its title, its lines and a
//! button that opens Costs, in each channel by itself, so the report says of each whether it
//! was posted, and why not.

use super::words::ReportText;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::email_templates::replace_product_name;
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_channel_posts::ChannelResult;
use uuid::Uuid;

/// The action the report's button carries.
const OPEN_COSTS_ACTION: &str = "open-cloud-costs";

/// The short message a channel is sent: the total, its change, and Costs (`getChatBlocks`).
pub fn chat_blocks(text: &ReportText) -> Vec<PostBlock> {
    vec![
        PostBlock::Header(text.title.clone()),
        PostBlock::Markdown(text.chat_lines.join("\n")),
        PostBlock::LinkButton {
            title: text.button_text.clone(),
            action_id: OPEN_COSTS_ACTION.to_string(),
            url: text.costs_url.clone(),
        },
    ]
}

/// A report on its way to a project's channels.
#[derive(Debug)]
pub struct ChannelPost<'a> {
    /// What posts it.
    pub posts: &'a WorkspaceBotPosts,
    /// The project whose bot posts it.
    pub project_id: Uuid,
    /// Its message.
    pub blocks: &'a [PostBlock],
    /// What a notification shows of it.
    pub short_text: &'a str,
    /// What this server calls the product, for what a person reads of a channel it was not
    /// posted in.
    pub product_name: &'a str,
}

impl ChannelPost<'_> {
    /// Posts it in one channel: whether it was posted, and why not, as the workspace said it.
    pub async fn post_in(
        &self,
        workspace_type: WorkspaceType,
        channel_name: &String,
        team_id: Option<&str>,
    ) -> ChannelResult {
        let response = self
            .posts
            .post(
                self.project_id,
                &BotPost {
                    workspace_type,
                    channel_names: std::slice::from_ref(channel_name),
                    channel_ids: &[],
                    chat_ids: &[],
                    team_id,
                    blocks: self.blocks,
                    text: Some(self.short_text),
                },
            )
            .await;
        let mut result = ChannelResult::of(channel_name, workspace_type, response);
        result.reason = result
            .reason
            .map(|reason| replace_product_name(&reason, self.product_name));
        result
    }
}
