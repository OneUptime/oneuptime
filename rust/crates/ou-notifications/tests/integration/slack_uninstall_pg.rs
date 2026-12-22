//! Slack telling OneUptime its app was uninstalled from a workspace, or its bot's token revoked
//! (`app_uninstalled`, `tokens_revoked`), over `POST /api/slack/events`: every project connected
//! through that installation is marked Not working at once and its owners and admins are emailed
//! once; the connections and the people's connected Slack accounts are kept, for connecting
//! again; and a post that goes out later clears the mark (Node's `SlackAPI` and
//! `WorkspaceBrokenState.markConnectionsBroken`, #12939). A person's own token revoked changes
//! nothing. On a fresh copy of the schema (`OU_TEST_PG_URL`; skipped without it), with requests
//! signed as Slack signs them and a local fake of Slack's Web API for the later post.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::router_support::{router, send, BoxError, TestResult};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode, Uri};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, EmailServer, SendGridConfig,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_broken_state::BrokenNotice;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

const SLACK_SECRET: &str = "slack-uninstall-signing-secret";
const DASHBOARD: &str = "https://ou.test/dashboard";
/// The workspace OneUptime is installed in.
const WORKSPACE: &str = "T0ACME";
/// Another workspace, with an installation of its own.
const OTHER_WORKSPACE: &str = "T0GLOBEX";
/// A Slack Enterprise organization `WORKSPACE` is part of, with OneUptime installed for all of it.
const ORGANIZATION: &str = "E0ACMECORP";

const BLOCKS: [PostBlock; 0] = [];

// ------------------------------------------------------------- Slack's Web API

/// What Slack answers the bot's post in `#ops`.
async fn slack_api(uri: Uri) -> Json<Value> {
    Json(match uri.path() {
        "/api/conversations.list" => {
            json!({ "ok": true, "channels": [{ "id": "C0OPS", "name": "ops" }] })
        }
        "/api/conversations.members" => json!({ "ok": true, "members": ["U0BOT"] }),
        "/api/chat.postMessage" => {
            json!({ "ok": true, "channel": "C0OPS", "ts": "1700000000.000100" })
        }
        _ => json!({ "ok": true }),
    })
}

// ------------------------------------------------------------------ the mailbox

#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

// ------------------------------------------------------------------- the world

struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    mailbox: Arc<Mailbox>,
    notice: BrokenNotice,
    slack_api: String,
    app: Router,
}

/// A connection's state: `brokenSince` is set, and `brokenReason`.
#[derive(Debug, PartialEq, Eq)]
struct Mark {
    is_broken: bool,
    reason: Option<String>,
}

const WORKING: Mark = Mark {
    is_broken: false,
    reason: None,
};

fn broken(reason: &str) -> Mark {
    Mark {
        is_broken: true,
        reason: Some(reason.to_string()),
    }
}

/// What Slack posts: the event in its `event_callback` envelope, with the installation it is for
/// in `authorizations` - an organization's own (`is_enterprise_install`, no team), or a
/// workspace's.
fn slack_event(event: Value, organization: Option<&str>, is_organization_install: bool) -> Value {
    json!({
        "token": "verification-token",
        "team_id": WORKSPACE,
        "enterprise_id": organization,
        "api_app_id": "A0ONEUPTIME",
        "event": event,
        "type": "event_callback",
        "event_id": format!("Ev{}", Uuid::new_v4().simple()),
        "event_time": 1_765_000_000,
        "authorizations": [{
            "enterprise_id": organization,
            "team_id": if is_organization_install { Value::Null } else { json!(WORKSPACE) },
            "user_id": "U0BOT",
            "is_bot": true,
            "is_enterprise_install": is_organization_install,
        }],
    })
}

fn slack_signature(timestamp: i64, body: &str) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    Ok(format!("v0={}", hex::encode(mac.finalize().into_bytes())))
}

impl World {
    async fn new() -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let slack_api = format!("http://{}/api", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, Router::new().fallback(self::slack_api)).await;
        });
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "slack-uninstall-secret".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let mailbox = Arc::new(Mailbox::default());
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(ToMailbox(Arc::clone(&mailbox))),
            // The server's own email, which the mailbox takes the place of.
            read_server_email_environment(&BTreeMap::from(
                [
                    ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
                    ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@ou.test"),
                    ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
                    ("GLOBAL_EMAIL_SENDGRID_API_KEY", "sendgrid-test-value"),
                ]
                .map(|(name, value)| (name.to_string(), value.to_string())),
            )),
            EmailRenderSettings {
                branding: None,
                is_billing_enabled: false,
                server_support_email: None,
                year: None,
            },
            "https://ou.test/admin".to_string(),
        ));
        let notice = BrokenNotice {
            mail: Some(mail),
            dashboard_url: Some(DASHBOARD.to_string()),
        };
        let app = router(
            NotificationRouterState {
                slack_signing_secret: Some(SLACK_SECRET.to_owned()),
                broken_notice: notice.clone(),
                ..NotificationRouterState::default()
            }
            .with_pg_stores(pool.clone(), Arc::clone(&service), None),
        );
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            mailbox,
            notice,
            slack_api,
            app,
        }))
    }

    /// Posts `payload` to the events route as Slack does, signed at `timestamp`; its answer's
    /// status.
    async fn deliver_at(&self, payload: &Value, timestamp: i64) -> Result<StatusCode, BoxError> {
        let body = payload.to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/api/slack/events")
            .header("content-type", "application/json")
            .header("x-slack-request-timestamp", timestamp.to_string())
            .header("x-slack-signature", slack_signature(timestamp, &body)?)
            .body(Body::from(body))?;
        Ok(send(&self.app, request).await?.status)
    }

    async fn deliver(&self, payload: &Value) -> Result<StatusCode, BoxError> {
        self.deliver_at(payload, Utc::now().timestamp()).await
    }

    /// A project, its owner, an admin, and a member who holds neither: the owner's user id.
    async fn project(&self, name: &str) -> Result<(Uuid, Uuid), BoxError> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(project)
        .bind(name)
        .bind(project.to_string())
        .execute(&self.pool)
        .await?;
        let slug = name.to_lowercase();
        let owner = self
            .person(project, &format!("owner@{slug}.test"), Some("ProjectOwner"))
            .await?;
        self.person(project, &format!("admin@{slug}.test"), Some("ProjectAdmin"))
            .await?;
        self.person(project, &format!("member@{slug}.test"), None)
            .await?;
        Ok((project, owner))
    }

    /// Somebody of the project, in a team of their own that holds `permission`: their user id.
    async fn person(
        &self,
        project: Uuid,
        email: &str,
        permission: Option<&str>,
    ) -> Result<Uuid, BoxError> {
        let (user, team) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, $2, $2, $3)"#,
        )
        .bind(user)
        .bind(email)
        .bind(user.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(team)
        .bind(project)
        .bind(email)
        .bind(team.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .execute(&self.pool)
        .await?;
        if let Some(permission) = permission {
            sqlx::query(
                r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId",
                       "permission", "isBlockPermission", "scope")
                   VALUES ($1, 1, $2, $3, $4, FALSE, 'All')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team)
            .bind(permission)
            .execute(&self.pool)
            .await?;
        }
        Ok(user)
    }

    /// Connects the project to Slack under `installation` (a workspace's or an organization's
    /// id), as connecting does: its connection's id.
    async fn connect(&self, project: Uuid, installation: &str) -> Result<Uuid, BoxError> {
        let table = find_table("WorkspaceProjectAuthToken").ok_or("no such table")?;
        let row: Map<String, Value> = json!({
            "projectId": project, "workspaceType": "Slack", "authToken": "xoxb-bot",
            "workspaceProjectId": installation, "miscData": { "botUserId": "U0BOT" },
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(sqlx::query_scalar(
            r#"SELECT "_id" FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Connects `user`'s own Slack account in the project: its id.
    async fn connect_account(
        &self,
        project: Uuid,
        user: Uuid,
        slack_user: &str,
    ) -> Result<Uuid, BoxError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
                   "workspaceType", "workspaceUserId", "authToken", "miscData")
               VALUES ($1, 1, $2, $3, 'Slack', $4, 'xoxp-person', '{}'::jsonb)"#,
        )
        .bind(id)
        .bind(project)
        .bind(user)
        .bind(slack_user)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn connection(&self, id: Uuid) -> Result<Mark, BoxError> {
        let row = sqlx::query(
            r#"SELECT "brokenSince", "brokenReason" FROM "WorkspaceProjectAuthToken"
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Mark {
            is_broken: row
                .try_get::<Option<DateTime<Utc>>, _>("brokenSince")?
                .is_some(),
            reason: row.try_get("brokenReason")?,
        })
    }

    async fn broken_since(&self, connection: Uuid) -> Result<Option<DateTime<Utc>>, BoxError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "brokenSince" FROM "WorkspaceProjectAuthToken" WHERE "_id" = $1"#,
        )
        .bind(connection)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether the row is still there, not deleted.
    async fn is_kept(&self, table: &str, id: Uuid) -> Result<bool, BoxError> {
        let sql = format!(r#"SELECT "deletedAt" IS NULL FROM "{table}" WHERE "_id" = $1"#);
        let kept: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(kept == Some(true))
    }

    /// The emails sent, as "to: subject".
    fn emails(&self) -> Vec<String> {
        let mut sent: Vec<String> = self
            .mailbox
            .0
            .lock()
            .iter()
            .map(|email| format!("{}: {}", email.to, email.subject))
            .collect();
        sent.sort();
        sent
    }

    /// The emails sent, once at least `count` are - the route marks the connections once Slack
    /// has its answer - or after ten seconds.
    async fn emails_soon(&self, count: usize) -> Vec<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.mailbox.0.lock().len() < count && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.emails()
    }

    /// Posts in `#ops` as the project's bot, through the fake: whether it went out.
    async fn post(&self, project: Uuid) -> bool {
        let channel = ["ops".to_string()];
        let posted = WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_slack_client(SlackClient::new(self.slack_api.clone(), false))
            .with_broken_notice(self.notice.clone())
            .post(
                project,
                &BotPost {
                    channel_names: &channel,
                    ..BotPost::new(WorkspaceType::Slack, &BLOCKS)
                },
            )
            .await;
        posted.threads.len() == 1
    }
}

// --------------------------------------------------------------------- the tests

#[tokio::test]
async fn uninstalling_the_app_marks_the_workspaces_projects_not_working_and_keeps_their_connections(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (acme, acme_owner) = world.project("Acme").await?;
    let (initech, initech_owner) = world.project("Initech").await?;
    let (globex, globex_owner) = world.project("Globex").await?;
    let acme_connection = world.connect(acme, WORKSPACE).await?;
    let initech_connection = world.connect(initech, WORKSPACE).await?;
    let globex_connection = world.connect(globex, OTHER_WORKSPACE).await?;
    let accounts = [
        world.connect_account(acme, acme_owner, "U0ALICE").await?,
        world
            .connect_account(initech, initech_owner, "U0BOB")
            .await?,
        world
            .connect_account(globex, globex_owner, "U0CAROL")
            .await?,
    ];

    let first_at = Utc::now().timestamp();
    let uninstalled = slack_event(json!({ "type": "app_uninstalled" }), None, false);
    assert_eq!(
        world.deliver_at(&uninstalled, first_at).await?,
        StatusCode::OK
    );

    // Each project connected to the workspace is told, its owner and admin once each; the
    // members, and the projects of another workspace, are not.
    assert_eq!(
        world.emails_soon(4).await,
        [
            "admin@acme.test: Slack stopped taking OneUptime's posts for Acme",
            "admin@initech.test: Slack stopped taking OneUptime's posts for Initech",
            "owner@acme.test: Slack stopped taking OneUptime's posts for Acme",
            "owner@initech.test: Slack stopped taking OneUptime's posts for Initech",
        ]
    );
    let html = world
        .mailbox
        .0
        .lock()
        .iter()
        .find(|email| email.to == "owner@acme.test")
        .map(|email| email.html.clone())
        .unwrap_or_default();
    assert!(html.contains("Slack said: app_uninstalled"), "{html}");
    assert!(
        html.contains(&format!("{DASHBOARD}/{acme}/settings/slack-integration")),
        "{html}"
    );
    // Marked Not working, in Slack's words; the other workspace's project is not.
    assert_eq!(
        world.connection(acme_connection).await?,
        broken("app_uninstalled")
    );
    assert_eq!(
        world.connection(initech_connection).await?,
        broken("app_uninstalled")
    );
    assert_eq!(world.connection(globex_connection).await?, WORKING);
    // Nothing is deleted: the connections, and everyone's connected Slack account.
    for connection in [acme_connection, initech_connection, globex_connection] {
        assert!(
            world
                .is_kept("WorkspaceProjectAuthToken", connection)
                .await?
        );
    }
    for account in accounts {
        assert!(world.is_kept("WorkspaceUserAuthToken", account).await?);
    }

    // Slack's retry of the event: still marked since the first time, and nobody already told is
    // told twice. Connect a fresh sentinel project on the same workspace so polling for its
    // emails proves the retry's background handler ran to completion.
    let (canary, _) = world.project("Canary").await?;
    let canary_connection = world.connect(canary, WORKSPACE).await?;
    let since = world.broken_since(acme_connection).await?;
    assert_eq!(
        world.deliver_at(&uninstalled, first_at - 1).await?,
        StatusCode::OK
    );
    assert_eq!(
        world.emails_soon(6).await,
        [
            "admin@acme.test: Slack stopped taking OneUptime's posts for Acme",
            "admin@canary.test: Slack stopped taking OneUptime's posts for Canary",
            "admin@initech.test: Slack stopped taking OneUptime's posts for Initech",
            "owner@acme.test: Slack stopped taking OneUptime's posts for Acme",
            "owner@canary.test: Slack stopped taking OneUptime's posts for Canary",
            "owner@initech.test: Slack stopped taking OneUptime's posts for Initech",
        ]
    );
    assert_eq!(
        world.connection(canary_connection).await?,
        broken("app_uninstalled")
    );
    assert_eq!(world.broken_since(acme_connection).await?, since);

    // Slack taking the bot's posts again, the next post that goes out clears the mark; the other
    // project's stays until a post of its own goes out.
    assert!(world.post(acme).await);
    assert_eq!(world.connection(acme_connection).await?, WORKING);
    assert_eq!(
        world.connection(initech_connection).await?,
        broken("app_uninstalled")
    );
    Ok(())
}

#[tokio::test]
async fn a_revoked_bot_token_marks_the_connection_and_a_persons_own_revoked_token_changes_nothing(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (acme, acme_owner) = world.project("Acme").await?;
    let connection = world.connect(acme, WORKSPACE).await?;
    let account = world.connect_account(acme, acme_owner, "U0ALICE").await?;

    // Alice's own token revoked is hers, not the project's: nothing is marked, nobody is told,
    // and her connected account is kept. The route answers it with nothing left to do.
    let her_own = slack_event(
        json!({ "type": "tokens_revoked", "tokens": { "oauth": ["U0ALICE"] } }),
        None,
        false,
    );
    assert_eq!(world.deliver(&her_own).await?, StatusCode::OK);
    assert_eq!(world.connection(connection).await?, WORKING);
    assert!(world.emails().is_empty());
    assert!(world.is_kept("WorkspaceUserAuthToken", account).await?);

    // The bot's token revoked: marked, in Slack's words, and the owner and admin told.
    let the_bots = slack_event(
        json!({ "type": "tokens_revoked", "tokens": { "oauth": ["U0ALICE"], "bot": ["U0BOT"] } }),
        None,
        false,
    );
    assert_eq!(world.deliver(&the_bots).await?, StatusCode::OK);
    assert_eq!(
        world.emails_soon(2).await,
        [
            "admin@acme.test: Slack stopped taking OneUptime's posts for Acme",
            "owner@acme.test: Slack stopped taking OneUptime's posts for Acme",
        ]
    );
    assert_eq!(
        world.connection(connection).await?,
        broken("tokens_revoked")
    );
    assert!(
        world
            .is_kept("WorkspaceProjectAuthToken", connection)
            .await?
    );
    assert!(world.is_kept("WorkspaceUserAuthToken", account).await?);
    Ok(())
}

#[tokio::test]
async fn an_organizations_installation_and_its_workspaces_own_are_told_apart() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    // Initech is connected to the whole organization, Acme to one of its workspaces only.
    let (initech, _) = world.project("Initech").await?;
    let (acme, _) = world.project("Acme").await?;
    let organization_wide = world.connect(initech, ORGANIZATION).await?;
    let workspace_only = world.connect(acme, WORKSPACE).await?;

    // The organization's own installation uninstalled: the projects connected to the whole
    // organization, and not those of the workspace the event came from.
    let organization = slack_event(
        json!({ "type": "app_uninstalled" }),
        Some(ORGANIZATION),
        true,
    );
    assert_eq!(world.deliver(&organization).await?, StatusCode::OK);
    assert_eq!(
        world.emails_soon(2).await,
        [
            "admin@initech.test: Slack stopped taking OneUptime's posts for Initech",
            "owner@initech.test: Slack stopped taking OneUptime's posts for Initech",
        ]
    );
    assert_eq!(
        world.connection(organization_wide).await?,
        broken("app_uninstalled")
    );
    assert_eq!(world.connection(workspace_only).await?, WORKING);

    // The workspace's own installation in the organization uninstalled: that workspace's
    // projects, and the organization's installation is left as it was.
    let workspace = slack_event(
        json!({ "type": "app_uninstalled" }),
        Some(ORGANIZATION),
        false,
    );
    assert_eq!(world.deliver(&workspace).await?, StatusCode::OK);
    assert_eq!(world.emails_soon(4).await.len(), 4);
    assert_eq!(
        world.connection(workspace_only).await?,
        broken("app_uninstalled")
    );
    assert!(world
        .emails()
        .contains(&"owner@acme.test: Slack stopped taking OneUptime's posts for Acme".to_string()));
    Ok(())
}
