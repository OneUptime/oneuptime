//! The email a person gets when their saved sign-in settings are cleared (#9818, #9820,
//! #9991), on PostgreSQL, as Node sent it: each clear the Dashboards make - a project owner's
//! of one member or of all they may clear, a master admin's of one person or of everyone
//! the server's SSO requirement covers - queues `SignInSettingsCleared:SendEmail` for each
//! person it removed something from, and a worker sends Node's email once. An owner clears
//! only the people Node's rule lets them clear.

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::{generate_password_salt, hash_password};
use ou_db_pg::{
    AuditEmitter, AuditEvent, PgService, PgServiceConfig, SignInSettingsClearedAudit,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_i18n::dates::{Clock, DateShape};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_testkit::or_skip;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline,
};
use ou_workers::executors::sign_in_settings_cleared::{
    read_sign_in_now, send_sign_in_settings_cleared_email, SignInNow, SignInSettingsClearedEmail,
    SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB,
};
use ou_workers::node_dates::date_in_timezone;
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_executors, ExecutorDeps, JobProcessOutcome, PgQueueBackend, WorkerConfig,
    WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Res<T> = Result<T, Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "sign-in-settings-cleared-pg-jwt-secret";
const ENCRYPTION_SECRET: &str = "sign-in-settings-cleared-pg-enc-secret";
const PASSWORD: &str = "the owner's and the master admin's own passphrase";

/// How many times the queue tries an email.
const TRIES: i32 = 5;

const PROJECT_A: &str = "a1000000-0000-4000-8000-000000000001";
const PROJECT_B: &str = "b1000000-0000-4000-8000-000000000001";
const PROJECT_C: &str = "c1000000-0000-4000-8000-000000000001";
const TEAM_A: &str = "a2000000-0000-4000-8000-000000000001";
const TEAM_B: &str = "b2000000-0000-4000-8000-000000000001";
const TEAM_C: &str = "c2000000-0000-4000-8000-000000000001";

const MASTER: &str = "0a000000-0000-4000-8000-000000000001";
const OWNER: &str = "0b000000-0000-4000-8000-000000000001";
/// In project A only, with every kind of sign-in saved.
const MEMBER: &str = "0c000000-0000-4000-8000-000000000001";
/// In projects A and B, both the owner's and both managing sign-in with SSO.
const SHARED: &str = "0d000000-0000-4000-8000-000000000001";
/// In project A, and in project C, which another organization owns.
const ELSEWHERE: &str = "0e000000-0000-4000-8000-000000000001";
/// Invited to project A, the invitation not accepted.
const INVITED: &str = "0f000000-0000-4000-8000-000000000001";

fn id(text: &str) -> Res<Uuid> {
    Ok(Uuid::parse_str(text)?)
}

/// A mail server that keeps what it is handed, or refuses it while told to.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
    is_refusing: AtomicBool,
}

#[derive(Debug)]
struct Transports(Arc<Mailbox>);

#[async_trait]
impl MailTransport for Transports {
    fn provider_name(&self) -> &'static str {
        "SignInSettingsClearedTestMailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.0.is_refusing.load(Ordering::SeqCst) {
            return Err(EmailError::Smtp {
                response_code: Some(452),
                response: "452 4.3.1 Mailbox busy, try later".to_string(),
                message: "Mailbox busy, try later".to_string(),
                refused_inline_images: false,
            });
        }
        self.0.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Transports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Transports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Transports(Arc::clone(&self.0)))
    }
}

/// An audit log that keeps the clears it is told of.
#[derive(Debug, Default)]
struct AuditLog {
    cleared: Mutex<Vec<SignInSettingsClearedAudit>>,
}

#[async_trait]
impl AuditEmitter for AuditLog {
    async fn emit_audit(&self, _event: AuditEvent) {}

    async fn record_sign_in_settings_cleared(&self, events: &[SignInSettingsClearedAudit]) {
        self.cleared.lock().extend_from_slice(events);
    }
}

struct Harness {
    app: Router,
    owner: String,
    master: String,
    worker: ExecutorDeps,
    mailbox: Arc<Mailbox>,
    audit: Arc<AuditLog>,
}

async fn seed(pool: &PgPool) -> TestResult {
    let secret_hash = |plain: &str| -> Res<(String, String)> {
        let salt = generate_password_salt();
        Ok((hash_password(plain, &salt, ENCRYPTION_SECRET)?, salt))
    };
    for (user, email, is_master, language, timezone) in [
        (MASTER, "master@acme.test", true, None, None),
        (OWNER, "owner@acme.test", false, None, None),
        (
            MEMBER,
            "member@acme.test",
            false,
            Some("de"),
            Some("Asia/Kolkata"),
        ),
        (SHARED, "shared@acme.test", false, None, None),
        (ELSEWHERE, "elsewhere@acme.test", false, None, None),
        (INVITED, "invited@acme.test", false, None, None),
    ] {
        let (hash, salt) = secret_hash(PASSWORD)?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "passwordSalt",
               "isEmailVerified", "isMasterAdmin", "isBlocked", "enableTwoFactorAuth",
               "language", "timezone", "clockFormat", "version")
               VALUES ($1, $2, $2, $3, $4, $5, true, $6, false, false, $7, $8, '24-hour', 1)"#,
        )
        .bind(id(user)?)
        .bind(email)
        .bind(format!("user-{user}"))
        .bind(hash)
        .bind(salt)
        .bind(is_master)
        .bind(language)
        .bind(timezone)
        .execute(pool)
        .await?;
    }
    // The member saved every kind of sign-in: two-factor authentication on, an
    // authenticator app, a passkey and a security key, three backup codes not spent.
    sqlx::query(r#"UPDATE "User" SET "enableTwoFactorAuth" = true WHERE "_id" = $1"#)
        .bind(id(MEMBER)?)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "UserTotpAuth" ("userId", "name", "twoFactorSecret", "twoFactorOtpUrl",
           "isVerified", "version") VALUES ($1, 'Phone', 'JBSWY3DPEHPK3PXP', 'otpauth://totp/x', true, 1)"#,
    )
    .bind(id(MEMBER)?)
    .execute(pool)
    .await?;
    for (name, credential) in [("Passkey", "Y3JlZC0x"), ("Security key", "Y3JlZC0y")] {
        sqlx::query(
            r#"INSERT INTO "UserWebAuthn" ("userId", "name", "credentialId", "publicKey",
               "counter", "isVerified", "version") VALUES ($1, $2, $3, 'key', '0', true, 1)"#,
        )
        .bind(id(MEMBER)?)
        .bind(name)
        .bind(credential)
        .execute(pool)
        .await?;
    }
    for (code, used) in [("c1", false), ("c2", false), ("c3", false), ("c4", true)] {
        sqlx::query(
            r#"INSERT INTO "UserTwoFactorBackupCode" ("userId", "codeHash", "usedAt", "version")
               VALUES ($1, $2, CASE WHEN $3 THEN now() END, 1)"#,
        )
        .bind(id(MEMBER)?)
        .bind(code)
        .bind(used)
        .execute(pool)
        .await?;
    }
    for (project, name) in [
        (PROJECT_A, "Alpha"),
        (PROJECT_B, "Beta"),
        (PROJECT_C, "Gamma"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "requireSsoForLogin",
               "manageSignInWithSso", "version") VALUES ($1, $2, $3, true, true, 1)"#,
        )
        .bind(id(project)?)
        .bind(name)
        .bind(format!("project-{project}"))
        .execute(pool)
        .await?;
    }
    for (team, project) in [
        (TEAM_A, PROJECT_A),
        (TEAM_B, PROJECT_B),
        (TEAM_C, PROJECT_C),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, 'Team', $3, 1)"#,
        )
        .bind(id(team)?)
        .bind(id(project)?)
        .bind(format!("team-{team}"))
        .execute(pool)
        .await?;
    }
    for (project, team, user, accepted) in [
        (PROJECT_A, TEAM_A, OWNER, true),
        (PROJECT_B, TEAM_B, OWNER, true),
        (PROJECT_A, TEAM_A, MEMBER, true),
        (PROJECT_A, TEAM_A, SHARED, true),
        (PROJECT_B, TEAM_B, SHARED, true),
        (PROJECT_A, TEAM_A, ELSEWHERE, true),
        (PROJECT_C, TEAM_C, ELSEWHERE, true),
        (PROJECT_A, TEAM_A, INVITED, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(id(project)?)
        .bind(id(team)?)
        .bind(id(user)?)
        .bind(accepted)
        .execute(pool)
        .await?;
    }
    // The owner's team owns projects A and B; project C is another organization's.
    for (project, team) in [(PROJECT_A, TEAM_A), (PROJECT_B, TEAM_B)] {
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("projectId", "teamId", "permission", "version")
               VALUES ($1, $2, 'ProjectOwner', 1)"#,
        )
        .bind(id(project)?)
        .bind(id(team)?)
        .execute(pool)
        .await?;
    }
    // Project A signs its people in with its own OIDC provider.
    sqlx::query(
        r#"INSERT INTO "ProjectOIDC" ("projectId", "name", "description", "discoveryURL",
           "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName",
           "isEnabled", "version")
           VALUES ($1, 'Acme Okta', '', 'https://idp.acme.test/.well-known', 'https://idp.acme.test',
           'client', 'secret', 'openid email', 'email', 'name', true, 1)"#,
    )
    .bind(id(PROJECT_A)?)
    .execute(pool)
    .await?;
    // The server's email is set up.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587, "smtpFromEmail" = 'accounts@oneuptime.com',
               "smtpFromName" = 'OneUptime', "requireSsoForLogin" = false
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    Ok(())
}

async fn harness(pool: &PgPool) -> Res<Harness> {
    seed(pool).await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT_A.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        OWNER,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let sign = |user: &str, is_master_admin: bool| {
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: Some(Uuid::new_v4().to_string()),
            is_master_admin,
            exp: Some(Utc::now().timestamp() + 3600),
        })
    };
    let owner = sign(OWNER, false)?;
    let master = sign(MASTER, true)?;
    let audit = Arc::new(AuditLog::default());
    let store = Arc::new(
        PgCoreStore::new(pool.clone())
            .with_encryption_secret(ENCRYPTION_SECRET)
            .with_audit_emitter(Arc::clone(&audit) as Arc<dyn AuditEmitter>),
    );
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        ..CoreDomainConfig::default()
    };
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        config, resolver, store,
    ));
    let app = build_router(Arc::clone(&state));

    let mailbox = Arc::new(Mailbox::default());
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(Transports(Arc::clone(&mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://status.example.com/admin".to_owned(),
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
    let worker = ExecutorDeps::new(pool.clone(), service, cache)
        .with_env(EnvSource::from_pairs([
            ("HOST", "status.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ]))
        .with_mail_service(mail);
    Ok(Harness {
        app,
        owner,
        master,
        worker,
        mailbox,
        audit,
    })
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> Res<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"))
        .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 7], 443))));
    if let Some(project) = project {
        builder = builder.header(HEADER_PROJECT_ID, project);
    }
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?,
        None => builder.body(Body::empty())?,
    };
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// The session behind `bearer` confirms it's its person's, with their password, as the
/// Dashboard's prompt does before a clear.
async fn confirm(app: &Router, bearer: &str) -> TestResult {
    let (status, body) = send(
        app,
        Method::POST,
        "/api/user/reauthentication",
        bearer,
        None,
        Some(json!({ "password": PASSWORD })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// The emails' jobs on the Worker queue, oldest first: payload, priority, attempts, id.
async fn queued_emails(pool: &PgPool) -> Res<Vec<(Value, i32, i32, Option<String>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "payload", "priority", "max_attempts", "idempotency_key" FROM "ou_jobs"
           WHERE "queue" = $1 AND "payload"->>'jobName' = $2 ORDER BY "id""#,
    )
    .bind(QueueName::Worker.as_str())
    .bind(SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB)
    .fetch_all(pool)
    .await?)
}

/// Runs a queued email's job as a worker takes it.
async fn run(worker: &ExecutorDeps, payload: &Value, attempt: i32) -> Res<u64> {
    let ctx = WorkerJobContext::new(
        SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB,
        QueueName::Worker,
        payload.clone(),
        JobDeadline::with_timeout(Duration::from_secs(60)),
    )
    .with_attempt(attempt, TRIES);
    Ok(send_sign_in_settings_cleared_email(worker, &ctx).await?)
}

/// A server's worker, which takes the jobs off the queue in `pool`.
async fn queue_worker(pool: &PgPool, deps: &ExecutorDeps) -> Res<WorkerRuntime> {
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, deps);
    let settings = EnvSource::from_pairs([("APP_VERSION", "18.8.0"), ("WORKER_QUEUES", "all")]);
    let dispatcher =
        OwnerNotificationDispatcher::with_default_jobs(Arc::new(InMemoryOwnerProbeRunner::new()));
    let runtime = WorkerRuntime::new(
        WorkerConfig::from_env(&settings),
        Arc::new(PgQueueBackend::new(pool.clone())),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(dispatcher),
    );
    runtime.init_catalog(executors).await?;
    runtime.open_boot_gate();
    // The jobs a server runs as it starts are not the test's.
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(pool)
        .await?;
    Ok(runtime)
}

fn sent_to(mailbox: &Mailbox, address: &str) -> Vec<EmailMessage> {
    mailbox
        .sent
        .lock()
        .iter()
        .filter(|message| message.to == address)
        .cloned()
        .collect()
}

async fn password_of(pool: &PgPool, user: &str) -> Res<Option<String>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "password" FROM "User" WHERE "_id" = $1"#)
            .bind(id(user)?)
            .fetch_one(pool)
            .await?,
    )
}

/// A project owner clears exactly the people Node's rule lets them clear - joined, with
/// something saved, whose every project is one they own that manages sign-in with SSO -
/// and each person cleared is emailed, once, in their own language, what was removed, by an
/// owner of the project, and that their organization's SSO signs them in now.
#[tokio::test]
async fn an_owner_clears_only_their_organization_s_people_and_each_is_emailed_once() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(&pool).await?;
    let base = format!("/api/project/{PROJECT_A}/saved-sign-in-settings");

    // Who the owner may clear: the member and the person who is only in the owner's projects.
    let (status, body) = send(&h.app, Method::GET, &base, &h.owner, Some(PROJECT_A), None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "peopleCount": 2 }));
    let asked = json!({ "userIds": [MEMBER, SHARED, ELSEWHERE, INVITED, OWNER] });
    let (status, body) = send(
        &h.app,
        Method::POST,
        &format!("{base}/people"),
        &h.owner,
        Some(PROJECT_A),
        Some(asked),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut people = body["people"].as_array().cloned().unwrap_or_default();
    people.sort_by_key(|person| person["userId"].as_str().unwrap_or_default().to_string());
    assert_eq!(
        Value::Array(people),
        json!([
            {
                "userId": MEMBER,
                "settings": {
                    "hasPassword": true,
                    "hasPasswordResetLink": false,
                    "isTwoFactorAuthEnabled": true,
                    "authenticatorAppCount": 1,
                    "passkeyAndSecurityKeyCount": 2,
                    "backupCodeCount": 3,
                },
            },
            {
                "userId": SHARED,
                "settings": {
                    "hasPassword": true,
                    "hasPasswordResetLink": false,
                    "isTwoFactorAuthEnabled": false,
                    "authenticatorAppCount": 0,
                    "passkeyAndSecurityKeyCount": 0,
                    "backupCodeCount": 0,
                },
            },
        ])
    );

    // A clear waits until the owner's session confirmed it's theirs.
    let (status, body) = send(
        &h.app,
        Method::POST,
        &format!("{base}/people/{MEMBER}/clear"),
        &h.owner,
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");
    assert!(password_of(&pool, MEMBER).await?.is_some());
    confirm(&h.app, &h.owner).await?;

    // Somebody with a project of another organization's, or only invited, is not the owner's
    // to clear, and is told the rule, never which part of it.
    for person in [ELSEWHERE, INVITED] {
        let (status, body) = send(
            &h.app,
            Method::POST,
            &format!("{base}/people/{person}/clear"),
            &h.owner,
            Some(PROJECT_A),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["message"],
            ou_domain_core::projects::CLEAR_PROJECT_PERSON_SIGN_IN_NOT_CLEARABLE_MESSAGE
        );
        assert!(password_of(&pool, person).await?.is_some(), "{person}");
    }

    // The member, then everyone left the owner may clear: the shared person.
    let (status, body) = send(
        &h.app,
        Method::POST,
        &format!("{base}/people/{MEMBER}/clear"),
        &h.owner,
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "peopleCleared": 1 }))
    );
    let (status, body) = send(
        &h.app,
        Method::POST,
        &format!("{base}/clear"),
        &h.owner,
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "peopleCleared": 1 }))
    );
    assert_eq!(password_of(&pool, MEMBER).await?, None);
    assert_eq!(password_of(&pool, SHARED).await?, None);
    assert!(password_of(&pool, ELSEWHERE).await?.is_some());
    let (two_factor, apps, keys, codes): (bool, i64, i64, i64) = sqlx::query_as(
        r#"SELECT u."enableTwoFactorAuth",
             (SELECT COUNT(*) FROM "UserTotpAuth" a WHERE a."userId" = u."_id" AND a."deletedAt" IS NULL),
             (SELECT COUNT(*) FROM "UserWebAuthn" k WHERE k."userId" = u."_id" AND k."deletedAt" IS NULL),
             (SELECT COUNT(*) FROM "UserTwoFactorBackupCode" c
              WHERE c."userId" = u."_id" AND c."usedAt" IS NULL AND c."deletedAt" IS NULL)
           FROM "User" u WHERE u."_id" = $1"#,
    )
    .bind(id(MEMBER)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!((two_factor, apps, keys, codes), (false, 0, 0, 0));

    // One job for each person cleared, behind the queue's other jobs, its id the person's and
    // what the email says.
    let jobs = queued_emails(&pool).await?;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    for ((payload, priority, attempts, job_id), person) in jobs.iter().zip([MEMBER, SHARED]) {
        let data = &payload["data"];
        assert_eq!(data["userId"], person);
        assert_eq!(data["clearedBy"], "ProjectOwner");
        assert_eq!(data["projectId"], PROJECT_A);
        let email = SignInSettingsClearedEmail::read_job_data(data).ok_or("no job data")?;
        assert_eq!((*priority, *attempts), (-10, TRIES));
        assert_eq!(job_id.as_deref(), Some(email.job_id().as_str()));
    }
    assert_eq!(
        jobs[0].0["data"]["cleared"],
        json!({
            "hasPassword": true,
            "hasPasswordResetLink": false,
            "isTwoFactorAuthEnabled": true,
            "authenticatorAppCount": 1,
            "passkeyAndSecurityKeyCount": 2,
            "backupCodeCount": 3,
        })
    );

    // Each is in the audit log as the owner's, with what was removed and never a secret of it.
    let recorded = h.audit.cleared.lock().clone();
    let entry = |person: &str, changes: Value| -> Res<SignInSettingsClearedAudit> {
        Ok(SignInSettingsClearedAudit {
            user_id: id(person)?,
            cleared_by_user_id: Some(id(OWNER)?),
            changes: changes.as_array().cloned().unwrap_or_default(),
        })
    };
    let password = json!({ "field": "password", "oldValue": "[REDACTED]", "newValue": null });
    assert_eq!(
        recorded,
        vec![
            entry(
                MEMBER,
                json!([
                    password,
                    { "field": "enableTwoFactorAuth", "oldValue": true, "newValue": false },
                    { "field": "authenticatorApps", "oldValue": 1, "newValue": 0 },
                    { "field": "passkeysAndSecurityKeys", "oldValue": 2, "newValue": 0 },
                    { "field": "backupCodes", "oldValue": 3, "newValue": 0 },
                ])
            )?,
            entry(SHARED, json!([password]))?,
        ]
    );

    // A worker sends each once: the member's in German, its date on their clock and in their
    // zone ("4. Dez. 2026, 15:45 IST").
    for (payload, ..) in &jobs {
        assert_eq!(run(&h.worker, payload, 1).await?, 1);
        assert_eq!(run(&h.worker, payload, 1).await?, 0, "sent once");
    }
    let member = sent_to(&h.mailbox, "member@acme.test");
    assert_eq!(member.len(), 1);
    assert_eq!(
        member[0].subject,
        "Ihre OneUptime-Anmeldeeinstellungen wurden gelöscht"
    );
    let html = &member[0].html;
    let cleared = SignInSettingsClearedEmail::read_job_data(&jobs[0].0["data"]).ok_or("no data")?;
    let cleared_at = date_in_timezone(
        cleared.cleared_at,
        "Asia/Kolkata",
        DateShape::day_and_time(Clock::TwentyFourHour),
        "de",
    );
    assert!(cleared_at.ends_with(" IST"), "{cleared_at}");
    for said in [
        "Alpha",
        "Acme Okta",
        "https://status.example.com/accounts/sso",
        cleared_at.as_str(),
    ] {
        assert!(html.contains(said), "{said} missing from {html}");
    }
    assert!(!html.contains("forgot-password"), "{html}");
    let shared = sent_to(&h.mailbox, "shared@acme.test");
    assert_eq!(shared.len(), 1);
    assert_eq!(
        shared[0].subject,
        "Your OneUptime sign-in settings were cleared"
    );
    assert!(shared[0].html.contains("Alpha"), "{}", shared[0].html);
    assert!(sent_to(&h.mailbox, "elsewhere@acme.test").is_empty());
    assert!(sent_to(&h.mailbox, "invited@acme.test").is_empty());
    Ok(())
}

/// The email names the providers of the projects that sign the person in. Whom every one of their
/// projects would sign in while every one is blocked chooses a new password.
#[tokio::test]
async fn whoever_has_only_blocked_projects_is_told_to_choose_a_password() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(&pool).await?;
    let through_okta = SignInNow::SingleSignOn {
        provider_names: vec!["Acme Okta".to_string()],
    };
    let in_b = SignInNow::SingleSignOn {
        provider_names: Vec::new(),
    };
    for (blocked, member, shared) in [
        (vec![PROJECT_B], through_okta.clone(), through_okta),
        (vec![PROJECT_A], SignInNow::ForgotPassword, in_b),
        (
            vec![PROJECT_A, PROJECT_B],
            SignInNow::ForgotPassword,
            SignInNow::ForgotPassword,
        ),
    ] {
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = "_id"::text = ANY($1)"#)
            .bind(&blocked)
            .execute(&pool)
            .await?;
        for (person, now) in [(MEMBER, member), (SHARED, shared)] {
            let read = read_sign_in_now(&h.worker, id(person)?).await;
            assert_eq!(read, now, "{person} {blocked:?}");
        }
    }
    Ok(())
}

/// A master admin's clear of one person, and of everyone the server's SSO requirement covers,
/// each email the people it removed something from, as cleared by a server admin; a send the
/// mail server refuses is tried again, and the same email queued twice is one job.
#[tokio::test]
async fn a_master_admin_s_clears_email_the_people_cleared_and_retry_a_refused_send() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(&pool).await?;
    confirm(&h.app, &h.master).await?;

    // One person, by name.
    let (status, body) = send(
        &h.app,
        Method::POST,
        &format!("/api/user/{ELSEWHERE}/clear-local-sign-in"),
        &h.master,
        None,
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cleared"]["hasPassword"], true);
    let jobs = queued_emails(&pool).await?;
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].0["data"]["userId"], ELSEWHERE);
    assert_eq!(jobs[0].0["data"]["clearedBy"], "ServerAdmin");
    assert!(jobs[0].0["data"].get("projectId").is_none());

    // The mail server refuses it: the job fails, to be tried again, and nothing is sent.
    h.mailbox.is_refusing.store(true, Ordering::SeqCst);
    assert!(run(&h.worker, &jobs[0].0, 1).await.is_err());
    assert!(h.mailbox.sent.lock().is_empty());
    h.mailbox.is_refusing.store(false, Ordering::SeqCst);
    assert_eq!(run(&h.worker, &jobs[0].0, 2).await?, 1);
    let elsewhere = sent_to(&h.mailbox, "elsewhere@acme.test");
    assert_eq!(elsewhere.len(), 1);
    assert!(
        elsewhere[0]
            .html
            .contains("A server admin cleared the sign-in settings"),
        "{}",
        elsewhere[0].html
    );

    // Everyone the server's requirement covers, once it requires SSO: never a master admin.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .execute(&pool)
        .await?;
    let (status, body) = send(
        &h.app,
        Method::POST,
        "/api/global-config/saved-sign-in-settings/clear",
        &h.master,
        None,
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let jobs = queued_emails(&pool).await?;
    let told: Vec<&str> = jobs
        .iter()
        .skip(1)
        .filter_map(|(payload, ..)| payload["data"]["userId"].as_str())
        .collect();
    let mut told = told;
    told.sort_unstable();
    assert_eq!(told, vec![OWNER, MEMBER, SHARED, INVITED]);
    assert_eq!(body, json!({ "peopleCleared": 4 }));
    for (payload, ..) in jobs.iter().skip(1) {
        assert_eq!(run(&h.worker, payload, 1).await?, 1);
    }
    // The server's requirement manages their sign-in now: single sign-on, no new password.
    let member = sent_to(&h.mailbox, "member@acme.test");
    assert_eq!(member.len(), 1);
    assert!(
        member[0]
            .html
            .contains("https://status.example.com/accounts/sso"),
        "{}",
        member[0].html
    );
    assert!(sent_to(&h.mailbox, "master@acme.test").is_empty());

    // The same email queued while its job still waits is that job, never a second one.
    let again = jobs.len();
    let email = SignInSettingsClearedEmail::read_job_data(&jobs[1].0["data"]).ok_or("no data")?;
    let mut conn = pool.acquire().await?;
    email.job().ok_or("no job")?.queue_on(&mut conn).await?;
    assert_eq!(queued_emails(&pool).await?.len(), again);

    // A job that names nobody is dropped, and sends nothing.
    let before = h.mailbox.sent.lock().len();
    assert_eq!(
        run(&h.worker, &json!({ "data": { "userId": "nobody" } }), 1).await?,
        0
    );
    assert_eq!(h.mailbox.sent.lock().len(), before);
    Ok(())
}

/// Two clears of one person at the same moment (#10776) - a master admin's, the same dialog
/// sent twice, and an owner's - record and email the removal once, as the clear that removed
/// it.
#[tokio::test]
async fn clears_of_one_person_at_once_record_and_email_the_removal_once() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(&pool).await?;
    confirm(&h.app, &h.master).await?;
    confirm(&h.app, &h.owner).await?;
    let by_master = format!("/api/user/{MEMBER}/clear-local-sign-in");
    let by_owner = format!("/api/project/{PROJECT_A}/saved-sign-in-settings/people/{MEMBER}/clear");
    let master = || {
        send(
            &h.app,
            Method::POST,
            &by_master,
            &h.master,
            None,
            Some(json!({})),
        )
    };
    let (first, second, owner) = tokio::join!(
        master(),
        master(),
        send(
            &h.app,
            Method::POST,
            &by_owner,
            &h.owner,
            Some(PROJECT_A),
            None
        )
    );
    let mut removals = 0;
    for (status, body) in [first?, second?] {
        assert_eq!(status, StatusCode::OK, "{body}");
        removals += usize::from(body["cleared"]["hasPassword"] == true);
    }
    // The owner's clear removed it, found it gone under the lock, or was refused: nothing was
    // saved any more when it read whom it may clear.
    let (status, body) = owner?;
    match status {
        StatusCode::OK => removals += usize::from(body["peopleCleared"] == 1),
        _ => assert_eq!(status, StatusCode::BAD_REQUEST, "{body}"),
    }
    assert_eq!(removals, 1);
    assert_eq!(h.audit.cleared.lock().len(), 1);
    assert_eq!(queued_emails(&pool).await?.len(), 1);
    assert_eq!(password_of(&pool, MEMBER).await?, None);
    Ok(())
}

/// The email is a job of the queue from the moment that the settings are gone. So a mail server
/// that is away for a quarter of an hour keeps nobody from hearing of it, and nobody's settings
/// are cleared when the queue does not take the email.
#[tokio::test]
async fn whoever_is_cleared_while_the_mail_server_is_away_is_emailed_later() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(&pool).await?;
    let worker = queue_worker(&pool, &h.worker).await?;
    confirm(&h.app, &h.master).await?;
    let path = format!("/api/user/{MEMBER}/clear-local-sign-in");
    let clear = || {
        send(
            &h.app,
            Method::POST,
            &path,
            &h.master,
            None,
            Some(json!({})),
        )
    };

    sqlx::query(
        r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_no_email"
           CHECK ("payload" ->> 'jobName' <> 'SignInSettingsCleared:SendEmail') NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    let (status, body) = clear().await?;
    assert!(status.is_server_error(), "{status} {body}");
    assert!(password_of(&pool, MEMBER).await?.is_some());
    assert!(h.audit.cleared.lock().is_empty());
    sqlx::query(r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_no_email""#)
        .execute(&pool)
        .await?;

    h.mailbox.is_refusing.store(true, Ordering::SeqCst);
    let (status, body) = clear().await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(password_of(&pool, MEMBER).await?, None);
    assert_eq!(h.audit.cleared.lock().len(), 1);
    let mut seconds = 0.0;
    while seconds < 15.0 * 60.0 {
        let tried = worker.process_next_job(QueueName::Worker).await?;
        let has_failed = matches!(
            tried,
            Some(JobProcessOutcome::OneOff {
                succeeded: false,
                ..
            })
        );
        assert!(has_failed, "{tried:?}");
        let waits: f64 = sqlx::query_scalar(
            r#"SELECT EXTRACT(EPOCH FROM "available_at" - now())::float8 FROM "ou_jobs"
               WHERE "status" = 'queued'"#,
        )
        .fetch_one(&pool)
        .await?;
        seconds += waits;
        sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = now()"#)
            .execute(&pool)
            .await?;
    }
    h.mailbox.is_refusing.store(false, Ordering::SeqCst);
    let tried = worker.process_next_job(QueueName::Worker).await?;
    let is_sent = matches!(
        tried,
        Some(JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        })
    );
    assert!(is_sent, "{tried:?}");
    assert_eq!(sent_to(&h.mailbox, "member@acme.test").len(), 1);
    Ok(())
}

/// Somebody's settings go together with their sessions. So a clear that cannot end the sessions
/// leaves that person to the next one, which also records them.
#[tokio::test]
async fn whoever_s_sessions_could_not_be_ended_is_cleared_by_the_next_clear() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(&pool).await?;
    let session = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken",
               "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1, 1, $2, $3, now() + interval '1 day', false)"#,
    )
    .bind(session)
    .bind(id(MEMBER)?)
    .bind(session.to_string())
    .execute(&pool)
    .await?;
    confirm(&h.app, &h.master).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .execute(&pool)
        .await?;
    let clear_everyone = || {
        send(
            &h.app,
            Method::POST,
            "/api/global-config/saved-sign-in-settings/clear",
            &h.master,
            None,
            Some(json!({})),
        )
    };

    sqlx::query(
        r#"ALTER TABLE "UserSession" ADD CONSTRAINT "ends_none"
           CHECK (NOT "isRevoked") NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    let (status, body) = clear_everyone().await?;
    assert!(status.is_server_error(), "{status} {body}");
    assert!(password_of(&pool, MEMBER).await?.is_some());
    sqlx::query(r#"ALTER TABLE "UserSession" DROP CONSTRAINT "ends_none""#)
        .execute(&pool)
        .await?;

    let (status, body) = clear_everyone().await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(password_of(&pool, MEMBER).await?, None);
    let is_ended: bool =
        sqlx::query_scalar(r#"SELECT "isRevoked" FROM "UserSession" WHERE "_id" = $1"#)
            .bind(session)
            .fetch_one(&pool)
            .await?;
    assert!(is_ended);
    let mut recorded: Vec<String> = h
        .audit
        .cleared
        .lock()
        .iter()
        .map(|person| person.user_id.to_string())
        .collect();
    recorded.sort_unstable();
    assert_eq!(recorded, [OWNER, MEMBER, SHARED, ELSEWHERE, INVITED]);
    assert_eq!(queued_emails(&pool).await?.len(), 5);
    Ok(())
}

/// Counting and listing clearable people batches PostgreSQL reads instead of issuing per-member
/// lookups across `User`, `UserTotpAuth`, `UserWebAuthn`, `UserTwoFactorBackupCode`, and
/// `TeamMember`.
#[tokio::test]
async fn saved_sign_in_settings_batches_reads_instead_of_querying_per_member() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;

    let mut extra_with_pw = Vec::new();
    for idx in 0..30 {
        let uid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password",
                   "isMasterAdmin", "isBlocked", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $4, 'hashed-pw', false, false, true)"#,
        )
        .bind(uid)
        .bind(format!("Batch User {idx}"))
        .bind(format!("batch-pw-{idx}@acme.test"))
        .bind(format!("batch-pw-{idx}-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(id(PROJECT_A)?)
        .bind(id(TEAM_A)?)
        .bind(uid)
        .execute(&pool)
        .await?;
        extra_with_pw.push(uid);
    }

    for idx in 0..25 {
        let uid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug",
                   "isMasterAdmin", "isBlocked", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $4, false, false, true)"#,
        )
        .bind(uid)
        .bind(format!("Empty User {idx}"))
        .bind(format!("batch-empty-{idx}@acme.test"))
        .bind(format!("batch-empty-{idx}-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(id(PROJECT_A)?)
        .bind(id(TEAM_A)?)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // Active reset link -> included.
    let reset_ok = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug",
               "resetPasswordToken", "resetPasswordExpires", "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1, 1, 'Reset Ok', 'reset-ok@acme.test', $2, 'tok', now() + interval '1 hour', false, false, true)"#,
    )
    .bind(reset_ok)
    .bind(format!("reset-ok-{}", reset_ok.simple()))
    .execute(&pool)
    .await?;
    // Expired reset link -> excluded.
    let reset_expired = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug",
               "resetPasswordToken", "resetPasswordExpires", "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1, 1, 'Reset Expired', 'reset-exp@acme.test', $2, 'tok', now() - interval '1 hour', false, false, true)"#,
    )
    .bind(reset_expired)
    .bind(format!("reset-exp-{}", reset_expired.simple()))
    .execute(&pool)
    .await?;
    // Only spent backup code -> excluded.
    let spent_code_user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug",
               "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1, 1, 'Spent Code', 'spent-code@acme.test', $2, false, false, true)"#,
    )
    .bind(spent_code_user)
    .bind(format!("spent-code-{}", spent_code_user.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserTwoFactorBackupCode" ("_id", "version", "userId", "codeHash", "usedAt")
           VALUES ($1, 1, $2, 'spent-hash', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(spent_code_user)
    .execute(&pool)
    .await?;
    // Unused backup code -> included.
    let unused_code_user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug",
               "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1, 1, 'Unused Code', 'unused-code@acme.test', $2, false, false, true)"#,
    )
    .bind(unused_code_user)
    .bind(format!("unused-code-{}", unused_code_user.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserTwoFactorBackupCode" ("_id", "version", "userId", "codeHash")
           VALUES ($1, 1, $2, 'unused-hash')"#,
    )
    .bind(Uuid::new_v4())
    .bind(unused_code_user)
    .execute(&pool)
    .await?;
    // Master admin with password -> excluded.
    let extra_master = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password",
               "isMasterAdmin", "isBlocked", "isEmailVerified")
           VALUES ($1, 1, 'Extra Master', 'extra-master@acme.test', $2, 'hashed-pw', true, false, true)"#,
    )
    .bind(extra_master)
    .bind(format!("extra-master-{}", extra_master.simple()))
    .execute(&pool)
    .await?;
    for uid in [
        reset_ok,
        reset_expired,
        spent_code_user,
        unused_code_user,
        extra_master,
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(id(PROJECT_A)?)
        .bind(id(TEAM_A)?)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // Close the seeding pool so every seeding backend flushes its FK-check stats before we reset,
    // then reset on a fresh check pool and measure on a dedicated pool that closes right after.
    pool.close().await;
    let check_pool = PgPool::connect(db.url()).await?;
    sqlx::query("SELECT pg_stat_reset()")
        .execute(&check_pool)
        .await?;

    let measure_pool = PgPool::connect(db.url()).await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT_A.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        OWNER,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;
    let store =
        Arc::new(PgCoreStore::new(measure_pool.clone()).with_encryption_secret(ENCRYPTION_SECRET));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        resolver,
        store,
    ));
    let app = build_router(state);
    let base = format!("/api/project/{PROJECT_A}/saved-sign-in-settings");

    // 2 original (MEMBER + SHARED) + 30 password users + reset_ok + unused_code_user = 34.
    let (status, body) = send(
        &app,
        Method::GET,
        &base,
        &owner_token,
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "peopleCount": 34 }));

    let (status, people_body) = send(
        &app,
        Method::POST,
        &format!("{base}/people"),
        &owner_token,
        Some(PROJECT_A),
        Some(json!({
            "userIds": [
                reset_ok.to_string(),
                reset_expired.to_string(),
                spent_code_user.to_string(),
                unused_code_user.to_string(),
                extra_master.to_string(),
                extra_with_pw[0].to_string(),
            ]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{people_body}");
    let listed_ids: Vec<String> = people_body["people"]
        .as_array()
        .ok_or("people array")?
        .iter()
        .filter_map(|p| p["userId"].as_str().map(ToString::to_string))
        .collect();
    assert!(listed_ids.contains(&reset_ok.to_string()), "{people_body}");
    assert!(
        listed_ids.contains(&unused_code_user.to_string()),
        "{people_body}"
    );
    assert!(
        listed_ids.contains(&extra_with_pw[0].to_string()),
        "{people_body}"
    );
    assert!(
        !listed_ids.contains(&reset_expired.to_string()),
        "{people_body}"
    );
    assert!(
        !listed_ids.contains(&spent_code_user.to_string()),
        "{people_body}"
    );
    assert!(
        !listed_ids.contains(&extra_master.to_string()),
        "{people_body}"
    );

    measure_pool.close().await;
    sqlx::query("SELECT pg_stat_clear_snapshot()")
        .execute(&check_pool)
        .await?;
    let user_scans: i64 = sqlx::query_scalar(
        r#"SELECT COALESCE(seq_scan + idx_scan, 0)::bigint
           FROM pg_stat_user_tables
           WHERE relname = 'User'"#,
    )
    .fetch_one(&check_pool)
    .await?;
    check_pool.close().await;
    // Two requests across 60+ members must take O(batches) scans of `User`, never O(members).
    assert!(
        user_scans < 15,
        "expected batched User scans (< 15), got {user_scans}"
    );
    Ok(())
}
