//! Questions to OneUptime AI in the messages of Slack (#17135): whoever asked goes on in the
//! thread without mentioning OneUptime again, and what people write to each other is left alone.
//! Somebody whose account is not connected is asked once in a conversation to connect it.

use std::sync::Arc;

use ou_notifications::chat_ai::{ChatAiAnswerer, ChatAiRole};
use serde_json::{json, Value};

use crate::chat_pages_pg::{said, until, Chat, OPS};
use crate::on_call_world::{TestResult, CAT};
use crate::slack_commands_pg::titles;
use crate::which_project_pg::Oracle;

/// What somebody and OneUptime write to each other alone.
const DIRECT: &str = "D0ADA";

/// A workspace of Slack where people write, and what OneUptime AI is asked there.
struct Talk {
    chat: Chat,
    ai: Oracle,
}

impl Talk {
    /// `None` when there is no database to test on.
    async fn new() -> TestResult<Option<Self>> {
        let ai = Oracle::default();
        let answers: Arc<dyn ChatAiAnswerer> = Arc::new(ai.clone());
        let chat = Chat::on_a_server_with("everything", Some(answers)).await?;
        Ok(chat.map(|chat| Self { chat, ai }))
    }

    /// `account` writes `text` in a channel: in the thread under a message, or at the top. The
    /// `ts` of it. Slack tells of every message in a channel that OneUptime is in, and of one
    /// that mentions it twice.
    async fn writes(
        &self,
        account: &str,
        (channel, thread): (&str, Option<&str>),
        text: &str,
    ) -> TestResult<String> {
        let mut message = json!({ "user": account, "channel": channel, "text": text });
        if let Some(thread) = thread {
            message["thread_ts"] = json!(thread);
        }
        let ts = self.chat.slack.shows(message.clone());
        message["ts"] = json!(ts);
        let is_direct = channel == DIRECT;
        if !is_direct && text.contains("<@U0BOT>") {
            message["type"] = json!("app_mention");
            self.chat.event(&message).await?;
        }
        message["type"] = json!("message");
        message["channel_type"] = json!(if is_direct { "im" } else { "channel" });
        self.chat.event(&message).await?;
        Ok(ts)
    }

    /// The questions OneUptime AI was asked, once `count` were answered.
    async fn answered(&self, count: usize) -> TestResult<Vec<String>> {
        // What says that an answer is on its way is deleted once the answer is there.
        self.chat.sent("chat.delete", count).await?;
        let asked = self.ai.requests().into_iter();
        Ok(asked.map(|asked| asked.question).collect())
    }

    /// What the last question was told of the conversation before it.
    fn told_before(&self) -> Vec<(ChatAiRole, String)> {
        let asked = self.ai.requests().pop();
        let turns = asked.map(|asked| asked.history).unwrap_or_default();
        turns
            .into_iter()
            .map(|turn| (turn.role, turn.content))
            .collect()
    }
}

fn person(text: &str) -> (ChatAiRole, String) {
    (ChatAiRole::User, text.to_string())
}

fn oneuptime(text: &str) -> (ChatAiRole, String) {
    (ChatAiRole::Assistant, text.to_string())
}

/// A reply of whoever asked is answered with what was said in the thread, however long it is.
/// What is said there to somebody else, or by somebody else, is not.
#[tokio::test]
async fn whoever_asked_goes_on_in_the_thread() -> TestResult {
    let talk = ou_testkit::or_skip!(Talk::new().await?);
    let first = "<@U0BOT> which monitors are down?";
    let thread = talk.writes("U0ADA", (OPS, None), first).await?;
    talk.answered(1).await?;
    assert!(talk.told_before().is_empty());
    let here = (OPS, Some(thread.as_str()));
    let next = talk.writes("U0ADA", here, "and since when?").await?;
    talk.answered(2).await?;
    assert_eq!(
        talk.told_before(),
        [
            person("which monitors are down?"),
            oneuptime("All is well.")
        ]
    );

    let reply = |changed: Value| {
        let mut reply = json!({
            "type": "message", "channel_type": "channel", "channel": OPS, "user": "U0ADA",
            "text": "and since when?", "thread_ts": thread,
        });
        if let (Some(reply), Some(changed)) = (reply.as_object_mut(), changed.as_object()) {
            reply.extend(changed.clone());
        }
        reply
    };
    for not_for_it in [
        // Slack got no answer in time, and tells of it again.
        reply(json!({ "ts": next })),
        // She corrects what she wrote, the second time where she mentioned OneUptime.
        json!({
            "type": "message", "subtype": "message_changed", "channel_type": "channel",
            "channel": OPS, "user": "U0ADA", "ts": "1700000009.000001", "thread_ts": thread,
            "message": reply(json!({ "ts": next, "text": "and since when exactly?" })),
        }),
        json!({
            "type": "app_mention", "channel": OPS, "user": "U0ADA", "ts": thread,
            "text": "<@U0BOT> which monitors are down now?", "edited": { "user": "U0ADA" },
        }),
        // Another app writes in her name.
        reply(json!({ "ts": "1700000009.000002", "bot_id": "B0OTHER" })),
    ] {
        talk.chat.event(&not_for_it).await?;
    }
    talk.writes("U0BOB", here, "I'll look at it.").await?;
    for text in [
        "<@U0BOB> can you restart it?",
        "<!subteam^S0OPS> can you look?",
    ] {
        talk.writes("U0ADA", here, text).await?;
    }
    talk.writes("U0ADA", (OPS, None), "Lunch, anybody?").await?;

    // Bob is in the conversation once he asked something there.
    let mention = "<@U0BOT> who is on call?";
    talk.writes("U0BOB", here, mention).await?;
    talk.answered(3).await?;
    talk.writes("U0BOB", here, "and tomorrow?").await?;
    talk.answered(4).await?;
    talk.writes("U0ADA", here, "is it up again?").await?;
    assert_eq!(
        talk.answered(5).await?,
        [
            "which monitors are down?",
            "and since when?",
            "who is on call?",
            "and tomorrow?",
            "is it up again?",
        ]
    );
    let answer = || oneuptime("All is well.");
    assert_eq!(
        talk.told_before(),
        [
            person("which monitors are down?"),
            answer(),
            person("and since when?"),
            answer(),
            person("I'll look at it."),
            person("can you restart it?"),
            person("<!subteam^S0OPS> can you look?"),
            person("who is on call?"),
            answer(),
            person("and tomorrow?"),
            answer(),
        ]
    );
    let asked = talk.ai.requests();
    assert!(asked
        .iter()
        .all(|asked| asked.channel_id.as_deref() == Some(OPS)));
    Ok(())
}

/// Under a message of OneUptime's own people talk to each other: whoever asks it something there
/// mentions it each time.
#[tokio::test]
async fn under_a_notification_each_question_mentions_oneuptime() -> TestResult {
    let talk = ou_testkit::or_skip!(Talk::new().await?);
    let declared = json!({
        "user": "U0BOT", "bot_id": "B0BOT", "channel": OPS, "text": "INC-7 was declared.",
    });
    let notification = talk.chat.slack.shows(declared);
    let here = (OPS, Some(notification.as_str()));
    talk.writes("U0ADA", here, "<@U0BOT> what caused it?")
        .await?;
    talk.answered(1).await?;
    talk.writes("U0ADA", here, "I'll restart it.").await?;
    talk.writes("U0ADA", here, "<@U0BOT> did that help?")
        .await?;
    assert_eq!(
        talk.answered(2).await?,
        ["what caused it?", "did that help?"]
    );
    assert_eq!(
        talk.told_before(),
        [
            oneuptime("INC-7 was declared."),
            person("what caused it?"),
            oneuptime("All is well."),
            person("I'll restart it."),
        ]
    );
    Ok(())
}

/// What somebody writes to OneUptime alone is for it, whatever it is written with.
#[tokio::test]
async fn every_direct_message_is_answered() -> TestResult {
    let talk = ou_testkit::or_skip!(Talk::new().await?);
    let first = "which monitors are down?";
    let thread = talk.writes("U0ADA", (DIRECT, None), first).await?;
    talk.answered(1).await?;
    let here = (DIRECT, Some(thread.as_str()));
    talk.writes("U0ADA", here, "and since when?").await?;
    talk.answered(2).await?;
    assert_eq!(
        talk.told_before(),
        [person(first), oneuptime("All is well.")]
    );
    let with_a_file = json!({
        "type": "message", "subtype": "file_share", "channel_type": "im", "channel": DIRECT,
        "user": "U0ADA", "text": "what does this graph say?", "ts": "1700000009.000001",
    });
    talk.chat.event(&with_a_file).await?;
    assert_eq!(
        talk.answered(3).await?,
        [first, "and since when?", "what does this graph say?"]
    );
    let asked = talk.ai.requests();
    assert!(asked.iter().all(|asked| asked.channel_id.is_none()));

    talk.writes("U0ADA", here, "help").await?;
    let help = until("the help", || async {
        let mut posted = talk.chat.slack.sent("chat.postMessage");
        let is_help = |posted: &Value| said(posted).contains("Here's what `/oneuptime` can do");
        Ok(posted.pop().filter(is_help))
    })
    .await?;
    assert_eq!(help["thread_ts"], thread.as_str());
    assert_eq!(talk.ai.requests().len(), 3);
    Ok(())
}

/// Whoever has not connected their account is asked to, alone and once in a conversation. Once
/// it is connected, they go on where they asked.
#[tokio::test]
async fn who_is_not_connected_is_asked_once_in_a_conversation() -> TestResult {
    let talk = ou_testkit::or_skip!(Talk::new().await?);
    let question = "<@U0BOT> which monitors are down?";
    let thread = talk.writes("U0CAT", (OPS, None), question).await?;
    let asked = talk.chat.sent("chat.postEphemeral", 1).await?;
    assert_eq!(asked[0]["channel"], OPS);
    assert_eq!(asked[0]["user"], "U0CAT");
    // Slack shows a message for one person alone in no thread that has no replies yet.
    assert_eq!(asked[0]["thread_ts"], Value::Null);
    let prompt = "🔗 Connect your Slack account to ask OneUptime AI. It takes one click. Then ask your question again.";
    assert_eq!(said(&asked[0]), prompt);
    assert_eq!(titles(&asked[0]), ["Connect Slack account"]);

    // Not under each message, and again in another conversation.
    let here = (OPS, Some(thread.as_str()));
    talk.writes("U0CAT", here, "hello?").await?;
    talk.writes("U0CAT", here, "<@U0BOT> hello?").await?;
    for text in ["which monitors are down?", "hello?"] {
        talk.writes("U0CAT", (DIRECT, None), text).await?;
    }
    let asked = talk.chat.sent("chat.postMessage", 1).await?;
    assert_eq!(asked[0]["channel"], DIRECT);
    assert_eq!(said(&asked[0]), prompt);
    let declared = json!({
        "user": "U0BOT", "bot_id": "B0BOT", "channel": OPS, "text": "INC-7 was declared.",
    });
    let notification = talk.chat.slack.shows(declared);
    let there = (OPS, Some(notification.as_str()));
    let question = "<@U0BOT> what caused it?";
    talk.writes("U0CAT", there, question).await?;
    let asked = talk.chat.sent("chat.postEphemeral", 2).await?;
    assert_eq!(asked[1]["thread_ts"], notification.as_str());
    assert_eq!(said(&asked[1]), prompt);

    talk.chat.connect(CAT, "U0CAT").await?;
    let question = "which monitors are down now?";
    talk.writes("U0CAT", here, question).await?;
    assert_eq!(talk.answered(1).await?, [question]);
    assert_eq!(talk.chat.slack.sent("chat.postEphemeral").len(), 2);
    // What asked her in her direct messages, that an answer is on its way, and the answer.
    assert_eq!(talk.chat.slack.sent("chat.postMessage").len(), 3);
    Ok(())
}
