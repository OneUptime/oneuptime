//! The project's Slack, Microsoft Teams, Mattermost and Matrix: one local server that answers as
//! the four of them do, the server's own chat engine that posts there, and what was posted.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::{Json, Router};
use ou_ai::remediation::install_record_feeds;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::{Failure, TestResult, World};

pub(super) const PRODUCTS: [&str; 4] = ["Slack", "MicrosoftTeams", "Mattermost", "Matrix"];

const TENANT: &str = "11111111-2222-4333-8444-555555555555";
const TEAMS_TEAM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const MATTERMOST_TEAM: &str = "mmteamaaaaaaaaaaaaaaaaaaaa";

/// A message as a product received it.
#[derive(Debug, Clone)]
pub(super) struct Posted {
    pub(super) product: &'static str,
    pub(super) channel: String,
    /// Its body, as JSON.
    pub(super) body: String,
}

/// Where messages went: product and channel, sorted.
pub(super) fn places(posted: &[Posted]) -> Vec<(&'static str, &str)> {
    let mut places: Vec<_> = posted
        .iter()
        .map(|message| (message.product, message.channel.as_str()))
        .collect();
    places.sort_unstable();
    places
}

/// The channel `name`, in every product.
pub(super) fn in_every_product(name: &str) -> Vec<(&'static str, &str)> {
    let mut places: Vec<_> = PRODUCTS.iter().map(|product| (*product, name)).collect();
    places.sort_unstable();
    places
}

type Received = Arc<Mutex<Vec<Posted>>>;

/// The id by which `product` knows its channel `name`.
fn channel_id(product: &str, name: &str) -> String {
    match product {
        "Mattermost" => format!("{name:0<26}"),
        "Matrix" => format!("!{name}:matrix.test"),
        _ => name.to_string(),
    }
}

/// The name of the channel with such an id, in any of the products.
fn channel_name(id: &str) -> String {
    let id = id.trim_start_matches('!').trim_end_matches(":matrix.test");
    id.trim_end_matches('0').to_string()
}

/// Answers a request as its product does, and keeps the messages.
async fn answer(
    State(received): State<Received>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    let path = uri
        .path()
        .replace("%21", "!")
        .replace("%3A", ":")
        .replace("%40", "@");
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let text = |field: &str| sent[field].as_str().unwrap_or_default().to_string();
    let part = |after: &str| {
        path.split_once(after)
            .and_then(|(_, rest)| rest.split('/').next())
            .unwrap_or_default()
            .to_string()
    };
    let posted = if path == "/api/chat.postMessage" {
        Some(("Slack", text("channel")))
    } else if path.starts_with("/v3/conversations/") {
        Some(("MicrosoftTeams", part("/v3/conversations/")))
    } else if path == "/api/v4/posts" {
        Some(("Mattermost", text("channel_id")))
    } else if path.contains("/send/m.room.message/") {
        Some(("Matrix", part("/rooms/")))
    } else {
        None
    };
    let number = received.lock().len() + 1;
    if let Some((product, channel)) = posted.filter(|_| method != Method::GET) {
        received.lock().push(Posted {
            product,
            channel: channel_name(&channel),
            body: sent.to_string(),
        });
    }
    let id = match part("/api/v4/channels/") {
        channel if channel.is_empty() => format!("message{number:a>19}"),
        channel => channel,
    };
    Json(json!({
        "ok": true, "ts": format!("{number}.1"), "channel": sent["channel"],
        "id": id, "event_id": format!("$event{number}"),
        "access_token": "fresh", "expires_in": 3599,
    }))
}

/// The project's connections to the four, with the server's chat engine posting through them.
pub(super) struct ChatProducts {
    received: Received,
    engine: Arc<LiveWorkspaceMessaging>,
    service: Arc<PgService>,
    pool: PgPool,
    project: Uuid,
}

impl ChatProducts {
    /// Connects the project to all four, and has OneUptime AI's entries posted there as the
    /// server has them (`install_record_feeds`), once for the test's process.
    pub(super) async fn connect(world: &World) -> Result<Self, Failure> {
        let received = Received::default();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&received));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(world.pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: ["investigations", "in", "chat"].join("-"),
                ..PgServiceConfig::default()
            },
        ));
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(base.clone());
        teams.graph_origin_override = Some(base.clone());
        let engine = Arc::new(
            LiveWorkspaceMessaging::new(
                world.pool.clone(),
                Arc::clone(&service),
                "https://ou.test",
            )
            .with_slack_client(SlackClient::new(format!("{base}/api"), false))
            .with_teams_client(teams)
            .with_teams_app(TeamsAppCredentials::from_settings(|name| {
                Some(
                    match name {
                        "MICROSOFT_TEAMS_APP_CLIENT_ID" => "app-id",
                        "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => "app-secret",
                        _ => TENANT,
                    }
                    .to_string(),
                )
            }))
            .with_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                ..SsrfPolicy::default()
            }),
        );
        let feeds = RecordFeeds::new(DashboardUrl::new(true, "ou.test"), Arc::clone(&engine) as _);
        if !install_record_feeds(feeds) {
            return Err("another test of this process posts to its own chat products".into());
        }
        let products = Self {
            received,
            engine,
            service,
            pool: world.pool.clone(),
            project: world.project,
        };
        for product in PRODUCTS {
            products.connect_to(product, &base).await?;
        }
        Ok(products)
    }

    async fn connect_to(&self, product: &str, base: &str) -> TestResult {
        let (token, workspace, misc_data) = match product {
            "Slack" => (
                "xoxb".to_string(),
                "T_SHOP",
                json!({ "botUserId": "U_BOT" }),
            ),
            "MicrosoftTeams" => (
                "graph".to_string(),
                TENANT,
                json!({
                    "botId": "app-id", "teamId": TEAMS_TEAM,
                    "installedTeams": { TEAMS_TEAM: {
                        "graphTeamId": TEAMS_TEAM, "teamsThreadId": "19:team@thread.tacv2",
                        "name": "Ops", "serviceUrl": base,
                    } },
                }),
            ),
            "Mattermost" => (
                json!({ "serverUrl": base, "accessToken": "mm", "teamId": MATTERMOST_TEAM })
                    .to_string(),
                "mm",
                json!({}),
            ),
            _ => (
                json!({ "homeserverUrl": base, "accessToken": "mx" }).to_string(),
                "mx",
                json!({}),
            ),
        };
        let row = json!({
            "projectId": self.project, "workspaceType": product, "authToken": token,
            "workspaceProjectId": workspace, "miscData": misc_data,
        });
        let table = find_table("WorkspaceProjectAuthToken").ok_or("no such table")?;
        self.service
            .create(
                table,
                row.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        Ok(())
    }

    /// Gives `records`, incidents or alerts, a channel `name` in each of `products`, whose rule
    /// posts only updates of `kind` there.
    pub(super) async fn give_channels(
        &self,
        records: &[&WorkspaceRecord],
        products: &[&'static str],
        name: &str,
        kind: &str,
    ) -> TestResult {
        let table = match records.first().map(|record| record.event_type) {
            Some(WorkspaceEventType::Alert) => "Alert",
            _ => "Incident",
        };
        let ids: Vec<&str> = records.iter().map(|record| record.id.as_str()).collect();
        for product in products {
            let rule = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "WorkspaceNotificationRule" ("_id", version, "projectId", name,
                       "eventType", "workspaceType", "notificationRule")
                   VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
            )
            .bind(rule)
            .bind(self.project)
            .bind(format!("{name} in {product}"))
            .bind(table)
            .bind(product)
            .bind(json!({ "shouldCreateNewChannel": true, "updatesToPost": [kind] }))
            .execute(&self.pool)
            .await?;
            let channel = json!([{
                "workspaceType": product, "id": channel_id(product, name), "name": name,
                "teamId": TEAMS_TEAM,
                "notificationRuleId": rule, "notificationRuleIds": [rule],
            }]);
            sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "postUpdatesToWorkspaceChannels" =
                       COALESCE("postUpdatesToWorkspaceChannels", '[]'::jsonb) || $2
                    WHERE "_id"::text = ANY($1)"#
            )))
            .bind(&ids)
            .bind(channel)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// What was posted since the last look, in order, once every background post queued on the
    /// workspace engine has finished.
    pub(super) async fn take(&self) -> Vec<Posted> {
        self.engine.finish_queued_posts().await;
        std::mem::take(&mut *self.received.lock())
    }
}
