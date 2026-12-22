//! Where the docs (`/docs`) and the API reference (`/reference`) send their readers for help:
//! OneUptime's GitHub, a chat and a support page, as the server's Admin Dashboard > Settings >
//! Help and Support says (Node's `DocsSiteLinks` and `DocsSiteLinksStore`, #10940). A server
//! that hands the engines no [`DocsSiteLinksReader`] - one with no database - draws the links
//! the pages always had.

use async_trait::async_trait;
use http::HeaderMap;
use serde::Serialize;
use std::sync::Arc;

/// OneUptime's community chat (`ONEUPTIME_CHAT_URL`): where a page without the server's
/// settings sends its readers to chat.
pub const ONEUPTIME_CHAT_URL: &str =
    "https://join.slack.com/t/oneuptimesupport/shared_invite/zt-2pz5p1uhe-Fpmc7bv5ZE5xRMe7qJnwmA";

/// The server's own help page (`DOCS_DEFAULT_SUPPORT_URL`): the Support link while Help and
/// Support's help link is OneUptime's.
pub const DOCS_DEFAULT_SUPPORT_URL: &str = "/support";

/// What kind of chat a link opens, for a page to name it (`ChatKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum ChatKind {
    /// Slack.
    #[serde(rename = "slack")]
    Slack,
    /// Microsoft Teams.
    #[serde(rename = "microsoft_teams")]
    MicrosoftTeams,
    /// Any other.
    #[serde(rename = "other")]
    Other,
}

impl ChatKind {
    /// The kind of chat `url` opens (`getChatKind`): by its host, `slack.com` or one under it,
    /// `teams.microsoft.com` or `teams.live.com`; another for a link that is none.
    pub fn of(url: &str) -> Self {
        let Some(host) = url::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        else {
            return Self::Other;
        };
        if host == "slack.com" || host.ends_with(".slack.com") {
            return Self::Slack;
        }
        if matches!(host.as_str(), "teams.microsoft.com" | "teams.live.com") {
            return Self::MicrosoftTeams;
        }
        Self::Other
    }
}

/// The chat a page links to (`ChatLink`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLink {
    /// Where it goes.
    pub url: String,
    /// What it opens.
    pub kind: ChatKind,
    /// Whether it is OneUptime's community chat, not one of the server's own.
    pub is_one_uptime: bool,
}

/// What the docs and the API reference link to for one reader (`DocsSiteLinks`), as their views
/// read it (`helpLinks`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsSiteLinks {
    /// Whether OneUptime's GitHub is linked: the header's and the footer's, "Edit on GitHub",
    /// and a no's "Tell us on GitHub".
    #[serde(rename = "isGitHubShown")]
    pub is_github_shown: bool,
    /// The chat, if any.
    pub chat: Option<ChatLink>,
    /// The support page, if any.
    pub support_url: Option<String>,
}

impl DocsSiteLinks {
    /// What tells one set of links from another in a page cache's key (`DocsPageCache.keyOf`,
    /// `ReferencePageCache.keyOf`): the links as JSON, `null` for none.
    pub fn cache_key(links: Option<&Self>) -> String {
        serde_json::to_string(&links).unwrap_or_default()
    }
}

/// Reads what a request's page links to (`DocsSiteLinksStore.getLinks`): `None` when it cannot
/// be read, and the page links to what it always did.
#[async_trait]
pub trait DocsSiteLinksReader: Send + Sync + std::fmt::Debug {
    /// The links of a page asked for with `headers`.
    async fn links(&self, headers: &HeaderMap) -> Option<DocsSiteLinks>;
}

/// The links a page asked for with `headers` draws: `reader`'s, or none without one.
pub async fn read_links(
    reader: Option<&Arc<dyn DocsSiteLinksReader>>,
    headers: &HeaderMap,
) -> Option<DocsSiteLinks> {
    match reader {
        Some(reader) => reader.links(headers).await,
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_is_named_by_its_host() {
        assert_eq!(
            ChatKind::of("https://acme.slack.com/archives/C1"),
            ChatKind::Slack
        );
        assert_eq!(ChatKind::of("https://slack.com/x"), ChatKind::Slack);
        assert_eq!(
            ChatKind::of("https://teams.microsoft.com/l/channel/x"),
            ChatKind::MicrosoftTeams
        );
        assert_eq!(ChatKind::of("https://notslack.com/x"), ChatKind::Other);
        assert_eq!(ChatKind::of("not a link"), ChatKind::Other);
    }

    #[test]
    fn links_are_keyed_as_their_json() {
        let links = DocsSiteLinks {
            is_github_shown: false,
            chat: None,
            support_url: Some("/support".to_string()),
        };
        assert_eq!(
            DocsSiteLinks::cache_key(Some(&links)),
            r#"{"isGitHubShown":false,"chat":null,"supportUrl":"/support"}"#
        );
        assert_eq!(DocsSiteLinks::cache_key(None), "null");
    }
}
