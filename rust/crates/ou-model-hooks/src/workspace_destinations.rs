//! Where a chat notification rule posts, as its JSON says it: the channels it opens, and the
//! existing channels and chats it names. The posts go by it, and so does the check of a rule that
//! is saved, which has to have somewhere to post.

use ou_db_pg::relation_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceType};
use serde_json::Value;
use std::collections::HashSet;

/// The source of a video call that is the huddle of the rule's Slack channel, not one of the
/// project's video call connections (`SLACK_HUDDLE_VIDEO_CALL_SOURCE`).
pub const SLACK_HUDDLE: &str = "SlackHuddle";

/// A group of existing channels a rule posts to, in one team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingChannels {
    /// The Microsoft Teams team, the Mattermost team, or the workspace of a Slack Enterprise
    /// organization; none for the project's default one.
    pub team_id: Option<String>,
    /// The channels' names.
    pub names: Vec<String>,
}

fn is_on(rule: &Value, switch: &str) -> bool {
    rule.get(switch) == Some(&Value::Bool(true))
}

/// What `rule` says in one field, without the spaces around it; none where it says nothing.
fn text<'a>(rule: &'a Value, field: &str) -> Option<&'a str> {
    let text = rule.get(field)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

/// The names in a comma-separated list (`splitExistingChannelNames`).
fn names(rule: &Value, field: &str) -> Vec<String> {
    let names = text(rule, field).unwrap_or_default().split(',');
    names
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// The IDs a list of `rule` holds, each once, as text or as the API writes an ID (`readId`).
pub fn stored_ids(rule: &Value, field: &str) -> Vec<String> {
    let mut known: HashSet<String> = HashSet::new();
    let stored = rule.get(field).and_then(Value::as_array);
    let ids = stored.into_iter().flatten().filter_map(relation_id::read);
    ids.map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && known.insert(id.to_ascii_lowercase()))
        .collect()
}

/// Whether the rule opens a channel for each record it matches.
pub fn creates_channel(rule: &Value) -> bool {
    is_on(rule, "shouldCreateNewChannel")
}

/// The teams a rule names beside its first one, each with channels of its own.
fn more_teams(rule: &Value) -> &[Value] {
    rule.get("additionalExistingTeamChannels")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The existing channels a rule posts to, by the team they are in (`getExistingTeamChannelGroups`).
pub fn existing_channels(rule: &Value) -> Vec<ExistingChannels> {
    if !is_on(rule, "shouldPostToExistingChannel") {
        return Vec::new();
    }
    let group = |channels: &Value, team: &str, named: &str| ExistingChannels {
        team_id: text(channels, team).map(str::to_string),
        names: names(channels, named),
    };
    let more = more_teams(rule).iter();
    std::iter::once(group(rule, "existingTeam", "existingChannelNames"))
        .chain(more.map(|channels| group(channels, "teamId", "channelNames")))
        .filter(|group| !group.names.is_empty())
        .collect()
}

/// The Microsoft Teams chats a rule posts to, by their IDs.
pub fn existing_chat_ids(rule: &Value) -> Vec<String> {
    if !is_on(rule, "shouldPostToExistingChat") {
        return Vec::new();
    }
    stored_ids(rule, "existingChatIds")
}

/// Where a rule asks for a video call: a connection of the project, by its ID, or [`SLACK_HUDDLE`]
/// (`getRequestedVideoCallSource`). None where it asks for no call.
pub fn video_call_source(rule: &Value) -> Option<&str> {
    text(rule, "videoCallSource").filter(|_| is_on(rule, "shouldStartVideoCall"))
}

/// Why a rule for records of `kind` can never post in `workspace`, with what to change
/// (`getDestinationValidationError`, `getVideoCallValidationError`). A rule that starts a video
/// call posts it where the record's other messages go, so it can do without a place of its own.
pub(crate) fn destination_problem(
    rule: &Value,
    kind: WorkspaceEventType,
    workspace: WorkspaceType,
) -> Option<String> {
    let in_teams = workspace == WorkspaceType::MicrosoftTeams;
    let starts_calls = matches!(
        kind,
        WorkspaceEventType::Incident | WorkspaceEventType::Alert
    ) && matches!(
        workspace,
        WorkspaceType::Slack | WorkspaceType::MicrosoftTeams
    );
    let call = video_call_source(rule).filter(|_| starts_calls);
    let creates = kind.has_record_channels() && creates_channel(rule);
    let has_channels = is_on(rule, "shouldPostToExistingChannel");
    let has_chats = in_teams && is_on(rule, "shouldPostToExistingChat");

    if starts_calls && call.is_none() && is_on(rule, "shouldStartVideoCall") {
        return Some("shouldStartVideoCall is on without a place for the call. Set videoCallSource to the ID of a video call connection of the project, or in a Slack rule to SlackHuddle.".to_string());
    }
    if in_teams && call == Some(SLACK_HUDDLE) {
        return Some("Only a Slack rule can start a Slack huddle. Set videoCallSource to the ID of a video call connection of the project.".to_string());
    }
    if !creates && !has_channels && !has_chats && call.is_none_or(|call| call == SLACK_HUDDLE) {
        let mut places = Vec::new();
        if kind.has_record_channels() {
            places.push("shouldCreateNewChannel");
        }
        places.push("shouldPostToExistingChannel with the channels in existingChannelNames");
        if in_teams {
            places.push("shouldPostToExistingChat with the chats in existingChatIds");
        }
        return Some(format!(
            "The rule has nowhere to post. Turn on {}.",
            places.join(", or ")
        ));
    }
    if creates && in_teams && text(rule, "teamToCreateChannelIn").is_none() {
        return Some("shouldCreateNewChannel is on without a team to create the channels in. Set teamToCreateChannelIn to the ID of a Microsoft Teams team.".to_string());
    }
    if has_channels {
        let is_named = !names(rule, "existingChannelNames").is_empty();
        let more = more_teams(rule);
        if !is_named && more.is_empty() {
            return Some("shouldPostToExistingChannel is on without a channel. Set existingChannelNames to the names of the channels, separated by commas.".to_string());
        }
        if is_named && in_teams && text(rule, "existingTeam").is_none() {
            return Some("existingChannelNames names channels without their team. Set existingTeam to the ID of the Microsoft Teams team they are in.".to_string());
        }
        let is_whole = |channels: &Value| {
            !names(channels, "channelNames").is_empty()
                && (!in_teams || text(channels, "teamId").is_some())
        };
        if !more.iter().all(is_whole) {
            return Some("Each entry of additionalExistingTeamChannels needs a teamId, the ID of a team, and channelNames, the names of its channels, separated by commas.".to_string());
        }
    }
    if has_chats && existing_chat_ids(rule).is_empty() {
        return Some("shouldPostToExistingChat is on without a chat. Set existingChatIds to the IDs of the chats.".to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use WorkspaceEventType as Kind;
    use WorkspaceType as In;

    #[test]
    fn a_rule_has_somewhere_to_post() {
        let new = json!({"shouldCreateNewChannel": true});
        let named =
            json!({"shouldPostToExistingChannel": true, "existingChannelNames": "#ops, dev"});
        let chats = json!({"shouldPostToExistingChat": true, "existingChatIds": ["19:war-room"]});
        let new_in_team = json!({"shouldCreateNewChannel": true, "teamToCreateChannelIn": "t1"});
        let named_in_team = json!({
            "shouldPostToExistingChannel": true,
            "existingTeam": "t1",
            "existingChannelNames": "ops",
            "additionalExistingTeamChannels": [{"teamId": "t2", "channelNames": "dev"}],
        });
        let call = json!({"shouldStartVideoCall": true, "videoCallSource": "a-connection"});
        for (rule, kind, workspace) in [
            (&new, Kind::Incident, In::Slack),
            (&new, Kind::Monitor, In::Mattermost),
            (&new, Kind::OnCallDutyPolicy, In::Matrix),
            (&named, Kind::Alert, In::Slack),
            (&named, Kind::SecurityCase, In::Mattermost),
            (&new_in_team, Kind::ScheduledMaintenance, In::MicrosoftTeams),
            (&named_in_team, Kind::Incident, In::MicrosoftTeams),
            (&chats, Kind::SecurityHunt, In::MicrosoftTeams),
            // Its call is posted where the other rules post.
            (&call, Kind::Incident, In::Slack),
            (&call, Kind::Alert, In::MicrosoftTeams),
        ] {
            assert_eq!(
                destination_problem(rule, kind, workspace),
                None,
                "{kind:?} {workspace:?} {rule}"
            );
        }
    }

    #[test]
    fn a_rule_with_nowhere_to_post_says_what_to_set() {
        let new = json!({"shouldCreateNewChannel": true});
        let chats = json!({"shouldPostToExistingChat": true, "existingChatIds": ["19:war-room"]});
        let unnamed = json!({"shouldPostToExistingChannel": true, "existingChannelNames": " , "});
        let a_list = json!({"shouldPostToExistingChannel": true, "existingChannelNames": ["ops"]});
        let no_team = json!({"shouldPostToExistingChannel": true, "existingChannelNames": "ops"});
        let half_a_team = json!({
            "shouldPostToExistingChannel": true,
            "existingTeam": "t1",
            "existingChannelNames": "ops",
            "additionalExistingTeamChannels": [{"channelNames": "dev"}],
        });
        let switched_off =
            json!({"shouldPostToExistingChannel": false, "existingChannelNames": "ops"});
        let huddle = json!({"shouldStartVideoCall": true, "videoCallSource": "SlackHuddle"});
        let no_source = json!({"shouldStartVideoCall": true, "videoCallSource": " "});
        let with_a_call = json!({"shouldStartVideoCall": true, "videoCallSource": "a-connection"});
        for (rule, kind, workspace, says) in [
            (
                &json!({}),
                Kind::Incident,
                In::Slack,
                "The rule has nowhere to post. Turn on shouldCreateNewChannel, or shouldPostToExistingChannel with the channels in existingChannelNames.",
            ),
            (
                &Value::Null,
                Kind::Monitor,
                In::MicrosoftTeams,
                "The rule has nowhere to post. Turn on shouldCreateNewChannel, or shouldPostToExistingChannel with the channels in existingChannelNames, or shouldPostToExistingChat with the chats in existingChatIds.",
            ),
            // No channel is opened for one of these, and chats are only in Microsoft Teams.
            (
                &new,
                Kind::SecurityCase,
                In::Slack,
                "The rule has nowhere to post. Turn on shouldPostToExistingChannel with the channels in existingChannelNames.",
            ),
            (&chats, Kind::Incident, In::Slack, "The rule has nowhere to post."),
            (&switched_off, Kind::Incident, In::Slack, "The rule has nowhere to post."),
            (&huddle, Kind::Incident, In::Slack, "The rule has nowhere to post."),
            // Neither an episode nor a rule in Mattermost starts a call.
            (&with_a_call, Kind::IncidentEpisode, In::Slack, "The rule has nowhere to post."),
            (&with_a_call, Kind::Incident, In::Mattermost, "The rule has nowhere to post."),
            (&unnamed, Kind::Alert, In::Slack, "shouldPostToExistingChannel is on without a channel."),
            (&a_list, Kind::Alert, In::Slack, "shouldPostToExistingChannel is on without a channel."),
            (&no_team, Kind::Alert, In::MicrosoftTeams, "existingChannelNames names channels without their team."),
            (&half_a_team, Kind::Alert, In::MicrosoftTeams, "Each entry of additionalExistingTeamChannels needs a teamId"),
            (&new, Kind::Alert, In::MicrosoftTeams, "shouldCreateNewChannel is on without a team"),
            (
                &json!({"shouldPostToExistingChat": true, "existingChatIds": [""]}),
                Kind::Alert,
                In::MicrosoftTeams,
                "shouldPostToExistingChat is on without a chat.",
            ),
            (&no_source, Kind::Incident, In::Slack, "shouldStartVideoCall is on without a place for the call."),
            (&huddle, Kind::Incident, In::MicrosoftTeams, "Only a Slack rule can start a Slack huddle."),
        ] {
            let problem = destination_problem(rule, kind, workspace).unwrap_or_default();
            assert!(problem.starts_with(says), "{rule}: {problem}");
        }
    }

    #[test]
    fn existing_channels_are_read_by_team_and_chats_by_id() {
        let rule = json!({
            "shouldPostToExistingChannel": true,
            "existingTeam": " T1 ",
            "existingChannelNames": "ops, , war room",
            "additionalExistingTeamChannels": [
                { "teamId": "T2", "channelNames": "general" },
                { "teamId": "T3", "channelNames": " " },
                null,
            ],
            "shouldPostToExistingChat": true,
            "existingChatIds": ["19:a", "", "19:A", { "_type": "ObjectID", "value": "19:b" }],
        });
        let group = |team: &str, names: &[&str]| ExistingChannels {
            team_id: Some(team.to_string()),
            names: names.iter().map(|name| (*name).to_string()).collect(),
        };
        assert_eq!(
            existing_channels(&rule),
            [group("T1", &["ops", "war room"]), group("T2", &["general"])]
        );
        assert_eq!(existing_chat_ids(&rule), ["19:a", "19:b"]);
        // Switched off, what it names is not posted to.
        let mut off = rule;
        off["shouldPostToExistingChannel"] = json!(false);
        off["shouldPostToExistingChat"] = json!(false);
        assert!(existing_channels(&off).is_empty());
        assert!(existing_chat_ids(&off).is_empty());
    }

    #[test]
    fn a_call_is_asked_for_by_its_switch_and_its_source() {
        let asked = |rule: Value| video_call_source(&rule).map(str::to_string);
        assert_eq!(
            asked(json!({"shouldStartVideoCall": true, "videoCallSource": " SlackHuddle "}))
                .as_deref(),
            Some(SLACK_HUDDLE)
        );
        for rule in [
            json!({"shouldStartVideoCall": false, "videoCallSource": "SlackHuddle"}),
            json!({"shouldStartVideoCall": true, "videoCallSource": "   "}),
            json!({"videoCallSource": "SlackHuddle"}),
        ] {
            assert_eq!(asked(rule.clone()), None, "{rule}");
        }
    }

    #[test]
    fn ids_are_read_in_every_form_the_api_writes_them() {
        let rule = json!({
            "ids": ["a", { "_id": " b " }, { "_type": "ObjectID", "value": "c" }, 123, null, "A"],
        });
        assert_eq!(stored_ids(&rule, "ids"), ["a", "b", "c"]);
        assert!(stored_ids(&rule, "others").is_empty());
    }

    #[test]
    fn many_ids_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = [ids.as_slice(), &[ids[10].to_uppercase()]].concat();
        assert_eq!(stored_ids(&json!({ "ids": twice }), "ids"), ids);
    }
}
