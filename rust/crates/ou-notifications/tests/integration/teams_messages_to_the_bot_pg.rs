//! Which messages of Microsoft Teams the bot answers. Teams delivers every message of the
//! channels and the group chats it is in: what people say to each other there is not for it,
//! goes to no model, and gets no answer (#17134).

use crate::chat_actions_as_member::{
    bot_keys, bot_token, teams_state, world, BotKeys, BOT_APP_ID, RESPONDER_TEAMS, TEAMS_TENANT,
};
use crate::router_support::{router, send, FakeProvider, TestResult};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use ou_notifications::chat_ai::{ChatAiAnswer, ChatAiAnswerer, ChatAiOutcome, ChatAiRequest};
use ou_notifications::router::NotificationRouterState;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const CHANNEL: &str = "19:incidents@thread.tacv2;messageid=1700000000000";
const GROUP_CHAT: &str = "19:meeting@thread.v2";
const PERSONAL_CHAT: &str = "a:personal-chat";

/// An AI that writes down whatever it is asked, whether it would answer included.
#[derive(Debug, Default)]
struct RecordingAi {
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatAiAnswerer for RecordingAi {
    async fn check_before_answering(&self, _project_id: Uuid) -> Option<String> {
        self.asked.lock().push("may I answer?".to_owned());
        None
    }

    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome {
        self.asked.lock().push(request.question);
        ChatAiOutcome::Answered(ChatAiAnswer {
            content_in_markdown: "All is well.".to_owned(),
            citations: vec![],
            stop_note_in_markdown: None,
        })
    }
}

struct Teams {
    app: Router,
    keys: BotKeys,
    connector: FakeProvider,
    ai: Arc<RecordingAi>,
}

impl Teams {
    /// Delivers a message; what the AI was asked for it, and how often the bot wrote.
    async fn deliver(
        &self,
        message: &Value,
    ) -> Result<(Vec<String>, usize), Box<dyn std::error::Error>> {
        self.ai.asked.lock().clear();
        let written_before = self.written();
        let request = Request::builder()
            .method("POST")
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header(
                "authorization",
                format!("Bearer {}", bot_token(&self.keys.key_pair)?),
            )
            .body(Body::from(message.to_string()))?;
        let reply = send(&self.app, request).await?;
        assert_eq!(reply.status, StatusCode::OK);
        let asked = self.ai.asked.lock().clone();
        Ok((asked, self.written() - written_before))
    }

    fn written(&self) -> usize {
        self.connector
            .requests()
            .iter()
            .filter(|request| request.method != "GET")
            .count()
    }

    fn message(&self, by: &str, conversation: &str, kind: &str, text: &str) -> Value {
        json!({
            "type": "message",
            "id": Uuid::new_v4().simple().to_string(),
            "channelId": "msteams",
            "serviceUrl": self.connector.base_url,
            "from": { "id": format!("29:{by}"), "name": "Somebody", "aadObjectId": by },
            "recipient": { "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" },
            "conversation": { "id": conversation, "conversationType": kind, "tenantId": TEAMS_TENANT },
            "entities": [{ "type": "clientInfo", "locale": "en-US" }],
            "channelData": {
                "tenant": { "id": TEAMS_TENANT },
                "team": { "id": "19:team@thread.tacv2", "aadGroupId": "graph-team" },
                "channel": { "id": "19:incidents@thread.tacv2" }
            },
            "text": text
        })
    }
}

/// `message`, mentioning the account `id` under `name`.
fn mentioning(mut message: Value, id: &str, name: &str) -> Value {
    message["entities"] = json!([
        { "type": "clientInfo", "locale": "en-US" },
        { "type": "mention", "mentioned": { "id": id, "name": name }, "text": format!("<at>{name}</at>") }
    ]);
    message
}

async fn teams() -> Result<Option<(ou_testkit::TestPgDatabase, Teams)>, Box<dyn std::error::Error>>
{
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let connector = FakeProvider::start(StatusCode::OK, r#"{"id":"1:reply"}"#).await?;
    let ai = Arc::new(RecordingAi::default());
    let app = router(NotificationRouterState {
        chat_ai: Some(Arc::clone(&ai) as Arc<dyn ChatAiAnswerer>),
        ..teams_state(&world, &keys)
    });
    Ok(Some((
        db,
        Teams {
            app,
            keys,
            connector,
            ai,
        },
    )))
}

#[tokio::test]
async fn what_people_say_to_each_other_is_neither_answered_nor_sent_to_a_model() -> TestResult {
    let (_db, teams) = ou_testkit::or_skip!(teams().await?);
    let mut under_an_incident = teams.message(RESPONDER_TEAMS, CHANNEL, "channel", "on it");
    under_an_incident["replyToId"] = json!("1700000000000");
    let mut by_the_bot = mentioning(
        teams.message(RESPONDER_TEAMS, CHANNEL, "channel", "<at>OneUptime</at> hi"),
        &format!("28:{BOT_APP_ID}"),
        "OneUptime",
    );
    by_the_bot["from"] = json!({ "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" });
    for (what, message) in [
        (
            "no mention",
            teams.message(RESPONDER_TEAMS, CHANNEL, "channel", "lunch?"),
        ),
        (
            "somebody else mentioned",
            mentioning(
                teams.message(
                    RESPONDER_TEAMS,
                    CHANNEL,
                    "channel",
                    "<at>Bob</at> can you look?",
                ),
                "29:bob",
                "Bob",
            ),
        ),
        (
            "a group chat",
            teams.message(
                RESPONDER_TEAMS,
                GROUP_CHAT,
                "groupChat",
                "the salary list is attached",
            ),
        ),
        (
            "a person without a connected account",
            teams.message("aad-stranger", CHANNEL, "channel", "good morning all"),
        ),
        ("a reply under an incident's message", under_an_incident),
        ("the bot's own message", by_the_bot),
    ] {
        assert_eq!(teams.deliver(&message).await?, (vec![], 0), "{what}");
    }
    Ok(())
}

#[tokio::test]
async fn a_mention_and_a_personal_chat_are_answered_once() -> TestResult {
    let (_db, teams) = ou_testkit::or_skip!(teams().await?);
    let bot = format!("28:{BOT_APP_ID}");
    for message in [
        mentioning(
            teams.message(
                RESPONDER_TEAMS,
                CHANNEL,
                "channel",
                "<at>OneUptime</at> what is down?",
            ),
            &bot,
            "OneUptime",
        ),
        mentioning(
            teams.message(
                RESPONDER_TEAMS,
                GROUP_CHAT,
                "groupChat",
                "<at>OneUptime</at> what is down?",
            ),
            &bot,
            "OneUptime",
        ),
        teams.message(RESPONDER_TEAMS, PERSONAL_CHAT, "personal", "what is down?"),
    ] {
        let (asked, written) = teams.deliver(&message).await?;
        assert_eq!(asked, ["may I answer?", "what is down?"]);
        // That it is looking, then the answer.
        assert_eq!(written, 2);

        // Teams delivers it again when the first delivery was slow.
        assert_eq!(teams.deliver(&message).await?, (vec![], 0));

        // The same words written once more are another message.
        let mut again = message.clone();
        again["id"] = json!(Uuid::new_v4().simple().to_string());
        assert_eq!(teams.deliver(&again).await?.1, 2);
    }

    // Somebody whose account is not connected hears so where they asked the bot.
    let stranger = teams.message("aad-stranger", PERSONAL_CHAT, "personal", "what is down?");
    assert_eq!(teams.deliver(&stranger).await?, (vec![], 1));
    Ok(())
}
