//! A Slack channel by its name (Node's `SlackUtil.getWorkspaceChannelByName`).
//!
//! Slack finds a channel by its id only. A name is looked for among the channels the project's
//! connection keeps, then in the list Slack gives page by page. The channels read on the way are
//! kept, whether or not the name was among them, so that the next message does not read them
//! all again: Slack takes about 20 pages a minute, from everything of a workspace together.

use std::fmt;

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{SlackClient, SlackError};
use crate::workspace_user_groups::organization::{workspace_ids_to_search, OrganizationConnection};

/// The most pages of a workspace's channels read for one name.
const MAX_CHANNEL_PAGES: usize = 500;

/// A channel, found by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedSlackChannel {
    pub id: String,
    pub name: String,
    /// The workspace it is in, where OneUptime is in a whole Enterprise organization.
    pub team_id: Option<String>,
    /// Whether the connection kept it since an earlier message: Slack may not have it any more.
    pub was_kept: bool,
}

/// The channels of a project's connection to Slack.
#[derive(Clone, Copy)]
pub struct SlackChannelNames<'a> {
    pub slack: &'a SlackClient,
    /// The database the connection is in, and its project: without them no channel is kept.
    pub kept_in: Option<(&'a PgPool, Uuid)>,
    /// The workspace, or the organization, the connection is to.
    pub workspace_project_id: &'a str,
    pub auth_token: &'a str,
    pub misc_data: &'a Value,
}

/// The token is not printed.
impl fmt::Debug for SlackChannelNames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackChannelNames")
            .field("workspace_project_id", &self.workspace_project_id)
            .finish_non_exhaustive()
    }
}

impl SlackChannelNames<'_> {
    /// The channel of that name: the one the connection keeps, as it was read or as a message
    /// posted since left it, else the first in the list Slack gives now ([`Self::look_for`]).
    pub async fn find(
        &self,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        if let Some(kept) = self.kept(name, team_id) {
            return Ok(Some(kept));
        }
        let kept_since = self.kept_since(&key_of(name)).await;
        if let Some(kept) = kept_since.and_then(|entry| read_kept(&entry, name, team_id)) {
            return Ok(Some(kept));
        }
        self.look_for(name, team_id, organization).await
    }

    /// The channel the connection kept under a name when it was read (`readChannelFromCache`).
    pub fn kept(&self, name: &str, team_id: Option<&str>) -> Option<NamedSlackChannel> {
        read_kept(self.entry(&key_of(name))?, name, team_id)
    }

    fn entry(&self, name: &str) -> Option<&Value> {
        self.misc_data.get("channelCache")?.get(name)
    }

    /// What the connection keeps under a name now.
    async fn kept_since(&self, name: &str) -> Option<Value> {
        let (pool, project_id) = self.kept_in?;
        let entry = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "miscData" -> 'channelCache' -> $3 FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(name)
        .fetch_optional(pool)
        .await;
        match entry {
            Ok(entry) => entry.flatten(),
            Err(error) => {
                tracing::warn!(%project_id, %error, "the Slack channels a project keeps could not be read");
                None
            }
        }
    }

    /// The first channel of that name in the list Slack gives now. For a whole Enterprise
    /// organization the list is that of the workspace named, or of each it is in, its default
    /// one first.
    async fn look_for(
        &self,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        let wanted = key_of(name);
        let workspaces: Vec<Option<String>> = match (organization, team_id) {
            (Some(_), Some(team_id)) => vec![Some(team_id.to_owned())],
            (Some(organization), None) => workspace_ids_to_search(organization, None)
                .into_iter()
                .map(Some)
                .collect(),
            (None, _) => vec![None],
        };
        let mut read = Map::new();
        let mut found = Ok(None);
        for workspace in workspaces {
            found = self
                .read_until(&wanted, workspace.as_deref(), &mut read)
                .await;
            match &found {
                Ok(None) => {}
                // One workspace of an organization that does not answer is looked past.
                Err(error) if organization.is_some() => {
                    tracing::warn!(%error, "a workspace of a Slack organization did not list its channels");
                    found = Ok(None);
                }
                _ => break,
            }
        }
        self.keep(read, organization).await;
        found
    }

    /// Reads the channels of a workspace page by page until the one named `wanted`, writing each
    /// into `read` as the connection keeps it (`listChannelPages`).
    async fn read_until(
        &self,
        wanted: &str,
        workspace: Option<&str>,
        read: &mut Map<String, Value>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_CHANNEL_PAGES {
            let (channels, next) = self
                .slack
                .conversations_list_in(
                    self.auth_token,
                    "public_channel,private_channel",
                    workspace,
                    cursor.as_deref(),
                )
                .await?;
            for channel in channels.into_iter().filter(|it| !it.name.is_empty()) {
                let name = key_of(&channel.name);
                let is_wanted = name == wanted;
                let mut kept = json!({
                    "id": channel.id,
                    "name": channel.name,
                    "workspaceType": "Slack",
                    "lastUpdated": now,
                });
                if let Some(workspace) = workspace {
                    kept["teamId"] = json!(workspace);
                }
                read.entry(name).or_insert(kept);
                if is_wanted {
                    return Ok(Some(NamedSlackChannel {
                        id: channel.id,
                        name: channel.name,
                        team_id: workspace.map(str::to_owned),
                        was_kept: false,
                    }));
                }
            }
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(None)
    }

    /// Keeps the channels read beside those the connection keeps (`updateChannelsInCache`): a
    /// channel of the organization's default workspace is not replaced by another workspace's of
    /// the same name. When they cannot be kept they are read again for the next message.
    async fn keep(
        &self,
        mut read: Map<String, Value>,
        organization: Option<&OrganizationConnection>,
    ) {
        if let Some(default) = organization.and_then(|it| it.default_workspace_id.as_deref()) {
            let is_of_default =
                |channel: &Value| channel.get("teamId").and_then(Value::as_str) == Some(default);
            read.retain(|name, channel| {
                is_of_default(channel) || !self.entry(name).is_some_and(is_of_default)
            });
        }
        let Some((pool, project_id)) = self.kept_in.filter(|_| !read.is_empty()) else {
            return;
        };
        let kept = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" =
                     CASE WHEN jsonb_typeof("miscData") = 'object'
                          THEN "miscData" ELSE '{}'::jsonb END
                     || jsonb_build_object('channelCache',
                          CASE WHEN jsonb_typeof("miscData" -> 'channelCache') = 'object'
                               THEN "miscData" -> 'channelCache' ELSE '{}'::jsonb END
                          || $3::jsonb),
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(Value::Object(read))
        .execute(pool)
        .await;
        if let Err(error) = kept {
            tracing::warn!(%project_id, %error, "the Slack channels read could not be kept");
        }
    }

    /// The channel of that name instead of `gone`, which the connection kept and Slack does not
    /// have any more: deleted, and maybe made again. `gone` is forgotten.
    pub async fn find_instead_of(
        &self,
        gone: &str,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        self.forget(gone, &key_of(name)).await;
        let found = self.look_for(name, team_id, organization).await?;
        Ok(found.filter(|found| found.id != gone))
    }

    async fn forget(&self, channel_id: &str, name: &str) {
        let Some((pool, project_id)) = self.kept_in else {
            return;
        };
        let forgotten = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = "miscData" #- ARRAY['channelCache', $3],
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL
                 AND "miscData" #>> ARRAY['channelCache', $3, 'id'] = $4"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(name)
        .bind(channel_id)
        .execute(pool)
        .await;
        if let Err(error) = forgotten {
            tracing::warn!(%project_id, %error, "a Slack channel that is gone could not be forgotten");
        }
    }
}

/// What a channel is kept under: its name in lower case, without the "#" it may be written with.
fn key_of(name: &str) -> String {
    name.strip_prefix('#').unwrap_or(name).to_lowercase()
}

/// A channel as the connection keeps it. For one workspace of an Enterprise organization, only
/// one kept as that workspace's, or kept before workspaces were.
fn read_kept(entry: &Value, name: &str, team_id: Option<&str>) -> Option<NamedSlackChannel> {
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let kept_team = text("teamId");
    if team_id.is_some_and(|wanted| kept_team.is_some_and(|kept| kept != wanted)) {
        return None;
    }
    Some(NamedSlackChannel {
        id: text("id")?.to_owned(),
        name: text("name").map_or_else(|| key_of(name), str::to_owned),
        team_id: kept_team.map(str::to_owned),
        was_kept: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_the_connection_keeps_is_used_unless_it_is_another_workspaces() {
        let misc_data = json!({
            "channelCache": { "ops": { "id": "C1", "name": "ops", "teamId": "T1" } }
        });
        let slack = SlackClient::new("http://127.0.0.1:9", false);
        let names = SlackChannelNames {
            slack: &slack,
            kept_in: None,
            workspace_project_id: "E1",
            auth_token: "xoxb-1",
            misc_data: &misc_data,
        };
        let kept = |name: &str, team| names.kept(name, team).map(|channel| channel.id);
        assert_eq!(kept("ops", None).as_deref(), Some("C1"));
        assert_eq!(kept("#Ops", Some("T1")).as_deref(), Some("C1"));
        assert_eq!(kept("ops", Some("T2")), None);
        assert_eq!(kept("dev", None), None);
        assert!(!format!("{names:?}").contains("xoxb-1"));
    }
}
