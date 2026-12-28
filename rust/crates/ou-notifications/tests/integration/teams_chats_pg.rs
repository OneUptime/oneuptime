//! What a Microsoft Teams chat the app was added to is listed as where somebody picks the chats a
//! notification rule posts to: by its name in Teams, else by the people in it (#18180).

use crate::chat_actions_as_member::{
    bot_keys, bot_token, teams_state, world, BotKeys, BOT_APP_ID, TEAMS_TENANT,
};
use crate::router_support::{router, send, TestResult};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;

/// How many people Teams tells at once here.
const PAGE: usize = 4;

const SEVEN: [&str; 7] = [
    "Ann Lopez",
    "Ben Kim",
    "Carla Diaz",
    "Dan Roth",
    "Eve Novak",
    "Finn Olsen",
    "Gil Perez",
];

/// Who is in each chat, as Teams tells the bot. A chat that is not here is refused.
#[derive(Debug, Default)]
struct People {
    of_chats: Mutex<HashMap<String, Vec<Value>>>,
    asked: Mutex<Vec<String>>,
}

async fn a_page_of_people(
    State(people): State<Arc<People>>,
    Path(chat): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    people.asked.lock().push(chat.clone());
    let everybody = people.of_chats.lock().get(&chat).cloned();
    let Some(everybody) = everybody.filter(|_| headers.contains_key("authorization")) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let next_of = |token: &String| token.strip_prefix("from & ")?.parse().ok();
    let from: usize = query
        .get("continuationToken")
        .and_then(next_of)
        .unwrap_or(0);
    let page: Vec<&Value> = everybody.iter().skip(from).take(PAGE).collect();
    let mut answer = json!({ "members": page });
    if from + PAGE < everybody.len() {
        answer["continuationToken"] = json!(format!("from & {}", from + PAGE));
    }
    Json(answer).into_response()
}

struct Teams {
    app: Router,
    keys: BotKeys,
    pool: PgPool,
    people: Arc<People>,
    service_url: String,
}

impl Teams {
    /// Teams tells who is in `chat` from now on: the bot, and people with these names.
    fn tells(&self, chat: &str, names: &[&str]) {
        let bot = json!({ "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" });
        let people = names.iter().map(|name| {
            json!({ "id": format!("29:{name}"), "name": name, "aadObjectId": format!("aad {name}") })
        });
        let everybody = std::iter::once(bot).chain(people).collect();
        self.people
            .of_chats
            .lock()
            .insert(chat.to_owned(), everybody);
    }

    fn times_asked(&self, chat: &str) -> usize {
        self.people
            .asked
            .lock()
            .iter()
            .filter(|asked| *asked == chat)
            .count()
    }

    async fn deliver(&self, chat: &str, kind: &str, what: Value) -> TestResult {
        let mut activity = json!({
            "id": uuid::Uuid::new_v4().simple().to_string(),
            "channelId": "msteams",
            "serviceUrl": self.service_url,
            "from": { "id": "29:somebody", "aadObjectId": "aad-somebody" },
            "recipient": { "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" },
            "conversation": { "id": chat, "conversationType": kind, "tenantId": TEAMS_TENANT },
            "channelData": { "tenant": { "id": TEAMS_TENANT } }
        });
        for (key, value) in what.as_object().into_iter().flatten() {
            activity[key] = value.clone();
        }
        let token = bot_token(&self.keys.key_pair)?;
        let request = Request::post("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(activity.to_string()))?;
        assert_eq!(send(&self.app, request).await?.status, StatusCode::OK);
        Ok(())
    }

    /// Somebody adds the app to the chat. Teams does not say who.
    async fn is_added_to(&self, chat: &str, kind: &str) -> TestResult {
        let added = json!({ "type": "installationUpdate", "action": "add" });
        self.deliver(chat, kind, added).await
    }

    /// People write to each other in a group chat.
    async fn hears_from(&self, chat: &str) -> TestResult {
        let message = json!({ "type": "message", "text": "Lunch?" });
        self.deliver(chat, "groupChat", message).await
    }

    /// The chats as the project's connection keeps them.
    async fn kept(&self) -> Result<Map<String, Value>, sqlx::Error> {
        let chats: Option<Value> = sqlx::query_scalar(
            r#"SELECT "miscData" -> 'availableChats' FROM "WorkspaceProjectAuthToken"
               WHERE "workspaceType" = 'MicrosoftTeams' AND "workspaceProjectId" = $1"#,
        )
        .bind(TEAMS_TENANT)
        .fetch_one(&self.pool)
        .await?;
        let chats = chats.as_ref().and_then(Value::as_object);
        Ok(chats.cloned().unwrap_or_default())
    }

    async fn keeps(&self, chat: &Value) -> TestResult {
        let id = chat["id"].as_str().ok_or("a chat's id")?;
        sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken" SET "miscData" = $2
               WHERE "workspaceType" = 'MicrosoftTeams' AND "workspaceProjectId" = $1"#,
        )
        .bind(TEAMS_TENANT)
        .bind(json!({ "availableChats": { id: chat } }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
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
    let people = Arc::new(People::default());
    let microsoft = Router::new()
        .route(
            "/v3/conversations/{chat}/pagedmembers",
            get(a_page_of_people),
        )
        .with_state(Arc::clone(&people));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let service_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, microsoft).await });
    let world = world(pool.clone()).await?;
    let keys = bot_keys().await?;
    let teams = Teams {
        app: router(set_up(teams_state(&world, &keys))),
        keys,
        pool,
        people,
        service_url,
    };
    Ok(Some((db, teams)))
}

#[tokio::test]
async fn chats_without_a_name_are_listed_by_the_people_in_them() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(teams().await?);
    w.tells("19:seven@thread.v2", &SEVEN);
    w.tells("19:two@thread.v2", &["Ben Kim", "Dan Roth"]);
    w.tells("a:ann", &["Ann Lopez"]);
    w.is_added_to("19:seven@thread.v2", "groupChat").await?;
    w.is_added_to("19:two@thread.v2", "groupChat").await?;
    // Before the person wrote anything.
    w.is_added_to("a:ann", "personal").await?;
    // Teams does not tell who is in this one.
    w.is_added_to("19:nobody@thread.v2", "groupChat").await?;

    let chats = w.kept().await?;
    let mut names: Vec<(&str, &Value)> = chats
        .iter()
        .map(|(id, chat)| (id.as_str(), &chat["name"]))
        .collect();
    names.sort_by_key(|(id, _)| *id);
    assert_eq!(
        names,
        [
            ("19:nobody@thread.v2", &json!("Group chat")),
            (
                "19:seven@thread.v2",
                &json!("Ann Lopez, Ben Kim, Carla Diaz + 4 more")
            ),
            ("19:two@thread.v2", &json!("Ben Kim, Dan Roth")),
            ("a:ann", &json!("Ann Lopez")),
        ]
    );
    // By this a direct message finds the chat with somebody.
    assert_eq!(
        chats["a:ann"]["memberAadObjectIds"],
        json!(["aad Ann Lopez"])
    );
    let seven = &chats["19:seven@thread.v2"];
    assert_eq!(seven["memberNames"], json!(SEVEN[..3]));
    assert_eq!(seven["memberCount"], 7);
    assert_eq!(w.times_asked("19:seven@thread.v2"), 2, "two pages");
    Ok(())
}

/// Teams does not always say what a group chat is called when it tells of one: Microsoft Graph
/// does. The token it is asked with is kept on the project's connection for the next time.
#[tokio::test]
async fn a_group_chat_is_listed_by_its_name_in_teams() -> TestResult {
    let microsoft = FakeMicrosoft::start().await?;
    let server = teams_on_a_server(|state| NotificationRouterState {
        teams_client: Some(Arc::new(microsoft.client())),
        teams_app: FakeMicrosoft::app(),
        ..state
    });
    let (_db, w) = ou_testkit::or_skip!(server.await?);
    for (chat, name) in [
        ("19:payments@thread.v2", "Payments on call"),
        ("19:search@thread.v2", "Search on call"),
    ] {
        let named = json!({ "id": chat, "topic": name, "chatType": "group" });
        microsoft.answers(&format!("/v1.0/chats/{chat}"), named);
        w.tells(chat, &["Ben Kim", "Dan Roth"]);
        w.is_added_to(chat, "groupChat").await?;
        assert_eq!(w.kept().await?[chat]["name"], name);
    }
    let of_the_project = format!("/{TEAMS_TENANT}/oauth2/v2.0/token for ");
    let mut sign_ins = microsoft.sign_ins();
    sign_ins.retain(|asked| asked.starts_with(&of_the_project));
    assert_eq!(sign_ins.len(), 1, "{sign_ins:?}");
    Ok(())
}

/// Until now this server kept no chat's people.
#[tokio::test]
async fn a_chat_that_is_kept_without_its_people_is_looked_at_once_when_somebody_writes(
) -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(teams().await?);
    let chat = "19:two@thread.v2";
    let before = json!({
        "id": chat, "name": "Group chat", "chatType": "groupChat", "serviceUrl": w.service_url,
        "addedAt": "2027-01-05T10:00:00.000Z"
    });
    w.keeps(&before).await?;

    // While Teams does not tell, the next message asks again.
    w.hears_from(chat).await?;
    w.hears_from(chat).await?;
    assert_eq!(w.times_asked(chat), 2);
    assert_eq!(w.kept().await?[chat]["name"], "Group chat");

    w.tells(chat, &["Ben Kim", "Dan Roth"]);
    w.hears_from(chat).await?;
    let known = w.kept().await?;
    assert_eq!(known[chat]["name"], "Ben Kim, Dan Roth");
    assert_eq!(known[chat]["addedAt"], before["addedAt"]);
    w.hears_from(chat).await?;
    assert_eq!(w.times_asked(chat), 3);
    assert_eq!(w.kept().await?, known);
    Ok(())
}

#[tokio::test]
async fn to_hear_from_a_chat_again_keeps_what_is_known_of_its_people() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(teams().await?);
    let chat = "19:seven@thread.v2";
    let mut kept = json!({
        "id": chat, "name": "Ann Lopez, Ben Kim, Carla Diaz + 4 more", "chatType": "groupChat",
        "serviceUrl": "https://smba.example.com/teams", "addedAt": "2026-01-01T00:00:00.000Z",
        "memberAadObjectIds": SEVEN, "memberNames": SEVEN[..3], "memberCount": 7
    });
    w.keeps(&kept).await?;

    // Teams answers elsewhere now, and does not tell who is in the chat.
    w.hears_from(chat).await?;
    w.is_added_to(chat, "groupChat").await?;
    assert_eq!(w.times_asked(chat), 2);
    kept["serviceUrl"] = json!(w.service_url);
    assert_eq!(w.kept().await?[chat], kept);
    Ok(())
}
