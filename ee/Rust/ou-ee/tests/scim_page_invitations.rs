//! A reader whom an identity provider adds to a private status page is invited as one the team adds
//! in the Dashboard: from the request the identity provider sends to the password the reader sets by
//! the link of their email, which is read where the mail server would take it.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::private_user_invitations::IdentityPrivateUserInvitations;
use ou_auth::router::{build_identity_router, IdentityAppState};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_config::EnvSource;
use ou_db_pg::private_user_invitations::PrivateUserInvitationsRelay;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::scim::{
    build_pg_scim_identity_router, PgScimApiState, PgScimStore, ScimConnectionConfig,
};
use ou_model_hooks::ModelHookDeps;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::NotificationAccountMailer;
use ou_testkit::{or_skip, TestPgDatabase};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const BEARER: &str = "the-connections-bearer-token";

/// The page's logo: what a PNG file starts with, in Base64.
const LOGO: &str = "iVBORw0KGgo=";

/// The emails handed to a mail server.
#[derive(Debug, Clone, Default)]
struct Outbox(Arc<Mutex<Vec<EmailMessage>>>);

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

/// A private status page with a title, a logo, a mail server and an address of its own, and the
/// SCIM connection of its identity provider.
struct Page {
    _db: TestPgDatabase,
    pool: PgPool,
    project: Uuid,
    id: Uuid,
    connection: Uuid,
    scim: Router,
    identity: Arc<IdentityAppState>,
    outbox: Outbox,
}

impl Page {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let [project, id, connection, logo, mail_server, domain] = [(); 6].map(|()| Uuid::new_v4());
        let bearer = ScimConnectionConfig::hash_secret(BEARER);
        let rows = format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{project}', 1, 'Acme', 'acme');
               INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug", "isPublic")
               VALUES ('{logo}', 1, '{project}', decode('{LOGO}', 'base64'), 'logo.png', 'image/png', 'logo', false);
               INSERT INTO "ProjectSMTPConfig" ("_id", "version", "projectId", "name", "slug", "hostname", "port", "secure", "authType", "fromEmail", "fromName")
               VALUES ('{mail_server}', 1, '{project}', 'Status', 'status', 'smtp.acme.test', 587, false, 'None', 'status@acme.test', 'Acme Status');
               INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "pageTitle", "slug", "isPublicStatusPage", "logoFileId", "smtpConfigId")
               VALUES ('{id}', 1, '{project}', 'internal-page-7', 'Acme Status', 'status', false, '{logo}', '{mail_server}');
               INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "domainVerificationText", "isVerified", "slug")
               VALUES ('{domain}', 1, '{project}', 'acme.test', 'verify', true, 'acme-test');
               INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain",
                   "cnameVerificationToken", "isCnameVerified", "isSslOrdered", "isSslProvisioned", "isCustomCertificate")
               VALUES (gen_random_uuid(), 1, '{project}', '{domain}', '{id}', 'status', 'status.acme.test', 'token', true, true, true, false);
               INSERT INTO "StatusPageSCIM" ("_id", "version", "projectId", "statusPageId", "name", "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
               VALUES ('{connection}', 1, '{project}', '{id}', 'Okta', '{bearer}', true, true);"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
            .execute(&pool)
            .await?;

        // The records' service, the mail service and the sign-in service, wired as the app does.
        let invitations = PrivateUserInvitationsRelay::new();
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_private_user_invitations(invitations.clone());
        ou_model_hooks::register_model_hooks(&mut hooks, &deps)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, config));
        let outbox = Outbox::default();
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(outbox.clone()),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        );
        let secret = service.encryption_secret();
        let config = AuthConfig::new("oneuptime.test", HttpProtocol::Https, secret);
        let store = PgIdentityStore::new(pool.clone(), &config);
        let fetcher = SsrfGuardedOidcHttpFetcher::from_env(&EnvSource::new());
        let identity = IdentityAppState::new(
            config,
            Arc::new(store),
            Arc::new(InMemoryChallengeStore::new()),
            Arc::new(fetcher),
        )?
        .with_mailer(Arc::new(NotificationAccountMailer::new(
            mail,
            "https://oneuptime.test",
        )));
        invitations.fill(Arc::new(IdentityPrivateUserInvitations::new(
            Arc::clone(&identity.store),
            Arc::clone(&identity.challenges),
            Arc::clone(&identity.mailer),
            Arc::clone(&identity.message_limits),
        )));

        // A server of the Enterprise Edition in the days it runs without a license.
        let inputs = LicenseInputs {
            enterprise_edition_first_seen_at: Some(chrono::Utc::now()),
            ..LicenseInputs::default()
        };
        let loader = Arc::new(InMemoryLicenseInputsLoader::new(inputs));
        let license = LicenseProvider::new(loader, TrustedLicenseKeyRing::empty());
        let scim = PgScimApiState {
            license: Arc::new(license),
            token_signing_key: TokenSigningKey::from_encryption_secret(Some("scim-page")),
            public_url: "https://oneuptime.test".to_string(),
            store: Arc::new(PgScimStore::new(pool.clone(), service, false)),
        };
        Ok(Some(Self {
            _db: db,
            pool,
            project,
            id,
            connection,
            scim: build_pg_scim_identity_router(Arc::new(scim)),
            identity: Arc::new(identity),
            outbox,
        }))
    }

    /// What the identity provider is answered.
    async fn ask(
        &self,
        method: Method,
        path: &str,
        body: &Value,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/status-page-scim/v2/{}/{path}", self.connection))
            .header("authorization", format!("Bearer {BEARER}"))
            .header("content-type", "application/scim+json")
            .body(Body::from(body.to_string()))?;
        answer(self.scim.clone(), request).await
    }

    /// The identity provider adds the reader at `email`.
    async fn add(&self, email: &str) -> TestResult<(StatusCode, Value)> {
        let reader = json!({ "userName": email });
        self.ask(Method::POST, "Users", &reader).await
    }

    /// What a reader is answered who sends `data` to `route` on the page's sign-in form.
    async fn sign_in(&self, route: &str, mut data: Value) -> TestResult<(StatusCode, Value)> {
        data["statusPageId"] = json!(self.id);
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/status-page/{route}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "data": data }).to_string()))?;
        answer(build_identity_router(Arc::clone(&self.identity)), request).await
    }

    /// The emails that were sent, by whom they go to, once there are `count`: a request does not
    /// wait for its email.
    async fn emails(&self, count: usize) -> TestResult<Vec<EmailMessage>> {
        let sent = async {
            while self.outbox.0.lock().len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), sent).await?;
        let mut emails = self.outbox.0.lock().clone();
        emails.sort_by(|one, other| one.to.cmp(&other.to));
        Ok(emails)
    }

    /// Of each reader at `email`, whether a link to set a password was made for them.
    async fn has_link(&self, email: &str) -> TestResult<Vec<bool>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "resetPasswordToken" IS NOT NULL FROM "StatusPagePrivateUser"
               WHERE "statusPageId" = $1 AND "email" = $2"#,
        )
        .bind(self.id)
        .bind(email)
        .fetch_all(&self.pool)
        .await?)
    }
}

async fn answer(app: Router, request: Request<Body>) -> TestResult<(StatusCode, Value)> {
    let answer = app.oneshot(request).await?;
    let status = answer.status();
    let bytes = answer.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, body))
}

/// Added alone or with others in one request, a reader is emailed by the page's own mail server, in
/// the name its readers know it by and with its logo. The button and the link below it open the page
/// at its own address, and the password set there signs them in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reader_sets_their_password_by_the_link_of_their_invitation() -> TestResult {
    let page = or_skip!(Page::new().await?);
    let (status, ada) = page.add("Ada@Acme.test").await?;
    assert_eq!(status, StatusCode::CREATED, "{ada}");
    assert_eq!(ada["userName"], "ada@acme.test");
    let bob = json!({ "userName": "bob@acme.test" });
    let bulk = json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
        "Operations": [{ "method": "POST", "path": "/Users", "bulkId": "bob", "data": bob }],
    });
    let (_, answer) = page.ask(Method::POST, "Bulk", &bulk).await?;
    assert_eq!(answer["Operations"][0]["status"], "201", "{answer}");

    let emails = page.emails(2).await?;
    assert_eq!(emails.len(), 2);
    for (email, reader) in emails.iter().zip(["ada@acme.test", "bob@acme.test"]) {
        assert_eq!(email.to, reader);
        assert_eq!(email.from_email, "status@acme.test");
        assert_eq!(email.subject, "You have been invited to Acme Status");
        assert!(!email.html.contains("internal-page-7"), "{}", email.html);
        let mut images = email.inline_images.iter();
        assert!(images.any(|image| image.base64 == LOGO), "{}", email.html);
        let mut links = email
            .html
            .split("https://status.acme.test/reset-password/")
            .skip(1)
            .map(|rest| rest.split(['"', '<', ' ', '\n']).next().unwrap_or_default());
        let token = links.next().ok_or("an email without a link")?;
        assert_eq!(links.next(), Some(token), "{}", email.html);

        let password = "a quiet harbour at dusk";
        let new = json!({ "resetPasswordToken": token, "password": password });
        let (status, answer) = page.sign_in("reset-password", new).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let known = json!({ "email": reader, "password": password });
        let (status, answer) = page.sign_in("login", known).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    Ok(())
}

/// Taken out and added again within the hour, a reader gets no second invitation, and none where
/// only single sign-on lets them in. Past what one project, or all of them together, may send an
/// address in an hour nobody is added, and the identity provider is told to try again later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invitation_is_counted_as_one_the_team_sends() -> TestResult {
    let page = or_skip!(Page::new().await?);
    let (_, ada) = page.add("ada@acme.test").await?;
    assert_eq!(page.has_link("ada@acme.test").await?, [true]);
    let reader = format!("Users/{}", ada["id"].as_str().ok_or("no id")?);
    let (status, _) = page.ask(Method::DELETE, &reader, &json!({})).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, again) = page.add("ada@acme.test").await?;
    assert_eq!(status, StatusCode::CREATED, "{again}");
    assert_ne!(again["id"], ada["id"]);
    assert_eq!(page.has_link("ada@acme.test").await?, [false]);
    // Whoever is a reader already is answered as they are.
    let (status, same) = page.add("ADA@acme.test").await?;
    assert_eq!((status, &same["id"]), (StatusCode::CREATED, &again["id"]));

    let limits = &page.identity.message_limits;
    let project = page.project.to_string();
    for _ in 0..10 {
        limits
            .assert_project_may_invite(&project, "eve@acme.test")
            .await?;
    }
    for other in 0..50 {
        let project = format!("project-{other}");
        limits
            .assert_project_may_invite(&project, "fay@acme.test")
            .await?;
    }
    for (email, status, why) in [
        (
            "eve@acme.test",
            StatusCode::TOO_MANY_REQUESTS,
            "Too many invitations were sent to eve@acme.test in the last hour. Please try again later.",
        ),
        (
            "fay@acme.test",
            StatusCode::SERVICE_UNAVAILABLE,
            "This invitation cannot be sent right now. Please try again later.",
        ),
    ] {
        let (answered, answer) = page.add(email).await?;
        assert_eq!(answered, status, "{answer}");
        assert_eq!(answer["detail"], why);
        assert!(page.has_link(email).await?.is_empty(), "{email}");
    }

    sqlx::query(r#"UPDATE "StatusPage" SET "requireSsoForLogin" = true WHERE "_id" = $1"#)
        .bind(page.id)
        .execute(&page.pool)
        .await?;
    assert_eq!(page.add("cat@acme.test").await?.0, StatusCode::CREATED);
    assert_eq!(page.has_link("cat@acme.test").await?, [false]);
    let sent = page.emails(1).await?;
    let to: Vec<&str> = sent.iter().map(|email| email.to.as_str()).collect();
    assert_eq!(to, ["ada@acme.test"]);
    Ok(())
}
