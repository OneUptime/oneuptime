//! Accounts with providers of SMS and calls as a project saves them, a dispatcher that asks a
//! stand-in instead of every provider, and a page that somebody is called about.

use std::sync::Arc;

use aws_lc_rs::error::Unspecified;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::on_call_answers::OnCallKeypadAnswersRelay;
use ou_notifications::provider_webhooks::vonage_private_key;
use ou_notifications::router::{NotificationRouterState, ProjectCallSmsConfigRecord};
use ou_notifications::telephony_config::{SentThrough, ServerTelephonyConfig};
use ou_notifications::twilio_numbers::TwilioNumbers;
use ou_notifications::voice_sms::{
    OutgoingMessage, ProviderOwner, TelephonyProviderKind, TwilioAccount,
};
use ou_notifications::{
    project_call_sms_config_to_alternative_config, AlternativeProviderConfig,
    AlternativeTelephonyDispatcher, TwimlStep,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use url::Url;
use uuid::Uuid;

use crate::router_support::{router, BoxError};
use crate::support::{Answer, FakeServer};

/// Where the installation is reached.
pub const PUBLIC_URL: &str = "https://oneuptime.example.com";

/// Who a [`PagedCall`] calls.
pub const PAGED: &str = "+15551112222";

/// The secret in the addresses a provider tells about a [`PagedCall`].
pub const CALL_TOKEN: &str = "token-of-the-call";

/// What a project saved for `provider` (Node's name of it) with the dashboard's form.
pub fn project_config(
    provider: &str,
    settings: Value,
    secrets: &Value,
) -> ProjectCallSmsConfigRecord {
    ProjectCallSmsConfigRecord {
        id: "c2b7d1c4-0c39-4a8c-9e6a-6d2f0e7a1b22".to_owned(),
        project_id: "5a0d4d6e-6c0e-4e38-8a55-1f8f5f0b9c11".to_owned(),
        provider_type: Some(provider.to_owned()),
        provider_config: Some(settings),
        provider_secrets: Some(secrets.to_string()),
        ..ProjectCallSmsConfigRecord::default()
    }
}

/// The server's settings when its SMS and its calls go out through its gateway at `url`.
pub fn servers_gateway(url: &str, secret: &str) -> ServerTelephonyConfig {
    let gateway = || {
        SentThrough::Other(Box::new(AlternativeProviderConfig {
            kind: TelephonyProviderKind::Gateway,
            base_url: url.to_owned(),
            api_key: secret.to_owned(),
            ..AlternativeProviderConfig::default()
        }))
    };
    ServerTelephonyConfig {
        sms: gateway(),
        calls: gateway(),
        gateway_secrets: vec![secret.to_owned()],
        ..ServerTelephonyConfig::default()
    }
}

/// The server's settings when both go out through its Twilio account, from `number`.
pub fn servers_twilio(account_sid: &str, auth_token: &str, number: &str) -> ServerTelephonyConfig {
    ServerTelephonyConfig {
        twilio: Some(TwilioAccount {
            owner: ProviderOwner::Server,
            account_sid: account_sid.to_owned(),
            auth_token: auth_token.to_owned(),
            numbers: TwilioNumbers {
                primary: Some(number.to_owned()),
                ..TwilioNumbers::default()
            },
            call_voice: None,
        }),
        ..ServerTelephonyConfig::default()
    }
}

/// The settings of [`project_config`] for one message, which is logged as `log-1`.
pub fn ready_for_message(
    provider: &str,
    settings: Value,
    secrets: &Value,
    is_call: bool,
) -> Result<AlternativeProviderConfig, String> {
    let saved = project_config(provider, settings, secrets);
    let config = project_call_sms_config_to_alternative_config(&saved)
        .ok_or_else(|| format!("no provider is named {provider}"))?;
    Ok(config.for_message(OutgoingMessage {
        is_call,
        public_url: PUBLIC_URL,
        log: Some(("log-1".to_owned(), "token-1")),
        ..OutgoingMessage::default()
    }))
}

/// The dispatcher of an installation that may send to servers of this machine.
pub fn loopback_dispatcher() -> AlternativeTelephonyDispatcher {
    AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    })
}

/// The dispatcher that asks the server at `base` instead of every provider, without waits.
pub fn dispatcher_asking(base: &str) -> Result<AlternativeTelephonyDispatcher, url::ParseError> {
    Ok(loopback_dispatcher().asking_instead(Url::parse(base)?))
}

/// An account with a provider.
pub struct ProviderAccount {
    pub provider: &'static str,
    pub settings: Value,
    pub secrets: Value,
    /// What it is asked for: an SMS (`false`), a call (`true`).
    pub channels: &'static [bool],
}

impl ProviderAccount {
    pub fn ready_for_message(&self, is_call: bool) -> Result<AlternativeProviderConfig, String> {
        ready_for_message(self.provider, self.settings.clone(), &self.secrets, is_call)
    }
}

/// An account with every provider that has an API of its own on the web.
pub fn provider_accounts() -> Result<Vec<ProviderAccount>, Unspecified> {
    const SMS: &[bool] = &[false];
    const CALLS: &[bool] = &[true];
    const BOTH: &[bool] = &[false, true];
    let account = |provider, settings, secrets, channels| ProviderAccount {
        provider,
        settings,
        secrets,
        channels,
    };
    let from = "+15550001111";
    let base64_key = STANDARD.encode("a key that is kept in base64");
    let aws =
        json!({ "region": "us-east-1", "accessKeyId": "AKIDEXAMPLE", "originationIdentity": from });
    let aws_key = json!({ "secretAccessKey": "aws-secret" });
    Ok(vec![
        account(
            "HTTP Template",
            json!({
                "url": "https://sms.example.com/custom",
                "bodyTemplate": r#"{"recipient":"{{to}}","text":"{{message}}","sender":"{{from}}"}"#,
            }),
            json!({}),
            BOTH,
        ),
        account("AWS End User Messaging", aws.clone(), aws_key.clone(), BOTH),
        account("Amazon SNS", aws, aws_key, SMS),
        account(
            "Telnyx",
            json!({ "fromNumber": from, "texmlApplicationId": "app-1" }),
            json!({ "apiKey": "telnyx-key" }),
            BOTH,
        ),
        account(
            "Vonage",
            json!({ "fromNumber": from, "apiKey": "key-1", "applicationId": "app-1" }),
            json!({ "apiSecret": "vonage-secret", "privateKey": vonage_private_key()? }),
            BOTH,
        ),
        account(
            "Plivo",
            json!({ "fromNumber": from, "authId": "MA1" }),
            json!({ "authToken": "plivo-token" }),
            BOTH,
        ),
        account(
            "Azure Communication Services",
            json!({ "fromNumber": from, "endpoint": "https://acme.communication.azure.com" }),
            json!({ "accessKey": base64_key.clone() }),
            BOTH,
        ),
        account(
            "Sinch",
            json!({ "fromNumber": from, "servicePlanId": "plan-1", "applicationKey": "key-1" }),
            json!({ "apiToken": "sinch-token", "applicationSecret": base64_key }),
            BOTH,
        ),
        account(
            "SIP Voice Gateway",
            json!({ "fromNumber": from, "gatewayUrl": "https://sip.example.com" }),
            json!({ "gatewaySecret": "gateway-secret" }),
            CALLS,
        ),
    ])
}

/// Saves an account with `provider` as `project`'s own: its ID.
pub async fn save_account(
    service: &PgService,
    project: &str,
    provider: &str,
    settings: Value,
    secrets: &Value,
) -> Result<String, BoxError> {
    let row: PgRow = json!({
        "projectId": project, "name": provider, "providerType": provider,
        "providerConfig": settings, "providerSecrets": secrets.to_string(),
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let table = find_pg_table("ProjectCallSMSConfig").ok_or("no table")?;
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let created = service.create(table, row, &root, Vec::new()).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(id.ok_or("no id")?.to_owned())
}

/// A page of a new `project` that called its new `user`: `page` is its row on the timeline.
pub async fn seed_page(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    page: Uuid,
) -> Result<(), sqlx::Error> {
    let policy = Uuid::new_v4();
    let execution = Uuid::new_v4();
    let execution_timeline = Uuid::new_v4();
    let user_log = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, true, NOW(), NOW(), 1)"#,
    )
    .bind(user)
    .bind(format!("oncall-{}@example.com", user.simple()))
    .bind(format!("user-{}", user.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary On-Call', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy)
    .bind(project)
    .bind(format!("ocp-{}", policy.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(execution)
    .bind(project)
    .bind(policy)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "projectId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(execution_timeline)
    .bind(project)
    .bind(execution)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log)
    .bind(project)
    .bind(user)
    .bind(execution)
    .bind(execution_timeline)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" (
               "_id", "projectId", "userId", "userNotificationLogId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "status", "statusMessage", "userNotificationEventType",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, 'Sent', 'Call placed', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(page)
    .bind(project)
    .bind(user)
    .bind(user_log)
    .bind(execution)
    .bind(execution_timeline)
    .execute(pool)
    .await?;
    Ok(())
}

/// The call's status and status message.
pub async fn call_status(
    pool: &PgPool,
    id: Uuid,
) -> Result<(Option<String>, Option<String>), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "status", "statusMessage" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("status")?, row.try_get("statusMessage")?))
}

/// The on-call page's status.
pub async fn page_status(pool: &PgPool, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?
        .try_get("status")
}

/// A call that pages somebody, through the account their project has with a provider.
pub struct PagedCall {
    _database: ou_testkit::TestPgDatabase,
    pub pool: PgPool,
    pub app: Router,
    /// The stand-in for the provider.
    pub provider: FakeServer,
    /// What the servers of the installation share.
    pub shared: Arc<dyn CacheBackend>,
    pub log: Uuid,
    pub page: Uuid,
    /// Empty until a test fills it: then the router answers a page by itself.
    pub keypad_answers: OnCallKeypadAnswersRelay,
    dispatcher: Arc<AlternativeTelephonyDispatcher>,
    account: ProjectCallSmsConfigRecord,
}

impl PagedCall {
    /// The call, of a project whose `provider` answers `answers`.
    pub async fn through(
        provider: &str,
        settings: Value,
        secrets: &Value,
        answers: Vec<Answer>,
    ) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let [project, user, page, log] = std::array::from_fn(|_| Uuid::new_v4());
        seed_page(&pool, project, user, page).await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let account = project_config(provider, settings.clone(), secrets);
        save_account(&service, &project.to_string(), provider, settings, secrets).await?;
        sqlx::query(
            r#"INSERT INTO "CallLog" (
                   "_id", "projectId", "toNumber", "callData", "status", "statusCallbackToken",
                   "userOnCallLogTimelineId", "providerType", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, '{}', 'Calling', $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(log)
        .bind(project)
        .bind(PAGED)
        .bind(CALL_TOKEN)
        .bind(page)
        .bind(provider)
        .execute(&pool)
        .await?;

        let provider = FakeServer::start(answers).await?;
        let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(16));
        let keypad_answers = OnCallKeypadAnswersRelay::default();
        let state = NotificationRouterState {
            alternative_dispatcher: Arc::new(dispatcher_asking(&provider.base)?),
            twilio_public_base_url: PUBLIC_URL.to_owned(),
            keypad_answers: keypad_answers.clone(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, Some(Arc::clone(&shared)));
        Ok(Some(Self {
            _database: database,
            pool,
            dispatcher: Arc::clone(&state.alternative_dispatcher),
            app: router(state),
            provider,
            shared,
            log,
            page,
            keypad_answers,
            account,
        }))
    }

    /// Has the provider call the person on call, for a page of these `steps`.
    pub async fn place(&self, steps: &[TwimlStep], language: &str) -> Result<(), BoxError> {
        let config = project_call_sms_config_to_alternative_config(&self.account)
            .ok_or("no provider")?
            .for_message(OutgoingMessage {
                is_call: true,
                public_url: PUBLIC_URL,
                log: Some((self.log.to_string(), CALL_TOKEN)),
                steps,
                language,
                ..OutgoingMessage::default()
            });
        self.dispatcher
            .dispatch(&config, PAGED, "Disk full on db-1.", true)
            .await?;
        Ok(())
    }

    pub async fn log_says(&self) -> Result<(Option<String>, Option<String>), sqlx::Error> {
        call_status(&self.pool, self.log).await
    }

    pub async fn page_says(&self) -> Result<Option<String>, sqlx::Error> {
        page_status(&self.pool, self.page).await
    }
}
