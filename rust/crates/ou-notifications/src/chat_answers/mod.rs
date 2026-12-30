//! What somebody is told in a chat for what they asked or pressed there (Node's
//! `WorkspaceActionAnswers`).

mod connect;
mod pressed_button;
mod record;

use std::collections::HashMap;

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

pub use connect::connected;
pub(crate) use connect::{connect_button, connect_button_title, connect_prompt};
pub(crate) use pressed_button::pressed_button;
pub(crate) use record::{Already, PressedRecord};

use crate::connect_requests::WorkspaceConnectRequestTeamsPlace;
use crate::record_channels::notification_text::notification_text;
use crate::slack::{build_slack_blocks, BuiltSlackBlocks, SlackBlockInput};
use crate::teams::answer_card::{answer_card, CardMention};
use crate::teams::{MicrosoftTeamsClient, TeamsError};
use crate::workspace_bot_posts::PostBlock;

/// An answer to one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatAnswer {
    pub markdown: String,
    /// The same in short, for a notification.
    pub text: String,
}

impl ChatAnswer {
    /// An answer that is plain text: a refusal can name a label, a record or a person.
    pub fn plain(text: &str) -> Self {
        Self {
            markdown: FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)]).into_string(),
            text: text.to_owned(),
        }
    }

    /// The blocks that say it in Slack.
    pub fn slack_blocks(&self) -> BuiltSlackBlocks {
        let markdown = [SlackBlockInput::Markdown(self.markdown.clone())];
        build_slack_blocks(&markdown, &HashMap::new(), false)
    }

    /// Says it where somebody pressed a button in Microsoft Teams, to them.
    pub async fn post_in_teams(
        &self,
        teams: &MicrosoftTeamsClient,
        bot_token: &str,
        place: &WorkspaceConnectRequestTeamsPlace,
    ) -> Result<(), TeamsError> {
        let service_url = teams.service_url_of(Some(&place.service_url))?;
        let mention = CardMention::new(
            place.user_teams_id.as_deref().unwrap_or_default(),
            place.user_name.as_deref().unwrap_or_default(),
        );
        let card = answer_card(&self.markdown, mention.as_ref(), &[]);
        let summary = Some(self.text.as_str());
        teams
            .send_card(
                &service_url,
                &place.conversation_id,
                bot_token,
                &card,
                summary,
            )
            .await
            .map(drop)
    }

    /// An answer whose notification is its first paragraph.
    pub fn of(markdown: MarkdownText) -> Self {
        let markdown = markdown.into_string();
        Self {
            text: notification_text(&[PostBlock::Markdown(markdown.clone())]).unwrap_or_default(),
            markdown,
        }
    }
}

/// What a form about a record opens with: "🚨 **INC-18** Checkout is down", the number linked.
pub(crate) fn record_heading(number: &str, title: &str, link: Option<&str>) -> MarkdownText {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = MarkdownArg::Text(&title);
    if number.is_empty() {
        return FeedMarkdown::template(&["🚨 ", ""], &[title]);
    }
    let number = bold_link(number, link);
    FeedMarkdown::template(&["🚨 ", " ", ""], &[MarkdownArg::Markdown(&number), title]).trim()
}

/// "**[Incident INC-18](link)**", or "**Incident INC-18**" without a link.
pub(crate) fn bold_link(label: &str, link: Option<&str>) -> MarkdownText {
    let label = MarkdownArg::Text(label);
    match link {
        Some(link) => {
            FeedMarkdown::template(&["**[", "](", ")**"], &[label, MarkdownArg::Text(link)])
        }
        None => FeedMarkdown::template(&["**", "**"], &[label]),
    }
}
