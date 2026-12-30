//! A channel's line opens with who made the change, as the Dashboard's feed puts their name in
//! front of the same sentence (Node's `Common/Utils/Markdown/FeedLead.ts`).
//!
//! An entry is written to follow a name: "👤 Added Deane as Responder" reads "👤 @valeria added
//! Deane as Responder". The name goes after the emoji the line opens with, and the verb is written
//! in lower case. A line that does not open with one of the verbs entries open with keeps its
//! words, the name in front of it.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ou_db_pg::workspace_messaging::{WorkspaceMessage, WorkspaceType};
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::user_markdown;
use parking_lot::Mutex;
use regex_automata::{meta::Regex, Anchored, Input};
use serde_json::Value;
use uuid::Uuid;

use super::reads::Connection;
use super::RecordChannels;

/// How long a name a workspace gave is used before it is asked again (`NAME_CACHE_SECONDS`).
const NAME_LIFETIME: Duration = Duration::from_secs(600);

/// How many names are kept at once.
const MOST_NAMES: usize = 2_000;

/// How much of a line is looked at to find where the name goes, in UTF-16 units
/// (`FEED_LEAD_SCAN_LENGTH`).
const SCAN_LENGTH: usize = 600;

/// The verbs entries open with, in lower case and in order (`FEED_LEAD_VERBS`).
const LEAD_VERBS: &[&str] = &[
    "acknowledged",
    "added",
    "applied",
    "approved",
    "archived",
    "assigned",
    "attached",
    "cancelled",
    "changed",
    "closed",
    "completed",
    "connected",
    "created",
    "declared",
    "deleted",
    "disabled",
    "disconnected",
    "dismissed",
    "enabled",
    "ended",
    "escalated",
    "executed",
    "handed",
    "invited",
    "joined",
    "left",
    "linked",
    "marked",
    "merged",
    "moved",
    "muted",
    "notified",
    "paged",
    "posted",
    "ran",
    "reassigned",
    "rejected",
    "removed",
    "renamed",
    "reopened",
    "requested",
    "reset",
    "resolved",
    "restored",
    "resumed",
    "scheduled",
    "sent",
    "set",
    "shared",
    "skipped",
    "snoozed",
    "started",
    "stopped",
    "took",
    "triggered",
    "unassigned",
    "unlinked",
    "unmuted",
    "updated",
    "uploaded",
];

/// The emoji a line opens with, and the spaces after it (`readFeedLeadingEmoji`).
fn leading_emoji(text: &str) -> &str {
    static EMOJI: OnceLock<Option<Regex>> = OnceLock::new();
    let emoji = EMOJI.get_or_init(|| {
        Regex::new(
            r"(?:\p{Extended_Pictographic}|\p{Emoji_Modifier}|\p{Regional_Indicator}|\x{200D}|\x{FE0F})+[ \t]*",
        )
        .ok()
    });
    let scanned = cut_to_length(text, SCAN_LENGTH);
    emoji
        .as_ref()
        .and_then(|emoji| emoji.find(Input::new(scanned).anchored(Anchored::Yes)))
        .map_or("", |found| &text[found.range()])
}

/// A sentence as it reads after a name (`getSentenceAfterName`): its opening verb in lower case, or
/// the sentence itself when it opens in lower case already. None for any other sentence.
fn sentence_after_name(sentence: &str) -> Option<String> {
    let first = sentence.chars().next()?;
    if !first.to_uppercase().eq(std::iter::once(first)) {
        return Some(sentence.to_string());
    }
    let word_length = sentence.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (word, after) = sentence.split_at(word_length);
    let word = word.to_ascii_lowercase();
    // The word must end there: "Setup ..." is not "Set".
    let is_whole = after.is_empty() || after.starts_with([' ', '\t']);
    (is_whole && LEAD_VERBS.contains(&word.as_str())).then(|| format!("{word}{after}"))
}

/// `markdown`, opening with `author`, which is Markdown itself and ends with a space
/// (`leadWithAuthorMarkdown`). As it is when there is no author.
pub(crate) fn lead_with_author(author: &str, markdown: &str) -> String {
    if author.trim().is_empty() {
        return markdown.to_string();
    }
    let text = markdown.trim_start();
    let emoji = leading_emoji(text);
    let Some(sentence) = sentence_after_name(&text[emoji.len()..]) else {
        return format!("{author}{markdown}");
    };
    let name = author.trim_end();
    if emoji.is_empty() {
        format!("{name} {sentence}")
    } else {
        format!("{} {name} {sentence}", emoji.trim_end())
    }
}

/// The names workspaces gave for the accounts people connected, with when each was read; none for
/// an account the workspace had no name for.
#[derive(Clone, Default)]
pub(crate) struct Names(Arc<Mutex<HashMap<String, ReadName>>>);

/// When a workspace was asked for an account's name, and what it said: none when it had none.
type ReadName = (Instant, Option<String>);

impl Names {
    fn get(&self, key: &str) -> Option<Option<String>> {
        self.0
            .lock()
            .get(key)
            .filter(|(read_at, _)| read_at.elapsed() < NAME_LIFETIME)
            .map(|(_, name)| name.clone())
    }

    fn keep(&self, key: String, name: Option<String>) {
        let mut names = self.0.lock();
        if names.len() >= MOST_NAMES {
            names.retain(|_, (read_at, _)| read_at.elapsed() < NAME_LIFETIME);
            if names.len() >= MOST_NAMES {
                names.clear();
            }
        }
        names.insert(key, (Instant::now(), name));
    }
}

impl RecordChannels {
    /// Who made the change a message says, as the line opens with them (`getUserStringForWorkspace`,
    /// `getApiKeyStringForWorkspace`): by their name in the workspace when they connected an
    /// account there, else as the Dashboard's feed names them. Markdown that ends with a space;
    /// empty for a change nobody is named for.
    pub(crate) async fn author_of(
        &self,
        message: &WorkspaceMessage,
        connection: &Connection,
    ) -> String {
        let project_id = &message.record.project_id;
        let Some(user_id) = message
            .author_user_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            let key = message.author_api_key_name.as_deref().unwrap_or_default();
            return if key.trim().is_empty() {
                String::new()
            } else {
                FeedMarkdown::template(&["", " (API key) "], &[MarkdownArg::Text(key.trim())])
                    .into_string()
            };
        };
        if let Some(name) = self.workspace_name(project_id, user_id, connection).await {
            return FeedMarkdown::template(&["@", " "], &[MarkdownArg::Text(&name)]).into_string();
        }
        match user_markdown(&self.service, &self.dashboard, user_id, Some(project_id)).await {
            Ok(name) if !name.as_str().trim().is_empty() => format!("{} ", name.as_str()),
            Ok(_) => String::new(),
            Err(error) => {
                tracing::warn!(
                    project_id,
                    error = %error,
                    "who made a change could not be read, so the message about it does not name them"
                );
                String::new()
            }
        }
    }

    /// Somebody's name in a workspace, by the account they connected.
    async fn workspace_name(
        &self,
        project_id: &str,
        user_id: &str,
        connection: &Connection,
    ) -> Option<String> {
        let workspace = connection.workspace_type;
        let (project, user) = (
            Uuid::try_parse(project_id).ok()?,
            Uuid::try_parse(user_id).ok()?,
        );
        let (account, misc_data): (String, Option<Value>) = sqlx::query_as(
            r#"SELECT "workspaceUserId", "miscData" FROM "WorkspaceUserAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2 AND "userId" = $3
                 AND "createdByUserId" IS NULL AND "deletedAt" IS NULL AND "workspaceUserId" <> ''
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(project)
        .bind(workspace.as_str())
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()?;
        let kept = |key: &str| {
            misc_data
                .as_ref()?
                .get(key)?
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        };
        let known = match workspace {
            WorkspaceType::Slack => None,
            WorkspaceType::Mattermost => kept("username"),
            WorkspaceType::MicrosoftTeams => kept("displayName"),
            WorkspaceType::Matrix => {
                return Some(kept("displayName").unwrap_or_else(|| account.trim().to_string()));
            }
        };
        if known.is_some() {
            return known;
        }
        let key = format!("{project}:{}:{account}", workspace.as_str());
        if let Some(name) = self.names.get(&key) {
            return name;
        }
        let name = self
            .posts
            .name_of_account(project, workspace, &connection.auth, &account)
            .await
            .unwrap_or_else(|reason| {
                tracing::debug!(
                    workspace = workspace.as_str(),
                    %reason,
                    "a workspace did not say who an account is"
                );
                None
            });
        self.names.keep(key, name.clone());
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_opens_with_who_made_the_change() {
        for (line, led) in [
            (
                "👤 Added **Deane** as Responder.",
                "👤 @valeria added **Deane** as Responder.",
            ),
            ("Changed the state.", "@valeria changed the state."),
            (
                "✏️ Updated Incident INC-18.",
                "✏️ @valeria updated Incident INC-18.",
            ),
            (
                "👨🏻‍💻 Added **Ana** as the owner.",
                "👨🏻‍💻 @valeria added **Ana** as the owner.",
            ),
            (
                "📄 posted **private note** for this",
                "📄 @valeria posted **private note** for this",
            ),
            // Not a verb entries open with, or only the start of one: the words stay.
            (
                "📌 This channel is new.",
                "@valeria 📌 This channel is new.",
            ),
            ("Setup is done.", "@valeria Setup is done."),
            ("**Severity** changed.", "@valeria **Severity** changed."),
        ] {
            assert_eq!(lead_with_author("@valeria ", line), led);
        }
        assert_eq!(lead_with_author("", "👤 Added Ana."), "👤 Added Ana.");
        assert_eq!(lead_with_author("  ", "Added Ana."), "Added Ana.");
        assert_eq!(lead_with_author("@valeria ", ""), "@valeria ");
    }

    #[test]
    fn the_verbs_are_listed_once_each() {
        let mut seen = std::collections::HashSet::new();
        assert!(LEAD_VERBS.iter().all(|verb| seen.insert(verb)));
    }

    #[test]
    fn names_cache_evicts_when_full() {
        let names = Names::default();
        for i in 0..(MOST_NAMES + 5) {
            names.keep(format!("k-{i}"), Some(format!("User {i}")));
        }
        assert_eq!(
            names.get(&format!("k-{}", MOST_NAMES + 4)),
            Some(Some(format!("User {}", MOST_NAMES + 4)))
        );
        assert_eq!(names.get("k-0"), None);
    }

    #[tokio::test]
    async fn workspace_name_ignores_links_with_a_creator() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Lead Names', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("ln-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Mattermost', 'mm-typed', '', '{"username":"typed.mm"}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Mattermost', 'mm-signed', '', '{"username":"signed.mm"}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let channels = RecordChannels::new(
            pool.clone(),
            Arc::clone(&service),
            crate::workspace_bot_posts::WorkspaceBotPosts::new(pool.clone(), service),
            "https://oneuptime.test",
        );
        let connection = Connection {
            workspace_type: WorkspaceType::Mattermost,
            auth: crate::workspace_connection::ProjectAuth {
                id: None,
                is_broken: false,
                auth_token: String::new(),
                auth_token_expires_at: None,
                workspace_project_id: "team-1".to_owned(),
                misc_data: serde_json::json!({}),
            },
        };
        assert_eq!(
            channels
                .workspace_name(&project.to_string(), &typed_user.to_string(), &connection)
                .await,
            None
        );
        assert_eq!(
            channels
                .workspace_name(&project.to_string(), &signed_user.to_string(), &connection)
                .await,
            Some("signed.mm".to_owned())
        );
        Ok(())
    }
}
