//! Which messages of Microsoft Teams the bot answers. Teams delivers every message of the
//! channels and the group chats it is in: what people say to each other there is not for it,
//! goes to no model, and gets no answer (#17134).

use crate::chat_actions_as_member::{
    bot_keys, bot_token, teams_state, world, BotKeys, BOT_APP_ID, RESPONDER_TEAMS, TEAMS_TENANT,
};
use crate::router_support::{router, send, until, FakeProvider, TestResult};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use ou_notifications::chat_ai::{
    ChatAiAnswer, ChatAiAnswerer, ChatAiOutcome, ChatAiRequest, ChatAiRole, ChatAiTurn,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use ou_notifications::{set_installation_brand, InstallationBrand};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const CHANNEL: &str = "19:incidents@thread.tacv2;messageid=1700000000000";
const GROUP_CHAT: &str = "19:meeting@thread.v2";
const PERSONAL_CHAT: &str = "a:personal-chat";

/// What the AI is asked for a question: whether it would answer, and the question.
const ASKED: [&str; 2] = ["may I answer?", "what is down?"];

/// An AI that writes down whatever it is asked.
#[derive(Debug, Default)]
struct RecordingAi {
    asked: Mutex<Vec<String>>,
    /// What each question came with that was said before it.
    said_before: Mutex<Vec<Vec<ChatAiTurn>>>,
    /// While a test holds it, the AI thinks.
    may_answer: tokio::sync::Mutex<()>,
}

#[async_trait]
impl ChatAiAnswerer for RecordingAi {
    async fn check_before_answering(&self, _project_id: Uuid) -> Option<String> {
        self.asked.lock().push("may I answer?".to_owned());
        None
    }

    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome {
        self.said_before.lock().push(request.history);
        self.asked.lock().push(request.question);
        drop(self.may_answer.lock().await);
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
    async fn deliver(&self, message: &Value) -> TestResult {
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
        Ok(())
    }

    /// What the AI was asked in all, once the bot wrote `count` times: a question is answered
    /// behind the request that brought it.
    async fn once_written(&self, count: usize) -> Vec<String> {
        until(|| self.written() >= count).await;
        let asked = self.ai.asked.lock().clone();
        assert_eq!(self.written(), count, "{asked:?}");
        asked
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
    teams_on_a_server(|state| state).await
}

/// The same, on a server that is set up as `set_up` says.
async fn teams_on_a_server(
    set_up: impl FnOnce(NotificationRouterState) -> NotificationRouterState,
) -> Result<Option<(ou_testkit::TestPgDatabase, Teams)>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let connector = FakeProvider::start(StatusCode::OK, r#"{"id":"1:reply"}"#).await?;
    let ai = Arc::new(RecordingAi::default());
    let app = router(set_up(NotificationRouterState {
        chat_ai: Some(Arc::clone(&ai) as Arc<dyn ChatAiAnswerer>),
        ..teams_state(&world, &keys)
    }));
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
    let to_the_bot = |by: &str| {
        let text = "<at>OneUptime</at> what is down?";
        let message = teams.message(by, CHANNEL, "channel", text);
        mentioning(message, &format!("28:{BOT_APP_ID}"), "OneUptime")
    };
    let mut under_an_incident = teams.message(RESPONDER_TEAMS, CHANNEL, "channel", "on it");
    under_an_incident["replyToId"] = json!("1700000000000");
    let mut by_the_bot = to_the_bot(RESPONDER_TEAMS);
    by_the_bot["from"] = json!({ "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" });
    let to_somebody_else = "<at>Bob</at> can you look?";
    for message in [
        teams.message(RESPONDER_TEAMS, CHANNEL, "channel", "lunch?"),
        mentioning(
            teams.message(RESPONDER_TEAMS, CHANNEL, "channel", to_somebody_else),
            "29:bob",
            "Bob",
        ),
        teams.message(
            RESPONDER_TEAMS,
            GROUP_CHAT,
            "groupChat",
            "the salary list is attached",
        ),
        // Of a person without a connected account.
        teams.message("aad-stranger", CHANNEL, "channel", "good morning all"),
        under_an_incident,
        by_the_bot,
    ] {
        teams.deliver(&message).await?;
    }
    // What is asked of the bot after them is all the AI hears, and all that is answered.
    teams.deliver(&to_the_bot(RESPONDER_TEAMS)).await?;
    assert_eq!(teams.once_written(2).await, ASKED);
    Ok(())
}

#[tokio::test]
async fn a_mention_and_a_personal_chat_are_answered_once() -> TestResult {
    let (_db, teams) = ou_testkit::or_skip!(teams().await?);
    let bot = format!("28:{BOT_APP_ID}");
    let text = "<at>OneUptime</at> what is down?";
    let mut written = 0;
    for message in [
        mentioning(
            teams.message(RESPONDER_TEAMS, CHANNEL, "channel", text),
            &bot,
            "OneUptime",
        ),
        mentioning(
            teams.message(RESPONDER_TEAMS, GROUP_CHAT, "groupChat", text),
            &bot,
            "OneUptime",
        ),
        teams.message(RESPONDER_TEAMS, PERSONAL_CHAT, "personal", "what is down?"),
    ] {
        teams.deliver(&message).await?;
        // That it is looking, then the answer.
        written += 2;
        teams.once_written(written).await;

        // Teams delivers it again when the first delivery was slow.
        teams.deliver(&message).await?;
        // The same words written once more are another message.
        let mut again = message.clone();
        again["id"] = json!(Uuid::new_v4().simple().to_string());
        teams.deliver(&again).await?;
        written += 2;
        teams.once_written(written).await;
    }

    // Somebody whose account is not connected hears so where they asked the bot, and the AI
    // hears nothing of them.
    let stranger = teams.message("aad-stranger", PERSONAL_CHAT, "personal", "what is down?");
    teams.deliver(&stranger).await?;
    assert_eq!(teams.once_written(written + 1).await, ASKED.repeat(6));
    Ok(())
}

/// The guide has the operator look for this line when the bot finds no project.
#[tokio::test]
async fn a_message_from_an_organization_no_project_is_connected_to_is_told_in_the_log() -> TestResult
{
    let (_db, teams) = ou_testkit::or_skip!(teams().await?);
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let not_found = || {
        let mut lines = log.lines();
        lines.retain(|line| line.contains("Project auth not found"));
        lines
    };
    let ask = "show active incidents";
    let mut message = teams.message(RESPONDER_TEAMS, PERSONAL_CHAT, "personal", ask);
    teams.deliver(&message).await?;
    assert_eq!(not_found(), Vec::<String>::new());

    message["id"] = json!("asked-from-elsewhere");
    message["conversation"]["tenantId"] = json!("tenant-of-nobody");
    teams.deliver(&message).await?;
    assert_eq!(
        not_found(),
        ["WARN Project auth not found for tenant ID: tenant-of-nobody"]
    );
    Ok(())
}

/// On an installation with a name of its own, its help and what stands under an answer name it.
#[tokio::test]
async fn the_bot_goes_by_the_installation_s_name() -> TestResult {
    let (_db, teams) = ou_testkit::or_skip!(teams().await?);
    let mut written = 0;
    for (own, name) in [(None, "OneUptime"), (Some("Acme Ops"), "Acme Ops")] {
        set_installation_brand(Arc::new(move || InstallationBrand {
            product_name: own.map(str::to_owned),
            ..InstallationBrand::default()
        }));
        for (typed, wrote, says) in [
            ("help", 1, format!("a question for {name} AI too")),
            ("what is down?", 2, format!("Written by {name} AI, which")),
        ] {
            let message = teams.message(RESPONDER_TEAMS, PERSONAL_CHAT, "personal", typed);
            teams.deliver(&message).await?;
            written += wrote;
            teams.once_written(written).await;
            let answers = teams.connector.requests();
            let answer = answers.last().ok_or("no answer")?;
            let answer = String::from_utf8_lossy(&answer.body);
            assert!(answer.contains(&says), "{says}: {answer}");
        }
    }
    Ok(())
}

/// A model that takes its time holds no request: Teams delivers a message again that was not
/// taken within seconds.
#[tokio::test]
async fn a_question_is_taken_at_once_and_answered_when_the_model_is_done() -> TestResult {
    let (_db, teams) = ou_testkit::or_skip!(teams().await?);
    let thinking = teams.ai.may_answer.lock().await;
    let question = teams.message(RESPONDER_TEAMS, PERSONAL_CHAT, "personal", "what is down?");
    teams.deliver(&question).await?;
    teams.deliver(&question).await?;
    // Only that it is looking.
    teams.once_written(1).await;
    drop(thinking);
    assert_eq!(teams.once_written(2).await, ASKED);
    Ok(())
}

/// Microsoft Graph tells what was said in a thread, and knows its team by another id than the one
/// the messages in it carry.
#[tokio::test]
async fn a_question_in_a_thread_comes_with_what_was_said_in_it_before() -> TestResult {
    let microsoft = FakeMicrosoft::start().await?;
    let server = teams_on_a_server(|state| NotificationRouterState {
        teams_client: Some(Arc::new(microsoft.client())),
        teams_app: FakeMicrosoft::app(),
        teams_bot_token: None,
        ..state
    });
    let (_db, teams) = ou_testkit::or_skip!(server.await?);
    let team = "19:team@thread.tacv2";
    let of_the_team = json!({ "id": team, "name": "Payments", "aadGroupId": "graph-team" });
    microsoft.answers(&format!("/v3/teams/{team}"), of_the_team.clone());
    let person = json!({ "user": { "id": "aad-dana" } });
    let bot = json!({ "application": { "id": BOT_APP_ID } });
    let wrote = |minute: &str, by: &Value, text: &str| {
        json!({
            "id": minute, "from": by, "body": { "contentType": "html", "content": text },
            "createdDateTime": format!("2027-01-05T10:{minute}:00.000Z")
        })
    };
    let thread = "/v1.0/teams/graph-team/channels/19:incidents@thread.tacv2/messages/1700000000000";
    microsoft.answers(thread, wrote("01", &person, "<p>Checkout is slow</p>"));
    let replies = [
        wrote("03", &person, "<p>Since the deploy?</p>"),
        wrote("02", &bot, "<p>Its database has no connection left</p>"),
    ];
    let replies = json!({ "value": replies });
    microsoft.answers(&format!("{thread}/replies"), replies);

    let ask = |conversation: &str, kind: &str, team: &Value| {
        let text = "<at>OneUptime</at> what is down?";
        let mut question = teams.message(RESPONDER_TEAMS, conversation, kind, text);
        question["serviceUrl"] = json!(microsoft.address());
        question["channelData"]["team"] = team.clone();
        mentioning(question, &format!("28:{BOT_APP_ID}"), "OneUptime")
    };
    let elsewhere = "19:incidents@thread.tacv2;messageid=1700000000009";
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    for (count, question) in [
        ask(CHANNEL, "channel", &json!({ "id": team })),
        ask(CHANNEL, "channel", &of_the_team),
        // Of a thread Microsoft does not tell of.
        ask(elsewhere, "channel", &of_the_team),
        // What people say to each other there is not for the model.
        ask(GROUP_CHAT, "groupChat", &Value::Null),
    ]
    .iter()
    .enumerate()
    {
        teams.deliver(question).await?;
        until(|| teams.ai.said_before.lock().len() == count + 1).await;
    }
    let turn = |role: ChatAiRole, content: &str| ChatAiTurn {
        role,
        content: content.to_owned(),
    };
    let in_the_thread = vec![
        turn(ChatAiRole::User, "Checkout is slow"),
        turn(ChatAiRole::Assistant, "Its database has no connection left"),
        turn(ChatAiRole::User, "Since the deploy?"),
    ];
    assert_eq!(
        *teams.ai.said_before.lock(),
        [in_the_thread.clone(), in_the_thread, vec![], vec![]]
    );
    let mut told = log.lines();
    told.retain(|line| line.contains("what was said in a thread"));
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("WARN "), "{told:?}");
    let mut reads = microsoft.reads();
    reads.retain(|read| read.contains("/chats/") && read.ends_with("/messages"));
    assert_eq!(reads, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_personal_teams_message_ignores_links_with_a_creator_when_recording_conversation_id(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let connector = FakeProvider::start(StatusCode::OK, r#"{"id":"1:reply"}"#).await?;
    let ai = Arc::new(RecordingAi::default());
    let app = router(NotificationRouterState {
        chat_ai: Some(Arc::clone(&ai) as Arc<dyn ChatAiAnswerer>),
        ..teams_state(&world, &keys)
    });
    let teams = Teams {
        app,
        keys,
        connector,
        ai,
    };

    let typed_user = Uuid::new_v4();
    let typed_link = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'typed-teams@example.com', 'Typed', $2, NOW(), NOW(), 1)"#,
    )
    .bind(typed_user)
    .bind(format!("typed-{}", typed_user.simple()))
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" (
               "_id", "projectId", "userId", "workspaceType", "workspaceUserId",
               "authToken", "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'MicrosoftTeams', 'aad-typed-creator', 'tok', '{}'::jsonb, $3, NOW(), NOW(), 1)"#,
    )
    .bind(typed_link)
    .bind(world.project)
    .bind(typed_user)
    .execute(&world.pool)
    .await?;

    // Personal message from an account whose link names a creator must NOT update miscData.
    teams
        .deliver(&teams.message(
            "aad-typed-creator",
            "a:ignored-personal-chat",
            "personal",
            "hello",
        ))
        .await?;
    let typed_misc: Value =
        sqlx::query_scalar(r#"SELECT "miscData" FROM "WorkspaceUserAuthToken" WHERE "_id" = $1"#)
            .bind(typed_link)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(typed_misc, json!({}));

    // Personal message from a sign-in link (createdByUserId IS NULL) DOES record conversationId.
    teams
        .deliver(&teams.message(RESPONDER_TEAMS, PERSONAL_CHAT, "personal", "hello"))
        .await?;
    let responder_misc: Value = sqlx::query_scalar(
        r#"SELECT "miscData" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'
             AND "workspaceUserId" = $2 AND "createdByUserId" IS NULL"#,
    )
    .bind(world.project)
    .bind(RESPONDER_TEAMS)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        responder_misc["personalConversationId"],
        json!(PERSONAL_CHAT)
    );
    Ok(())
}
