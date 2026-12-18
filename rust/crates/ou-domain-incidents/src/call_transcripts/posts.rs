//! Where what OneUptime AI read in a call was posted, kept on the call in `callSummaryPosts` so
//! it can be taken back with the transcript (Node's `Common/Types/VideoCall/CallSummaryPosts.ts`
//! and `Common/Types/Workspace/WorkspacePostedMessage.ts`).

use ou_db_pg::workspace_messaging::{WorkspacePostedMessage, WorkspaceType};
use serde_json::{json, Value};

/// One reading's posts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallSummaryPost {
    /// The entry of the incident's feed.
    pub feed_id: Option<String>,
    /// When it was posted.
    pub posted_at: String,
    /// The sign-in the transcript was read through, when one was.
    pub sign_in_account_id: Option<String>,
    /// The messages in the incident's channels.
    pub messages: Vec<WorkspacePostedMessage>,
}

impl CallSummaryPost {
    /// As it is kept.
    pub fn to_json(&self) -> Value {
        let messages: Vec<Value> = self.messages.iter().map(message_to_json).collect();
        let mut post = json!({ "postedAt": self.posted_at, "messages": messages });
        if let Some(feed_id) = &self.feed_id {
            post["feedId"] = json!(feed_id);
        }
        if let Some(account_id) = &self.sign_in_account_id {
            post["signInAccountId"] = json!(account_id);
        }
        post
    }

    fn from_json(value: &Value) -> Option<Self> {
        let post = value.as_object()?;
        Some(Self {
            feed_id: text(post.get("feedId")),
            posted_at: text(post.get("postedAt")).unwrap_or_default(),
            sign_in_account_id: text(post.get("signInAccountId")),
            messages: post
                .get("messages")
                .and_then(Value::as_array)
                .map(|messages| messages.iter().filter_map(message_from_json).collect())
                .unwrap_or_default(),
        })
    }
}

/// What a call keeps of its posts; none when it keeps nothing.
pub fn read(kept: &Value) -> Vec<CallSummaryPost> {
    kept.get("posts")
        .and_then(Value::as_array)
        .map(|posts| {
            posts
                .iter()
                .filter_map(CallSummaryPost::from_json)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a call keeps its posts at all: one read before they were kept does not.
pub fn is_kept(kept: &Value) -> bool {
    kept.get("posts").is_some_and(Value::is_array)
}

/// `posts` as a call keeps them: nothing for none.
pub fn to_value(posts: &[CallSummaryPost]) -> Option<Value> {
    let posts: Vec<Value> = posts.iter().map(CallSummaryPost::to_json).collect();
    (!posts.is_empty()).then(|| json!({ "posts": posts }))
}

/// The posts of what was read through the sign-in `account_id`, and the rest.
pub fn split_by_sign_in(
    posts: Vec<CallSummaryPost>,
    account_id: &str,
) -> (Vec<CallSummaryPost>, Vec<CallSummaryPost>) {
    posts.into_iter().partition(|post| {
        !account_id.is_empty() && post.sign_in_account_id.as_deref() == Some(account_id)
    })
}

/// Where messages are, as a person would look for them: `#incident-7 (Slack)`
/// (`WorkspacePostedMessages.describePlaces`).
pub fn describe_places(messages: &[WorkspacePostedMessage]) -> Vec<String> {
    let mut places = Vec::new();
    for message in messages {
        let name = message.channel_name.as_deref().filter(|n| !n.is_empty());
        let shown = name.unwrap_or(&message.channel_id);
        let is_hash_channel = !message.is_chat
            && name.is_some()
            && !shown.starts_with('#')
            && message.workspace_type != WorkspaceType::MicrosoftTeams;
        let hash = if is_hash_channel { "#" } else { "" };
        let workspace =
            ou_notifications::workspace_refusal::workspace_display_name(message.workspace_type);
        let place = format!("{hash}{shown} ({workspace})");
        if !places.contains(&place) {
            places.push(place);
        }
    }
    places
}

fn message_to_json(message: &WorkspacePostedMessage) -> Value {
    let mut json = json!({
        "workspaceType": message.workspace_type.as_str(),
        "channelId": message.channel_id,
        "messageId": message.message_id,
    });
    if let Some(name) = message.channel_name.as_deref().filter(|n| !n.is_empty()) {
        json["channelName"] = json!(name);
    }
    if let Some(team_id) = message.team_id.as_deref().filter(|id| !id.is_empty()) {
        json["teamId"] = json!(team_id);
    }
    if message.is_chat {
        json["isChat"] = json!(true);
    }
    json
}

fn message_from_json(value: &Value) -> Option<WorkspacePostedMessage> {
    let workspace_type = WorkspaceType::from_value(value.get("workspaceType")?.as_str()?)?;
    let channel_id = text(value.get("channelId"))?;
    let message_id = text(value.get("messageId")).unwrap_or_default();
    let mut message = WorkspacePostedMessage::new(workspace_type, channel_id, message_id);
    message.channel_name = text(value.get("channelName"));
    message.team_id = text(value.get("teamId"));
    message.is_chat = value.get("isChat") == Some(&Value::Bool(true));
    Some(message)
}

fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posts_are_kept_as_node_keeps_them_and_read_with_care() {
        let kept = json!({ "posts": [
            {
                "feedId": "feed-1", "postedAt": "2026-12-17T09:00:00.000Z",
                "signInAccountId": "zoom-1",
                "messages": [
                    { "workspaceType": "Slack", "channelId": "C1", "channelName": "incident-7", "messageId": "1.2" },
                    { "workspaceType": "MicrosoftTeams", "channelId": "19:c", "channelName": "General", "teamId": "t-1", "messageId": "9" },
                    { "workspaceType": "MicrosoftTeams", "channelId": "19:chat", "isChat": true, "messageId": "" },
                ]
            },
            { "postedAt": "2026-12-17T10:00:00.000Z", "messages": [] },
        ]});
        let posts = read(&kept);
        assert_eq!(to_value(&posts), Some(kept));
        let places = describe_places(&posts[0].messages);
        assert_eq!(
            places,
            [
                "#incident-7 (Slack)",
                "General (Microsoft Teams)",
                "19:chat (Microsoft Teams)"
            ]
        );
        let (through, rest) = split_by_sign_in(posts, "zoom-1");
        assert_eq!((through.len(), rest.len()), (1, 1));
        assert_eq!(split_by_sign_in(through, "").1.len(), 1);

        assert!(is_kept(&json!({ "posts": [] })));
        assert!(!is_kept(&Value::Null));
        assert_eq!(to_value(&[]), None);
        let odd = json!({ "posts": [1, { "messages": [{ "workspaceType": "Fax", "channelId": "x" }, 2] }] });
        assert_eq!(read(&odd), [CallSummaryPost::default()]);
    }
}
