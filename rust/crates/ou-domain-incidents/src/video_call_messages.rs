//! What a started call says, wherever an incident's or alert's updates go (Node's
//! `Server/Utils/VideoCall/VideoCallMessages.ts`): its feed entry - Markdown the Dashboard renders
//! and that is posted to the record's Slack and Microsoft Teams channels and chats - and the Join
//! call button under that message there.
//!
//! Every name or title here is text a person typed (a rule, a connection, a pasted call's title),
//! so each is placed as text, which escapes it for where it goes. A join link is placed as a link's
//! address, where the characters that would end it early are encoded.

use ou_db_pg::workspace_messaging::{WorkspaceButton, WorkspaceMessageBlocks, WorkspaceType};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::record_markdown_link;

use crate::call_transcripts::feed::call_noun;

/// `VideoCallProvider.SlackHuddle`.
pub const SLACK_HUDDLE: &str = "SlackHuddle";

/// `VideoCallProvider.CustomLink`.
pub const CUSTOM_LINK: &str = "CustomLink";

/// What a press of a Join call button is (`SlackActionType.JoinVideoCall`): it opens the call.
pub const JOIN_VIDEO_CALL_ACTION: &str = "JoinVideoCall";

/// A call that started, as it is said (`VideoCallAnnouncement`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoCallAnnouncement {
    /// "Incident" or "Alert".
    pub event_noun: &'static str,
    /// The record's number: "INC-42", "#42".
    pub event_number: String,
    /// The record's page in the Dashboard.
    pub event_link: String,
    /// Where the call is held (`VideoCallProvider`).
    pub provider: String,
    /// Its link.
    pub join_url: String,
    /// A title a person gave the call: a pasted link's "War room".
    pub title: Option<String>,
    /// The connection that started it: "Incident Zoom".
    pub connection_name: Option<String>,
    /// The notification rule that started it.
    pub rule_name: Option<String>,
    /// Whether a person started it. The entry then names them, in the Dashboard and in front of
    /// the message in a channel, so its words read on from their name: "started a Zoom meeting".
    pub started_by_person: bool,
    /// The provider was asked to record and transcribe the call: the message says so before
    /// anyone joins.
    pub records_and_transcribes: bool,
}

/// `Some(text)` when `text` says anything, as JavaScript reads a string's truth.
fn said(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
}

/// `getJoinButtonTitle`.
pub fn join_button_title(provider: &str) -> &'static str {
    if provider == SLACK_HUDDLE {
        "🎧 Join huddle"
    } else {
        "📞 Join call"
    }
}

/// `describeCall`: what the call is, as the noun of a sentence - "**Zoom meeting**", the
/// connection's name for a standing link ("**Incident bridge** video call"), or a pasted link's
/// title.
pub fn describe_call(announcement: &VideoCallAnnouncement) -> MarkdownText {
    if announcement.provider != CUSTOM_LINK {
        return FeedMarkdown::template(
            &["**", "**"],
            &[MarkdownArg::Text(call_noun(&announcement.provider))],
        );
    }
    let named = said(announcement.title.as_deref())
        .or_else(|| said(announcement.connection_name.as_deref()));
    match named {
        Some(name) => FeedMarkdown::template(&["**", "** video call"], &[MarkdownArg::Text(name)]),
        None => FeedMarkdown::as_markdown("**video call**"),
    }
}

/// `getStartedFeedMarkdown`: one line saying which call for which record, then the link itself,
/// so the call can be joined from the Dashboard's feed and from any chat that does not show the
/// button.
pub fn started_feed_markdown(announcement: &VideoCallAnnouncement) -> MarkdownText {
    let reference = record_markdown_link(
        announcement.event_noun,
        &announcement.event_number,
        &announcement.event_link,
    );
    let call = describe_call(announcement);
    let is_huddle = announcement.provider == SLACK_HUDDLE;
    let is_own_link = announcement.provider == CUSTOM_LINK;
    let join_link_words = if is_huddle {
        "Join the huddle"
    } else {
        "Join the call"
    };
    let literals: &[&str] = match (is_huddle, announcement.started_by_person, is_own_link) {
        (true, true, _) => &[
            "🎧 opened the ",
            " of ",
            "'s Slack channel. Opening the link starts the huddle, or joins it when it is running.",
        ],
        (true, false, _) => &[
            "🎧 The ",
            " of ",
            "'s Slack channel is ready. Opening the link starts the huddle, or joins it when it is running.",
        ],
        (false, true, true) => &["📞 added a ", " to ", "."],
        (false, true, false) => &["📞 started a ", " for ", "."],
        (false, false, true) => &["📞 A ", " was added to ", "."],
        (false, false, false) => &["📞 A ", " was started for ", "."],
    };
    let sentence = FeedMarkdown::template(
        literals,
        &[
            MarkdownArg::Markdown(&call),
            MarkdownArg::Markdown(&reference),
        ],
    );
    match recording_notice(announcement) {
        Some(notice) => FeedMarkdown::template(
            &["", "\n\n", "\n\n**[", "](", ")**"],
            &[
                MarkdownArg::Markdown(&sentence),
                MarkdownArg::Markdown(&notice),
                MarkdownArg::Text(join_link_words),
                MarkdownArg::Text(&announcement.join_url),
            ],
        ),
        None => FeedMarkdown::template(
            &["", "\n\n**[", "](", ")**"],
            &[
                MarkdownArg::Markdown(&sentence),
                MarkdownArg::Text(join_link_words),
                MarkdownArg::Text(&announcement.join_url),
            ],
        ),
    }
}

/// `getRecordingNotice`: what a recorded call says before anyone joins - that the provider records
/// and transcribes it (Zoom, Microsoft Teams) or transcribes it (Google Meet), and what becomes of
/// the transcript. None for a call that is not recorded.
pub fn recording_notice(announcement: &VideoCallAnnouncement) -> Option<MarkdownText> {
    if !announcement.records_and_transcribes {
        return None;
    }
    let opening = match announcement.provider.as_str() {
        "Zoom" => "⏺️ Zoom records and transcribes this call. OneUptime adds its transcript to the ",
        "GoogleMeet" => {
            "⏺️ Google Meet transcribes this call. OneUptime adds its transcript to the "
        }
        "MicrosoftTeams" => {
            "⏺️ Microsoft Teams records and transcribes this call. OneUptime adds its transcript to the "
        }
        _ => return None,
    };
    let noun = announcement.event_noun.to_lowercase();
    Some(FeedMarkdown::template(
        &[opening, " once the call is over."],
        &[MarkdownArg::Text(&noun)],
    ))
}

/// `getStartedFeedMoreInformationMarkdown`: said in the Dashboard's feed only, beside the entry -
/// which rule started the call, and with which connection. The channels it is posted to need no
/// account of the project's rules.
pub fn started_more_information(announcement: &VideoCallAnnouncement) -> Option<MarkdownText> {
    let mut parts: Vec<MarkdownText> = Vec::new();
    if let Some(rule_name) = said(announcement.rule_name.as_deref()) {
        parts.push(FeedMarkdown::template(
            &["Started by the **", "** workspace notification rule."],
            &[MarkdownArg::Text(rule_name)],
        ));
    }
    let connection_name = said(announcement.connection_name.as_deref())
        .filter(|_| announcement.provider != CUSTOM_LINK);
    if let Some(connection_name) = connection_name {
        parts.push(FeedMarkdown::template(
            &["Created with the **", "** video call connection."],
            &[MarkdownArg::Text(connection_name)],
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    Some(FeedMarkdown::join(&parts, "\n\n"))
}

/// `getJoinButtonBlocks`: the Join call button under the message, in Slack and in Microsoft
/// Teams.
pub fn join_button_blocks(provider: &str, join_url: &str) -> Vec<WorkspaceMessageBlocks> {
    vec![WorkspaceMessageBlocks::Buttons(vec![WorkspaceButton {
        title: join_button_title(provider).to_string(),
        url: Some(join_url.trim().to_string()),
        action_id: JOIN_VIDEO_CALL_ACTION.to_string(),
        value: String::new(),
        is_primary: false,
        workspaces: vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
    }])]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// What Node's `VideoCallMessages` said of each call
    /// (`tests/fixtures/node_video_call_messages.json`, written by the generator its pull request
    /// names): `[provider, startedByPerson, recordsAndTranscribes, title, connectionName,
    /// ruleName, feed, moreInformation, buttonTitle]`.
    const NODE: &str = include_str!("../tests/fixtures/node_video_call_messages.json");

    fn text(value: &Value) -> Option<String> {
        value.as_str().map(str::to_string)
    }

    #[test]
    fn a_started_call_says_what_node_said() -> Result<(), serde_json::Error> {
        let cases: Vec<Vec<Value>> = serde_json::from_str(NODE)?;
        assert_eq!(cases.len(), 80);
        for case in &cases {
            let provider = case[0].as_str().unwrap_or_default().to_string();
            let started_by_person = case[1].as_bool().unwrap_or_default();
            let announcement = VideoCallAnnouncement {
                event_noun: if provider == "MicrosoftTeams" {
                    "Alert"
                } else {
                    "Incident"
                },
                event_number: if started_by_person { "INC-42" } else { "#7" }.to_string(),
                event_link: "https://oneuptime.example.com/dashboard/p1/incidents/i1".to_string(),
                join_url: if provider == SLACK_HUDDLE {
                    "https://app.slack.com/huddle/T1/C1"
                } else {
                    "https://zoom.us/j/1?pwd=a b)c"
                }
                .to_string(),
                // Only a person's own title is news: a provider's meeting is named for the record.
                title: text(&case[3]).filter(|_| provider == CUSTOM_LINK),
                connection_name: text(&case[4]),
                rule_name: text(&case[5]),
                started_by_person,
                records_and_transcribes: case[2].as_bool().unwrap_or_default(),
                provider,
            };
            assert_eq!(
                started_feed_markdown(&announcement).to_string(),
                case[6].as_str().unwrap_or_default(),
                "{case:?}"
            );
            assert_eq!(
                started_more_information(&announcement).map(|more| more.to_string()),
                text(&case[7]),
                "{case:?}"
            );
            assert_eq!(
                join_button_title(&announcement.provider),
                case[8].as_str().unwrap_or_default()
            );
        }
        Ok(())
    }

    #[test]
    fn the_join_button_opens_the_call_in_slack_and_teams() {
        let blocks = join_button_blocks("Zoom", " https://zoom.us/j/1 ");
        assert_eq!(
            blocks,
            vec![WorkspaceMessageBlocks::Buttons(vec![WorkspaceButton {
                title: "📞 Join call".to_string(),
                url: Some("https://zoom.us/j/1".to_string()),
                action_id: "JoinVideoCall".to_string(),
                value: String::new(),
                is_primary: false,
                workspaces: vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
            }])]
        );
    }
}
