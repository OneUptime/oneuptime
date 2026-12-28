//! The messages Slack delivers, and which of them are questions for OneUptime AI (Node's
//! `SlackAiConversations`): one that mentions OneUptime, one written to it alone, and a reply in
//! a conversation with it by somebody who is in it.
//!
//! A conversation is the thread under a question somebody asked at the top of a channel. They are
//! in it, and so is whoever mentions OneUptime there later, for a week after their last message.
//! OneUptime hears all that is written in the channels it is in. What people write to each other
//! is not answered, not even under its own notifications (#4768).

use std::sync::Arc;
use std::time::Duration;

use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::answer::SlackSender;
use super::{home, questions};
use crate::chat_ai::clean_slack_message_text;
use crate::router::project_choice::{remember, remembered};
use crate::router::NotificationRouterState;
use crate::workspace_app_outcomes::SlackRequestWorkspace;

/// How long a conversation goes on, and keeps its project, after somebody's last message in it.
const GOES_ON_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long a message is remembered as answered. Slack tells of one again when it got no answer
/// in time, and when somebody edits one that mentions OneUptime.
const REMEMBERED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// How a message is for OneUptime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Through {
    /// It mentions OneUptime, in a channel.
    Mention,
    /// It was written to OneUptime alone.
    DirectMessage,
    /// It is a reply in a thread of a channel and mentions nobody: for OneUptime in a
    /// conversation with it alone.
    Reply,
}

/// A question in a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MessageQuestion {
    pub(super) workspace: SlackRequestWorkspace,
    pub(super) slack_user_id: String,
    pub(super) channel_id: String,
    pub(super) through: Through,
    /// When it was written, which is its id in the channel.
    pub(super) ts: String,
    /// The first message of the thread it was written in.
    pub(super) thread_ts: Option<String>,
    pub(super) question: String,
}

/// What is kept of a thread, for one of the people who ask something in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct KeptThread {
    /// Whether it is a conversation with OneUptime they are in, so that a reply is for it.
    pub(super) is_conversation: bool,
    /// The project they chose, where nothing else told which.
    pub(super) project_id: Option<Uuid>,
}

fn text_of<'a>(message: &'a Value, name: &str) -> &'a str {
    message
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Whether a person wrote it: no bot, OneUptime itself among them, which would answer itself
/// without end. An edit or somebody who joined is a message too, of a subtype. What somebody
/// writes with a file, or also sends to the channel, has one as well.
fn is_a_persons(message: &Value) -> bool {
    text_of(message, "bot_id").is_empty()
        && !text_of(message, "user").is_empty()
        && matches!(
            text_of(message, "subtype"),
            "" | "file_share" | "thread_broadcast"
        )
}

/// Whether it mentions a person, a group or everybody. Slack writes a "<" that somebody typed as
/// "&lt;".
fn mentions_somebody(text: &str) -> bool {
    const MENTIONS: [&str; 5] = ["<@", "<!subteam^", "<!here", "<!channel", "<!everyone"];
    MENTIONS.iter().any(|mention| text.contains(mention))
}

impl MessageQuestion {
    /// The question in an event; none where the event alone tells that it is not for OneUptime.
    /// A message that mentions it comes a second time, as an event of its own.
    fn read(workspace: &SlackRequestWorkspace, event: &Value) -> Option<Self> {
        let text = |name: &str| text_of(event, name);
        let through = match (text("type"), text("channel_type")) {
            ("app_mention", _) => Through::Mention,
            ("message", "im") => Through::DirectMessage,
            ("message", _) => Through::Reply,
            _ => return None,
        };
        let (typed, ts, channel_id) = (text("text"), text("ts"), text("channel"));
        // The first message of a thread names itself as that.
        let thread_ts = text("thread_ts");
        let thread_ts = (!thread_ts.is_empty() && thread_ts != ts).then(|| thread_ts.to_owned());
        let question = clean_slack_message_text(typed);
        if !is_a_persons(event) || ts.is_empty() || channel_id.is_empty() || question.is_empty() {
            return None;
        }
        if through == Through::Reply && (thread_ts.is_none() || mentions_somebody(typed)) {
            return None;
        }
        Some(Self {
            workspace: workspace.clone(),
            slack_user_id: text("user").to_owned(),
            channel_id: channel_id.to_owned(),
            through,
            ts: ts.to_owned(),
            thread_ts,
            question,
        })
    }

    /// The thread it is answered in: its own, or the one it starts.
    pub(super) fn answered_in(&self) -> &str {
        self.thread_ts.as_deref().unwrap_or(&self.ts)
    }

    /// Whether the thread under it is a conversation with OneUptime from now on.
    pub(super) fn starts_a_conversation(&self) -> bool {
        self.through == Through::Mention && self.thread_ts.is_none()
    }

    /// Where its author is asked something once, not under each of their messages: in a thread,
    /// or in their direct messages.
    pub(super) fn place(&self) -> String {
        match self.through {
            Through::DirectMessage => self.channel_id.clone(),
            Through::Mention | Through::Reply => {
                format!("{}:{}", self.channel_id, self.answered_in())
            }
        }
    }

    /// Who wrote it, and where they are answered alone.
    pub(super) fn sender(&self, project_id: Option<Uuid>) -> SlackSender {
        let channel_id = Some(self.channel_id.clone());
        let (channel_id, direct_message_id) = match self.through {
            Through::DirectMessage => (None, channel_id),
            Through::Mention | Through::Reply => (channel_id, None),
        };
        SlackSender {
            workspace: self.workspace.clone(),
            slack_user_id: self.slack_user_id.clone(),
            channel_id,
            direct_message_id,
            thread_ts: self.thread_ts.clone(),
            project_id,
            ..SlackSender::default()
        }
    }

    /// Its thread, for its author.
    fn thread(&self) -> [&str; 5] {
        [
            "Slack",
            &self.workspace.team_id,
            &self.channel_id,
            self.answered_in(),
            &self.slack_user_id,
        ]
    }

    /// What was kept of its thread. Without a cache that tells, a reply is not answered, and the
    /// project is asked again.
    pub(super) async fn kept_thread(&self, cache: Option<&dyn CacheBackend>) -> KeptThread {
        remembered(cache, &self.thread()).await.unwrap_or_default()
    }

    pub(super) async fn keep_thread(&self, cache: Option<&dyn CacheBackend>, thread: KeptThread) {
        if thread != KeptThread::default() {
            remember(cache, &self.thread(), &thread, GOES_ON_FOR).await;
        }
    }
}

/// Whether the thread that starts with the message `thread_ts` of `messages` is a conversation
/// with OneUptime: somebody asked it something there.
pub(super) fn is_conversation(
    messages: &[Value],
    thread_ts: &str,
    bot_user_id: Option<&str>,
) -> bool {
    let first = messages.iter().find(|m| text_of(m, "ts") == thread_ts);
    let (Some(first), Some(bot)) = (first, bot_user_id) else {
        return false;
    };
    let text = text_of(first, "text");
    is_a_persons(first)
        && text_of(first, "user") != bot
        && [">", "|"]
            .iter()
            .any(|end| text.contains(&format!("<@{bot}{end}")))
}

/// Answers the message an event tells of, when it is a question for OneUptime: once, however
/// often Slack tells of it.
pub(super) fn take(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    event: &Value,
) {
    let Some(asked) = MessageQuestion::read(workspace, event) else {
        return;
    };
    let state = Arc::clone(state);
    ou_runtime::requests::spawn(async move {
        let cache = state.cache.as_deref();
        if asked.through == Through::Reply && !asked.kept_thread(cache).await.is_conversation {
            return;
        }
        let message = format!("{}:{}", asked.channel_id, asked.ts);
        let key = home::key_of("slack-question", &asked.workspace.team_id, &message);
        let seen = &state.seen_slack_events;
        if !seen.is_first(cache, &key, REMEMBERED_FOR).await {
            return;
        }
        if asked.through == Through::DirectMessage && home::is_help(&asked.question) {
            home::send_help(&state, &asked).await;
        } else {
            questions::answer_message(&state, asked, None).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(event: &Value) -> Option<(Through, Option<String>, String)> {
        let workspace = SlackRequestWorkspace::default();
        let asked = MessageQuestion::read(&workspace, event)?;
        Some((asked.through, asked.thread_ts, asked.question))
    }

    /// A reply of Ada's in a channel, with some of it changed.
    fn reply(changed: &Value) -> Value {
        let mut event = json!({
            "type": "message", "channel_type": "channel", "channel": "C0OPS", "user": "U0ADA",
            "text": "and since when?", "ts": "3.0", "thread_ts": "1.0",
        });
        if let (Some(event), Some(changed)) = (event.as_object_mut(), changed.as_object()) {
            event.extend(changed.clone());
        }
        event
    }

    #[test]
    fn what_is_for_oneuptime_is_read_from_the_event() {
        let since_when = |through| {
            let thread_ts = Some("1.0".to_owned());
            Some((through, thread_ts, "and since when?".to_owned()))
        };
        for changed in [
            json!({}),
            json!({ "channel_type": "group" }),
            json!({ "subtype": "thread_broadcast" }),
            json!({ "subtype": "file_share" }),
            json!({ "bot_id": null }),
        ] {
            let read = read(&reply(&changed));
            assert_eq!(read, since_when(Through::Reply), "{changed}");
        }
        let direct = json!({ "channel_type": "im", "channel": "D0ADA" });
        assert_eq!(read(&reply(&direct)), since_when(Through::DirectMessage));
        let mention = json!({ "type": "app_mention", "text": "<@U0BOT> and since when?" });
        assert_eq!(read(&reply(&mention)), since_when(Through::Mention));
        // At the top of a channel, and as the first message of a thread.
        for thread_ts in [json!(null), json!("3.0")] {
            let mut first = mention.clone();
            first["thread_ts"] = thread_ts;
            let read = read(&reply(&first));
            let question = "and since when?".to_owned();
            assert_eq!(read, Some((Through::Mention, None, question)));
        }

        for not_for_it in [
            // Said to the channel, or to somebody.
            json!({ "thread_ts": null }),
            json!({ "thread_ts": "3.0" }),
            json!({ "text": "<@U0BOB> can you look?" }),
            json!({ "text": "<!subteam^S0OPS|@ops> can you look?" }),
            json!({ "text": "<!here> can you look?" }),
            // Written by no person, or no message at all.
            json!({ "bot_id": "B0BOT" }),
            json!({ "user": null }),
            json!({ "subtype": "message_changed" }),
            json!({ "subtype": "channel_join" }),
            json!({ "text": "" }),
            json!({ "type": "reaction_added" }),
        ] {
            assert_eq!(read(&reply(&not_for_it)), None, "{not_for_it}");
        }
    }

    #[test]
    fn a_thread_under_a_question_is_a_conversation() {
        let question = json!({ "user": "U0ADA", "text": "<@U0BOT> what is down?", "ts": "1.0" });
        let answer = json!({ "user": "U0BOT", "bot_id": "B0BOT", "text": "Hi", "ts": "2.0" });
        let is_one = |first: &Value| {
            let messages = [first.clone(), answer.clone()];
            is_conversation(&messages, "1.0", Some("U0BOT"))
        };
        assert!(is_one(&question));
        let messages = [question.clone(), answer.clone()];
        assert!(!is_conversation(&messages, "1.0", None));
        assert!(!is_conversation(&messages, "0.9", Some("U0BOT")));
        for changed in [
            // A notification of OneUptime's own.
            json!({ "user": "U0BOT", "bot_id": "B0BOT" }),
            json!({ "text": "<@U0BOB> what is down?" }),
            json!({ "text": "What is down?" }),
        ] {
            let mut first = question.clone();
            if let (Some(first), Some(changed)) = (first.as_object_mut(), changed.as_object()) {
                first.extend(changed.clone());
            }
            assert!(!is_one(&first), "{first}");
        }
    }

    #[test]
    fn a_message_tells_where_its_author_is_answered() {
        let workspace = SlackRequestWorkspace::default();
        let read = |changed: Value| MessageQuestion::read(&workspace, &reply(&changed));
        let top = json!({ "type": "app_mention", "thread_ts": null });
        let direct = json!({ "channel_type": "im", "channel": "D0ADA", "thread_ts": null });
        let told: Vec<(String, String, Option<String>, Option<String>)> =
            [read(json!({})), read(top), read(direct)]
                .into_iter()
                .flatten()
                .map(|asked| {
                    let sender = asked.sender(None);
                    let direct = sender.direct_message_id;
                    let thread = asked.answered_in().to_owned();
                    (asked.place(), thread, sender.thread_ts, direct)
                })
                .collect();
        let text = |text: &str| Some(text.to_owned());
        assert_eq!(
            told,
            [
                ("C0OPS:1.0".to_owned(), "1.0".to_owned(), text("1.0"), None),
                // Slack shows nobody a message for them alone in a thread without replies.
                ("C0OPS:3.0".to_owned(), "3.0".to_owned(), None, None),
                ("D0ADA".to_owned(), "3.0".to_owned(), None, text("D0ADA")),
            ]
        );
    }
}
