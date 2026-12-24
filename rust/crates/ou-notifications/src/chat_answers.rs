//! What somebody is told in a chat for what they asked or pressed there (Node's
//! `WorkspaceActionAnswers`).

use ou_markdown::{FeedMarkdown, MarkdownArg};

/// An answer to one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChatAnswer {
    pub(crate) markdown: String,
    /// The same in short, for a notification.
    pub(crate) text: String,
}

impl ChatAnswer {
    /// An answer that is plain text: a refusal can name a label, a record or a person.
    pub(crate) fn plain(text: &str) -> Self {
        Self {
            markdown: FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)]).into_string(),
            text: text.to_owned(),
        }
    }
}
