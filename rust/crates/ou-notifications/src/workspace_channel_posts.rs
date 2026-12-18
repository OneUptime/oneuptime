//! A message posted channel by channel, as a workspace summary and a cloud cost report are:
//! what became of it in each channel they name (`getChannelResult`), and the Microsoft Teams
//! team their channels are in (`getMicrosoftTeamsTeamOfSummary`), both of Node's
//! `WorkspaceNotificationSummaryService`.

use ou_db_pg::workspace_messaging::WorkspaceType;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::workspace_bot_posts::{BotPostResponse, WorkspaceBotPosts};
use crate::workspace_refusal::{channel_not_found_reason, workspace_display_name};

/// What a failure the workspace gave no words for is said as (`SEND_FAILED_REASON`).
pub const SEND_FAILED_REASON: &str = "Failed to send message";

/// Reasons said one after another, each ending as a sentence (`asSentences`).
pub fn as_sentences(texts: &[String]) -> String {
    texts
        .iter()
        .map(|text| {
            let trimmed = text.trim();
            let trimmed = if trimmed.is_empty() {
                SEND_FAILED_REASON
            } else {
                trimmed
            };
            if trimmed.ends_with(['.', '!', '?']) {
                trimmed.to_string()
            } else {
                format!("{trimmed}.")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What became of a message in one of its channels (`WorkspaceSummaryChannelResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelResult {
    /// The channel as the summary or the report names it.
    pub channel_name: String,
    /// Whether it was posted.
    pub is_posted: bool,
    /// The channel's id in the workspace, once the workspace found it.
    pub channel_id: Option<String>,
    /// The message posted in it.
    pub thread_id: Option<String>,
    /// Why nothing was posted in it.
    pub reason: Option<String>,
}

impl ChannelResult {
    /// Nothing was posted in a channel, and why.
    pub fn not_posted(channel_name: &str, channel_id: Option<String>, reason: String) -> Self {
        Self {
            channel_name: channel_name.to_string(),
            is_posted: false,
            channel_id,
            thread_id: None,
            reason: Some(reason),
        }
    }

    /// What became of the message in a channel, from what the workspace answered for that
    /// channel alone (`getChannelResult`): its refusals in its own words, the message it
    /// posted, else why nothing was sent.
    pub fn of(
        channel_name: &str,
        workspace_type: WorkspaceType,
        response: BotPostResponse,
    ) -> Self {
        if !response.errors.is_empty() {
            let channel_id = response
                .errors
                .iter()
                .map(|error| error.channel_id.clone())
                .find(|id| !id.is_empty());
            let reasons: Vec<String> = response
                .errors
                .iter()
                .map(|error| {
                    let reason = error.error.trim();
                    if reason.is_empty() {
                        SEND_FAILED_REASON.to_string()
                    } else {
                        reason.to_string()
                    }
                })
                .collect();
            // One reason as the workspace wrote it; several, a sentence each.
            let reason = match reasons.as_slice() {
                [only] => only.clone(),
                many => as_sentences(many),
            };
            return Self::not_posted(channel_name, channel_id, reason);
        }
        let some = |text: String| (!text.is_empty()).then_some(text);
        if let Some(thread) = response.threads.into_iter().next() {
            return Self {
                channel_name: channel_name.to_string(),
                is_posted: true,
                channel_id: some(thread.channel_id),
                thread_id: some(thread.thread_id),
                reason: None,
            };
        }
        let reason = response.not_sent_reason.unwrap_or_else(|| {
            if workspace_type == WorkspaceType::Slack {
                channel_not_found_reason(workspace_type, channel_name)
            } else {
                let workspace = workspace_display_name(workspace_type);
                format!("Nothing was posted in the {workspace} channel {channel_name}, and {workspace} did not say why.")
            }
        });
        Self::not_posted(channel_name, None, reason)
    }

    /// What the test route answers of the channel (`WorkspaceSummaryTestChannel`): never its
    /// id or the message's, which say nothing to the person testing.
    pub fn to_test_json(&self) -> Value {
        if self.is_posted {
            return json!({ "channelName": self.channel_name, "isPosted": true });
        }
        let reason = self
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .unwrap_or(SEND_FAILED_REASON);
        json!({ "channelName": self.channel_name, "isPosted": false, "reason": reason })
    }
}

/// Why no Microsoft Teams team is the one a message's channels are in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoTeam {
    /// None is named, or the one named is not there, in words a person can act on.
    Unknown(String),
    /// The project's connection could not be read.
    Failed(String),
}

impl WorkspaceBotPosts {
    /// The Microsoft Teams team channels are in (`getMicrosoftTeamsTeamOfSummary`): the team
    /// named is looked up among the teams of the project's connection - by id, else by name,
    /// whatever its case - and, when none is named so, among the teams read again from
    /// Microsoft Graph. With none named, the team is the one the connection was saved with, or
    /// its only team. `what` names the channels - a "summary", a "report" - where the reason
    /// asks a person to edit it.
    ///
    /// Not looked up for a project that is blocked, not connected, or whose connection cannot
    /// post: each channel then says so itself.
    pub async fn teams_team_of(
        &self,
        project_id: Uuid,
        team_name: &str,
        what: &str,
    ) -> Result<Option<String>, NoTeam> {
        let team_name = team_name.trim();
        let as_named = || Ok((!team_name.is_empty()).then(|| team_name.to_string()));
        if self.is_project_blocked(project_id).await {
            return as_named();
        }
        let auth = match self
            .project_auth(project_id, WorkspaceType::MicrosoftTeams)
            .await
        {
            Ok(Some(auth)) if !auth.auth_token.trim().is_empty() => auth,
            Ok(_) => return as_named(),
            Err(err) => return Err(NoTeam::Failed(err)),
        };
        let text = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_string()
        };
        let teams: Vec<(String, String)> = auth
            .misc_data
            .get("availableTeams")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|teams| teams.values())
            .map(|team| (text(team.get("id")), text(team.get("name"))))
            .filter(|(id, _)| !id.is_empty())
            .collect();
        if team_name.is_empty() {
            let connection_team = text(auth.misc_data.get("teamId"));
            if !connection_team.is_empty() {
                return Ok(Some(connection_team));
            }
            return match teams.as_slice() {
                [(only, _)] => Ok(Some(only.clone())),
                _ => Err(NoTeam::Unknown(format!("This {what} does not say which Microsoft Teams team its channels are in. Edit the {what} and pick its team."))),
            };
        }
        let is_id = Uuid::parse_str(team_name).is_ok() && team_name.len() == 36;
        let mut named = teams_named(team_name, &teams);
        if named.is_empty() {
            match self.refresh_teams(project_id, &auth).await {
                Ok(teams) => named = teams_named(team_name, &teams),
                Err(_) if is_id => return Ok(Some(team_name.to_string())),
                Err(err) => {
                    return Err(NoTeam::Unknown(format!(
                        "The teams of this project's Microsoft Teams connection could not be read to find the team \"{team_name}\". {}",
                        as_sentences(&[err])
                    )))
                }
            }
        }
        match named.as_slice() {
            [only] => Ok(Some(only.clone())),
            // An id Graph did not list, as its list ends at the last page read.
            [] if is_id => Ok(Some(team_name.to_string())),
            [] => Err(NoTeam::Unknown(format!(
                "The Microsoft Teams team \"{team_name}\" was not found. Edit the {what} and pick its team from the list."
            ))),
            many => Err(NoTeam::Unknown(format!(
                "{} Microsoft Teams teams are named \"{team_name}\". Edit the {what} and pick the one to post in from its list of teams.",
                many.len()
            ))),
        }
    }
}

/// The teams a Team Name names, among a connection's, by id (`getMicrosoftTeamsTeamsNamed`):
/// the team of that id, or else each of that name, whatever its case - two or more when teams
/// share it.
fn teams_named(team_name: &str, teams: &[(String, String)]) -> Vec<String> {
    let typed = team_name.trim().to_lowercase();
    if typed.is_empty() {
        return Vec::new();
    }
    if let Some((id, _)) = teams.iter().find(|(id, _)| id.to_lowercase() == typed) {
        return vec![id.clone()];
    }
    teams
        .iter()
        .filter(|(_, name)| name.trim().to_lowercase() == typed)
        .map(|(id, _)| id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_is_named_by_its_id_or_its_name() {
        let teams = [
            ("A-1".to_string(), "Engineering".to_string()),
            ("B-2".to_string(), "Ops".to_string()),
            ("C-3".to_string(), "ops ".to_string()),
        ];
        assert_eq!(teams_named("engineering", &teams), ["A-1"]);
        assert_eq!(teams_named("b-2", &teams), ["B-2"]);
        assert_eq!(teams_named("Ops", &teams), ["B-2", "C-3"]);
        assert!(teams_named("", &teams).is_empty());
    }
}
