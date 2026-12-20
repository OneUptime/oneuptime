//! What the docs and the API reference link a reader to for help, as the server's Admin
//! Dashboard > Settings > Help and Support says (Node's `DocsSiteLinks.getLinks` and
//! `getDocsSiteLinks`, #10940):
//!
//! - GitHub: OneUptime's, while Report a Bug or Request a Feature is shown; none once it is
//!   hidden.
//! - Chat: OneUptime's community Slack on the default, none when hidden, and a chat link of the
//!   server's own only for a reader who is signed in - these pages are public, and a chat link
//!   is often an invitation into the server's workspace.
//! - Support: the server's own help page (`/support`) on the default, its own link, or none.
//!
//! Settings that cannot be read are OneUptime's defaults.

use crate::enterprise::EnterpriseModule;
use crate::licensing::{server_features, LicensingRelay};
use async_trait::async_trait;
use axum::http::HeaderMap;
use ou_db_pg::enterprise_features::{help_and_support_is_active, EnterpriseFeatures};
use ou_domain_core::product_feedback::give_feedback::is_safe_help_link;
use ou_frontend_host::site_links::{
    ChatKind, ChatLink, DocsSiteLinks, DocsSiteLinksReader, DOCS_DEFAULT_SUPPORT_URL,
    ONEUPTIME_CHAT_URL,
};
use ou_frontend_host::spa::{FrontendDomainResolver, RequestSession};
use serde_json::Value;
use std::sync::Arc;

/// The links the docs and the API reference draw, on this server.
pub struct AppDocsSiteLinks {
    /// Where the Help and Support settings are kept: the Enterprise Edition's.
    module: Option<Arc<dyn EnterpriseModule>>,
    /// Live Enterprise feature state gating `HelpAndSupport` (`#14825`).
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// Who reads a request's session.
    sessions: Arc<dyn FrontendDomainResolver>,
}

impl std::fmt::Debug for AppDocsSiteLinks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppDocsSiteLinks").finish_non_exhaustive()
    }
}

impl AppDocsSiteLinks {
    /// The links of `module`'s settings, a request's session read by `sessions`.
    pub fn new(
        module: Option<Arc<dyn EnterpriseModule>>,
        sessions: Arc<dyn FrontendDomainResolver>,
    ) -> Self {
        let enterprise_features = server_features(module.is_some(), false, LicensingRelay::new());
        Self {
            module,
            enterprise_features,
            sessions,
        }
    }

    /// Attaches the server's live [`EnterpriseFeatures`] so custom Help & Support links
    /// apply only while `EnterpriseFeature.HelpAndSupport` is active (`#14825`).
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }
}

#[async_trait]
impl DocsSiteLinksReader for AppDocsSiteLinks {
    async fn links(&self, headers: &HeaderMap) -> Option<DocsSiteLinks> {
        let settings = match &self.module {
            Some(module) if help_and_support_is_active(self.enterprise_features.as_ref()) => module
                .help_and_support_settings()
                .await
                .ok()
                .flatten()
                .unwrap_or(Value::Null),
            _ => Value::Null,
        };
        // A person's session is read only where it changes what the page links to.
        let is_signed_in = has_own_chat_link(&settings)
            && matches!(
                self.sessions.read_session(headers).await,
                Ok(RequestSession::Signed { .. })
            );
        Some(docs_site_links(&settings, is_signed_in))
    }
}

/// An item of the settings, as its choice and its value: OneUptime's default where the settings
/// do not say.
fn item<'a>(settings: &'a Value, name: &str) -> (&'a str, Option<&'a str>) {
    let item = settings.get(name);
    let choice = item
        .and_then(|item| item.get("choice"))
        .and_then(Value::as_str)
        .unwrap_or("default");
    let value = item
        .and_then(|item| item.get("value"))
        .and_then(Value::as_str);
    (choice, value)
}

/// `getLink`: OneUptime's link on the default, the server's own while it is a safe one, else
/// none.
fn link<'a>(choice: &str, value: Option<&'a str>, one_uptime_url: &'a str) -> Option<&'a str> {
    match choice {
        "default" => Some(one_uptime_url),
        "link" => value.filter(|value| is_safe_help_link(value)),
        _ => None,
    }
}

/// `hasOwnChatLink`: whether the chat is a link of the server's own.
pub fn has_own_chat_link(settings: &Value) -> bool {
    item(settings, "chat").0 == "link"
}

/// `getDocsSiteLinks`: what a reader, signed in or not, is linked to by `settings`.
pub fn docs_site_links(settings: &Value, is_signed_in: bool) -> DocsSiteLinks {
    let (chat_choice, chat_value) = item(settings, "chat");
    let chat = link(chat_choice, chat_value, ONEUPTIME_CHAT_URL).map(|url| ChatLink {
        url: url.to_string(),
        kind: ChatKind::of(url),
        is_one_uptime: chat_choice == "default",
    });
    let (help_choice, help_value) = item(settings, "helpLink");
    let support_url = match help_choice {
        "default" => Some(DOCS_DEFAULT_SUPPORT_URL.to_string()),
        "link" => help_value
            .filter(|value| is_safe_help_link(value))
            .map(str::to_string),
        _ => None,
    };
    DocsSiteLinks {
        is_github_shown: item(settings, "gitHub").0 != "hidden",
        chat: chat.filter(|chat| chat.is_one_uptime || is_signed_in),
        support_url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oneuptimes_links_are_drawn_until_the_settings_say_otherwise() {
        let links = docs_site_links(&Value::Null, false);
        assert!(links.is_github_shown);
        assert_eq!(
            links
                .chat
                .as_ref()
                .map(|chat| (chat.kind, chat.is_one_uptime)),
            Some((ChatKind::Slack, true))
        );
        assert_eq!(links.support_url.as_deref(), Some("/support"));
    }

    #[test]
    fn hidden_items_are_drawn_nowhere_and_an_own_chat_only_for_a_signed_in_reader() {
        let settings = json!({
            "gitHub": { "choice": "hidden" },
            "chat": { "choice": "link", "value": "https://teams.microsoft.com/l/team/acme" },
            "helpLink": { "choice": "link", "value": "https://help.acme.test/docs" },
        });
        assert!(has_own_chat_link(&settings));
        let stranger = docs_site_links(&settings, false);
        assert!(!stranger.is_github_shown);
        assert_eq!(stranger.chat, None);
        assert_eq!(
            stranger.support_url.as_deref(),
            Some("https://help.acme.test/docs")
        );
        let member = docs_site_links(&settings, true);
        assert_eq!(
            member.chat.map(|chat| (chat.kind, chat.is_one_uptime)),
            Some((ChatKind::MicrosoftTeams, false))
        );
        // A link that is not a safe one, or a hidden item, is none.
        let unsafe_links = json!({
            "chat": { "choice": "hidden" },
            "helpLink": { "choice": "link", "value": "javascript:alert(1)" },
        });
        let links = docs_site_links(&unsafe_links, true);
        assert_eq!((links.chat, links.support_url), (None, None));
    }
}
