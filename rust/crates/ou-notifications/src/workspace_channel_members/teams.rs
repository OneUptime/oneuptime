//! A record's Microsoft Teams channels (`readTeamsChannels`). A standard channel is open to
//! everyone in its team, and a private channel's members are managed by its owners in Microsoft
//! Teams. OneUptime neither reads nor changes them - that would take Microsoft Graph's
//! `ChannelMember` permissions in every tenant - and says who can open the channel instead: its
//! team, by name, and whether it is private.

use ou_db_pg::workspace_messaging::WorkspaceType;
use serde_json::Value;
use uuid::Uuid;

use super::{ChannelMembers, ChannelState, RecordChannel, StoredChannel};
use crate::workspace_channel_links::{encode_uri_component, teams_channel_url};
use crate::workspace_connection::ProjectAuth;

/// The name of the team a channel is in, as the connection knows it (`getTeamName`).
fn team_name(misc_data: &Value, team_id: Option<&str>) -> Option<String> {
    let team_id = team_id.filter(|id| !id.is_empty())?;
    let listed = misc_data["availableTeams"][team_id]["name"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let Some(name) = listed {
        return Some(name.to_string());
    }
    let connected = misc_data["teamName"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    (misc_data["teamId"].as_str() == Some(team_id))
        .then_some(connected)
        .flatten()
        .map(str::to_string)
}

impl ChannelMembers {
    /// Whether a Teams channel is private, as Microsoft Graph tells it (`isTeamsChannelPrivate`);
    /// none when it does not say.
    async fn is_teams_channel_private(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        channel: &StoredChannel,
    ) -> Option<bool> {
        let team_id = channel.team_id.as_deref().filter(|id| !id.is_empty())?;
        let read = async {
            let token = self.posts.graph_token(project_id, auth).await?;
            self.posts
                .graph_get(
                    &self.posts.graph_url(&format!(
                        "/teams/{}/channels/{}",
                        encode_uri_component(team_id),
                        encode_uri_component(&channel.id)
                    )),
                    &token,
                )
                .await
                .map_err(|error| error.to_string())
        };
        match read.await {
            Ok(answer) => match answer["membershipType"].as_str() {
                Some("private") => Some(true),
                Some("standard") => Some(false),
                _ => None,
            },
            Err(error) => {
                tracing::debug!(error = %error, "Microsoft Graph did not say whether a channel is private.");
                None
            }
        }
    }

    /// The record's Microsoft Teams channels: who can open each, and nobody listed.
    pub(super) async fn read_teams_channels(
        &self,
        project_id: Uuid,
        channels: &[&StoredChannel],
    ) -> Result<Vec<RecordChannel>, String> {
        let auth = self
            .posts
            .project_auth(project_id, WorkspaceType::MicrosoftTeams)
            .await?;
        // `getMicrosoftTeamsTenantId`: the connection's tenant, by its miscData or its own id.
        let tenant_id = auth
            .as_ref()
            .and_then(|auth| {
                auth.misc_data["tenantId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .or_else(|| Some(auth.workspace_project_id.clone()).filter(|id| !id.is_empty()))
            })
            .unwrap_or_default();
        let auth = auth.filter(|auth| !auth.auth_token.is_empty());
        let mut answer = Vec::new();
        for channel in channels {
            let url = teams_channel_url(
                &tenant_id,
                channel.team_id.as_deref().unwrap_or_default(),
                &channel.id,
                &channel.name,
                self.teams_web_origin,
            );
            let Some(auth) = auth.as_ref() else {
                answer.push(RecordChannel::empty(
                    channel,
                    ChannelState::NotConnected,
                    url,
                ));
                continue;
            };
            let mut read = RecordChannel::empty(channel, ChannelState::ManagedInTeams, url);
            read.is_private = self
                .is_teams_channel_private(project_id, auth, channel)
                .await;
            read.team_name = team_name(&auth.misc_data, channel.team_id.as_deref());
            answer.push(read);
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_team_is_named_as_the_connection_lists_it() {
        let misc = json!({
            "teamId": "t1",
            "teamName": " Ops ",
            "availableTeams": { "t2": { "name": " Platform " }, "t3": { "name": " " } }
        });
        assert_eq!(team_name(&misc, Some("t2")).as_deref(), Some("Platform"));
        assert_eq!(team_name(&misc, Some("t1")).as_deref(), Some("Ops"));
        assert_eq!(team_name(&misc, Some("t3")), None);
        assert_eq!(team_name(&misc, None), None);
        assert_eq!(team_name(&Value::Null, Some("t1")), None);
    }
}
