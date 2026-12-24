//! What somebody is told in a chat for what they asked or pressed there (Node's
//! `WorkspaceActionAnswers`).

mod connect;

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

pub(crate) use connect::connect_prompt;
pub use connect::connected;

use crate::record_channels::notification_text::notification_text;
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

    /// An answer whose notification is its first paragraph.
    pub(crate) fn of(markdown: MarkdownText) -> Self {
        let markdown = markdown.into_string();
        Self {
            text: notification_text(&[PostBlock::Markdown(markdown.clone())]).unwrap_or_default(),
            markdown,
        }
    }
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
