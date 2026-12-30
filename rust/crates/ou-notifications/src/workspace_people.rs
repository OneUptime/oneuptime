//! How a line in a workspace names somebody, and mentions them (Node's
//! `WorkspaceUtil.getUserStringForWorkspace`, `WorkspaceMentions` and `SlackUserNames`): the
//! account they connected in the project's workspace, by the name it has there.
//!
//! - Slack: the name Slack gave the account, asked of Slack once in a while.
//! - Microsoft Teams and Matrix: the display name it had when it was connected.
//! - Mattermost: its username then.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ou_db_pg::workspace_messaging::{WorkspaceAccount, WorkspaceMention, WorkspaceType};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::slack::SlackClient;

/// How long a Slack name is kept (`SlackUserNames.NAME_CACHE_SECONDS`), and that there is none
/// (`NO_NAME_CACHE_SECONDS`).
const SLACK_NAME_KEPT: Duration = Duration::from_secs(10 * 60);
const NO_SLACK_NAME_KEPT: Duration = Duration::from_secs(60);

/// How many Slack names are kept at most.
const MAX_SLACK_NAMES: usize = 5_000;

/// The longest name a Microsoft Teams mention shows.
const MENTION_NAME_MAX_LENGTH: usize = 100;

/// A Slack name read, and until when it is kept.
type KeptName = (Option<String>, Instant);

fn kept_slack_names() -> &'static Mutex<HashMap<String, KeptName>> {
    static NAMES: OnceLock<Mutex<HashMap<String, KeptName>>> = OnceLock::new();
    NAMES.get_or_init(Mutex::default)
}

/// The name Slack gave the account `slack_user_id`, asked of Slack with the project's token
/// unless it was a short while ago (`SlackUserNames.get`).
async fn slack_name(
    slack: &SlackClient,
    auth_token: &str,
    project_id: Uuid,
    slack_user_id: &str,
) -> Option<String> {
    let key = format!("{project_id}:{slack_user_id}");
    let now = Instant::now();
    if let Some((name, until)) = kept_slack_names().lock().get(&key) {
        if *until > now {
            return name.clone();
        }
    }
    let name = match slack.users_info_name(auth_token, slack_user_id).await {
        Ok(name) => name,
        Err(error) => {
            tracing::warn!(%project_id, %error, "Could not resolve the Slack name of somebody; they are named by their OneUptime name");
            None
        }
    };
    let kept_for = if name.is_some() {
        SLACK_NAME_KEPT
    } else {
        NO_SLACK_NAME_KEPT
    };
    let mut names = kept_slack_names().lock();
    if names.len() >= MAX_SLACK_NAMES {
        names.retain(|_, (_, until)| *until > now);
    }
    if names.len() < MAX_SLACK_NAMES {
        names.insert(key, (name.clone(), now + kept_for));
    }
    name
}

/// The account `user_id` connected in `project_id`'s workspace of `workspace_type`, whose
/// project token is `auth_token`; `None` when they connected none.
pub(crate) async fn account(
    pool: &PgPool,
    slack: &SlackClient,
    auth_token: &str,
    project_id: &str,
    user_id: &str,
    workspace_type: WorkspaceType,
) -> Option<WorkspaceAccount> {
    let (project_id, user_id) = (
        Uuid::parse_str(project_id.trim()).ok()?,
        Uuid::parse_str(user_id.trim()).ok()?,
    );
    let row = sqlx::query_as::<_, (Option<String>, Option<Value>)>(
        r#"SELECT "workspaceUserId", "miscData"
           FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = $3
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(workspace_type.as_str())
    .fetch_optional(pool)
    .await;
    let (id, misc) = match row {
        Ok(row) => row?,
        Err(error) => {
            tracing::warn!(%project_id, %error, "Could not read somebody's workspace account; they are named by their OneUptime name");
            return None;
        }
    };
    let id = id
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())?;
    let stored = |field: &str| {
        misc.as_ref()
            .and_then(|misc| misc.get(field))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let connected_as = match workspace_type {
        WorkspaceType::Slack => None,
        WorkspaceType::Mattermost => stored("username"),
        WorkspaceType::MicrosoftTeams | WorkspaceType::Matrix => stored("displayName"),
    };
    let name = match workspace_type {
        WorkspaceType::Slack => slack_name(slack, auth_token, project_id, &id).await,
        WorkspaceType::Matrix => connected_as.clone().or_else(|| Some(id.clone())),
        WorkspaceType::MicrosoftTeams | WorkspaceType::Mattermost => connected_as.clone(),
    };
    Some(WorkspaceAccount {
        id,
        name,
        connected_as,
    })
}

/// A display name as a mention shows it (`MicrosoftTeamsActionAnswer.getMentionName`): without
/// the characters an `<at>` tag or a card's Markdown reads, on one line, and cut.
fn mention_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .filter(|c| !"<>&*_`~[]\\|#".contains(*c))
        .collect();
    let one_line = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line
        .chars()
        .take(MENTION_NAME_MAX_LENGTH)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// How `workspace_type` writes a mention of account `id`, shown as `name`
/// (`WorkspaceMentions.getMention`): `None` for an account that cannot be mentioned, so a text
/// never holds an id it could not be sure of.
pub fn mention(workspace_type: WorkspaceType, id: &str, name: &str) -> Option<WorkspaceMention> {
    let id = id.trim();
    let is_of = |text: &str, allowed: fn(u8) -> bool| text.bytes().all(allowed);
    let (text, name) = match workspace_type {
        WorkspaceType::Slack => {
            let is_member = (3..=41).contains(&id.len())
                && id.starts_with(['U', 'W'])
                && is_of(id, |b| b.is_ascii_uppercase() || b.is_ascii_digit());
            if !is_member {
                return None;
            }
            let name = mention_name(name);
            let name = if name.is_empty() { id.to_owned() } else { name };
            (format!("<@{id}>"), name)
        }
        WorkspaceType::MicrosoftTeams => {
            let name = mention_name(name);
            if Uuid::try_parse(id).is_err() || id.len() != 36 || name.is_empty() {
                return None;
            }
            (format!("<at>{name}</at>"), name)
        }
        WorkspaceType::Mattermost => {
            let username = name.trim();
            let is_account = id.len() == 26
                && is_of(id, |b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && (1..=22).contains(&username.len())
                && username.starts_with(|c: char| c.is_ascii_alphabetic())
                && is_of(username, |b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
                });
            if !is_account {
                return None;
            }
            (format!("@{username}"), username.to_owned())
        }
        WorkspaceType::Matrix => {
            let (local, server) = id.strip_prefix('@')?.split_once(':')?;
            let (host, port) = server.split_once(':').unwrap_or((server, "0"));
            let is_account = (1..=200).contains(&local.len())
                && is_of(local, |b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'=' | b'-')
                })
                && !host.is_empty()
                && is_of(host, |b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
                })
                && (1..=5).contains(&port.len())
                && is_of(port, |b| b.is_ascii_digit());
            if !is_account {
                return None;
            }
            let name = name.trim();
            let name = if name.is_empty() { id } else { name };
            (id.to_owned(), name.to_owned())
        }
    };
    Some(WorkspaceMention {
        text,
        workspace_user_id: id.to_owned(),
        name,
    })
}

/// `markdown` as a log or a notification shows it: each mention by the person's name
/// (`WorkspaceMentions.toLogText`).
pub fn without_mentions(markdown: &str, mentions: &[WorkspaceMention]) -> String {
    mentions
        .iter()
        .filter(|mention| !mention.text.is_empty())
        .fold(markdown.to_owned(), |text, mention| {
            text.replace(&mention.text, &format!("@{}", mention.name))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_workspace_writes_a_mention_its_own_way() {
        let text = |workspace_type, id: &str, name: &str| {
            mention(workspace_type, id, name).map(|mention| (mention.text, mention.name))
        };
        let pair = |text: &str, name: &str| Some((text.to_owned(), name.to_owned()));
        assert_eq!(
            text(WorkspaceType::Slack, "U0123ABC", "Ana"),
            pair("<@U0123ABC>", "Ana")
        );
        assert_eq!(
            text(WorkspaceType::Slack, "U0123ABC", " "),
            pair("<@U0123ABC>", "U0123ABC")
        );
        assert_eq!(text(WorkspaceType::Slack, "ana", "Ana"), None);
        let teams = "8b0d1f2e-0000-4000-8000-000000000001";
        assert_eq!(
            text(WorkspaceType::MicrosoftTeams, teams, "Ana  <Lee>\n#1"),
            pair("<at>Ana Lee 1</at>", "Ana Lee 1")
        );
        assert_eq!(text(WorkspaceType::MicrosoftTeams, teams, "<>"), None);
        assert_eq!(text(WorkspaceType::MicrosoftTeams, "29:abc", "Ana"), None);
        let mattermost = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(
            text(WorkspaceType::Mattermost, mattermost, "ana.lee"),
            pair("@ana.lee", "ana.lee")
        );
        assert_eq!(text(WorkspaceType::Mattermost, mattermost, "Ana Lee"), None);
        assert_eq!(
            text(WorkspaceType::Matrix, "@ana:example.org", ""),
            pair("@ana:example.org", "@ana:example.org")
        );
        assert_eq!(text(WorkspaceType::Matrix, "ana", "Ana"), None);
    }

    #[test]
    fn a_log_names_whom_a_line_mentions() {
        let mentions = [WorkspaceMention {
            text: "<@U1>".to_owned(),
            workspace_user_id: "U1".to_owned(),
            name: "Ana".to_owned(),
        }];
        assert_eq!(
            without_mentions("<@U1> is on call, <@U2> is next", &mentions),
            "@Ana is on call, <@U2> is next"
        );
    }

    #[tokio::test]
    async fn account_ignores_links_with_a_creator() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'People', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("wp-{}", project.simple()))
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
                   ($1, $2, $3, 'Mattermost', 'mm-typed', '', '{"username":"typed"}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Mattermost', 'mm-signed', '', '{"username":"signed"}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let slack = SlackClient::new("http://127.0.0.1:9", false);
        assert_eq!(
            account(
                &pool,
                &slack,
                "",
                &project.to_string(),
                &typed_user.to_string(),
                WorkspaceType::Mattermost,
            )
            .await,
            None
        );
        let found = account(
            &pool,
            &slack,
            "",
            &project.to_string(),
            &signed_user.to_string(),
            WorkspaceType::Mattermost,
        )
        .await;
        assert_eq!(found.map(|a| a.id), Some("mm-signed".to_owned()));
        Ok(())
    }
}
