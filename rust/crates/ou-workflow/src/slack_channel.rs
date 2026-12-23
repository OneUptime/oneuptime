//! Connected Slack channel name resolution and public-channel auto-join for
//! `slack-send-message-to-channel` and `request-approval` Slack cards (`A5-T6-10`).

use ou_notifications::slack::{BuiltSlackBlocks, SlackClient, SlackError, SlackPostResult};
use serde_json::Value;

use crate::types::WorkflowError;

/// Maximum `conversations.list` pages walked when resolving a Slack channel name.
const MAX_SLACK_CHANNEL_LIST_PAGES: usize = 50;

/// Returns `true` when `target` is already a Slack channel ID (`^[CGD][A-Z0-9]+$`).
pub(crate) fn is_slack_channel_id(target: &str) -> bool {
    let mut chars = target.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(first, 'C' | 'G' | 'D')
        && target.len() > 1
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Posts a Slack message to `raw_target` (either a Slack channel ID or a `#channel-name`),
/// resolving channel names to channel IDs via `conversations.list` and auto-joining public
/// channels via `conversations.join` before calling `chat.postMessage`.
pub(crate) async fn post_to_connected_slack_channel(
    slack: &SlackClient,
    bot_token: &str,
    misc_data: Option<&Value>,
    raw_target: &str,
    text: &str,
    built: &BuiltSlackBlocks,
) -> Result<SlackPostResult, WorkflowError> {
    let channel = raw_target.trim().trim_start_matches('#').trim().to_owned();
    if channel.is_empty() {
        return Err(WorkflowError::BadData(
            "Connected Slack Channel cannot be empty.".to_owned(),
        ));
    }

    if is_slack_channel_id(&channel) {
        return post_with_id_and_auto_join(slack, bot_token, &channel, text, built).await;
    }

    let (channel_id, is_private) =
        resolve_slack_channel_name(slack, bot_token, misc_data, &channel).await?;
    if !is_private {
        // Best-effort public-channel auto-join: fall back cleanly if already in channel or
        // restricted, letting `chat.postMessage` succeed or surface the authoritative error.
        let _ = slack.conversations_join(bot_token, &channel_id).await;
    }

    slack
        .chat_post_message(bot_token, &channel_id, text, built, None)
        .await
        .map_err(|e| WorkflowError::ServiceUnavailable(format!("Slack API failed: {e}")))
}

async fn post_with_id_and_auto_join(
    slack: &SlackClient,
    bot_token: &str,
    channel_id: &str,
    text: &str,
    built: &BuiltSlackBlocks,
) -> Result<SlackPostResult, WorkflowError> {
    match slack
        .chat_post_message(bot_token, channel_id, text, built, None)
        .await
    {
        Ok(posted) => Ok(posted),
        Err(SlackError::Api { ref code, .. })
            if code == "not_in_channel" && !channel_id.starts_with('D') =>
        {
            let _ = slack.conversations_join(bot_token, channel_id).await;
            slack
                .chat_post_message(bot_token, channel_id, text, built, None)
                .await
                .map_err(|e| WorkflowError::ServiceUnavailable(format!("Slack API failed: {e}")))
        }
        Err(e) => Err(WorkflowError::ServiceUnavailable(format!(
            "Slack API failed: {e}"
        ))),
    }
}

async fn resolve_slack_channel_name(
    slack: &SlackClient,
    bot_token: &str,
    misc_data: Option<&Value>,
    channel_name: &str,
) -> Result<(String, bool), WorkflowError> {
    let wanted = channel_name.to_ascii_lowercase();
    let workspaces = slack_workspace_ids_for_lookup(slack, bot_token, misc_data).await;
    let is_multi_workspace =
        workspaces.len() > 1 || workspaces.first().is_some_and(Option::is_some);

    for workspace in workspaces {
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_SLACK_CHANNEL_LIST_PAGES {
            let listed = slack
                .conversations_list_in(
                    bot_token,
                    "public_channel,private_channel",
                    workspace.as_deref(),
                    cursor.as_deref(),
                )
                .await;
            let (channels, next_cursor) = match listed {
                Ok(page) => page,
                Err(_) if is_multi_workspace => break,
                Err(e) => {
                    return Err(WorkflowError::ServiceUnavailable(format!(
                        "Slack API failed: {e}"
                    )));
                }
            };
            if let Some(found) = channels
                .into_iter()
                .find(|ch| ch.name.to_ascii_lowercase() == wanted)
            {
                return Ok((found.id, found.is_private));
            }
            match next_cursor {
                Some(next) if !next.is_empty() => cursor = Some(next),
                _ => break,
            }
        }
    }

    Err(WorkflowError::BadData(format!(
        "Slack channel \"#{channel_name}\" was not found. Check the channel name or invite the OneUptime Slack app if it is a private channel."
    )))
}

async fn slack_workspace_ids_for_lookup(
    slack: &SlackClient,
    bot_token: &str,
    misc_data: Option<&Value>,
) -> Vec<Option<String>> {
    let Some(meta) = misc_data.and_then(Value::as_object) else {
        return vec![None];
    };
    let is_enterprise = meta
        .get("isEnterpriseInstall")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || meta
            .get("enterpriseId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
    if !is_enterprise {
        return vec![None];
    }

    let mut team_ids: Vec<Option<String>> = Vec::new();
    if let Some(workspaces) = meta.get("workspaces").and_then(Value::as_array) {
        for ws in workspaces {
            if let Some(id) = ws
                .get("id")
                .or_else(|| ws.get("teamId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let entry = Some(id.to_owned());
                if !team_ids.contains(&entry) {
                    team_ids.push(entry);
                }
            }
        }
    }
    if team_ids.is_empty() {
        if let Ok(listed) = slack.auth_teams_list(bot_token).await {
            for (id, _) in listed {
                if !id.is_empty() {
                    let entry = Some(id);
                    if !team_ids.contains(&entry) {
                        team_ids.push(entry);
                    }
                }
            }
        }
    }
    if team_ids.is_empty() {
        vec![None]
    } else {
        team_ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_slack_channel_ids_versus_names() {
        assert!(is_slack_channel_id("C01234ABCDE"));
        assert!(is_slack_channel_id("G98765XYZ"));
        assert!(is_slack_channel_id("D123456"));
        assert!(!is_slack_channel_id(""));
        assert!(!is_slack_channel_id("C"));
        assert!(!is_slack_channel_id("incidents"));
        assert!(!is_slack_channel_id("c01234abcde"));
        assert!(!is_slack_channel_id("C-ops"));
        assert!(!is_slack_channel_id("#C01234ABCDE"));
        assert!(!is_slack_channel_id("X12345"));
    }
}
