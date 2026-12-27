//! A Microsoft of a test's own. Its Entra ID signs the server's bot in where Microsoft's does: at
//! the tenant the app is registered in, which is not the one the project is connected to. Its Bot
//! Framework takes no other token.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::{Json, Router};
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use url::form_urlencoded;

use super::signed_bot::BOT_APP_ID;
use super::{MicrosoftTeamsClient, MicrosoftTeamsCloud, MICROSOFT_TEAMS_CLOUD_TABLE};
use crate::workspace_user_groups::TeamsAppCredentials;

/// What the server's app is set to: its client ID, its secret, and the tenant it is registered in.
const APP: [(&str, &str); 3] = [
    ("MICROSOFT_TEAMS_APP_CLIENT_ID", BOT_APP_ID),
    ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "secret-of-the-app"),
    ("MICROSOFT_TEAMS_APP_TENANT_ID", "tenant-of-the-app"),
];

/// Where the bot asks for its token, and for what.
pub const BOT_SIGN_IN: &str =
    "/tenant-of-the-app/oauth2/v2.0/token for https://api.botframework.com/.default";

/// The token it is given there.
pub const BOT_TOKEN: &str = "token-of-the-bot";

/// What the token begins with that an organization is read with, before its tenant.
pub const GRAPH_TOKEN: &str = "graph.token.of-";

/// Microsoft, as the server reaches it.
#[derive(Debug, Clone)]
pub struct FakeMicrosoft {
    address: String,
    asked: Arc<Mutex<Asked>>,
}

#[derive(Debug, Default)]
struct Asked {
    /// Where a token was asked for, and for what.
    sign_ins: Vec<String>,
    /// Where something was read.
    reads: Vec<String>,
    /// What the bot sent, and where.
    sent: Vec<(String, Value)>,
    /// What is answered to who reads there.
    answers: HashMap<String, Value>,
}

impl FakeMicrosoft {
    /// Runs on this machine, as long as the test does.
    pub async fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let microsoft = Self {
            address: format!("http://{}", listener.local_addr()?),
            asked: Arc::default(),
        };
        let server = Router::new().fallback(answer).with_state(microsoft.clone());
        tokio::spawn(async move { axum::serve(listener, server).await });
        Ok(microsoft)
    }

    /// Where it is, which is also the `serviceUrl` of what the project is connected to.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The settings of a server with the app.
    pub fn settings() -> [(&'static str, &'static str); 3] {
        APP
    }

    /// The server's app.
    pub fn app() -> TeamsAppCredentials {
        TeamsAppCredentials::from_settings(|name| {
            let setting = APP.into_iter().find(|(set, _)| *set == name);
            setting.map(|(_, value)| value.to_owned())
        })
    }

    /// A client that asks here instead of Microsoft, without waiting between its tries.
    pub fn client(&self) -> MicrosoftTeamsClient {
        let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        client.sign_in_origin_override = Some(self.address.clone());
        client.graph_origin_override = Some(self.address.clone());
        client.retry_base_delay = Duration::from_millis(1);
        client.retry_max_delay = Duration::from_millis(1);
        client
    }

    /// Whoever reads at `path` is answered with `answer`.
    pub fn answers(&self, path: &str, answer: Value) {
        self.asked.lock().answers.insert(path.to_owned(), answer);
    }

    /// Where a token was asked for, and for what, one after the other.
    pub fn sign_ins(&self) -> Vec<String> {
        self.asked.lock().sign_ins.clone()
    }

    /// Where something was read, one path after the other.
    pub fn reads(&self) -> Vec<String> {
        self.asked.lock().reads.clone()
    }

    /// What the bot sent to open a chat with somebody. The chat is called
    /// `a:chat-with-` and their id.
    pub fn chats_opened(&self) -> Vec<Value> {
        self.sent_to("/v3/conversations")
    }

    /// What the bot posted in a conversation, one after the other.
    pub fn posted_in(&self, conversation: &str) -> Vec<Value> {
        self.sent_to(&format!("/v3/conversations/{conversation}/activities"))
    }

    fn sent_to(&self, path: &str) -> Vec<Value> {
        let asked = self.asked.lock();
        let sent = asked.sent.iter().filter(|(to, _)| to == path);
        sent.map(|(_, body)| body.clone()).collect()
    }

    /// The token Entra ID gives who signs in at `tenant` with this `form`.
    fn sign_in(&self, tenant: &str, form: &[u8]) -> (StatusCode, Value) {
        let form: HashMap<String, String> = form_urlencoded::parse(form).into_owned().collect();
        let given = |name: &str| form.get(name).map_or("", String::as_str);
        let [(_, app), (_, secret), (_, tenant_of_the_app)] = APP;
        let scope = given("scope");
        let asked = format!("/{tenant}/oauth2/v2.0/token for {scope}");
        self.asked.lock().sign_ins.push(asked);
        let is_for_the_bot = MICROSOFT_TEAMS_CLOUD_TABLE
            .iter()
            .any(|cloud| cloud.bot_oauth_scope == scope);
        if (given("client_id"), given("client_secret")) != (app, secret) {
            let why = "AADSTS7000215: Invalid client secret provided.";
            let refused = json!({ "error": "invalid_client", "error_description": why });
            return (StatusCode::UNAUTHORIZED, refused);
        }
        if is_for_the_bot && tenant != tenant_of_the_app {
            let why = format!(
                "AADSTS700016: Application with identifier '{app}' was not found in the \
                 directory '{tenant}'."
            );
            let refused = json!({ "error": "unauthorized_client", "error_description": why });
            return (StatusCode::BAD_REQUEST, refused);
        }
        let token = if is_for_the_bot {
            BOT_TOKEN.to_owned()
        } else {
            format!("{GRAPH_TOKEN}{tenant}")
        };
        let given = json!({ "access_token": token, "expires_in": 3_599 });
        (StatusCode::OK, given)
    }
}

async fn answer(
    State(microsoft): State<FakeMicrosoft>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let path = percent_decode_str(uri.path()).decode_utf8_lossy();
    let signs_in_at = path
        .strip_prefix('/')
        .and_then(|path| path.strip_suffix("/oauth2/v2.0/token"));
    if let Some(tenant) = signs_in_at {
        let (status, answer) = microsoft.sign_in(tenant, &body);
        return (status, Json(answer));
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let is_let_in = match token {
        Some(BOT_TOKEN) => path.starts_with("/v3/"),
        Some(token) => path.starts_with("/v1.0/") && token.starts_with(GRAPH_TOKEN),
        None => false,
    };
    if !is_let_in {
        let refused = json!({ "message": "Authorization has been denied for this request." });
        return (StatusCode::UNAUTHORIZED, Json(refused));
    }
    let mut asked = microsoft.asked.lock();
    if method == Method::GET {
        asked.reads.push(path.to_string());
        return match asked.answers.get(path.as_ref()) {
            Some(answer) => (StatusCode::OK, Json(answer.clone())),
            None => (StatusCode::NOT_FOUND, Json(json!({}))),
        };
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let id = match body.pointer("/members/0/id").and_then(Value::as_str) {
        Some(member) => format!("a:chat-with-{member}"),
        None => format!("activity-{}", asked.sent.len() + 1),
    };
    asked.sent.push((path.into_owned(), body));
    (StatusCode::OK, Json(json!({ "id": id })))
}
