//! What an account's person is emailed of a change to it, asked as the dashboards ask for the
//! change - `PUT /api/user/:id` - of the CRUD routes over the server's hooks (Node's
//! `UserService.onUpdateSuccess`): the link that confirms a new address, or word that it is
//! taken; a changed password; an address a server admin moved, at both ends; and a profile an
//! admin changed. And what every email that warns an account's owner says of the request it is
//! about, whichever route sent it. The emails are read where the mail server would take them; the
//! ones that only tell of a change are looked for in the queue too, where a server that has one
//! writes them down with the change (#18860).

use async_trait::async_trait;
use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_auth::crypto_tokens::{generate_backup_codes, generate_totp_code, generate_totp_secret};
use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::{build_identity_router, IdentityAppState};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_cache::{AtomicCacheBackend as _, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::{generate_password_salt, hash_password};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::account_emails::{
    AccountEmailHooks, EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER, EMAIL_ADDRESS_CHANGED_BY_KEY,
};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::owed_emails::{OwedEmailsQueue, SEND_OWED_EMAIL_JOB};
use ou_notifications::NotificationAccountMailer;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("account-", "emails-", "secret");
const NEW_PASSWORD: &str = "a quiet harbour at dusk";

/// The emails handed to the mail server.
pub(super) type Sent = Arc<Mutex<Vec<EmailMessage>>>;

/// A mail server set up in the admin's settings, of a server whose emails can wait in `queue`.
#[derive(Debug, Default)]
struct Settings {
    queue: Option<PgPool>,
}

#[async_trait]
impl NotificationRecords for Settings {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn record_send_result(
        &self,
        _timeline_id: &str,
        _succeeded: bool,
        _status_message: &str,
    ) -> Result<bool, DbError> {
        Ok(true)
    }
}

#[async_trait]
impl EmailStore for Settings {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(Some(ServerEmailSettings {
            smtp_host: Some("smtp.example.com".to_string()),
            smtp_port: Some(587),
            smtp_from_email: Some("noreply@example.com".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }))
    }

    async fn create_email_log(&self, _row: &EmailLogRow) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
        Ok(())
    }

    fn owed_emails_queue(&self) -> Option<OwedEmailsQueue<'_>> {
        self.queue.as_ref().map(|pool| OwedEmailsQueue {
            pool,
            secret: SECRET,
            previous_secret: None,
        })
    }
}

#[derive(Debug, Clone)]
struct Outbox(Sent);

#[async_trait]
impl MailTransport for Outbox {
    fn provider_name(&self) -> &'static str {
        "Outbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Outbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// What sends the emails of a server that has a mail server, and the emails it was handed.
pub(super) fn mail_service() -> (Arc<MailService>, Sent) {
    let sent = Sent::default();
    (mail_through(Outbox(sent.clone())), sent)
}

/// The same, of a server whose emails can wait in the queue of `pool`.
pub(super) fn mail_service_with_queue(pool: &PgPool) -> (Arc<MailService>, Sent) {
    let sent = Sent::default();
    let queue = Some(pool.clone());
    let mail = mail_of(Settings { queue }, Outbox(sent.clone()));
    (mail, sent)
}

/// What sends the emails of a server whose mail server is `transports`.
pub(super) fn mail_through(transports: impl MailTransports + 'static) -> Arc<MailService> {
    mail_of(Settings::default(), transports)
}

fn mail_of(settings: Settings, transports: impl MailTransports + 'static) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(settings),
        Arc::new(transports),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.example.com/admin".to_string(),
    ))
}

/// The `emails` a change sends, in order of whom they go to. One more than that would be handed
/// back with them.
pub(super) async fn emails_sent(sent: &Sent, emails: usize) -> Vec<EmailMessage> {
    // They are sent once the change is answered.
    for _ in 0..200 {
        if sent.lock().len() >= emails {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut sent = std::mem::take(&mut *sent.lock());
    sent.sort_by(|one, other| one.to.cmp(&other.to));
    assert_eq!(
        sent.len(),
        emails,
        "{:?}",
        sent.iter()
            .map(|email| (&email.to, &email.subject))
            .collect::<Vec<_>>()
    );
    sent
}

/// The emails that wait in the queue of `pool`, sent as the worker sends them: `emails` of them,
/// and none went out before.
pub(super) async fn queued_emails_sent(
    (pool, mail, sent): (&PgPool, &MailService, &Sent),
    emails: usize,
) -> TestResult<Vec<EmailMessage>> {
    emails_sent(sent, 0).await;
    let mut jobs: Vec<Value> = Vec::new();
    for _ in 0..200 {
        // One may wait to be let go until the request is answered.
        let due: Vec<Value> = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1 AND "available_at" <= now()
               RETURNING "payload""#,
        )
        .bind(SEND_OWED_EMAIL_JOB)
        .fetch_all(pool)
        .await?;
        jobs.extend(due);
        if jobs.len() >= emails {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for job in &jobs {
        assert_eq!(mail.send_owed_email_of(job).await?, 1);
    }
    Ok(emails_sent(sent, emails).await)
}

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    /// What OneUptime itself writes with, SCIM among it: the same hooks as the routes'.
    service: PgService,
    cache: Arc<LocalCacheBackend>,
    resolver: Arc<PgAuthResolver>,
    mail: Arc<MailService>,
    sent: Sent,
}

/// Somebody signed in.
struct Person {
    id: String,
    session: String,
    token: String,
}

async fn world() -> TestResult<Option<World>> {
    world_with(|_| mail_service()).await
}

/// A server that sends its emails with what `mail` makes of its database.
async fn world_with(
    mail: impl FnOnce(&PgPool) -> (Arc<MailService>, Sent),
) -> TestResult<Option<World>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let hook_cache: Arc<dyn HookCache> = cache.clone();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(hook_cache),
    )?;
    let (mail, sent) = mail(&pool);
    let emails = AccountEmailHooks::with_mail_service(Arc::clone(&mail));
    hooks.register_additional("User", Arc::new(emails))?;
    let resolver = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    ));
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service_config = PgServiceConfig {
        encryption_secret: SECRET.to_string(),
        hooks,
        ..PgServiceConfig::default()
    };
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: executor.clone(),
        auth_resolver: resolver.clone(),
        service_config: service_config.clone(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(World {
        _db: db,
        pool,
        app,
        service: PgService::new(executor, service_config),
        cache,
        resolver,
        mail,
        sent,
    }))
}

impl World {
    /// Somebody signed in, who has just confirmed it's them: named `name`, with a password or
    /// none yet.
    async fn person(
        &self,
        name: &str,
        (is_master_admin, has_password): (bool, bool),
    ) -> TestResult<Person> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password", "isMasterAdmin", "isBlocked", "isEmailVerified", "timezone")
               VALUES ($1::uuid, 1, $2, $2 || '@example.com', $1, CASE WHEN $4 THEN 'stored' END, $3, false, true, 'Europe/London')"#,
        )
        .bind(&id)
        .bind(name)
        .bind(is_master_admin)
        .bind(has_password)
        .execute(&self.pool)
        .await?;
        let session = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
            VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
        )
        .bind(&session)
        .bind(&id)
        .execute(&self.pool)
        .await?;
        let now = chrono::Utc::now();
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: id.clone(),
                email: format!("{name}@example.com"),
                name: name.to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.clone(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            now.timestamp() - 1,
            900,
        );
        let person = Person { id, session, token };
        let confirmed = json!({ "userId": person.id, "confirmedAt": now.timestamp_millis() });
        self.cache
            .set(
                &format!("reauthentication:confirmed:{}", person.session),
                confirmed.to_string(),
                Duration::from_secs(600),
            )
            .await?;
        Ok(person)
    }

    /// Turns two-factor authentication on for `whose` account, whose password is `NEW_PASSWORD`
    /// now, and hands back two backup codes it has, as they were shown.
    async fn two_factor_with_backup_codes(&self, whose: &Person) -> TestResult<Vec<String>> {
        let salt = generate_password_salt();
        sqlx::query(
            r#"UPDATE "User" SET "enableTwoFactorAuth" = true, "password" = $2, "passwordSalt" = $3
               WHERE "_id" = $1::uuid"#,
        )
        .bind(&whose.id)
        .bind(hash_password(NEW_PASSWORD, &salt, SECRET)?)
        .bind(&salt)
        .execute(&self.pool)
        .await?;
        let mut shown = Vec::new();
        for (code, hash) in generate_backup_codes(&whose.id, SECRET).into_iter().take(2) {
            sqlx::query(
                r#"INSERT INTO "UserTwoFactorBackupCode" ("userId", "codeHash", "version")
                   VALUES ($1::uuid, $2, 1)"#,
            )
            .bind(&whose.id)
            .bind(hash)
            .execute(&self.pool)
            .await?;
            shown.push(code);
        }
        Ok(shown)
    }

    /// `by` saves `data` on `whose` account, and the `emails` it sends are handed back.
    async fn saves(
        &self,
        by: &Person,
        whose: &Person,
        data: Value,
        emails: usize,
    ) -> TestResult<Vec<EmailMessage>> {
        self.asks(by, whose, json!({ "data": data }), emails).await
    }

    /// The same, of a request whose whole body is `body`.
    async fn asks(
        &self,
        by: &Person,
        whose: &Person,
        body: Value,
        emails: usize,
    ) -> TestResult<Vec<EmailMessage>> {
        let (status, answer) = self.request(by, whose, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(emails_sent(&self.sent, emails).await)
    }

    /// What `by` is answered on writing `body` to `whose` account.
    async fn request(
        &self,
        by: &Person,
        whose: &Person,
        body: Value,
    ) -> TestResult<(StatusCode, String)> {
        let request = Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/user/{}", whose.id))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", by.token))
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// OneUptime itself moves `whose` account to `address`, naming `changer` as who did, and the
    /// two emails of it are handed back.
    async fn moves(
        &self,
        whose: &Person,
        address: &str,
        changer: Option<&str>,
    ) -> TestResult<Vec<EmailMessage>> {
        let mut update = UpdateBy::by_id(
            Uuid::parse_str(&whose.id)?,
            PgRow::from_iter([("email".to_string(), json!(address))]),
            InteractionProps::root(),
        );
        if let Some(changer) = changer {
            update
                .misc_data_props
                .insert(EMAIL_ADDRESS_CHANGED_BY_KEY.to_string(), json!(changer));
        }
        let users = find_table("User").ok_or("no User table")?;
        assert_eq!(self.service.update_by(users, update).await?, 1);
        Ok(emails_sent(&self.sent, 2).await)
    }

    /// The routes of the sign-in pages, and those of the profile's own, over the same database
    /// and mail server.
    fn other_routes(&self) -> TestResult<(Router, Router)> {
        let mailer =
            NotificationAccountMailer::new((*self.mail).clone(), "https://oneuptime.example.com");
        let mailer = Arc::new(mailer);
        let mut config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, SECRET);
        // Everybody who signs up then proves their address by email.
        config.is_billing_enabled = true;
        let store = PgIdentityStore::new(self.pool.clone(), &config);
        let identity = IdentityAppState::new(
            config,
            Arc::new(store),
            Arc::new(InMemoryChallengeStore::default()),
            Arc::new(SsrfGuardedOidcHttpFetcher::default()),
        )?
        .with_mailer(mailer.clone());
        let config = CoreDomainConfig {
            encryption_secret: SECRET.to_string(),
            ..CoreDomainConfig::default()
        };
        let store = PgCoreStore::new(self.pool.clone()).with_encryption_secret(SECRET);
        let mut core = CoreDomainState::with_refusing_providers(
            config,
            self.resolver.clone(),
            Arc::new(store),
            self.cache.clone(),
            &EnvSource::default(),
        );
        core.account_mailer = mailer;
        Ok((
            build_identity_router(Arc::new(identity)),
            build_router(Arc::new(core)),
        ))
    }

    async fn text<T>(&self, sql: &str, id: &str) -> TestResult<T>
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres>
            + sqlx::Type<sqlx::Postgres>
            + Send
            + Unpin
            + 'static,
    {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }
}

async fn a_new_address_is_emailed_its_link_or_that_it_is_taken(world: &World) -> TestResult {
    let rosa = world.person("rosa", (false, true)).await?;
    world.person("ivan", (false, true)).await?;
    let sent = world
        .saves(&rosa, &rosa, json!({ "email": "rosa@new.example.com" }), 1)
        .await?;
    let email = &sent[0];
    let token: String = world
        .text(
            r#"SELECT "token"::text FROM "EmailVerificationToken" WHERE "userId" = $1::uuid AND "email" = 'rosa@new.example.com'"#,
            &rosa.id,
        )
        .await?;
    assert_eq!(
        (email.to.as_str(), email.subject.as_str()),
        (
            "rosa@new.example.com",
            "Confirm your new OneUptime email address"
        )
    );
    assert!(
        email
            .html
            .contains(&format!("http://localhost/accounts/verify-email/{token}")),
        "the email carries the link"
    );
    let still: String = world
        .text(
            r#"SELECT "email" FROM "User" WHERE "_id" = $1::uuid"#,
            &rosa.id,
        )
        .await?;
    assert_eq!(still, "rosa@example.com");

    // Another account's address is told so, and is handed no link.
    let sent = world
        .saves(&rosa, &rosa, json!({ "email": "ivan@example.com" }), 1)
        .await?;
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        (
            "ivan@example.com",
            "This address already has a OneUptime account"
        )
    );
    assert!(!sent[0].html.contains("verify-email"));
    Ok(())
}

/// Every address a person asks to move to is emailed, so the sixth within an hour is refused, and
/// nothing goes to it.
async fn a_sixth_new_address_within_an_hour_is_not_emailed(world: &World) -> TestResult {
    let asker = world.person("asker", (false, true)).await?;
    for nth in 1..=5 {
        let new_address = json!({ "email": format!("asker@new-{nth}.example.com") });
        world.saves(&asker, &asker, new_address, 1).await?;
    }
    let sixth = json!({ "data": { "email": "asker@new-6.example.com" } });
    let (status, answer) = world.request(&asker, &asker, sixth).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    emails_sent(&world.sent, 0).await;
    Ok(())
}

async fn a_changed_password_is_told_to_its_person_and_a_first_one_is_not(
    world: &World,
) -> TestResult {
    let owner = world.person("owner", (false, true)).await?;
    let password = json!({ "password": NEW_PASSWORD });
    let sent = world.saves(&owner, &owner, password.clone(), 1).await?;
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        ("owner@example.com", "Password Changed.")
    );
    assert!(sent[0].html.contains("/accounts/forgot-password"));
    assert!(sent[0].html.contains("If this was you"));
    assert!(!sent[0].html.contains(NEW_PASSWORD));

    // When a server admin changes another account's password, the email says an administrator
    // changed it and omits "If this was you".
    let admin = world.person("pwadmin", (true, true)).await?;
    let by_admin = world
        .saves(
            &admin,
            &owner,
            json!({ "password": "Admin-Reset-Password-1" }),
            1,
        )
        .await?;
    assert_eq!(
        (by_admin[0].to.as_str(), by_admin[0].subject.as_str()),
        ("owner@example.com", "Password Changed.")
    );
    assert!(by_admin[0]
        .html
        .contains("An administrator just changed the password"));
    assert!(!by_admin[0].html.contains("If this was you"));

    let invited = world.person("invited", (false, false)).await?;
    world.saves(&invited, &invited, password, 0).await?;
    Ok(())
}

async fn an_address_and_a_profile_a_server_admin_changed_are_told_to_their_person(
    world: &World,
) -> TestResult {
    let admin = world.person("admin", (true, true)).await?;
    let mila = world.person("mila", (false, true)).await?;
    let moved = json!({ "email": "mila@new.example.org" });
    let sent = world.saves(&admin, &mila, moved, 2).await?;
    let (left, reached) = (&sent[0], &sent[1]);
    assert_eq!(
        (left.to.as_str(), left.subject.as_str()),
        (
            "mila@example.com",
            "Your OneUptime email address was changed"
        )
    );
    // Where it went is masked: the old mailbox may be read by somebody else by now.
    assert!(left.html.contains("m•••@n•••.org") && !left.html.contains("mila@new.example.org"));
    assert_eq!(
        (reached.to.as_str(), reached.subject.as_str()),
        (
            "mila@new.example.org",
            "Verify the new email address of your OneUptime account"
        )
    );
    let is_verified: bool = world
        .text(
            r#"SELECT "isEmailVerified" FROM "User" WHERE "_id" = $1::uuid"#,
            &mila.id,
        )
        .await?;
    assert!(!is_verified);

    // Which fields of a profile changed, and by whom - never what they hold.
    let profile = json!({ "name": "Ludmila", "timezone": "Europe/London" });
    let sent = world.saves(&admin, &mila, profile, 1).await?;
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        (
            "mila@new.example.org",
            "Your profile was updated by an administrator"
        )
    );
    assert!(sent[0].html.contains("<strong>Name</strong>"));
    assert!(sent[0].html.contains("admin@example.com"));
    assert!(!sent[0].html.contains("Ludmila") && !sent[0].html.contains("Timezone"));
    // An admin's own profile, and a save that changes nothing, are told to nobody.
    world
        .saves(&admin, &admin, json!({ "name": "Root" }), 0)
        .await?;
    world
        .saves(&admin, &mila, json!({ "name": "Ludmila" }), 0)
        .await?;
    Ok(())
}

/// Who moved an address is named, by role, in both emails of it: to the address the account left,
/// and to the one it moved to. Only OneUptime's own write says who that was: a request that says
/// it is told of as its caller's.
async fn who_moved_an_address_is_named_by_role_whatever_the_request_says(
    world: &World,
) -> TestResult {
    let admin = world.person("changer", (true, true)).await?;
    let nora = world.person("nora", (false, true)).await?;
    let blaming = |address: &str| {
        json!({
            "data": { "email": address },
            "miscDataProps": {
                EMAIL_ADDRESS_CHANGED_BY_KEY: EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER,
            },
        })
    };
    let provider = Some(EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER);
    for (sent, (left, left_says), (reached, reached_says), blames_the_provider) in [
        // SCIM, naming the identity provider.
        (
            world.moves(&nora, "nora@one.example.com", provider).await?,
            (
                "nora@example.com",
                "identity provider changed the email address of your OneUptime account",
            ),
            (
                "nora@one.example.com",
                "identity provider made this the email address of your OneUptime account",
            ),
            true,
        ),
        // A server admin's requests, blaming it: of somebody else's address, and of their own.
        (
            world
                .asks(&admin, &nora, blaming("nora@two.example.com"), 2)
                .await?,
            (
                "nora@one.example.com",
                "A server admin changed the email address of your OneUptime account",
            ),
            (
                "nora@two.example.com",
                "A server admin made this the email address of your OneUptime account",
            ),
            false,
        ),
        (
            world
                .asks(&admin, &admin, blaming("changer@two.example.com"), 2)
                .await?,
            (
                "changer@example.com",
                "If this was you, there is nothing else to do",
            ),
            (
                "changer@two.example.com",
                "You made this the email address of your OneUptime account",
            ),
            false,
        ),
        // Another write of OneUptime's, naming nobody.
        (
            world.moves(&nora, "nora@three.example.com", None).await?,
            (
                "nora@two.example.com",
                "The email address of your OneUptime account was changed",
            ),
            (
                "nora@three.example.com",
                "This is now the email address of your OneUptime account",
            ),
            false,
        ),
    ] {
        for (address, says) in [(left, left_says), (reached, reached_says)] {
            let email = sent
                .iter()
                .find(|email| email.to == address)
                .ok_or_else(|| format!("no email went to {address}"))?;
            assert!(email.html.contains(says), "{address}: {}", email.html);
            assert_eq!(
                email.html.contains("identity provider"),
                blames_the_provider,
                "{address}"
            );
        }
    }
    Ok(())
}

async fn verifying_email_via_user_update_seeds_default_notification_settings(
    world: &World,
) -> TestResult {
    let admin = world.person("verify-admin", (true, true)).await?;
    let member = world.person("verify-member", (false, true)).await?;
    sqlx::query(r#"UPDATE "User" SET "isEmailVerified" = false WHERE "_id" = $1::uuid"#)
        .bind(&member.id)
        .execute(&world.pool)
        .await?;
    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Verify Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("verify-proj-{project_id}"))
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Ops', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ops-{team_id}"))
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (gen_random_uuid(), 1, $1, $2, $3::uuid, true)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(&member.id)
    .execute(&world.pool)
    .await?;
    for table in ["IncidentSeverity", "AlertSeverity"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "color", "order")
               VALUES (1, $1, 'Critical', 'critical', '#dc2626', 1), (1, $1, 'Minor', 'minor', '#dc2626', 2)"#
        )))
        .bind(project_id)
        .execute(&world.pool)
        .await?;
    }

    world
        .saves(&admin, &member, json!({ "isEmailVerified": true }), 0)
        .await?;

    let email_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserEmail" WHERE "projectId" = $1 AND "userId" = $2::uuid AND "isVerified" = true"#,
    )
    .bind(project_id)
    .bind(&member.id)
    .fetch_one(&world.pool)
    .await?;
    let rule_rows: (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(COALESCE("incidentSeverityId", "alertSeverityId")), COUNT(*)
           FROM "UserNotificationRule" WHERE "projectId" = $1 AND "userId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&member.id)
    .fetch_one(&world.pool)
    .await?;
    let setting_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&member.id)
    .fetch_one(&world.pool)
    .await?;
    let reminder_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserOnCallShiftReminder" WHERE "projectId" = $1 AND "userId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&member.id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(email_rows, 1);
    // In both severities of each kind, for incidents, alerts and their episodes, and the two
    // shift rules.
    assert_eq!(rule_rows, (8, 10));
    assert_eq!(setting_rows, 55);
    assert_eq!(reminder_rows, 1);
    Ok(())
}

#[tokio::test]
async fn an_accounts_person_is_emailed_what_changed_of_it() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    a_new_address_is_emailed_its_link_or_that_it_is_taken(&world).await?;
    a_sixth_new_address_within_an_hour_is_not_emailed(&world).await?;
    a_changed_password_is_told_to_its_person_and_a_first_one_is_not(&world).await?;
    an_address_and_a_profile_a_server_admin_changed_are_told_to_their_person(&world).await?;
    who_moved_an_address_is_named_by_role_whatever_the_request_says(&world).await?;
    verifying_email_via_user_update_seeds_default_notification_settings(&world).await
}

/// What `by`'s browser is answered on sending `body` to `uri` of `app`.
async fn browser_asks(
    by: &Person,
    app: &Router,
    (method, uri): (Method, &str),
    body: Value,
) -> TestResult<(StatusCode, String)> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", by.token))
        .header("x-forwarded-for", "203.0.113.24")
        .header(
            "user-agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
        )
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let answer = response.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&answer).into_owned()))
}

/// The one email a request of `by`'s browser sends, `body` to `uri` of `app`.
async fn email_of(
    (world, by): (&World, &Person),
    app: &Router,
    asked: (Method, &str),
    body: Value,
) -> TestResult<EmailMessage> {
    let uri = asked.1;
    let (status, answer) = browser_asks(by, app, asked, body).await?;
    assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
    let mut sent = emails_sent(&world.sent, 1).await;
    Ok(sent.pop().ok_or("no email")?)
}

/// What tells an account's owner of a change is in the queue once the change is there, whichever
/// route made it, and goes out once: a mail server that is away then, or a server that ends right
/// after, keeps nobody from hearing of it. A change that is refused tells nobody.
#[tokio::test]
async fn what_tells_an_owner_of_a_change_is_queued_with_the_change() -> TestResult {
    let Some(world) = world_with(mail_service_with_queue).await? else {
        return Ok(());
    };
    let (_, core) = world.other_routes()?;
    let queue = (&world.pool, &*world.mail, &world.sent);
    let admin = world.person("admin", (true, true)).await?;
    let zoe = world.person("zoe", (false, true)).await?;
    let codes = world.two_factor_with_backup_codes(&zoe).await?;
    // An app of hers: a second step is asked only of whoever has something to answer it with.
    sqlx::query(
        r#"INSERT INTO "UserTotpAuth" ("version", "userId", "name", "twoFactorSecret", "twoFactorOtpUrl", "isVerified")
           VALUES (1, $1::uuid, 'Phone', $2, 'otpauth://totp/x', true)"#,
    )
    .bind(&zoe.id)
    .bind(generate_totp_secret())
    .execute(&world.pool)
    .await?;
    let (profile, password) = (
        format!("/api/user/{}", zoe.id),
        format!("/api/user/{}/set-password", zoe.id),
    );
    let itsyou = "/api/user/reauthentication";
    let wrong_code = json!({ "password": NEW_PASSWORD, "backupCode": "not one of hers" });
    let right_code = json!({ "password": NEW_PASSWORD, "backupCode": codes[0] });
    let wrong_password = json!({ "password": "not hers" });

    // Refused: another account has the address, and the code is nobody's.
    let taken = json!({ "data": { "email": "admin@example.com" } });
    for (by, app, asked, body) in [
        (&admin, &world.app, (Method::PUT, profile.as_str()), taken),
        (&zoe, &core, (Method::POST, itsyou), wrong_code),
    ] {
        let (status, answer) = browser_asks(by, app, asked, body).await?;
        assert!(status.is_client_error(), "{status}: {answer}");
        queued_emails_sent(queue, 0).await?;
    }

    for (by, app, asked, body, subject) in [
        (
            &admin,
            &world.app,
            (Method::PUT, profile.as_str()),
            json!({ "data": { "name": "Zoe of the Harbour" } }),
            "Your profile was updated by an administrator",
        ),
        (
            &zoe,
            &core,
            (Method::POST, itsyou),
            right_code,
            "A backup code was used to confirm it's you in your OneUptime account",
        ),
        (
            &zoe,
            &core,
            (Method::POST, "/api/user-two-factor-backup-code/generate"),
            json!({}),
            "Your OneUptime two factor backup codes were replaced",
        ),
        (
            &admin,
            &core,
            (Method::POST, password.as_str()),
            json!({ "password": "another quiet harbour" }),
            "Password Changed.",
        ),
    ] {
        let (status, answer) = browser_asks(by, app, asked, body).await?;
        assert_eq!(status, StatusCode::OK, "{subject}: {answer}");
        let sent = queued_emails_sent(queue, 1).await?;
        assert_eq!(
            (sent[0].to.as_str(), sent[0].subject.as_str()),
            ("zoe@example.com", subject)
        );
        if subject == "Password Changed." {
            assert!(
                sent[0]
                    .html
                    .contains("An administrator just changed the password"),
                "{}",
                sent[0].html
            );
            assert!(!sent[0].html.contains("If this was you"));
        }
    }

    // The link that verifies a new address goes at once. What tells the old one waits.
    let moved = json!({ "data": { "email": "zoe@new.example.org" } });
    let link = (Method::PUT, profile.as_str());
    let link = email_of((&world, &admin), &world.app, link, moved).await?;
    assert_eq!(link.to, "zoe@new.example.org");
    let sent = queued_emails_sent(queue, 1).await?;
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        (
            "zoe@example.com",
            "Your OneUptime email address was changed"
        )
    );

    // Two people whose sessions end after five wrong passwords: the second has had three such
    // emails today, so the one queued with the end of the session is taken back.
    for (name, already_today, emails) in [("max", 0, 1), ("mia", 3, 0)] {
        let person = world.person(name, (false, true)).await?;
        let counted = format!("reauthentication:signed-out-emails:{}", person.id);
        let a_day = Duration::from_secs(24 * 60 * 60);
        for _ in 0..already_today {
            world.cache.increment_with_expiry(&counted, a_day).await?;
        }
        for attempt in 1..=5 {
            let asked = (Method::POST, itsyou);
            let (status, answer) =
                browser_asks(&person, &core, asked, wrong_password.clone()).await?;
            let expected = match attempt {
                5 => StatusCode::UNAUTHORIZED,
                _ => StatusCode::BAD_REQUEST,
            };
            assert_eq!(status, expected, "{name}: {answer}");
        }
        let sent = queued_emails_sent(queue, emails).await?;
        let subjects: Vec<&str> = sent.iter().map(|email| email.subject.as_str()).collect();
        let told = ["A session of your OneUptime account was signed out"];
        assert_eq!(subjects, told[..emails], "{name}");
    }
    let mut waiting = 1_i64;
    for _ in 0..200 {
        let jobs = r#"SELECT count(*) FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#;
        waiting = world.text(jobs, SEND_OWED_EMAIL_JOB).await?;
        if waiting == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(waiting, 0);
    Ok(())
}

/// Whoever is told of a request - somebody signed up with their address, asked to move an account
/// to it, moved theirs away, changed its password or made its backup codes - tells a stranger's
/// from their own by when it was made, from which address and on which device. Every email of the
/// kind is asked for here as its page asks for it: a new one is added to the list.
#[tokio::test]
async fn an_email_that_warns_an_owner_says_when_and_from_where() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let (identity, core) = world.other_routes()?;
    let zoe = world.person("zoe", (false, true)).await?;
    world.person("max", (false, true)).await?;
    // They chose neither a time zone nor a clock.
    sqlx::query(r#"UPDATE "User" SET "timezone" = NULL"#)
        .execute(&world.pool)
        .await?;
    let secret = generate_totp_secret();
    let authenticator: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserTotpAuth" ("version", "userId", "name", "twoFactorSecret", "twoFactorOtpUrl", "isVerified")
           VALUES (1, $1::uuid, 'Phone', $2, 'otpauth://totp/x', false) RETURNING "_id""#,
    )
    .bind(&zoe.id)
    .bind(&secret)
    .fetch_one(&world.pool)
    .await?;
    let profile = format!("/api/user/{}", zoe.id);
    let profile = (Method::PUT, profile.as_str());
    let asking = (&world, &zoe);

    let sign_up = json!({
        "data": { "email": "zoe@example.com", "password": NEW_PASSWORD, "name": "Somebody" },
    });
    let signed_up = (Method::POST, "/api/identity/signup");
    let signed_up = email_of(asking, &identity, signed_up, sign_up).await?;
    let taken = json!({ "data": { "email": "max@example.com" } });
    let taken = email_of(asking, &world.app, profile.clone(), taken).await?;
    let confirm = json!({ "data": { "email": "zoe@new.example.org" } });
    let confirm = email_of(asking, &world.app, profile.clone(), confirm).await?;
    let link: String = world
        .text(
            r#"SELECT "token"::text FROM "EmailVerificationToken" WHERE "userId" = $1::uuid AND "email" = 'zoe@new.example.org'"#,
            &zoe.id,
        )
        .await?;
    let confirmed = (Method::POST, "/api/identity/verify-email");
    let moved = email_of(asking, &identity, confirmed, json!({ "token": link })).await?;
    let now = u64::try_from(chrono::Utc::now().timestamp())?;
    let code = json!({ "id": authenticator, "code": generate_totp_code(&secret, now)? });
    let validated = (Method::POST, "/api/user-totp-auth/validate");
    let created = email_of(asking, &core, validated, code).await?;
    let again = (Method::POST, "/api/user-two-factor-backup-code/generate");
    let replaced = email_of(asking, &core, again, json!({})).await?;
    let codes = world.two_factor_with_backup_codes(&zoe).await?;
    let confirms = |code: &str| {
        let itsyou = (Method::POST, "/api/user/reauthentication");
        let proof = json!({ "password": NEW_PASSWORD, "backupCode": code });
        email_of(asking, &core, itsyou, proof)
    };
    let spent = confirms(&codes[0]).await?;
    // The one of these that is written in its reader's language.
    let german = r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = $1::uuid"#;
    sqlx::query(german)
        .bind(&zoe.id)
        .execute(&world.pool)
        .await?;
    let spent_in_german = confirms(&codes[1]).await?;
    // The last one: a new password signs its person out everywhere.
    let password = json!({ "data": { "password": NEW_PASSWORD } });
    let password = email_of(asking, &world.app, profile, password).await?;

    let now = chrono::Utc::now();
    let minutes: Vec<String> = (0..10)
        .map(|ago| now - chrono::Duration::minutes(ago))
        .map(|at| at.format("%b %-d, %Y, %-I:%M %p UTC").to_string())
        .collect();
    let two_factor_page = "https://oneuptime.example.com/dashboard/user-profile/two-factor-auth";
    for (email, to, subject, says) in [
        (
            &signed_up,
            "zoe@example.com",
            "You already have a OneUptime account",
            &["Details of the sign-up:"][..],
        ),
        (
            &taken,
            "max@example.com",
            "This address already has a OneUptime account",
            &[],
        ),
        (
            &confirm,
            "zoe@new.example.org",
            "Confirm your new OneUptime email address",
            &[],
        ),
        (
            &moved,
            "zoe@example.com",
            "Your OneUptime email address was changed",
            &[
                "z•••@n•••.org",
                "someone who was signed in to your account moved it to an address of their own",
            ],
        ),
        (
            &created,
            "zoe@new.example.org",
            "Backup codes were created for your OneUptime account",
            &[two_factor_page],
        ),
        (
            &replaced,
            "zoe@new.example.org",
            "Your OneUptime two factor backup codes were replaced",
            &[two_factor_page, "Manage two factor authentication"],
        ),
        (
            &spent,
            "zoe@new.example.org",
            "A backup code was used to confirm it's you in your OneUptime account",
            &[two_factor_page],
        ),
        (
            &password,
            "zoe@new.example.org",
            "Password Changed.",
            &["/accounts/forgot-password"],
        ),
    ] {
        assert_eq!((email.to.as_str(), email.subject.as_str()), (to, subject));
        let html = &email.html;
        assert!(
            minutes.iter().any(|minute| html.contains(minute.as_str())),
            "{subject}: when? {html}"
        );
        for said in ["203.0.113.24", "Chrome 130 on macOS"].iter().chain(says) {
            assert!(html.contains(said), "{subject}: {said}? {html}");
        }
    }
    assert_eq!(
        spent_in_german.subject,
        "Mit einem Backup-Code Ihres OneUptime-Kontos wurde bestätigt, dass Sie es sind"
    );
    // Whoever reads the mailbox an account left may be somebody else by now.
    assert!(!moved.html.contains("zoe@new.example.org"));
    Ok(())
}
