//! Posting in a Slack channel as a project's own bot, for the Slack step and for an approval's
//! card (Node's `SlackUtil.sendMessage` and `WorkflowApprovalNotifier`): the channel is found by
//! the name or the id a person typed, and joined when the bot is not in it.
//!
//! Slack finds a channel by its id only: a name is looked for as for every message of the project
//! ([`SlackChannelNames`]).

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::slack::{
    BuiltSlackBlocks, NamedSlackChannel, SlackChannelNames, SlackClient, SlackError,
    SlackPostResult,
};
use ou_notifications::workspace_refusal::{channel_not_found_reason, describe_slack_error};
use ou_notifications::workspace_user_groups::organization::{
    get_of_connection, read_connection, OrganizationConnection,
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::live_integration::WorkspaceAuthRecord;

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
        let posted = if is_channel_id(channel) {
            self.post_in(channel, text, built).await
        } else {
            let not_found = || channel_not_found_reason(WorkspaceType::Slack, channel);
            let refused = |error: SlackError| describe_slack_error(&error);
            let found = self.find_channel(channel).await.map_err(refused)?;
            let found = found.ok_or_else(not_found)?;
            match self.post_in(&found.id, text, built).await {
                Err(SlackError::Api { code, .. })
                    if found.was_kept && code == "channel_not_found" =>
                {
                    // Deleted since the connection kept it, and maybe made again.
                    let organization = self.organization().await;
                    let found = self
                        .names()
                        .find_instead_of(&found.id, channel, None, organization.as_ref())
                        .await
                        .map_err(refused)?
                        .ok_or_else(not_found)?;
                    self.post_in(&found.id, text, built).await
                }
                posted => posted,
            }
        };
        posted.map_err(|error| describe_slack_error(&error))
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

    /// The channel of that name the bot can see. For a whole Enterprise organization that is in
    /// its default workspace, then in the others OneUptime was added to.
    async fn find_channel(&self, name: &str) -> Result<Option<NamedSlackChannel>, SlackError> {
        let names = self.names();
        if let Some(kept) = names.kept(name, None) {
            return Ok(Some(kept));
        }
        let organization = self.organization().await;
        names.find(name, None, organization.as_ref()).await
    }

    fn names(&self) -> SlackChannelNames<'_> {
        SlackChannelNames {
            slack: self.slack,
            kept_in: self.pool.zip(Uuid::parse_str(self.project_id.trim()).ok()),
            workspace_project_id: self
                .auth
                .workspace_project_id
                .as_deref()
                .unwrap_or_default(),
            auth_token: &self.auth.auth_token,
            misc_data: self.auth.misc_data.as_ref().unwrap_or(&Value::Null),
        }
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
