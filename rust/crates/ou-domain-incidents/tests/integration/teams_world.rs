//! A project and its Microsoft 365 organization, for tests of what people write to the bot in
//! Microsoft Teams and press on its cards. Microsoft Teams is a local server that answers as it
//! does, and signs what it delivers; the incidents, alerts, schedules and pages are the server's
//! own.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::State as Shared;
use axum::http::{Method, Request, StatusCode, Uri};
use axum::{Json, Router};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::server_products::ServerProducts;
use ou_domain_incidents::on_call_page::{DomainOnCallPages, OnCallPager};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::chat_ai::ChatAiAnswerer;
use ou_notifications::on_call_pages::OnCallPagesRelay;
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::teams::signed_bot::{SignedBot, BOT_APP_ID};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_broken_state::BrokenNotice;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

use crate::on_call_world::{OnCallWorld, TestResult, ADA, BOB, CAT, PROJECT, TEAM};

const SERVER: &str = "https://oneuptime.example.com";
/// The Microsoft 365 organization the project is connected to.
pub(crate) const ORGANIZATION: &str = "11111111-2222-4333-8444-555555555555";
/// The team of the channels, by its id in Microsoft Graph and in the Bot Framework.
pub(crate) const PLATFORM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const PLATFORM_THREAD: &str = "19:platform@thread.tacv2";
pub(crate) const OPS: Place = Place::Channel("19:ops@thread.tacv2");
pub(crate) const WAR_ROOM: Place = Place::Channel("19:war-room@thread.tacv2");
pub(crate) const GROUP_CHAT: Place = Place::Chat("19:meeting@thread.v2", "groupChat");
pub(crate) const OWN_CHAT: Place = Place::Chat("a:ada-and-the-bot", "personal");

/// Where somebody writes to the bot.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Place {
    /// A channel, by its id.
    Channel(&'static str),
    /// A chat, by its id and what Teams calls its kind.
    Chat(&'static str, &'static str),
}

impl Place {
    /// The conversation a message of it is in: a channel's is the thread it was written in.
    fn conversation(self) -> Value {
        match self {
            Self::Channel(id) => json!({
                "id": format!("{id};messageid=1700000000000"),
                "conversationType": "channel", "tenantId": ORGANIZATION,
            }),
            Self::Chat(id, kind) => {
                json!({ "id": id, "conversationType": kind, "tenantId": ORGANIZATION })
            }
        }
    }

    fn channel_data(self) -> Value {
        let tenant = json!({ "id": ORGANIZATION });
        match self {
            Self::Channel(id) => json!({
                "tenant": tenant,
                "team": { "id": PLATFORM_THREAD, "aadGroupId": PLATFORM, "name": "Platform" },
                "channel": { "id": id },
            }),
            Self::Chat(..) => json!({ "tenant": tenant }),
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Channel(id) | Self::Chat(id, _) => id,
        }
    }
}

/// How Microsoft Teams knows a person: their id there, and the one in the organization.
pub(crate) fn accounts(person: Uuid) -> (String, String) {
    let (_, number) = person.as_u64_pair();
    (format!("29:{number:x}"), format!("aad-{number:x}"))
}

/// What Microsoft Teams was asked.
#[derive(Debug, Clone)]
struct Asked {
    method: Method,
    path: String,
    body: Value,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Microsoft(Arc<Mutex<Vec<Asked>>>);

impl Microsoft {
    /// The cards the bot posted in `place`, each as it is after its last change, but for those it
    /// took away.
    pub(crate) fn cards_in(&self, place: Place) -> Vec<Value> {
        let mut shown: Vec<(String, Value)> = Vec::new();
        for (index, asked) in self.0.lock().iter().enumerate() {
            let Some(rest) = asked.path.strip_prefix("/v3/conversations/") else {
                continue;
            };
            let Some((conversation, activity)) = rest.split_once("/activities") else {
                continue;
            };
            if conversation.split(';').next() != Some(place.id()) {
                continue;
            }
            let card = asked.body.pointer("/attachments/0/content");
            let of_this = activity.trim_start_matches('/');
            match (asked.method.as_str(), card) {
                ("POST", Some(card)) => shown.push((activity_id(index), card.clone())),
                ("PUT", Some(card)) => {
                    for (_, was) in shown.iter_mut().filter(|(id, _)| id == of_this) {
                        *was = card.clone();
                    }
                }
                ("DELETE", _) => shown.retain(|(id, _)| id != of_this),
                _ => {}
            }
        }
        shown.into_iter().map(|(_, card)| card).collect()
    }

    /// The answers of OneUptime AI in `place`, which are no cards, as they were sent.
    pub(crate) fn answers_in(&self, place: Place) -> Vec<Value> {
        let asked = self.0.lock();
        let answers = asked.iter().filter(|asked| {
            let conversation = asked.path.strip_prefix("/v3/conversations/");
            let is_here = conversation.is_some_and(|path| path.starts_with(place.id()));
            is_here && asked.body.pointer("/channelData/feedbackLoop").is_some()
        });
        answers.map(|asked| asked.body.clone()).collect()
    }

    /// What those cards say.
    pub(crate) fn said_in(&self, place: Place) -> Vec<String> {
        self.cards_in(place).iter().map(said).collect()
    }

    /// The id Teams gave a card, which the bot posted or drew again as it is given here.
    fn id_of(&self, card: &Value) -> Option<String> {
        let asked = self.0.lock();
        let mut newest = asked.iter().enumerate().rev();
        newest.find_map(|(index, asked)| {
            if asked.body.pointer("/attachments/0/content") != Some(card) {
                return None;
            }
            let drawn_again = asked.path.split_once("/activities/");
            Some(drawn_again.map_or_else(|| activity_id(index), |(_, id)| id.to_string()))
        })
    }
}

/// The id of the activity the request at `index` posted.
fn activity_id(index: usize) -> String {
    format!("activity-{index}")
}

/// Answers as the Bot Framework and Microsoft's sign-in do.
async fn answer(
    Shared(microsoft): Shared<Microsoft>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    let path = [("%3A", ":"), ("%3B", ";"), ("%3D", "="), ("%40", "@")]
        .into_iter()
        .fold(uri.path().to_string(), |path, (encoded, character)| {
            path.replace(encoded, character)
        });
    let mut asked = microsoft.0.lock();
    let id = activity_id(asked.len());
    let answer = if path.ends_with("/oauth2/v2.0/token") {
        json!({ "access_token": "the-token", "expires_in": 3599 })
    } else if let Some((_, member)) = path.split_once("/members/") {
        member_of_the_team(member)
    } else {
        json!({ "id": id })
    };
    let body = serde_json::from_slice(&body).unwrap_or_default();
    asked.push(Asked { method, path, body });
    Json(answer)
}

/// Who somebody is, as the team's roster says. Cat's account is connected to nobody: her email
/// address says who she is.
fn member_of_the_team(id: &str) -> Value {
    for (person, name, email) in [
        (BOB, "Bob Kahn", "bob@example.com"),
        (CAT, "Cat Stevens", "Cat@example.com"),
    ] {
        let (teams_id, aad_id) = accounts(person);
        if teams_id == id {
            return json!({
                "id": teams_id, "aadObjectId": aad_id, "name": name, "email": email,
            });
        }
    }
    json!({ "error": { "code": "MemberNotFoundInConversation" } })
}

/// A card's text as whoever reads it sees it: a link by its text, and nothing bold.
pub(crate) fn said(card: &Value) -> String {
    let blocks = card["body"].as_array().into_iter().flatten();
    let texts: Vec<&str> = blocks
        .filter(|block| block["type"] == "TextBlock")
        .filter_map(|block| block["text"].as_str())
        .collect();
    let text = texts.join("\n\n");
    let mut said = String::new();
    let mut rest = text.as_str();
    while let Some((before, link)) = rest.split_once("](") {
        let Some((_, after)) = link.split_once(')') else {
            break;
        };
        let (text, name) = before.rsplit_once('[').unwrap_or(("", before));
        said.push_str(text);
        said.push_str(name);
        rest = after;
    }
    (said + rest).replace(['*', '\\'], "")
}

/// What a card says without its first word, the mention of whoever is answered.
pub(crate) fn told(card: &Value) -> String {
    let said = said(card);
    said.strip_prefix("<at>Somebody</at> ")
        .unwrap_or(&said)
        .to_string()
}

/// A field of a card.
pub(crate) fn field<'a>(card: &'a Value, id: &str) -> Option<&'a Value> {
    let fields = card["body"].as_array()?;
    fields.iter().find(|field| field["id"] == id)
}

/// The buttons in `part` of a card, those of its body before those below it.
fn actions_of(part: &Value) -> Vec<&Value> {
    let within = ["body", "columns", "items"].into_iter();
    let within = within.filter_map(|name| part[name].as_array()).flatten();
    let own = part["actions"].as_array().into_iter().flatten();
    within.flat_map(actions_of).chain(own).collect()
}

/// What a card's buttons say.
pub(crate) fn buttons(card: &Value) -> Vec<&str> {
    let actions = actions_of(card).into_iter();
    actions
        .filter_map(|action| action["title"].as_str())
        .collect()
}

/// The project and its Microsoft 365 organization. Ada's and Bob's accounts are connected, and
/// everybody in their team owns the project.
pub(crate) struct Teams {
    pub(crate) on_call: OnCallWorld,
    pub(crate) microsoft: Microsoft,
    /// What the installation's servers share.
    pub(crate) cache: Arc<LocalCacheBackend>,
    bot: SignedBot,
    address: String,
    app: Router,
}

impl Teams {
    /// `None` when there is no database to test on.
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        Self::on_a_server_with("everything", None).await
    }

    /// The same on a server that has only these products switched on, and answers questions with
    /// `chat_ai`.
    pub(crate) async fn on_a_server_with(
        products: &str,
        chat_ai: Option<Arc<dyn ChatAiAnswerer>>,
    ) -> TestResult<Option<Self>> {
        let Some(on_call) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let microsoft = Microsoft::default();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        let server = Router::new().fallback(answer).with_state(microsoft.clone());
        tokio::spawn(async move { axum::serve(listener, server).await });
        let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        client.sign_in_origin_override = Some(address.clone());
        client.graph_origin_override = Some(address.clone());
        let teams_app = TeamsAppCredentials {
            client_id: Some(BOT_APP_ID.to_string()),
            client_secret: Some("the-secret".to_string()),
            tenant_id: Some(ORGANIZATION.to_string()),
        };

        let (pool, service) = (on_call.pool.clone(), Arc::clone(&on_call.service));
        let messaging = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), SERVER)
            .with_teams_client(client.clone())
            .with_teams_app(teams_app.clone())
            .with_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                ..SsrfPolicy::default()
            })
            .with_topic_settle_time(Duration::ZERO);
        on_call.chats.fill(Arc::new(messaging));
        let pager = OnCallPager::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(on_call.engine()),
        );
        let on_call_pages = OnCallPagesRelay::default();
        on_call_pages.fill(Arc::new(DomainOnCallPages::new(
            pager,
            on_call.run_messages.clone(),
        )));
        let bot = SignedBot::start().await?;
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let shared: Arc<dyn CacheBackend> = cache.clone();
        let products = ServerProducts::new(Arc::clone(&service), products, false);
        let state = NotificationRouterState {
            cache: Some(shared),
            chat_ai,
            server_products: Some(products),
            bot_verifier: Some(Arc::new(bot.verifier())),
            teams_client: Some(Arc::new(client)),
            teams_app,
            broken_notice: BrokenNotice {
                dashboard_url: Some(format!("{SERVER}/dashboard")),
                ..BrokenNotice::default()
            },
            on_call_pages,
            public_note_approvals: Some(Arc::new(on_call.public_note_asks())),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool, service, None);
        let teams = Self {
            on_call,
            microsoft,
            cache,
            bot,
            address,
            app: notification_router(Arc::new(state)),
        };
        teams.connect_project(PROJECT).await?;
        teams.connect(ADA).await?;
        teams.connect(BOB).await?;
        let owns = json!({
            "projectId": PROJECT, "teamId": TEAM, "permission": "ProjectOwner",
            "isBlockPermission": false,
        });
        teams.on_call.create_row("TeamPermission", owns).await?;
        Ok(Some(teams))
    }

    /// Connects the organization to a project.
    pub(crate) async fn connect_project(&self, project: Uuid) -> TestResult {
        let connection = json!({
            "projectId": project, "workspaceType": "MicrosoftTeams",
            "workspaceProjectId": ORGANIZATION, "authToken": "graph",
            "miscData": {
                "tenantId": ORGANIZATION, "botId": BOT_APP_ID, "serviceUrl": self.address,
                "installedTeams": { PLATFORM: {
                    "graphTeamId": PLATFORM, "teamsThreadId": PLATFORM_THREAD,
                    "name": "Platform", "serviceUrl": self.address,
                } },
            },
        });
        self.on_call
            .create_row("WorkspaceProjectAuthToken", connection)
            .await?;
        Ok(())
    }

    pub(crate) async fn connect(&self, person: Uuid) -> TestResult {
        self.connect_in(PROJECT, person).await
    }

    /// Connects somebody's Microsoft Teams account in a project.
    pub(crate) async fn connect_in(&self, project: Uuid, person: Uuid) -> TestResult {
        let (_, account) = accounts(person);
        let connection = json!({
            "projectId": project, "userId": person, "workspaceType": "MicrosoftTeams",
            "workspaceUserId": account, "authToken": "graph", "miscData": {},
        });
        self.on_call
            .create_row("WorkspaceUserAuthToken", connection)
            .await?;
        Ok(())
    }

    /// An activity as Teams sends one that `person` made in `place`.
    pub(crate) fn activity(&self, person: Uuid, place: Place) -> Value {
        let (id, account) = accounts(person);
        json!({
            "type": "message",
            "id": Uuid::new_v4().simple().to_string(),
            "channelId": "msteams",
            "serviceUrl": self.address,
            "from": { "id": id, "aadObjectId": account, "name": "Somebody" },
            "recipient": { "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" },
            "conversation": place.conversation(),
            "channelData": place.channel_data(),
        })
    }

    /// `text` written to the bot, which mentions it and then the people of `mentions`, by name.
    pub(crate) fn message(
        &self,
        person: Uuid,
        place: Place,
        text: &str,
        mentions: &[(Uuid, &str)],
    ) -> Value {
        let mut activity = self.activity(person, place);
        let mut entities = vec![json!({
            "type": "mention", "text": "<at>OneUptime</at>",
            "mentioned": { "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" },
        })];
        for (mentioned, name) in mentions {
            entities.push(json!({
                "type": "mention", "text": format!("<at>{name}</at>"),
                "mentioned": { "id": accounts(*mentioned).0, "name": name },
            }));
        }
        activity["text"] = json!(format!("<at>OneUptime</at> {text}"));
        activity["entities"] = json!(entities);
        activity
    }

    /// Delivers an activity as Teams does. What the server answered it with.
    pub(crate) async fn deliver(&self, activity: &Value) -> TestResult<Value> {
        let request: Request<Body> = self.bot.delivery(activity)?;
        let response = self.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let answer = to_bytes(response.into_body(), usize::MAX).await?;
        Ok(serde_json::from_slice(&answer)?)
    }

    /// `text` written to the bot in `place`. The card it is answered with.
    pub(crate) async fn ask(&self, person: Uuid, place: Place, text: &str) -> TestResult<Value> {
        let shown = self.microsoft.cards_in(place).len();
        self.deliver(&self.message(person, place, text, &[]))
            .await?;
        let mut cards = self.microsoft.cards_in(place);
        assert_eq!(cards.len(), shown + 1, "{text}: {cards:?}");
        Ok(cards.pop().ok_or("no answer")?)
    }

    /// The card with the form to page someone that `place` shows.
    pub(crate) fn form(&self, place: Place) -> TestResult<Value> {
        self.form_with(place, "pageTargets")
    }

    /// The newest card in `place` that asks for `field`.
    pub(crate) fn form_with(&self, place: Place, asks_for: &str) -> TestResult<Value> {
        let cards = self.microsoft.cards_in(place);
        let form = cards
            .into_iter()
            .rfind(|card| field(card, asks_for).is_some());
        Ok(form.ok_or("no form")?)
    }

    /// `person` presses the button of a card that says `title`, with `fields` in its fields.
    pub(crate) async fn press(
        &self,
        person: Uuid,
        place: Place,
        card: &Value,
        (title, fields): (&str, Value),
    ) -> TestResult {
        let button = actions_of(card)
            .into_iter()
            .find(|action| action["title"] == title)
            .ok_or_else(|| format!("no {title} on {card}"))?;
        let mut value = button["data"].clone();
        for (field, content) in fields.as_object().into_iter().flatten() {
            value[field] = content.clone();
        }
        let mut activity = self.activity(person, place);
        activity["value"] = value;
        activity["replyToId"] = json!(self.microsoft.id_of(card).ok_or("no such card")?);
        self.deliver(&activity).await?;
        Ok(())
    }

    /// Sends the card back as Teams does once `person` picked what these titles say, wrote
    /// `message` and pressed Page.
    pub(crate) async fn submit(
        &self,
        person: Uuid,
        place: Place,
        form: &Value,
        (picked, message): (&[&str], &str),
    ) -> TestResult {
        let mut fields = json!({
            "pageTargets": picks(form, "pageTargets", picked),
            "pageMessage": message,
        });
        if field(form, "pageAs").is_some() {
            fields["pageAs"] = picks(form, "pageAs", picked);
        }
        self.press(person, place, form, ("Page", fields)).await
    }
}

/// What Teams sends of a list in which these titles are picked.
pub(crate) fn picks(card: &Value, id: &str, titles: &[&str]) -> Value {
    let choices = field(card, id).and_then(|field| field["choices"].as_array());
    let choices = choices.into_iter().flatten();
    let picked: Vec<&str> = choices
        .filter(|choice| titles.iter().any(|title| choice["title"] == *title))
        .filter_map(|choice| choice["value"].as_str())
        .collect();
    json!(picked.join(","))
}

/// The titles of what a list offers.
pub(crate) fn offers<'a>(card: &'a Value, id: &str) -> Vec<&'a str> {
    let choices = field(card, id).and_then(|field| field["choices"].as_array());
    let titles = choices.into_iter().flatten();
    titles
        .filter_map(|choice| choice["title"].as_str())
        .collect()
}
