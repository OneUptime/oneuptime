//! People's own notification methods, added over the route the Dashboard adds them with, on
//! Node's tables:
//! - #16927: a Slack, Microsoft Teams or Mattermost method is the account its person connected
//!   in the project, never one a request names.
//! - #17280: such an account and a webhook page as soon as they are added, and so do those that
//!   were added while adding one made no rules.
//! - #16997: an email address or a number is sent the code that verifies it, or its person is told
//!   why it cannot be.
//! - #17460: the phone number typed with an invitation is a number of its person's.

use crate::paging_ladder_pg::{start_page, webhook_server, PageSender};
use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Method, Request, StatusCode, Uri};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_auth::way_to_be_paged::GIVE_RULES_JOB;
use ou_base_api::router::{BaseApiConfig, BaseApiRouter};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceAccount, WorkspaceMessagingRelay, WorkspaceType};
use ou_db_pg::{
    find_table, run_release_migrations, rust_schema_migrations, InteractionProps, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::users::compute_verification_code_digest;
use ou_domain_core::{CoreDomainConfig, CoreDomainState};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::WhatsAppClient;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::{DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;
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

/// What Twilio and WhatsApp were asked: the path, and what the request says.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// The end of a number Twilio does not know.
const UNKNOWN: &str = "0000";

/// Answers as Twilio and WhatsApp do.
async fn as_twilio_and_whatsapp(
    State(asked): State<Asked>,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let request: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect(),
        )
    });
    let to = request["To"].as_str().unwrap_or_default();
    let is_unknown = to.ends_with(UNKNOWN);
    asked.lock().push((uri.path().to_string(), request));
    if is_unknown {
        let refusal =
            json!({ "code": 21211, "message": "Invalid 'To' Phone Number", "status": 400 });
        return (StatusCode::BAD_REQUEST, Json(refusal));
    }
    let taken = json!({ "sid": "MESSAGE", "messages": [{ "id": "MESSAGE" }] });
    (StatusCode::CREATED, Json(taken))
}

/// A project of Ana's and Bob's, and the server they add their methods on.
struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
    mailbox: Mailbox,
    asked: Asked,
    /// Where this server's Twilio and WhatsApp are.
    outside: String,
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        Self::start_billing(false).await
    }

    /// The same, where projects pay for their messages when `billing_enabled`.
    async fn start_billing(billing_enabled: bool) -> TestResult<Option<Self>> {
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
        let teller = ScheduleChangeTellerRelay::default();
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(billing_enabled)
                .with_postgres(pool.clone())
                .with_encryption_secret(SECRET)
                .with_workspace_messaging(relay)
                .with_schedule_change_teller(teller.clone()),
        )?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        let config = PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor.clone(), config.clone()));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let outside = format!("http://{}", listener.local_addr()?);
        let (mailbox, asked) = (Mailbox::default(), Asked::default());
        let fake = Router::new()
            .fallback(as_twilio_and_whatsapp)
            .with_state(Arc::clone(&asked));
        tokio::spawn(async move {
            let _ = axum::serve(listener, fake).await;
        });
        let dispatcher = ChannelDispatcher::new(
            pool.clone(),
            Some(Arc::new(mail_service(&service, &mailbox))),
            &EnvSource::from_pairs([("ENCRYPTION_SECRET", SECRET)]),
            billing_enabled,
            "https://oneuptime.example.com",
        )
        .with_twilio_base_url(outside.as_str())
        .with_whatsapp_client(WhatsAppClient::new(outside.as_str()));
        assert!(teller.fill(Arc::new(ScheduleChangeTeller::new(
            pool.clone(),
            UserNotificationService::new(dispatcher),
            Semaphore::in_process(),
            PolicyChannels {
                service: Arc::clone(&service),
                workspaces: Arc::new(RecordedChannels::connected_to(Vec::new(), Vec::new())),
                dashboard_url: DashboardUrl::new(true, "oneuptime.example.com"),
            },
        ))));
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
            mailbox,
            asked,
            outside,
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
        self.create(path, caller, json!({ "data": data })).await
    }

    /// The same, with all that the request says.
    async fn create(
        &self,
        path: &str,
        caller: Caller,
        body: Value,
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
        let body = Body::from(body.to_string());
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
        assert_eq!(server.accounts(chat).await?, std::slice::from_ref(&own));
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
               WHERE $1 IN ("userEmailId", "userCallId", "userWebhookId", "userSlackId", "userMicrosoftTeamsId", "userMattermostId")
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
pub(crate) struct Mailbox(pub(crate) Arc<Mutex<Vec<EmailMessage>>>);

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

/// The mail service of a server that sends its email to `mailbox`.
pub(crate) fn mail_service(service: &Arc<PgService>, mailbox: &Mailbox) -> MailService {
    MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        Arc::new(mailbox.clone()),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.example.com/admin".to_string(),
    )
}

impl Server {
    /// Writes `settings` in the server's settings, as its administrator does.
    async fn set_up(&self, settings: &str) -> TestResult {
        let server = Uuid::nil();
        self.sql(format!(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ('{server}', 1) ON CONFLICT ("_id") DO NOTHING;
               UPDATE "GlobalConfig" SET {settings} WHERE "_id" = '{server}'"#
        ))
        .await
    }

    async fn set_up_mail(&self) -> TestResult {
        self.set_up(
            r#""emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.example.com', "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@example.com', "smtpFromName" = 'OneUptime'"#,
        )
        .await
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
    server.set_up_mail().await?;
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
    let mail = mail_service(&server.service, &server.mailbox);
    PageSender::new(&server.pool, Some(Arc::new(mail)))
        .run(start + Duration::minutes(1))
        .await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let emails = server.mailbox.0.lock().clone();
    let emails: Vec<&str> = emails.iter().map(|it| it.to.as_str()).collect();
    assert_eq!(emails, ["ana@example.com"]);
    Ok(())
}

impl Server {
    /// Runs the jobs that wait to give methods their default rules, as the worker does.
    async fn run_rule_jobs(&self) -> TestResult<Vec<Result<JobExecutionResult, HandlerError>>> {
        let cache = Arc::new(LocalCacheBackend::new(16));
        let deps = ExecutorDeps::new(self.pool.clone(), Arc::clone(&self.service), cache);
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_incidents::register_executors(&mut registry, &deps);
        let mut jobs = registry.extra_jobs().iter().copied();
        let spec = jobs
            .find(|job| job.name == GIVE_RULES_JOB)
            .ok_or("the server has no such job")?;
        let waiting: Vec<Value> = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
        )
        .bind(GIVE_RULES_JOB)
        .fetch_all(&self.pool)
        .await?;
        let mut done = Vec::new();
        for payload in waiting {
            let deadline = JobDeadline::none();
            let ctx = WorkerJobContext::new(spec.name, spec.queue, payload, deadline);
            done.push(registry.resolve(spec).execute(spec, &ctx).await);
        }
        Ok(done)
    }
}

/// Somebody who adds a webhook while the database takes no rules is paged by it all the same: a
/// job is saved with the webhook, and is tried until its rules are there, by the project's default
/// ladder once that can be read again (#18856).
#[tokio::test]
async fn a_method_added_while_the_database_fails_gets_its_rules_later_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    server.add_severities().await?;
    server
        .sql(format!(
            r#"UPDATE "Project" SET "defaultPagingLadder" =
                 '[{{"channel": "Webhook", "notifyAfterMinutes": 5}}]' WHERE "_id" = '{PROJ}';
               CREATE FUNCTION no_room() RETURNS trigger LANGUAGE plpgsql
                 AS $$ BEGIN RAISE EXCEPTION 'could not extend file: No space left'; END $$;
               CREATE TRIGGER no_room BEFORE INSERT ON "UserNotificationRule"
                 FOR EACH ROW EXECUTE FUNCTION no_room();"#
        ))
        .await?;
    let hook = json!({ "name": "Pager", "webhookUrl": "https://93.184.216.34/page" });
    let (status, answer) = server
        .add("user-webhook", Caller::Member(ANA), method_of(ANA, hook))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id: Uuid = answer["_id"].as_str().unwrap_or_default().parse()?;

    let ladder_away = r#"DROP TRIGGER no_room ON "UserNotificationRule";
         ALTER TABLE "Project" RENAME COLUMN "defaultPagingLadder" TO "ladder""#;
    server.sql(ladder_away.to_string()).await?;
    let tried = server.run_rule_jobs().await?;
    assert_eq!((tried.len(), tried[0].is_err()), (1, true));
    assert_eq!(server.rules_of(id).await?, []);

    let ladder_back = r#"ALTER TABLE "Project" RENAME COLUMN "ladder" TO "defaultPagingLadder""#;
    server.sql(ladder_back.to_string()).await?;
    let tried = server.run_rule_jobs().await?;
    assert_eq!((tried.len(), tried[0].is_ok()), (1, true));
    assert_eq!(server.rules_of(id).await?, rules_at(&[5], None));
    // The job is done, and off the queue.
    assert!(server.run_rule_jobs().await?.is_empty());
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

// ============================================================================
// #16997: the first code
// ============================================================================

/// A kind of number whose code is sent to it.
struct Numbers {
    path: &'static str,
    table: &'static str,
    /// What a code that did not go out is said to have needed.
    account: &'static str,
    /// What is told where the project has the channel off, and where its balance is too low.
    off: &'static str,
    too_low: &'static str,
}

const NUMBERS: [Numbers; 4] = [
    Numbers {
        path: "user-sms",
        table: "UserSMS",
        account: "No Twilio account is set up to send SMS.",
        off: "SMS is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.",
        too_low: "This project's balance is too low to send SMS. A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.",
    },
    Numbers {
        path: "user-call",
        table: "UserCall",
        account: "No Twilio account is set up to make phone calls.",
        off: "Phone calls are off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn them on in Project Settings > Notifications > Notification Channels.",
        too_low: "This project's balance is too low to make phone calls. A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.",
    },
    Numbers {
        path: "user-whatsapp",
        table: "UserWhatsApp",
        account: "WhatsApp ",
        off: "WhatsApp is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.",
        too_low: "This project's balance is too low to send WhatsApp messages. A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.",
    },
    Numbers {
        path: "user-incoming-call-number",
        table: "UserIncomingCallNumber",
        account: "No Twilio account is set up to send SMS.",
        off: "Numbers for incoming calls are verified by SMS, which is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.",
        too_low: "Numbers for incoming calls are verified by SMS, and this project's balance is too low to send SMS. A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.",
    },
];

/// The project's paid channels.
const SWITCHES: [&str; 4] = [
    "enableSmsNotifications",
    "enableCallNotifications",
    "enableWhatsAppNotifications",
    "enableTelegramNotifications",
];

/// `number` as the Dashboard's form sends it.
fn typed_phone(number: &str) -> Value {
    json!({ "phone": { "_type": "Phone", "value": number } })
}

/// The digits of `words` in a row, as a code is read out of a message.
fn digits(words: &str) -> String {
    words.chars().filter(char::is_ascii_digit).collect()
}

impl Server {
    async fn turn_channels(&self, is_on: bool) -> TestResult {
        let switches = SWITCHES.map(|column| format!(r#""{column}" = {is_on}"#));
        self.sql(format!(r#"UPDATE "Project" SET {}"#, switches.join(", ")))
            .await
    }

    async fn set_up_accounts(&self) -> TestResult {
        self.set_up(
            r#""twilioAccountSID" = 'ACSERVER', "twilioAuthToken" = 'token',
               "twilioPrimaryPhoneNumber" = '+14155550100', "metaWhatsAppAccessToken" = 'token',
               "metaWhatsAppPhoneNumberId" = '42'"#,
        )
        .await
    }

    /// What Twilio and WhatsApp were asked since the last look.
    fn take_asked(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.asked.lock())
    }

    /// Whether `code` verifies the method `id` of `table`.
    async fn verifies(&self, table: &str, id: &Value, code: &str) -> TestResult<bool> {
        let id = id.as_str().ok_or("no id")?;
        let digest: Option<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "verificationCode" FROM "{table}"
               WHERE "_id"::text = $1 AND "verificationCodeExpiresAt" > NOW()"#
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(digest.as_deref() == Some(compute_verification_code_digest(SECRET, id, code).as_str()))
    }
}

/// The page said that a code was on its way, and none came: not to the address the Dashboard's
/// form sends, and never to a number for incoming calls.
#[tokio::test]
async fn a_new_method_is_sent_one_code_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let ana = Caller::Member(ANA);
    server.turn_channels(true).await?;
    server.set_up_accounts().await?;
    server.set_up_mail().await?;

    for (at, numbers) in NUMBERS.iter().enumerate() {
        // As the Dashboard's form sends a number, and as text.
        for (way, is_typed) in [(0, true), (1, false)] {
            let number = format!("+141555501{at}{way}");
            let phone = if is_typed {
                typed_phone(&number)
            } else {
                json!({ "phone": number })
            };
            let (status, answer) = server.add(numbers.path, ana, method_of(ANA, phone)).await?;
            let kind = numbers.table;
            assert_eq!(status, StatusCode::OK, "{kind}: {answer}");
            assert!(
                !answer.to_string().contains("verificationCode\""),
                "{answer}"
            );
            assert_eq!(answer["isVerified"], json!(false), "{answer}");

            let asked = server.take_asked();
            let [(path, request)] = asked.as_slice() else {
                return Err(format!("{kind}: {asked:?}").into());
            };
            let (to, code) = match kind {
                "UserCall" => {
                    assert_eq!(path, "/2010-04-01/Accounts/ACSERVER/Calls.json");
                    let spoken = request["Twiml"].as_str().unwrap_or_default();
                    assert!(
                        spoken.contains("This is a call from One Uptime."),
                        "{spoken}"
                    );
                    // Three times, for whoever has to find a pen first.
                    let codes: Vec<String> = spoken
                        .split("Your verification code is ")
                        .skip(1)
                        .map(|rest| digits(rest.split('<').next().unwrap_or_default()))
                        .collect();
                    let [first, second, third] = codes.as_slice() else {
                        return Err(spoken.into());
                    };
                    assert_eq!((first, first), (second, third));
                    (&request["To"], first.clone())
                }
                "UserWhatsApp" => {
                    assert_eq!(path, "/v23.0/42/messages");
                    let code = request.pointer("/template/components/0/parameters/0/text");
                    let code = code.and_then(Value::as_str).unwrap_or_default();
                    (&request["to"], code.to_string())
                }
                _ => {
                    assert_eq!(path, "/2010-04-01/Accounts/ACSERVER/Messages.json");
                    let text = request["Body"].as_str().unwrap_or_default();
                    let what_for = if kind == "UserSMS" {
                        ""
                    } else {
                        " for incoming call routing"
                    };
                    let code = digits(text);
                    assert_eq!(
                        text,
                        format!("This message is from OneUptime. Your verification code{what_for} is {code}")
                    );
                    (&request["To"], code)
                }
            };
            assert_eq!(to, &json!(number), "{kind}");
            assert!(
                server.verifies(kind, &answer["_id"], &code).await?,
                "{kind}: {code}"
            );
        }
    }

    for email in [
        json!({ "email": { "_type": "Email", "value": "typed@example.com" } }),
        json!({ "email": "text@example.com" }),
    ] {
        let (status, answer) = server
            .add("user-email", ana, method_of(ANA, email.clone()))
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(
            !answer.to_string().contains("verificationCode\""),
            "{answer}"
        );
        let address = email.pointer("/email/value").unwrap_or(&email["email"]);
        let started = Instant::now();
        while server.mailbox.0.lock().is_empty() {
            assert!(started.elapsed().as_secs() < 20, "no email to {address}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let sent = std::mem::take(&mut *server.mailbox.0.lock());
        let [sent] = sent.as_slice() else {
            return Err(format!("{sent:?}").into());
        };
        assert_eq!(&json!(sent.to), address);
        assert_eq!(sent.subject, "Verify this email address");
        // The title of the email says the same.
        let body = sent.html.split("<body").nth(1).unwrap_or_default();
        assert!(body.contains("Verify this email address"), "{body}");
        let mut codes = body.split(|c: char| !c.is_ascii_digit());
        let mut is_right = false;
        for code in codes.by_ref().filter(|word| word.len() == 6) {
            is_right |= server.verifies("UserEmail", &answer["_id"], code).await?;
        }
        assert!(is_right, "{body}");
    }
    assert_eq!(server.take_asked(), []);
    Ok(())
}

/// A number whose code could not be sent was kept, and its person waited for a code that never
/// came.
#[tokio::test]
async fn a_number_whose_code_cannot_be_sent_is_not_kept_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let ana = Caller::Member(ANA);
    server.turn_channels(true).await?;
    for numbers in &NUMBERS {
        let (status, answer) = server
            .add(
                numbers.path,
                ana,
                method_of(ANA, typed_phone("+14155550199")),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let who_can_help = " The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in Project Settings > Notifications > Notification Channels.";
        let why = format!(
            "The verification code was not sent to +14155550199. {}",
            numbers.account
        );
        if numbers.table == "UserWhatsApp" {
            assert!(told(&answer).starts_with(&why), "{answer}");
        } else {
            assert_eq!(told(&answer), format!("{why}{who_can_help}"));
        }
        assert_eq!(server.count(numbers.table).await?, 0, "{}", numbers.table);
    }
    assert_eq!(server.take_asked(), []);

    // Nor is one that Twilio refuses. Once a number is right, it can be added.
    server.set_up_accounts().await?;
    let unknown = format!("+1415555{UNKNOWN}");
    for (number, is_known) in [(unknown.as_str(), false), ("+14155550199", true)] {
        let (status, answer) = server
            .add("user-sms", ana, method_of(ANA, typed_phone(number)))
            .await?;
        assert_eq!(status == StatusCode::OK, is_known, "{answer}");
        assert_eq!(server.take_asked().len(), 1);
        assert_eq!(server.count("UserSMS").await?, i64::from(is_known));
        if !is_known {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            let why = format!("The verification code was not sent to {number}. ");
            assert!(told(&answer).starts_with(&why), "{answer}");
            assert!(
                told(&answer).contains("Invalid 'To' Phone Number"),
                "{answer}"
            );
        }
    }

    // An email is not waited for: an address stays, and its code can be sent again.
    let email = json!({ "email": { "_type": "Email", "value": "second@example.com" } });
    let (status, answer) = server.add("user-email", ana, method_of(ANA, email)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(server.count("UserEmail").await?, 1);
    Ok(())
}

/// A method on a channel that its project has off, or cannot pay for, would never page anybody.
#[tokio::test]
async fn a_method_on_a_channel_that_is_off_is_refused_pg() -> TestResult {
    const TELEGRAM_OFF: &str = "Telegram is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";
    const TELEGRAM_TOO_LOW: &str = "This project's balance is too low to send Telegram messages. A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.";
    for billing_enabled in [false, true] {
        let Some(server) = Server::start_billing(billing_enabled).await? else {
            return Ok(());
        };
        let ana = Caller::Member(ANA);
        server.set_up_accounts().await?;
        // A balance of a dollar pays for no more messages.
        server
            .sql(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 100"#.to_string())
            .await?;
        for is_on in [false, true] {
            server.turn_channels(is_on).await?;
            for numbers in &NUMBERS {
                let (status, answer) = server
                    .add(
                        numbers.path,
                        ana,
                        method_of(ANA, typed_phone("+14155550199")),
                    )
                    .await?;
                let refusal = match (is_on, billing_enabled) {
                    (false, _) => Some(numbers.off),
                    (true, true) => Some(numbers.too_low),
                    (true, false) => None,
                };
                let kind = numbers.table;
                match refusal {
                    Some(refusal) => {
                        assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {answer}");
                        assert_eq!(told(&answer), refusal);
                        assert_eq!(server.count(kind).await?, 0, "{kind}");
                        assert_eq!(server.take_asked(), []);
                    }
                    None => {
                        assert_eq!(status, StatusCode::OK, "{kind}: {answer}");
                        assert_eq!(server.take_asked().len(), 1);
                    }
                }
            }
            let (status, answer) = server
                .add("user-telegram", ana, method_of(ANA, json!({})))
                .await?;
            if is_on && !billing_enabled {
                // Its link holds the code: that one is its person's to see.
                assert_eq!(status, StatusCode::OK, "{answer}");
            } else {
                let refusal = if is_on {
                    TELEGRAM_TOO_LOW
                } else {
                    TELEGRAM_OFF
                };
                assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
                assert_eq!(told(&answer), refusal);
                assert_eq!(server.count("UserTelegram").await?, 0);
            }
        }
        if !billing_enabled {
            continue;
        }
        // A project with a Twilio account of its own pays for its texts itself, and for no calls
        // when it uses the account for texts alone.
        server
            .sql(format!(
                r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug", "twilioAccountSID",
                       "twilioAuthToken", "twilioSmsPhoneNumbers", "usedFor", "isProjectDefaultForSms",
                       "isProjectDefaultForCalls")
                   VALUES (1, '{PROJ}', 'Acme', 'acme', 'ACPROJECT', 'token', '+14155550101', 'SMS only', TRUE, TRUE)"#
            ))
            .await?;
        for numbers in &NUMBERS {
            let (status, answer) = server
                .add(
                    numbers.path,
                    ana,
                    method_of(ANA, typed_phone("+14155550199")),
                )
                .await?;
            let is_text = numbers.account == NUMBERS[0].account;
            assert_eq!(status == StatusCode::OK, is_text, "{answer}");
            let paths: Vec<String> = server.take_asked().into_iter().map(|it| it.0).collect();
            let expected = is_text.then_some("/2010-04-01/Accounts/ACPROJECT/Messages.json");
            assert_eq!(paths, Vec::from_iter(expected));
        }
    }
    Ok(())
}

/// Somebody has one number for incoming calls in a project, and a number they verified for
/// something is not asked for a code again.
#[tokio::test]
async fn a_number_verified_before_needs_no_code_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let ana = Caller::Member(ANA);
    server.add_severities().await?;
    server.set_up_accounts().await?;
    server
        .sql(format!(
            r#"INSERT INTO "UserCall" ("version", "projectId", "userId", "phone", "isVerified", "verificationCode") VALUES
                 (1, '{PROJ}', '{ANA}', '+1 415 555 0133', TRUE, ''),
                 (1, '{PROJ}', '{ANA}', '+14155550134', FALSE, ''),
                 (1, '{PROJ}', '{BOB}', '+14155550135', TRUE, '');
               INSERT INTO "UserSMS" ("version", "projectId", "userId", "phone", "isVerified", "verificationCode") VALUES
                 (1, '{PROJ}', '{ANA}', '+1 415 555 0144', TRUE, ''),
                 (1, '{PROJ}', '{ANA}', '+14155550145', FALSE, ''),
                 (1, '{PROJ}', '{BOB}', '+14155550146', TRUE, '')"#
        ))
        .await?;
    // Calls are routed to a number that takes calls, whether the project sends SMS or not.
    let incoming = "user-incoming-call-number";
    let (status, answer) = server
        .add(incoming, ana, method_of(ANA, typed_phone("+14155550133")))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isVerified"], json!(true), "{answer}");
    assert!(
        !answer.to_string().contains("verificationCode\""),
        "{answer}"
    );
    server.turn_channels(true).await?;
    let (status, answer) = server
        .add(incoming, ana, method_of(ANA, typed_phone("+14155550199")))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        told(&answer),
        "You already have a verified phone number for this project. Please delete the existing one before adding a new one."
    );
    assert_eq!(server.count("UserIncomingCallNumber").await?, 1);
    assert_eq!(server.take_asked(), []);

    // A phone that receives texts takes calls: it pages by them at once.
    let (status, answer) = server
        .add(
            "user-call",
            ana,
            method_of(ANA, typed_phone("+14155550144")),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isVerified"], json!(true), "{answer}");
    let id: Uuid = answer["_id"].as_str().unwrap_or_default().parse()?;
    assert_eq!(server.rules_of(id).await?, rules_at(&[0], None));
    assert_eq!(server.take_asked(), []);

    // Not a number they never verified, and not one of somebody else's.
    for (path, numbers) in [
        ("user-call", ["+14155550145", "+14155550146"]),
        ("user-sms", ["+14155550133", "+14155550135"]),
    ] {
        for number in numbers {
            let (status, answer) = server
                .add(path, ana, method_of(ANA, typed_phone(number)))
                .await?;
            assert_eq!(status, StatusCode::OK, "{path} {number}: {answer}");
            assert_eq!(answer["isVerified"], json!(false), "{path} {number}");
            assert_eq!(server.take_asked().len(), 1, "{path} {number}");
        }
    }
    Ok(())
}

/// A number that an administrator adds for somebody was sent two codes, and the first one, which
/// came first, was wrong.
#[tokio::test]
async fn a_number_an_administrator_adds_is_sent_one_code_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    server.set_up_accounts().await?;
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        server.resolver.clone(),
        Arc::new(PgCoreStore::new(server.pool.clone())),
    );
    state.records = Some(Arc::clone(&server.service));
    let app = ou_domain_core::build_router(Arc::new(state));
    let bob = server.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: BOB.to_string(),
        is_master_admin: false,
        session_id: Some("session-of-bob".to_string()),
        exp: None,
    })?;
    let add = async |number: &str| -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/user-notification-method-admin/user/{ANA}"))
            .header(HEADER_PROJECT_ID, PROJ.to_string())
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {bob}"))
            .body(Body::from(
                json!({ "methodType": "SMS", "value": number }).to_string(),
            ))?;
        let response = app.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&answer)?))
    };

    let (status, answer) = add("+14155550199").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(told(&answer), NUMBERS[0].off);
    assert_eq!(server.count("UserSMS").await?, 0);

    server.turn_channels(true).await?;
    let (status, answer) = add("+14155550199").await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let asked = server.take_asked();
    let [(_, request)] = asked.as_slice() else {
        return Err(format!("{asked:?}").into());
    };
    let code = digits(request["Body"].as_str().unwrap_or_default());
    assert!(
        server
            .verifies("UserSMS", &answer["methodId"], &code)
            .await?
    );
    assert_eq!(server.count("SmsLog").await?, 1);

    // Where the server lets such a number page before it is verified, it is not sent any.
    server
        .set_up(r#""allowUnverifiedAdminPhoneNotifications" = TRUE"#)
        .await?;
    let (status, answer) = add("+14155550198").await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isUsableUnverified"], json!(true), "{answer}");
    assert_eq!(server.take_asked(), []);
    assert_eq!(server.count("SmsLog").await?, 1);
    Ok(())
}

// ============================================================================
// #17460: the phone number of an invitation
// ============================================================================

impl Server {
    /// Bob invites the person at `email` with their phone number: who they are here.
    async fn invite(&self, email: &str, phone: &str) -> TestResult<Uuid> {
        let body = json!({
            "data": { "projectId": PROJ, "teamId": PROJ },
            "miscDataProps": { "email": email, "phone": phone },
        });
        let (status, answer) = self
            .create("team-member", Caller::Member(BOB), body)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let person = answer["userId"]["value"].as_str().ok_or("no person")?;
        Ok(person.parse()?)
    }

    /// The only number `person` has in `table`.
    async fn number_of(&self, table: &str, person: Uuid) -> TestResult<Value> {
        let id: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table}" WHERE "userId" = $1"#
        )))
        .bind(person)
        .fetch_one(&self.pool)
        .await?;
        Ok(json!(id))
    }
}

/// An administrator typed the number with the invitation, and nobody was ever paged on it.
#[tokio::test]
async fn an_invited_person_is_paged_on_the_number_typed_with_the_invitation_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    server.add_severities().await?;
    server.turn_channels(true).await?;
    server.set_up_accounts().await?;

    // Each of the two numbers is sent the one code that verifies it.
    let kim = server.invite("kim@example.com", "+1 415 555 0161").await?;
    let asked = server.take_asked();
    let [(texts, text), (calls, call)] = asked.as_slice() else {
        return Err(format!("{asked:?}").into());
    };
    assert!(texts.ends_with("/Messages.json"), "{texts}");
    assert!(calls.ends_with("/Calls.json"), "{calls}");
    assert_eq!(
        (&text["To"], &call["To"]),
        (&json!("+14155550161"), &text["To"])
    );
    let written = digits(text["Body"].as_str().unwrap_or_default());
    let spoken = call["Twiml"].as_str().unwrap_or_default();
    let spoken = spoken
        .split("Your verification code is ")
        .nth(1)
        .and_then(|rest| rest.split('<').next())
        .map(digits)
        .unwrap_or_default();
    for (table, code) in [("UserSMS", written), ("UserCall", spoken)] {
        let number = server.number_of(table, kim).await?;
        assert!(
            server.verifies(table, &number, &code).await?,
            "{table}: {code}"
        );
    }

    // Where the server pages such numbers as they are, none is sent a code. A page goes to those
    // who have joined.
    server
        .set_up(r#""allowUnverifiedAdminPhoneNotifications" = TRUE"#)
        .await?;
    let lee = server.invite("lee@example.com", "+1 415 555 0162").await?;
    assert_eq!(server.take_asked(), []);
    server
        .sql(format!(
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = TRUE WHERE "userId" = '{lee}'"#
        ))
        .await?;
    let start = Utc::now() - Duration::minutes(1);
    start_page(&server.pool, PROJ, lee, CRITICAL, start).await?;
    PageSender::new(&server.pool, None)
        .with_twilio_at(&server.outside)
        .run(start + Duration::minutes(1))
        .await?;
    let asked = server.take_asked();
    let [(path, page)] = asked.as_slice() else {
        return Err(format!("{asked:?}").into());
    };
    assert!(path.ends_with("/Messages.json"), "{path}");
    assert_eq!(page["To"], json!("+14155550162"));
    let words = page["Body"].as_str().unwrap_or_default();
    assert!(words.contains("Checkout is down"), "{words}");
    Ok(())
}
