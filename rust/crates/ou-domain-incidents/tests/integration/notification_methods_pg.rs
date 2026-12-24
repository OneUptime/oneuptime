//! People's own notification methods, added over the route the Dashboard adds them with, on
//! Node's tables:
//! - #16927: a Slack, Microsoft Teams or Mattermost method is the account its person connected
//!   in the project, never one a request names.
//! - #17280: such an account and a webhook page as soon as they are added, and so do those that
//!   were added while adding one made no rules.

use crate::paging_ladder_pg::{start_page, webhook_server, PageSender};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::router::{BaseApiConfig, BaseApiRouter};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceAccount, WorkspaceMessagingRelay, WorkspaceType};
use ou_db_pg::{
    find_table, run_release_migrations, rust_schema_migrations, InteractionProps, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "notification-methods-secret";
const PROJ: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// Adds methods of her own.
const ANA: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2221);
/// Another member of the project.
const BOB: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
/// A project API key that may do everything.
const API_KEY: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);

/// Who sends a request.
#[derive(Debug, Clone, Copy)]
enum Caller {
    Member(Uuid),
    ApiKey,
}

/// A project of Ana's and Bob's, and the server they add their methods on.
struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "version") VALUES
                 ('{ANA}', 'ana@example.com', 'Ana', 'ana', TRUE, 1),
                 ('{BOB}', 'bob@example.com', 'Bob', 'bob', TRUE, 1);
               INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ('{PROJ}', 'Acme', 'acme', 1);
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ('{PROJ}', '{PROJ}', 'Everybody', 'everybody', 1);
               INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               SELECT '{PROJ}', '{PROJ}', person, TRUE, 1
               FROM unnest(ARRAY['{ANA}', '{BOB}']::uuid[]) AS person;"#
        )))
        .execute(&pool)
        .await?;

        let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
        resolver.add_project(ProjectAuthState {
            project_id: PROJ.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        for (person, role) in [(ANA, "Viewer"), (BOB, "ProjectOwner")] {
            resolver.set_user_global_permissions(
                person.to_string(),
                UserGlobalAccessPermission {
                    project_ids: vec![PROJ.to_string()],
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
            resolver.set_user_tenant_permissions(
                person.to_string(),
                PROJ.to_string(),
                may(&["ProjectUser", "CurrentUser", role]),
                vec![PROJ.to_string()],
            );
        }
        resolver.add_project_api_key(
            API_KEY,
            PROJ.to_string(),
            Uuid::new_v4().to_string(),
            "Terraform",
            may(&["ProjectOwner", "CurrentUser"]),
            false,
        );

        // What Slack calls somebody is asked of it; the other two said it when they were connected.
        let channels = RecordedChannels::connected_to(
            vec![WorkspaceType::Slack],
            vec![(
                ANA.to_string(),
                WorkspaceType::Slack,
                WorkspaceAccount {
                    id: "ACCOUNT_OF_ANA".to_string(),
                    name: Some("ana.at.work".to_string()),
                    connected_as: None,
                },
            )],
        );
        let relay = WorkspaceMessagingRelay::new();
        relay.fill(Arc::new(channels));
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false)
                .with_postgres(pool.clone())
                .with_encryption_secret(SECRET)
                .with_workspace_messaging(relay),
        )?;
        let config = PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor.clone(), config.clone()));
        let app = BaseApiRouter::build(BaseApiConfig {
            executor,
            auth_resolver: resolver.clone(),
            service_config: config,
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            app,
            resolver,
        }))
    }

    async fn sql(&self, statement: String) -> TestResult {
        sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Adds a method over its create route, and answers what the page is told.
    async fn add(
        &self,
        path: &str,
        caller: Caller,
        data: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/{path}"))
            .header(HEADER_PROJECT_ID, PROJ.to_string())
            .header("content-type", "application/json");
        let request = match caller {
            Caller::Member(user) => request.header(
                "authorization",
                format!(
                    "Bearer {}",
                    self.resolver.sign_user_jwt(&UserSessionClaims {
                        user_id: user.to_string(),
                        is_master_admin: false,
                        session_id: None,
                        exp: Some(Utc::now().timestamp() + 3600),
                    })?
                ),
            ),
            Caller::ApiKey => request.header("apikey", API_KEY.to_string()),
        };
        let body = Body::from(json!({ "data": data }).to_string());
        let response = self.app.clone().oneshot(request.body(body)?).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&answer)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&answer).into_owned())),
        ))
    }

    async fn count(&self, table: &str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT count(*) FROM "{table}" WHERE "deletedAt" IS NULL"#
        )))
        .fetch_one(&self.pool)
        .await?)
    }
}

fn may(permissions: &[&str]) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: permissions
            .iter()
            .map(|permission| UserPermission::allow(*permission))
            .collect(),
        is_sso_sign_in_awaited: false,
    }
}

/// A row of a method of `user`'s, and what `more` says of it.
fn method_of(user: Uuid, more: Value) -> Value {
    let mut data = Map::from_iter([
        ("projectId".to_string(), json!(PROJ.to_string())),
        ("userId".to_string(), json!(user.to_string())),
    ]);
    data.extend(more.as_object().cloned().unwrap_or_default());
    Value::Object(data)
}

/// What a request was refused with.
fn told(answer: &Value) -> &str {
    answer
        .get("message")
        .or_else(|| answer.get("error"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

// ============================================================================
// #16927: whose chat account a method is
// ============================================================================

/// A chat, as its notification methods are kept.
struct Chat {
    path: &'static str,
    table: &'static str,
    account: &'static str,
    account_name: &'static str,
    workspace: &'static str,
    display: &'static str,
    /// What the sign-in kept of Ana's account, and the name her method shows.
    kept: &'static str,
    name: &'static str,
}

const CHATS: [Chat; 3] = [
    Chat {
        path: "user-slack",
        table: "UserSlack",
        account: "slackUserId",
        account_name: "slackUserName",
        workspace: "Slack",
        display: "Slack",
        kept: r#"{"userId": "ACCOUNT_OF_ANA"}"#,
        name: "ana.at.work",
    },
    Chat {
        path: "user-microsoft-teams",
        table: "UserMicrosoftTeams",
        account: "microsoftTeamsUserId",
        account_name: "microsoftTeamsUserName",
        workspace: "MicrosoftTeams",
        display: "Microsoft Teams",
        kept: r#"{"userId": "ACCOUNT_OF_ANA", "displayName": "Ana of Acme"}"#,
        name: "Ana of Acme",
    },
    Chat {
        path: "user-mattermost",
        table: "UserMattermost",
        account: "mattermostUserId",
        account_name: "mattermostUserName",
        workspace: "Mattermost",
        display: "Mattermost",
        kept: r#"{"userId": "ACCOUNT_OF_ANA", "username": "ana"}"#,
        name: "ana",
    },
];

impl Server {
    /// Connects `user`'s chat account in the project, as signing in to it does; `created_by`
    /// names who typed the link in, as only the API of old did.
    async fn connect_account(
        &self,
        chat: &Chat,
        user: Uuid,
        account: &str,
        created_by: Option<Uuid>,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken"
               ("version", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdByUserId")
               VALUES (1, $1, $2, $3, $4, 'token', $5::jsonb, $6)"#,
        )
        .bind(PROJ)
        .bind(user)
        .bind(chat.workspace)
        .bind(account)
        .bind(chat.kept)
        .bind(created_by)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Connects the project to every chat.
    async fn connect_project(&self) -> TestResult {
        self.sql(format!(
            r#"INSERT INTO "WorkspaceProjectAuthToken"
               ("version", "projectId", "workspaceType", "authToken", "workspaceProjectId", "miscData")
               SELECT 1, '{PROJ}', kind, 'bot-token', 'ACME', '{{}}'::jsonb
               FROM unnest(ARRAY['Slack', 'MicrosoftTeams', 'Mattermost']) AS kind"#
        ))
        .await
    }

    /// Each method of `chat`: whose it is, its account, its name and whether it is verified.
    async fn accounts(
        &self,
        chat: &Chat,
    ) -> TestResult<Vec<(Uuid, Option<String>, Option<String>, bool)>> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "userId", "{}", "{}", "isVerified" FROM "{}"
               WHERE "deletedAt" IS NULL ORDER BY "createdAt""#,
            chat.account, chat.account_name, chat.table
        )))
        .fetch_all(&self.pool)
        .await?)
    }
}

/// Anybody who may add a method of their own could have their pages sent to somebody else's
/// chat account: the request named the account, and naming it verified it.
#[tokio::test]
async fn a_chat_method_is_the_account_its_person_connected_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let ana = Caller::Member(ANA);
    for chat in &CHATS {
        // The project is connected to no chat yet, which only a Project Admin can do.
        let (status, answer) = server
            .add(chat.path, ana, method_of(ANA, json!({})))
            .await?;
        let workspace = chat.display;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            told(&answer),
            format!("This project is not connected to {workspace}. Please ask a Project Admin to connect {workspace} in Project Settings > Workspace > {workspace}.")
        );
    }
    server.connect_project().await?;
    for chat in &CHATS {
        // Bob connected his, and a link that somebody typed in for Ana counts for nobody.
        server
            .connect_account(chat, BOB, "ACCOUNT_OF_BOB", None)
            .await?;
        server
            .connect_account(chat, ANA, "ACCOUNT_OF_BOB", Some(ANA))
            .await?;
        let (status, answer) = server
            .add(chat.path, ana, method_of(ANA, json!({})))
            .await?;
        let workspace = chat.display;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            told(&answer),
            format!("Your {workspace} account is not connected to OneUptime in this project yet. Connect it under User Settings > Workspace > {workspace}, then add it here.")
        );

        // Nor may a request say whose account it is, or that it is verified: not before Ana
        // connected hers, and not after.
        for is_connected in [false, true] {
            if is_connected {
                server
                    .connect_account(chat, ANA, "ACCOUNT_OF_ANA", None)
                    .await?;
            }
            let of_somebody = json!({ chat.account: "ACCOUNT_OF_BOB" });
            for (more, refusal) in [
                (
                    of_somebody.clone(),
                    format!("{} cannot be set directly", chat.account),
                ),
                (
                    json!({ "isVerified": true }),
                    "isVerified cannot be set to true".to_string(),
                ),
            ] {
                let (status, answer) = server
                    .add(chat.path, ana, method_of(ANA, more.clone()))
                    .await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{more}: {answer}");
                assert_eq!(told(&answer), refusal, "{more}");
            }
            // An API key is nobody, so it has no methods: it cannot add one for a person either.
            let (status, answer) = server
                .add(chat.path, Caller::ApiKey, method_of(ANA, of_somebody))
                .await?;
            assert!(status.is_client_error(), "{status}: {answer}");
            assert_eq!(server.accounts(chat).await?, []);
        }

        // Without one, it is Ana's own.
        let (status, answer) = server
            .add(
                chat.path,
                ana,
                method_of(ANA, json!({ "isVerified": false })),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let own = (
            ANA,
            Some("ACCOUNT_OF_ANA".to_string()),
            Some(chat.name.to_string()),
            true,
        );
        assert_eq!(server.accounts(chat).await?, [own.clone()]);
        let (status, answer) = server
            .add(chat.path, ana, method_of(ANA, json!({})))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            told(&answer),
            format!("{workspace} is already added as a notification method for this project.")
        );

        // The server itself adds the account the person connected, whichever it names.
        let table = find_table(chat.table).ok_or("no table")?;
        let of_bob = method_of(BOB, json!({ chat.account: "ACCOUNT_OF_ANA" }));
        server
            .service
            .create(
                table,
                of_bob.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let accounts = server.accounts(chat).await?;
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0], own);
        assert_eq!(
            (accounts[1].0, accounts[1].1.as_deref(), accounts[1].3),
            (BOB, Some("ACCOUNT_OF_BOB"), true)
        );
    }
    // Nor does a request say what Mattermost calls them.
    server
        .sql(r#"DELETE FROM "UserMattermost""#.to_string())
        .await?;
    let (status, answer) = server
        .add(
            "user-mattermost",
            ana,
            method_of(ANA, json!({ "mattermostUserName": "bob" })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(told(&answer), "mattermostUserName cannot be set directly");
    assert_eq!(server.count("UserMattermost").await?, 0);
    Ok(())
}

// ============================================================================
// #17280: the rules of a method that needs no code
// ============================================================================

/// The severities of the project: two of incidents, and one of alerts.
const CRITICAL: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4441);
const MINOR: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4442);
const HIGH: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4443);
const ON_INCIDENTS: &str = "When incident on-call policy is executed";

/// A rule: what it is for, the severity it is of, and its wait.
type Rule = (String, Option<Uuid>, i32);

/// The rules of a method at each of `waits` in every card but `off`, and those of its person's
/// shifts.
fn rules_at(waits: &[i32], off: Option<(&str, Uuid)>) -> Vec<Rule> {
    let mut rules: Vec<Rule> = ["When user goes on call", "When user goes off call"]
        .map(|shift| (shift.to_string(), None, 0))
        .into();
    for (record, severities) in [("incident", &[CRITICAL, MINOR][..]), ("alert", &[HIGH])] {
        for kind in [record.to_string(), format!("{record} episode")] {
            let rule_type = format!("When {kind} on-call policy is executed");
            for &severity in severities {
                if off != Some((rule_type.as_str(), severity)) {
                    rules.extend(
                        waits
                            .iter()
                            .map(|wait| (rule_type.clone(), Some(severity), *wait)),
                    );
                }
            }
        }
    }
    rules.sort();
    rules
}

impl Server {
    async fn add_severities(&self) -> TestResult {
        self.sql(format!(
            r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
                 ('{CRITICAL}', 1, '{PROJ}', 'Critical', 'critical', '#ff0000', 1),
                 ('{MINOR}', 1, '{PROJ}', 'Minor', 'minor', '#ffff00', 2);
               INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{HIGH}', 1, '{PROJ}', 'High', 'high', '#ff0000', 1)"##
        ))
        .await
    }

    /// Adds a verified email address of `user`'s with a rule of her own for it.
    async fn add_email_with_rule(&self, user: Uuid, address: &str, wait: i32) -> TestResult<Uuid> {
        let email = Uuid::new_v4();
        self.sql(format!(
            r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
               VALUES ('{email}', 1, '{PROJ}', '{user}', '{address}', TRUE, '');
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes")
               VALUES (1, '{PROJ}', '{user}', '{ON_INCIDENTS}', '{CRITICAL}', '{email}', {wait})"#
        ))
        .await?;
        Ok(email)
    }

    /// The rules that page by `method`.
    async fn rules_of(&self, method: Uuid) -> TestResult<Vec<Rule>> {
        let mut rules: Vec<Rule> = sqlx::query_as(
            r#"SELECT "ruleType", COALESCE("incidentSeverityId", "alertSeverityId"), "notifyAfterMinutes"
               FROM "UserNotificationRule"
               WHERE $1 IN ("userEmailId", "userWebhookId", "userSlackId", "userMicrosoftTeamsId", "userMattermostId")
                 AND "deletedAt" IS NULL"#,
        )
        .bind(method)
        .fetch_all(&self.pool)
        .await?;
        rules.sort();
        Ok(rules)
    }
}

/// A mail server that keeps what it is sent.
#[derive(Debug, Clone, Default)]
struct Mailbox(Arc<Mutex<Vec<EmailMessage>>>);

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(Some(Uuid::new_v4().to_string()))
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// Somebody who has rules is paged by them alone: a method that came without any stood in their
/// list, and no page ever went there.
#[tokio::test]
async fn an_incident_pages_by_a_method_added_later_too_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    server.add_severities().await?;
    server
        .sql(format!(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ('{nil}', 1) ON CONFLICT ("_id") DO NOTHING;
               UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.example.com',
                   "smtpPort" = 587, "smtpFromEmail" = 'alerts@example.com', "smtpFromName" = 'OneUptime'
               WHERE "_id" = '{nil}'"#,
            nil = Uuid::nil()
        ))
        .await?;
    let email = server
        .add_email_with_rule(ANA, "ana@example.com", 0)
        .await?;
    let of_her_email = server.rules_of(email).await?;
    let hook = json!({ "name": "Pager", "webhookUrl": "https://93.184.216.34/page" });
    let (status, answer) = server
        .add("user-webhook", Caller::Member(ANA), method_of(ANA, hook))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(server.rules_of(email).await?, of_her_email);

    let (address, calls) = webhook_server().await?;
    server
        .sql(format!(
            r#"UPDATE "UserWebhook" SET "webhookUrl" = '{address}'"#
        ))
        .await?;
    let start = Utc::now() - Duration::minutes(1);
    start_page(&server.pool, PROJ, ANA, CRITICAL, start).await?;
    let mailbox = Mailbox::default();
    let mail = MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&server.service))),
        Arc::new(mailbox.clone()),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.example.com/admin".to_string(),
    );
    PageSender::new(&server.pool, Some(Arc::new(mail)))
        .run(start + Duration::minutes(1))
        .await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let emails: Vec<String> = mailbox.0.lock().iter().map(|it| it.to.clone()).collect();
    assert_eq!(emails, ["ana@example.com"]);
    Ok(())
}

/// Until adding a method made its rules, a Rust server left the ones of that day without: the
/// next start gives them theirs, once, and changes nothing that people have set themselves.
#[tokio::test]
async fn methods_added_without_rules_get_them_at_the_upgrade_pg() -> TestResult {
    const MIGRATION: &str = "ChatAccountsAndWebhooksGetTheirRules";
    const CY: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2223);
    const DEE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2224);
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    server.add_severities().await?;
    server
        .sql(format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES
                 ('{CY}', 1, 'cy@example.com', 'Cy', 'cy'), ('{DEE}', 1, 'dee@example.com', 'Dee', 'dee');
               UPDATE "Project" SET "defaultPagingLadder" = '[
                 {{"channel": "Webhook", "notifyAfterMinutes": 0}},
                 {{"channel": "Slack", "notifyAfterMinutes": 5}},
                 {{"channel": "Slack", "notifyAfterMinutes": 15}}
               ]'::jsonb;
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "isOptOut")
               VALUES (1, '{PROJ}', '{ANA}', '{ON_INCIDENTS}', '{MINOR}', TRUE)"#
        ))
        .await?;
    // The database came from a Node server a day ago, and was upgraded once since.
    let now = Utc::now();
    let (first_start, upgrade) = (now - Duration::days(1), now - Duration::hours(1));
    for (index, migration) in rust_schema_migrations()
        .iter()
        .filter(|migration| migration.name != MIGRATION)
        .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO public.ou_schema_migrations ("name", "timestamp", "appliedAt") VALUES ($1, $2, $3)"#,
        )
        .bind(&migration.name)
        .bind(migration.timestamp)
        .bind(if index == 0 { first_start } else { upgrade })
        .execute(&server.pool)
        .await?;
    }

    let since = now - Duration::hours(2);
    let [slack, teams, _] = &CHATS;
    for chat in [slack, teams] {
        server
            .connect_account(chat, ANA, "ACCOUNT_OF_ANA", None)
            .await?;
    }
    let add_chat = async |chat: &Chat, user: Uuid, account: &str| -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"INSERT INTO "{}" ("version", "projectId", "userId", "{}", "isVerified", "createdAt")
               VALUES (1, $1, $2, $3, TRUE, $4) RETURNING "_id""#,
            chat.table, chat.account
        )))
        .bind(PROJ)
        .bind(user)
        .bind(account)
        .bind(since)
        .fetch_one(&server.pool)
        .await?)
    };
    let add_webhook = async |user: Uuid, at: DateTime<Utc>| -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "UserWebhook" ("version", "projectId", "userId", "name", "webhookUrl", "createdAt")
               VALUES (1, $1, $2, 'Pager', 'https://hooks.example.com/', $3) RETURNING "_id""#,
        )
        .bind(PROJ)
        .bind(user)
        .bind(at)
        .fetch_one(&server.pool)
        .await?)
    };
    // The rules a save of "How to reach me" and a migration write have one time.
    let write_rules_at = async |user: Uuid, at: DateTime<Utc>| -> TestResult {
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "alertSeverityId", "createdByActorType", "createdAt")
               VALUES (1, $1, $2, 'When incident on-call policy is executed', $3, NULL, 'System', $5),
                      (1, $1, $2, 'When alert on-call policy is executed', NULL, $4, 'System', $5)"#,
        )
        .bind(PROJ)
        .bind(user)
        .bind(CRITICAL)
        .bind(HIGH)
        .bind(at)
        .execute(&server.pool)
        .await?;
        Ok(())
    };

    let off = Some((ON_INCIDENTS, MINOR));
    let of_node = add_webhook(BOB, first_start - Duration::hours(1)).await?;
    let with_a_rule = add_webhook(BOB, since).await?;
    server
        .sql(format!(
            r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "userWebhookId", "notifyAfterMinutes")
               VALUES (1, '{PROJ}', '{BOB}', '{ON_INCIDENTS}', '{MINOR}', '{with_a_rule}', 30)"#
        ))
        .await?;
    let of_ana = add_webhook(ANA, since).await?;
    let of_cy = add_webhook(CY, since).await?;
    write_rules_at(CY, since + Duration::minutes(5)).await?;
    let of_dee = add_webhook(DEE, since).await?;
    write_rules_at(DEE, upgrade).await?;
    let expected = [
        (
            "her Slack",
            add_chat(slack, ANA, "ACCOUNT_OF_ANA").await?,
            rules_at(&[5, 15], off),
        ),
        // The project's default leaves Microsoft Teams out.
        (
            "her Teams",
            add_chat(teams, ANA, "ACCOUNT_OF_ANA").await?,
            rules_at(&[], None),
        ),
        ("her webhook", of_ana, rules_at(&[0], off)),
        // Bob never signed in to that account.
        (
            "Ana's Slack",
            add_chat(slack, BOB, "ACCOUNT_OF_ANA").await?,
            Vec::new(),
        ),
        ("a webhook of Node's", of_node, Vec::new()),
        (
            "a webhook with a rule",
            with_a_rule,
            vec![(ON_INCIDENTS.to_string(), Some(MINOR), 30)],
        ),
        ("left out by who saved a ladder", of_cy, rules_at(&[], None)),
        ("left out by a migration", of_dee, rules_at(&[0], None)),
    ];
    let applied = run_release_migrations(&server.pool).await?;
    assert_eq!(applied, [MIGRATION]);
    for (what, method, rules) in &expected {
        assert_eq!(&server.rules_of(*method).await?, rules, "{what}");
    }

    // Whoever removes the rules is not given them again.
    server
        .sql(format!(
            r#"DELETE FROM "UserNotificationRule" WHERE "userWebhookId" = '{of_ana}'"#
        ))
        .await?;
    assert!(run_release_migrations(&server.pool).await?.is_empty());
    assert_eq!(server.rules_of(of_ana).await?, []);
    Ok(())
}
