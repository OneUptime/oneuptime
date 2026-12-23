//! Posting in a Slack channel as a project's own bot, for the Slack step and for an approval's
//! card (Node's `SlackUtil.sendMessage` and `WorkflowApprovalNotifier`): the channel is found by
//! the name or the id a person typed, and joined when the bot is not in it.
//!
//! Slack finds a channel by its id only. A name is looked for among the channels the project's
//! connection keeps, then in the list Slack gives page by page. The channels read on the way are
//! kept, so the next message does not read them again: Slack takes few such requests a minute.

use chrono::{SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::slack::{BuiltSlackBlocks, SlackClient, SlackError, SlackPostResult};
use ou_notifications::workspace_refusal::{channel_not_found_reason, describe_slack_error};
use ou_notifications::workspace_user_groups::organization::{
    get_of_connection, read_connection, workspace_ids_to_search, OrganizationConnection,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::live_integration::WorkspaceAuthRecord;

/// The most pages of a workspace's channels read for one name.
const MAX_CHANNEL_PAGES: usize = 500;

/// Whether `target` is a channel's id, as Slack writes one: `C024BE91L`. In capitals only: a
/// channel's name has none, so `deployments` and `critical` are names.
fn is_channel_id(target: &str) -> bool {
    target.len() >= 8
        && target.starts_with(['C', 'G', 'D'])
        && target
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// A project's connection to Slack, to post through as its bot.
pub(crate) struct ConnectedSlack<'a> {
    pub(crate) slack: &'a SlackClient,
    /// The database the connection is in; without one the channels read are not kept.
    pub(crate) pool: Option<&'a PgPool>,
    pub(crate) project_id: &'a str,
    pub(crate) auth: &'a WorkspaceAuthRecord,
}

impl ConnectedSlack<'_> {
    /// Posts a message in the channel `target` names - by its id, or by its name with or
    /// without a "#" - or says why it was not posted, in words for the person who set it up.
    pub(crate) async fn post(
        &self,
        target: &str,
        text: &str,
        built: &BuiltSlackBlocks,
    ) -> Result<SlackPostResult, String> {
        let channel = target.trim().trim_start_matches('#').trim();
        if channel.is_empty() {
            return Err("Connected Slack Channel cannot be empty.".to_owned());
        }
        let channel_id = if is_channel_id(channel) {
            channel.to_owned()
        } else {
            self.find_channel(channel)
                .await
                .map_err(|error| describe_slack_error(&error))?
                .ok_or_else(|| channel_not_found_reason(WorkspaceType::Slack, channel))?
        };
        self.post_in(&channel_id, text, built)
            .await
            .map_err(|error| describe_slack_error(&error))
    }

    /// Posts in a channel; when Slack says that the bot is not in it, joins it and posts then.
    async fn post_in(
        &self,
        channel_id: &str,
        text: &str,
        built: &BuiltSlackBlocks,
    ) -> Result<SlackPostResult, SlackError> {
        let token = &self.auth.auth_token;
        let posted = self
            .slack
            .chat_post_message(token, channel_id, text, built, None)
            .await;
        match posted {
            Err(SlackError::Api { code, .. }) if code == "not_in_channel" => {}
            posted => return posted,
        }
        self.slack.conversations_join(token, channel_id).await?;
        self.slack
            .chat_post_message(token, channel_id, text, built, None)
            .await
    }

    /// The id of the channel of that name the bot can see (`getWorkspaceChannelByName`): the one
    /// the connection keeps, else the first Slack lists. For a whole Enterprise organization that
    /// is in its default workspace, then in the others OneUptime was added to.
    async fn find_channel(&self, name: &str) -> Result<Option<String>, SlackError> {
        let name = name.to_lowercase();
        if let Some(id) = self.kept_channel(&name).and_then(|kept| kept.get("id")) {
            if let Some(id) = id.as_str().filter(|id| !id.is_empty()) {
                return Ok(Some(id.to_owned()));
            }
        }
        let organization = self.organization().await;
        let workspaces: Vec<Option<String>> = match &organization {
            Some(organization) => workspace_ids_to_search(organization, None)
                .into_iter()
                .map(Some)
                .collect(),
            None => vec![None],
        };
        let mut read = Map::new();
        let mut found = None;
        for workspace in workspaces {
            match self
                .find_in_list(workspace.as_deref(), &name, &mut read)
                .await
            {
                Ok(channel_id) => found = channel_id,
                // One workspace of an organization that does not answer is looked past.
                Err(error) if organization.is_some() => {
                    tracing::warn!(project_id = %self.project_id, error = %error, "a workspace of a Slack organization did not list its channels");
                }
                Err(error) => return Err(error),
            }
            if found.is_some() {
                break;
            }
        }
        self.keep_channels(organization.as_ref(), read).await;
        Ok(found)
    }

    /// What the connection keeps of the channel of that name (`readChannelFromCache`).
    fn kept_channel(&self, name: &str) -> Option<&Value> {
        self.auth.misc_data.as_ref()?.get("channelCache")?.get(name)
    }

    /// The Slack Enterprise organization OneUptime is installed for, when it is one.
    async fn organization(&self) -> Option<OrganizationConnection> {
        let misc_data = self.auth.misc_data.as_ref()?;
        let connected_to = self
            .auth
            .workspace_project_id
            .as_deref()
            .unwrap_or_default();
        match (self.pool, Uuid::parse_str(self.project_id.trim())) {
            (Some(pool), Ok(project_id)) => {
                let token = &self.auth.auth_token;
                get_of_connection(
                    pool,
                    self.slack,
                    project_id,
                    connected_to,
                    token,
                    misc_data,
                    false,
                )
                .await
            }
            _ => read_connection(misc_data, connected_to),
        }
    }

    /// Looks for a name in the list of channels Slack gives, page by page, writing each channel
    /// that is read into `read` as the connection keeps it (`listChannelPages`).
    async fn find_in_list(
        &self,
        workspace: Option<&str>,
        wanted: &str,
        read: &mut Map<String, Value>,
    ) -> Result<Option<String>, SlackError> {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_CHANNEL_PAGES {
            let (channels, next) = self
                .slack
                .conversations_list_in(
                    &self.auth.auth_token,
                    "public_channel,private_channel",
                    workspace,
                    cursor.as_deref(),
                )
                .await?;
            for channel in channels.into_iter().filter(|it| !it.name.is_empty()) {
                let name = channel.name.to_lowercase();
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
                    return Ok(Some(channel.id));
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
    async fn keep_channels(
        &self,
        organization: Option<&OrganizationConnection>,
        mut read: Map<String, Value>,
    ) {
        if let Some(default) = organization.and_then(|it| it.default_workspace_id.as_deref()) {
            let is_of_default =
                |channel: &Value| channel.get("teamId").and_then(Value::as_str) == Some(default);
            read.retain(|name, channel| {
                is_of_default(channel) || !self.kept_channel(name).is_some_and(is_of_default)
            });
        }
        let (Some(pool), Ok(project_id)) = (self.pool, Uuid::parse_str(self.project_id.trim()))
        else {
            return;
        };
        if read.is_empty() {
            return;
        }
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
        .bind(self.auth.workspace_project_id.as_deref())
        .bind(Value::Object(read))
        .execute(pool)
        .await;
        if let Err(error) = kept {
            tracing::warn!(%project_id, error = %error, "the Slack channels read could not be kept");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channels_id_is_told_from_its_name() {
        for id in ["C024BE91L", "G98765XYZ", "D0123456", "C01234ABCDE"] {
            assert!(is_channel_id(id), "{id}");
        }
        for name in [
            "",
            "C",
            "DEVOPS",
            "incidents",
            "deployments",
            "critical",
            "c024be91l",
            "C-operations",
            "X024BE91L",
        ] {
            assert!(!is_channel_id(name), "{name}");
        }
    }
}
