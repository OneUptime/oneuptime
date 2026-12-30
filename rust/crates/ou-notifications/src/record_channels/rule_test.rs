//! "Test Rule" of a workspace notification rule (Node's `WorkspaceNotificationRuleService
//! .testRule`): a test message for one rule, posted where the rule posts.
//!
//! - A rule that opens a channel for each record opens one now, named as it names a record's with
//!   a few random letters for the record (`prod-abcde`, or `test-abcde` for a rule without a
//!   prefix), invites the person testing and posts there.
//! - A rule that posts to existing channels has each of them looked up first, then posted to.
//! - A Microsoft Teams rule that posts to chats posts to each, once each is still connected.
//!
//! The person testing must have connected their own account to the workspace, and the project its
//! connection. Whatever the workspace refuses is said to them in Node's words, and what was done
//! is written in Notification Logs, with whatever a channel did not take.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceType};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use rand::Rng;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::channel_name::{channel_name, ChannelNameParts, MAX_NAME_ATTEMPTS};
use super::log::{self, Action, TestEntry};
use super::people::members_among;
use super::reads::Connection;
use super::rule::ChannelRule;
use crate::workspace_bot_posts::{
    BotPost, BotPostResponse, NewChannel, PostBlock, WorkspaceBotPosts,
};
use crate::workspace_connection::ProjectAuth;
use crate::workspace_refusal::{
    account_not_connected_line, channel_not_found_reason, project_not_connected_line,
};

/// What a Notification Logs row says of a test message posted in a channel.
const POSTED_IN_CHANNEL: &str = "Test message posted to workspace channel";

/// What a Notification Logs row says of a test message posted in a chat.
const POSTED_IN_CHAT: &str = "Test message posted to workspace chat";

/// What a failure the workspace gave no words for is said as.
const SEND_FAILED: &str = "Failed to send message";

/// How many random letters stand for the record in the name of a test's channel.
const RANDOM_LETTERS: usize = 5;

/// Why a rule's test did not go through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleTestError {
    /// The rule, a connection or a workspace refused it, in the words the person testing is told
    /// (Node's `BadDataException`).
    Refused(String),
    /// The database could not be read.
    Unavailable(String),
}

impl std::fmt::Display for RuleTestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(message) | Self::Unavailable(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RuleTestError {}

fn unavailable(error: &sqlx::Error) -> RuleTestError {
    tracing::error!(error = %error, "a workspace notification rule's test could not read the database");
    RuleTestError::Unavailable("The rule could not be tested. Please try again.".to_string())
}

fn refused(message: impl Into<String>) -> RuleTestError {
    RuleTestError::Refused(message.into())
}

/// The kinds of record a rule only posts about, in channels and chats that exist
/// (`isPostOnlyNotificationRuleEventType`): a security case, a hunt and an SLO never get a channel
/// of their own.
fn is_post_only(event_type: WorkspaceEventType) -> bool {
    matches!(
        event_type,
        WorkspaceEventType::SecurityCase
            | WorkspaceEventType::SecurityHunt
            | WorkspaceEventType::ServiceLevelObjective
    )
}

/// `Text.generateRandomText`: letters only.
fn random_letters(count: usize) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut rng = rand::thread_rng();
    (0..count)
        .map(|_| char::from(LETTERS[rng.gen_range(0..LETTERS.len())]))
        .collect()
}

/// The test message of a rule named `rule_name`: its name is plain text in the Markdown.
fn test_message(rule_name: &str) -> String {
    FeedMarkdown::template(
        &["This is a test message for rule **", "**"],
        &[MarkdownArg::Text(rule_name.trim())],
    )
    .to_string()
}

/// The rule, as the test reads it: as OneUptime, the caller's access asked before.
struct TestedRule {
    project_id: Uuid,
    /// The workspace as the rule stores it, for the words the person testing is told.
    stored_workspace: String,
    rule: ChannelRule,
}

async fn read_rule(pool: &PgPool, rule_id: Uuid) -> Result<TestedRule, RuleTestError> {
    let row = sqlx::query(
        r#"SELECT "projectId", "name", "workspaceType", "eventType", "notificationRule"
           FROM "WorkspaceNotificationRule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| unavailable(&error))?;
    let not_found = || refused("Rule not found");
    let row = row.ok_or_else(not_found)?;
    let read = || -> Result<_, sqlx::Error> {
        Ok((
            row.try_get::<Option<Uuid>, _>("projectId")?,
            row.try_get::<Option<String>, _>("name")?,
            row.try_get::<Option<String>, _>("workspaceType")?,
            row.try_get::<Option<String>, _>("eventType")?,
            row.try_get::<Option<Value>, _>("notificationRule")?,
        ))
    };
    let (project_id, name, workspace, event_type, json) =
        read().map_err(|error| unavailable(&error))?;
    let stored_workspace = workspace.unwrap_or_default();
    // A rule of a kind or a workspace this server does not know is no rule it can test.
    let (Some(project_id), Some(workspace_type), Some(event_type)) = (
        project_id,
        WorkspaceType::from_value(&stored_workspace),
        event_type.as_deref().and_then(|kind| {
            WorkspaceEventType::ALL
                .into_iter()
                .find(|known| known.as_str() == kind)
        }),
    ) else {
        return Err(not_found());
    };
    Ok(TestedRule {
        project_id,
        stored_workspace,
        rule: ChannelRule {
            id: rule_id.to_string(),
            name: name.unwrap_or_default(),
            workspace_type,
            event_type,
            json: json.unwrap_or(Value::Null),
            // Test Rule's posts are no rule's: how they go is written on no rule.
            is_broken: false,
        },
    })
}

/// The account the person testing connected to the workspace, in the project.
async fn connected_account(
    pool: &PgPool,
    project_id: Uuid,
    tester: Uuid,
    workspace_type: WorkspaceType,
) -> Result<Option<String>, RuleTestError> {
    let account: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "workspaceUserId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = $3
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(tester)
    .bind(workspace_type.as_str())
    .fetch_optional(pool)
    .await
    .map_err(|error| unavailable(&error))?;
    Ok(account
        .flatten()
        .map(|account| account.trim().to_string())
        .filter(|account| !account.is_empty()))
}

/// One test of one rule.
struct RuleTest<'a> {
    posts: &'a WorkspaceBotPosts,
    pool: &'a PgPool,
    project_id: Uuid,
    workspace_type: WorkspaceType,
    auth: ProjectAuth,
    tester: Uuid,
    blocks: Vec<PostBlock>,
    /// What the message says, as Notification Logs keep it (`getTestMessageSummary`).
    summary: String,
}

impl RuleTest<'_> {
    async fn log(&self, entry: TestEntry<'_>) {
        log::write_test(self.pool, entry).await;
    }

    fn entry<'b>(
        &self,
        action: Action,
        channel_id: &'b str,
        channel_name: &'b str,
    ) -> TestEntry<'b> {
        TestEntry {
            project_id: self.project_id,
            workspace: self.workspace_type,
            action,
            channel_id,
            channel_name,
            thread_id: None,
            message: None,
            user_id: None,
            outcome: Ok(action.done()),
        }
    }

    /// Opens the rule's channel for the test, under the first free name
    /// (`createChannelsBasedOnRules`, `createChannelUnderFreeName`).
    async fn open_channel(&self, rule: &ChannelRule) -> Result<NewChannel, RuleTestError> {
        let connection = Connection {
            workspace_type: self.workspace_type,
            auth: self.auth.clone(),
        };
        let parts = ChannelNameParts::for_test(&random_letters(RANDOM_LETTERS));
        let first_name = channel_name(self.workspace_type, rule.prefix(), &parts, 1);
        let team_id = connection.team_of(rule.team_to_create_in());
        let created = if self.workspace_type == WorkspaceType::MicrosoftTeams && team_id.is_none() {
            Err("teamId is required for Microsoft Teams channels".to_string())
        } else {
            let mut attempt = 1;
            loop {
                let name = channel_name(self.workspace_type, rule.prefix(), &parts, attempt);
                let created = self
                    .posts
                    .create_channel(
                        self.project_id,
                        self.workspace_type,
                        &self.auth,
                        &name,
                        false,
                        team_id.as_deref(),
                    )
                    .await;
                match created {
                    // Somebody has the name already, maybe an archived channel: the next one.
                    Err(refusal) if refusal.is_name_taken && attempt < MAX_NAME_ATTEMPTS => {
                        attempt += 1;
                    }
                    Ok(channel) => break Ok(channel),
                    // OneUptime is not added to the Slack workspace: said as it is.
                    Err(refusal) if refusal.is_workspace_not_added => {
                        let mut entry = self.entry(Action::CreateChannel, "", &first_name);
                        entry.outcome = Err(&refusal.reason);
                        self.log(entry).await;
                        return Err(refused(refusal.reason));
                    }
                    Err(refusal) => break Err(refusal.reason),
                }
            }
        };
        match created {
            Ok(channel) => {
                self.log(self.entry(Action::CreateChannel, &channel.id, &channel.name))
                    .await;
                Ok(channel)
            }
            Err(reason) => {
                let mut entry = self.entry(Action::CreateChannel, "", &first_name);
                entry.outcome = Err(&reason);
                self.log(entry).await;
                Err(refused(format!("Cannot create a new channel. {reason}")))
            }
        }
    }

    /// Adds the person testing to the channel the test opened, when they are a member of the
    /// project (`inviteUsersBasedOnRulesAndWorkspaceChannels`). Microsoft Teams adds nobody to a
    /// channel: whoever is in the team can open it, so nobody is said to be invited there.
    async fn invite_tester(
        &self,
        channel: &NewChannel,
        account: &str,
    ) -> Result<(), RuleTestError> {
        if self.workspace_type == WorkspaceType::MicrosoftTeams {
            return Ok(());
        }
        let members = members_among(self.pool, self.project_id, &[self.tester])
            .await
            .map_err(|error| unavailable(&error))?;
        if members.is_empty() {
            return Ok(());
        }
        self.posts
            .invite(self.workspace_type, &self.auth, &channel.id, account)
            .await
            .map_err(|reason| refused(format!("Cannot invite users to the channel. {reason}")))?;
        let mut entry = self.entry(Action::InviteUser, &channel.id, &channel.name);
        entry.user_id = Some(self.tester);
        self.log(entry).await;
        Ok(())
    }

    /// Posts the test message (`postTestMessageToChannels`): each channel it was posted in, and each
    /// it was not with why, is written in Notification Logs, and one it was not is said.
    async fn post(&self, post: &BotPost<'_>) -> Result<(), RuleTestError> {
        let response = self.posts.post(self.project_id, post).await;
        let BotPostResponse {
            threads,
            errors,
            not_sent_reason,
            ..
        } = response;
        if let Some(reason) = not_sent_reason {
            return Err(refused(format!("Cannot post message to channel. {reason}")));
        }
        if !errors.is_empty() {
            for error in &errors {
                let reason = if error.error.trim().is_empty() {
                    SEND_FAILED
                } else {
                    error.error.as_str()
                };
                let mut entry =
                    self.entry(Action::SendMessage, &error.channel_id, &error.channel_name);
                entry.message = Some(&self.summary);
                entry.user_id = Some(self.tester);
                entry.outcome = Err(reason);
                self.log(entry).await;
            }
            let said: Vec<String> = errors
                .iter()
                .map(|error| format!("Channel {}: {}", error.channel_name, error.error))
                .collect();
            return Err(refused(format!(
                "Cannot post message to channel. Failed to send test message to some channels: {}",
                said.join("; ")
            )));
        }
        for thread in &threads {
            let mut entry = self.entry(
                Action::SendMessage,
                &thread.channel_id,
                &thread.channel_name,
            );
            entry.thread_id = Some(&thread.thread_id);
            entry.message = Some(&self.summary);
            entry.user_id = Some(self.tester);
            entry.outcome = Ok(POSTED_IN_CHANNEL);
            self.log(entry).await;
        }
        Ok(())
    }

    /// Posts the test message to the rule's Microsoft Teams chats, once each is still connected.
    async fn post_to_chats(&self, rule: &ChannelRule) -> Result<(), RuleTestError> {
        let chat_ids = rule.existing_chat_ids();
        if chat_ids.is_empty() {
            return Err(refused(
                "No Microsoft Teams chats are selected in this rule. Please edit the rule and select at least one chat.",
            ));
        }
        let connected = self
            .auth
            .misc_data
            .get("availableChats")
            .and_then(Value::as_object);
        if let Some(gone) = chat_ids
            .iter()
            .find(|chat_id| !connected.is_some_and(|chats| chats.contains_key(chat_id.as_str())))
        {
            return Err(refused(format!(
                "The selected chat (id: {gone}) is no longer connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and update this rule."
            )));
        }
        let mut post = BotPost::new(WorkspaceType::MicrosoftTeams, &self.blocks);
        post.chat_ids = chat_ids.as_slice();
        let BotPostResponse {
            threads,
            errors,
            not_sent_reason,
            ..
        } = self.posts.post(self.project_id, &post).await;
        if let Some(reason) = not_sent_reason {
            return Err(refused(format!("Cannot post message to chat. {reason}")));
        }
        if !errors.is_empty() {
            let said: Vec<String> = errors
                .iter()
                .map(|error| format!("Chat {}: {}", error.channel_name, error.error))
                .collect();
            return Err(refused(format!(
                "Cannot post message to chat. Failed to send test message to some chats: {}",
                said.join("; ")
            )));
        }
        for thread in &threads {
            let mut entry = self.entry(
                Action::SendMessage,
                &thread.channel_id,
                &thread.channel_name,
            );
            entry.thread_id = Some(&thread.thread_id);
            entry.message = Some(&self.summary);
            entry.user_id = Some(self.tester);
            entry.outcome = Ok(POSTED_IN_CHAT);
            self.log(entry).await;
        }
        Ok(())
    }
}

/// Tests rule `rule_id` for `tester`, whose right to is asked before: posts a test message where
/// the rule posts, opening its channel first when it opens one for each record.
pub async fn test_rule(
    posts: &WorkspaceBotPosts,
    pool: &PgPool,
    rule_id: Uuid,
    tester: Uuid,
) -> Result<(), RuleTestError> {
    let TestedRule {
        project_id,
        stored_workspace,
        rule,
    } = read_rule(pool, rule_id).await?;
    let workspace_type = rule.workspace_type;
    let Some(account) = connected_account(pool, project_id, tester, workspace_type).await? else {
        return Err(refused(account_not_connected_line(&stored_workspace)));
    };
    let auth = match posts.project_auth(project_id, workspace_type).await {
        Ok(Some(auth)) => auth,
        Ok(None) => return Err(refused(project_not_connected_line(&stored_workspace))),
        Err(reason) => {
            tracing::error!(error = %reason, "a project's workspace connection could not be read");
            return Err(RuleTestError::Unavailable(
                "The rule could not be tested. Please try again.".to_string(),
            ));
        }
    };
    let text = test_message(&rule.name);
    let test = RuleTest {
        posts,
        pool,
        project_id,
        workspace_type,
        auth,
        tester,
        summary: text.trim().to_string(),
        blocks: vec![PostBlock::Markdown(text)],
    };

    let mut created: Vec<NewChannel> = Vec::new();
    if !is_post_only(rule.event_type) && rule.creates_channel() {
        let channel = test.open_channel(&rule).await?;
        test.invite_tester(&channel, &account).await?;
        created.push(channel);
    }

    // Each existing channel is looked up before anything is posted.
    let existing = rule.existing_channels();
    for group in &existing {
        for name in &group.names {
            if workspace_type == WorkspaceType::MicrosoftTeams && group.team_id.is_none() {
                return Err(refused(
                    "Microsoft Teams integration requires a team to be selected for posting to existing channels. Please edit the notification rule and select a team.",
                ));
            }
            let team_id = match workspace_type {
                WorkspaceType::Matrix => None,
                _ => group.team_id.as_deref(),
            };
            match posts
                .does_channel_exist(project_id, workspace_type, name, team_id)
                .await
            {
                Ok(true) => {}
                // In the words the rule's Notification Logs give a channel that cannot be found.
                Ok(false) => return Err(refused(channel_not_found_reason(workspace_type, name))),
                Err(reason) => return Err(refused(reason)),
            }
        }
    }

    for channel in &created {
        let mut post = BotPost::new(workspace_type, &test.blocks);
        post.channel_ids = std::slice::from_ref(&channel.id);
        post.team_id = channel.team_id.as_deref();
        test.post(&post).await?;
    }
    for group in &existing {
        for name in &group.names {
            let mut post = BotPost::new(workspace_type, &test.blocks);
            post.channel_names = std::slice::from_ref(name);
            post.team_id = match workspace_type {
                WorkspaceType::Matrix => None,
                _ => group.team_id.as_deref(),
            };
            test.post(&post).await?;
        }
    }

    if workspace_type == WorkspaceType::MicrosoftTeams
        && rule
            .json
            .get("shouldPostToExistingChat")
            .and_then(Value::as_bool)
            == Some(true)
    {
        test.post_to_chats(&rule).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_security_cases_hunts_and_slos_never_get_a_channel_of_their_own() {
        for kind in WorkspaceEventType::ALL {
            assert_eq!(
                is_post_only(kind),
                matches!(
                    kind,
                    WorkspaceEventType::SecurityCase
                        | WorkspaceEventType::SecurityHunt
                        | WorkspaceEventType::ServiceLevelObjective
                ),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_test_channel_stands_for_its_record_with_five_letters() {
        let letters = random_letters(RANDOM_LETTERS);
        assert_eq!(letters.chars().count(), RANDOM_LETTERS);
        assert!(letters.chars().all(|c| c.is_ascii_alphabetic()));
    }

    #[test]
    fn the_rule_s_name_is_plain_text_in_the_test_message() {
        assert_eq!(
            test_message(" Critical incidents "),
            "This is a test message for rule **Critical incidents**"
        );
        let hostile = test_message("Critical *incidents* [here](https://evil.example)");
        assert!(
            hostile.starts_with("This is a test message for rule **"),
            "{hostile}"
        );
        assert!(!hostile.contains("*incidents*"), "{hostile}");
        assert!(!hostile.contains("[here](https"), "{hostile}");
    }

    #[test]
    fn a_refusal_is_said_in_its_own_words() {
        assert_eq!(refused("Rule not found").to_string(), "Rule not found");
    }

    #[tokio::test]
    async fn connected_account_ignores_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'RuleTest', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("rt-{}", project.simple()))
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
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        assert_eq!(
            connected_account(&pool, project, typed_user, WorkspaceType::Slack).await?,
            None
        );
        assert_eq!(
            connected_account(&pool, project, signed_user, WorkspaceType::Slack).await?,
            Some("U_SIGNED".to_owned())
        );
        Ok(())
    }
}
