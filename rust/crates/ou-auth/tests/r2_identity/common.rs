//! Shared harness of the `r2_identity` suites: an Identity router over the
//! in-memory stores, whose account email lands in an outbox the tests read
//! the way the mailbox's owner would.

use async_trait::async_trait;
use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use http::HeaderMap;
use http_body_util::BodyExt;
use ou_auth::account_mail::{AccountMail, ExtendedAccountMail, InMemoryAccountMailer};
use ou_auth::attempt_limits::AttemptLimits;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::message_limits::MessageLimits;
use ou_auth::oidc::{OidcHttpFetcher, OidcHttpResponse};
use ou_auth::passkeys::{ChallengeStore, InMemoryChallengeStore};
use ou_auth::router::{
    build_identity_router, IdentityAppState, IdentityStore, PrivateResourceConfig,
    PrivateResourceKind, SamlProviderConfig, UserRecord,
};
use ou_auth::saml::{
    cert_pem_to_raw_b64, SamlServiceProvider, SAML2_ASSERTION_NS, SAML_BEARER_METHOD,
    SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS,
};
use ou_auth::server_sending::ServerEmailConfig;
use ou_auth::testing::TwinStore;
use ou_auth::xml_dsig::{build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use ou_db_pg::{DbError, PermissionRefresher};
use ou_security::{
    CaptchaVerifier, ClientIpResolver, IdentityRateLimit, IdentityRateLimitConfig,
    InMemoryRateLimitStore,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const SECRET: &str = "r2-accounts-operator-encryption-secret-42";
pub const HOST: &str = "oneuptime.example.com";
pub const PROJECT: &str = "3c1d2e4f-5a6b-4c7d-8e9f-0a1b2c3d4e5f";
pub const TEAM: &str = "4d2e3f5a-6b7c-4d8e-9f0a-1b2c3d4e5f6a";
pub const PROVIDER: &str = "5e3f4a6b-7c8d-4e9f-a0b1-2c3d4e5f6a7b";
pub const ISSUER: &str = "https://idp.example.com";

/// A fetcher for routes that never reach out.
#[derive(Debug, Default)]
pub struct NoFetcher;

#[async_trait]
impl OidcHttpFetcher for NoFetcher {
    async fn fetch(
        &self,
        _method: Method,
        url: &str,
        _headers: HeaderMap,
        _body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        Err(AuthError::NotFound(format!("no fetches here: {url}")))
    }
}

/// The people whose permissions sign-ins built, in order, with the projects
/// each was in then; failing to build them while told to.
#[derive(Debug)]
pub struct Refreshed {
    store: Arc<TwinStore>,
    built: Mutex<Vec<(String, Vec<String>)>>,
    pub fails: AtomicBool,
    /// Whether their password is reset meanwhile: a sign-in builds them just before its session.
    pub resets_password: AtomicBool,
}

impl Refreshed {
    pub fn new(store: Arc<TwinStore>) -> Self {
        Self {
            store,
            built: Mutex::new(Vec::new()),
            fails: AtomicBool::new(false),
            resets_password: AtomicBool::new(false),
        }
    }

    async fn reset_password_of(&self, user_id: &str) -> Result<(), AuthError> {
        let found = self.store.find_user_by_id(user_id).await?;
        let read = found.ok_or_else(|| AuthError::NotFound(user_id.to_string()))?;
        let mut changed = read.clone();
        changed.password_hash = "another one".to_string();
        let store = &self.store;
        let reset = store.set_password_and_end_sessions(&read, &changed, None);
        reset.await.map(|_| ())
    }

    /// Whose permissions were built so far.
    pub fn users(&self) -> Vec<String> {
        self.built
            .lock()
            .iter()
            .map(|(user, _)| user.clone())
            .collect()
    }

    /// The projects each was in when their permissions were built, sorted.
    pub fn projects(&self) -> Vec<Vec<String>> {
        let built = self.built.lock();
        built.iter().map(|(_, projects)| projects.clone()).collect()
    }
}

#[async_trait]
impl PermissionRefresher for Refreshed {
    async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
        if self.fails.load(Ordering::SeqCst) {
            return Err(DbError::Database("Valkey did not answer".to_string()));
        }
        if self.resets_password.load(Ordering::SeqCst) {
            let reset = self.reset_password_of(user_id).await;
            reset.map_err(|error| DbError::Database(error.to_string()))?;
        }
        let projects = self.store.user_projects(user_id).await;
        let mut projects: Vec<String> = projects
            .map_err(|error| DbError::Database(error.to_string()))?
            .into_iter()
            .collect();
        projects.sort();
        self.built.lock().push((user_id.to_string(), projects));
        Ok(())
    }

    async fn refresh_permissions_in_project(&self, _: &str, _: &str) -> Result<(), DbError> {
        Err(DbError::Database(
            "no sign-in builds one project".to_string(),
        ))
    }

    async fn forget_permissions_in_projects(&self, _: &[(&str, &str)]) {}
}

/// The email settings of a server with a mail server of its own.
pub fn custom_smtp() -> ServerEmailConfig {
    ServerEmailConfig {
        email_server_type: Some("Custom SMTP".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some(587),
        smtp_from_email: Some("noreply@example.com".to_string()),
        smtp_from_name: Some("OneUptime".to_string()),
        ..Default::default()
    }
}

/// A server whose email is set up, so the links it is asked for go out.
pub fn sends_email(app: &App) {
    app.store.set_server_email_config(Some(custom_smtp()));
}

pub struct App {
    pub router: axum::Router,
    pub state: Arc<IdentityAppState>,
    pub store: Arc<TwinStore>,
    pub mailer: Arc<InMemoryAccountMailer>,
    pub refreshed: Arc<Refreshed>,
}

impl App {
    /// A self-hosted server.
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_config(AuthConfig::new(HOST, HttpProtocol::Https, SECRET))
    }

    /// OneUptime's cloud (`IsBillingEnabled`).
    pub fn cloud() -> Result<Self, Box<dyn std::error::Error>> {
        let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
        config.is_billing_enabled = true;
        Self::with_config(config)
    }

    pub fn with_config(config: AuthConfig) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_challenges(config, Arc::new(InMemoryChallengeStore::new()))
    }

    pub fn with_challenges(
        config: AuthConfig,
        challenges: Arc<dyn ChallengeStore>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_parts(config, challenges, Arc::new(NoFetcher))
    }

    /// A server whose requests to identity providers `fetcher` answers.
    pub fn with_fetcher(
        config: AuthConfig,
        fetcher: Arc<dyn OidcHttpFetcher>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_parts(config, Arc::new(InMemoryChallengeStore::new()), fetcher)
    }

    /// A server whose emails to the addresses callers name `limits` counts.
    pub fn with_message_limits(
        config: AuthConfig,
        limits: MessageLimits,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let challenges = Arc::new(InMemoryChallengeStore::new());
        let captcha = CaptchaVerifier::new(false, None);
        Self::with_limits(config, challenges, Arc::new(NoFetcher), limits, captcha)
    }

    /// A server that checks the captcha of the routes Node asks one of
    /// with `captcha`.
    pub fn with_captcha(
        config: AuthConfig,
        captcha: CaptchaVerifier,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let challenges = Arc::new(InMemoryChallengeStore::new());
        let limits = MessageLimits::default();
        Self::with_limits(config, challenges, Arc::new(NoFetcher), limits, captcha)
    }

    fn with_parts(
        config: AuthConfig,
        challenges: Arc<dyn ChallengeStore>,
        fetcher: Arc<dyn OidcHttpFetcher>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let captcha = CaptchaVerifier::new(false, None);
        Self::with_limits(
            config,
            challenges,
            fetcher,
            MessageLimits::default(),
            captcha,
        )
    }

    fn with_limits(
        config: AuthConfig,
        challenges: Arc<dyn ChallengeStore>,
        fetcher: Arc<dyn OidcHttpFetcher>,
        limits: MessageLimits,
        captcha: CaptchaVerifier,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let store = ou_auth::testing::store(&config);
        let mailer = Arc::new(InMemoryAccountMailer::new());
        let refreshed = Arc::new(Refreshed::new(store.clone()));
        let state = IdentityAppState::new(config, store.clone(), challenges, fetcher)?
            .with_mailer(mailer.clone())
            .with_message_limits(limits)
            .with_captcha(captcha)
            .with_permission_refresher(refreshed.clone());
        let state = Arc::new(state);
        Ok(Self {
            router: build_identity_router(state.clone()),
            state,
            store,
            mailer,
            refreshed,
        })
    }

    /// The same server, with `change` made to its state before it starts.
    pub fn changed(
        self,
        change: impl FnOnce(IdentityAppState) -> IdentityAppState,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        drop(self.router);
        let state = Arc::into_inner(self.state).ok_or("the server has started")?;
        let state = Arc::new(change(state));
        Ok(Self {
            router: build_identity_router(state.clone()),
            state,
            ..self
        })
    }

    /// The same server, to which no number of attempts is too many.
    pub fn without_attempt_limits(self) -> Result<Self, Box<dyn std::error::Error>> {
        let mut config = IdentityRateLimitConfig::default();
        for bucket in config.buckets.values_mut() {
            bucket.per_account_limit = u64::MAX;
            bucket.per_ip_limit = u64::MAX;
        }
        let counts = IdentityRateLimit::new(Arc::new(InMemoryRateLimitStore::new()), config);
        let limits = AttemptLimits::new(Arc::new(counts), ClientIpResolver::default());
        self.changed(|state| state.with_attempt_limits(limits))
    }

    pub async fn send(
        &self,
        req: Request<Body>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let resp = self.router.clone().oneshot(req).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, headers, bytes))
    }

    pub async fn post(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let (status, headers, bytes) = self.send(request).await?;
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, headers, value))
    }

    pub async fn post_form(
        &self,
        uri: &str,
        fields: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))?;
        self.send(request).await
    }

    /// The email sent so far, once the work after the answers is done.
    pub async fn outbox(&self) -> Result<Vec<AccountMail>, Box<dyn std::error::Error>> {
        let done = self.state.after_answer.wait();
        tokio::time::timeout(std::time::Duration::from_secs(30), done).await?;
        Ok(self.mailer.sent())
    }

    /// The extended email sent so far, once the work after the answers is done.
    pub async fn extended_outbox(
        &self,
    ) -> Result<Vec<ExtendedAccountMail>, Box<dyn std::error::Error>> {
        let done = self.state.after_answer.wait();
        tokio::time::timeout(std::time::Duration::from_secs(30), done).await?;
        Ok(self.mailer.sent_extended())
    }

    /// The account at `email`.
    pub async fn account(&self, email: &str) -> Result<UserRecord, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .find_user_by_email(email)
            .await?
            .ok_or("no such account")?)
    }

    /// Seeds `PROJECT` with `TEAM` and room for `seats`, and its enabled SAML
    /// provider `PROVIDER` that adds newcomers to `TEAM`.
    pub fn seed_project_saml(&self, idp: &Idp, seats: usize) {
        self.store
            .seed_project(PROJECT, vec![TEAM.to_string()], Some(seats));
        self.store
            .seed_saml_provider(saml_provider(PROVIDER, idp, &[TEAM]));
    }

    /// Has an account at `email` from before single sign-on first signs in to it. What was added to
    /// one that a project's provider makes ends with the first sign-in through the server's own.
    pub async fn knows(&self, email: &str) -> TestResult {
        let account = user(email, "Known-For-Long-1")?;
        self.store.upsert_user(account).await?;
        Ok(())
    }

    /// A SAML provider of each kind a server has, on and set up to believe `idp`: `PROJECT`'s, the
    /// server's own, and a status page's, a dashboard's and a form's, in that order.
    pub fn seed_saml_of_every_kind(&self, idp: &Idp) -> Vec<SamlPlace> {
        self.seed_project_saml(idp, 10);
        let global = Uuid::new_v4().to_string();
        let mut places = vec![
            SamlPlace {
                provider: PROVIDER.to_string(),
                owner: Some(PROJECT.to_string()),
                acs: format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"),
                sp: SamlServiceProvider::for_project_sso(
                    HttpProtocol::Https,
                    HOST,
                    PROJECT,
                    PROVIDER,
                ),
            },
            SamlPlace {
                provider: global.clone(),
                owner: None,
                acs: format!("/api/identity/global-idp-login/{global}"),
                sp: SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global),
            },
        ];
        let made_for: [(PrivateResourceKind, &str, MadeFor); 3] = [
            (
                PrivateResourceKind::StatusPage,
                "status-page",
                SamlServiceProvider::for_status_page_sso,
            ),
            (
                PrivateResourceKind::Dashboard,
                "dashboard",
                SamlServiceProvider::for_dashboard_sso,
            ),
            (
                PrivateResourceKind::Form,
                "form",
                SamlServiceProvider::for_form_sso,
            ),
        ];
        for (kind, path, made_for) in made_for {
            let (resource, provider) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
            self.store.seed_private_resource(PrivateResourceConfig {
                kind,
                resource_id: resource.clone(),
                project_id: resource.clone(),
                require_sign_in: true,
                allow_password_sign_in: false,
                public_url: format!("https://{path}.example.com/"),
                name: "Private Page".to_string(),
                allow_magic_link_sign_in: true,
            });
            places.push(SamlPlace {
                acs: format!("/api/identity/{path}-idp-login/{resource}/{provider}"),
                sp: made_for(HttpProtocol::Https, HOST, &resource, &provider),
                owner: Some(resource),
                provider,
            });
        }
        for place in places.iter().skip(1) {
            let mut provider = saml_provider(&place.provider, idp, &[]);
            provider.owner_id = place.owner.clone();
            self.store.seed_saml_provider(provider);
        }
        places
    }

    /// Signs in through `PROJECT`'s provider as `email`.
    pub async fn saml_sign_in(
        &self,
        idp: &Idp,
        email: &str,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
        let response = STANDARD.encode(idp.response(&sp, email)?);
        self.post_form(
            &format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"),
            &[("SAMLResponse", &response)],
        )
        .await
    }
}

/// Whom a SAML answer is made for, by the kind of its provider, its owner and its ID.
type MadeFor = fn(HttpProtocol, &str, &str, &str) -> SamlServiceProvider;

/// Where one SAML provider sends a person back to.
pub struct SamlPlace {
    /// The provider's ID.
    pub provider: String,
    /// The project, status page, dashboard or form it belongs to; none for the server's own.
    pub owner: Option<String>,
    /// Where its answers are posted.
    pub acs: String,
    /// Whom its answers are made for.
    pub sp: SamlServiceProvider,
}

/// `PROJECT`'s enabled SAML provider `id`, adding newcomers to `teams`.
pub fn saml_provider(id: &str, idp: &Idp, teams: &[&str]) -> SamlProviderConfig {
    SamlProviderConfig {
        id: id.to_string(),
        owner_id: Some(PROJECT.to_string()),
        name: "Project IdP".to_string(),
        description: String::new(),
        is_enabled: true,
        sign_on_url: format!("{ISSUER}/sso"),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: ISSUER.to_string(),
        public_certificate_pem: idp.cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: teams.iter().map(|t| t.to_string()).collect(),
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

/// What a request can hold in place of text: nothing, a number, a list, an object, and the
/// conditions and typed values the API's queries are written with.
pub fn no_text() -> Vec<Value> {
    vec![
        Value::Null,
        json!(true),
        json!(42),
        json!([]),
        json!(["ada@example.com"]),
        json!({}),
        json!({ "value": "ada@example.com" }),
        json!({ "$ne": "" }),
        json!({ "_type": "NotNull" }),
        json!({ "_type": "NotEqual", "value": "" }),
        json!({ "_type": "Includes", "value": ["ada@example.com"] }),
        json!({ "_type": "Search", "value": "a" }),
        json!({ "_type": "Email", "value": { "_type": "NotNull" } }),
        json!({ "_type": "HashedString", "value": ["ada@example.com"] }),
        json!({ "_type": "ObjectID", "value": 42 }),
    ]
}

/// A verified, unblocked account with `password`.
pub fn user(email: &str, password: &str) -> Result<UserRecord, AuthError> {
    let salt = PasswordHash::generate_salt();
    Ok(UserRecord {
        id: Uuid::new_v4().to_string(),
        email: email.to_string(),
        name: "Test User".to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: PasswordHash::hash(password, &salt, SECRET)?,
        password_salt: Some(salt),
        is_password_generated: false,
        is_email_verified: true,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    })
}

/// The value of `name` in `link`'s query.
pub fn query_value(link: &str, name: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(url::Url::parse(link)?
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .ok_or("no such query parameter")?)
}

/// The log lines this thread writes while the guard [`Logs::record`] gives
/// with it is held.
#[derive(Debug, Clone, Default)]
pub struct Logs(Arc<parking_lot::Mutex<Vec<u8>>>);

impl Logs {
    pub fn record() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock()).into_owned()
    }
}

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A SAML identity provider that signs what it asserts.
pub struct Idp {
    key: RsaKeyPair,
    pub cert: String,
}

impl Idp {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let cert = build_self_signed_rsa_x509_pem(&key, "idp.example.com")?;
        Ok(Self { key, cert })
    }

    /// A signed response naming `email`.
    pub fn response(
        &self,
        sp: &SamlServiceProvider,
        email: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.response_from(sp, email, ISSUER)
    }

    /// A signed response naming `email`, whose assertion says `issuer` made it.
    pub fn response_from(
        &self,
        sp: &SamlServiceProvider,
        email: &str,
        issuer: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.signed(sp, email, issuer, None, Some(Utc::now()))
    }

    /// A signed response naming `email` that answers the request `request_id`, and says they
    /// signed in at `signed_in_at`, or not when.
    pub fn answer(
        &self,
        sp: &SamlServiceProvider,
        email: &str,
        request_id: &str,
        signed_in_at: Option<DateTime<Utc>>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.signed(sp, email, ISSUER, Some(request_id), signed_in_at)
    }

    fn signed(
        &self,
        sp: &SamlServiceProvider,
        email: &str,
        issuer: &str,
        request_id: Option<&str>,
        signed_in_at: Option<DateTime<Utc>>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let answers = request_id
            .map(|id| format!(r#" InResponseTo="{id}""#))
            .unwrap_or_default();
        let signed_in = signed_in_at
            .map(|at| format!(r#" AuthnInstant="{}""#, at.to_rfc3339()))
            .unwrap_or_default();
        let now = Utc::now();
        let (nb, noa, at) = (
            (now - Duration::seconds(30)).to_rfc3339(),
            (now + Duration::seconds(300)).to_rfc3339(),
            now.to_rfc3339(),
        );
        let assertion_id = format!("_a_{}", Uuid::new_v4().simple());
        let assertion = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="{assertion_id}" Version="2.0" IssueInstant="{at}"><saml:Issuer>{issuer}</saml:Issuer><saml:Subject><saml:NameID>{email}</saml:NameID><saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData{answers} Recipient="{}" NotOnOrAfter="{noa}"/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{nb}" NotOnOrAfter="{noa}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AuthnStatement{signed_in} SessionIndex="_si_1"><saml:AuthnContext><saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></saml:AuthnContext></saml:AuthnStatement></saml:Assertion>"#,
            sp.reply_url, sp.entity_id
        );
        let signature = build_enveloped_rsa_sha256_signature_xml(
            &assertion,
            &assertion_id,
            &self.key,
            Some(&cert_pem_to_raw_b64(&self.cert)?),
        )?;
        let assertion = assertion.replace("</saml:Issuer>", &format!("</saml:Issuer>{signature}"));
        Ok(format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r_{assertion_id}" Version="2.0" IssueInstant="{at}" Destination="{}"><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{issuer}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{assertion}</samlp:Response>"#,
            sp.reply_url
        ))
    }

    /// A signed SAML response carrying bearer `SubjectConfirmation` elements for every address in
    /// `recipients` and `Audience` set to `audience` (omitting optional `Response@Destination`),
    /// used to test replay protection across alternate Reply URL spellings (#21239).
    pub fn response_for_recipients(
        &self,
        recipients: &[&str],
        audience: &str,
        email: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let now = Utc::now();
        let (nb, noa, at) = (
            (now - Duration::seconds(30)).to_rfc3339(),
            (now + Duration::seconds(300)).to_rfc3339(),
            now.to_rfc3339(),
        );
        let assertion_id = format!("_a_{}", Uuid::new_v4().simple());
        let confirmations: String = recipients
            .iter()
            .map(|recipient| {
                format!(
                    r#"<saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{recipient}" NotOnOrAfter="{noa}"/></saml:SubjectConfirmation>"#
                )
            })
            .collect();
        let assertion = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="{assertion_id}" Version="2.0" IssueInstant="{at}"><saml:Issuer>{ISSUER}</saml:Issuer><saml:Subject><saml:NameID>{email}</saml:NameID>{confirmations}</saml:Subject><saml:Conditions NotBefore="{nb}" NotOnOrAfter="{noa}"><saml:AudienceRestriction><saml:Audience>{audience}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AuthnStatement AuthnInstant="{at}" SessionIndex="_si_1"><saml:AuthnContext><saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></saml:AuthnContext></saml:AuthnStatement></saml:Assertion>"#
        );
        let signature = build_enveloped_rsa_sha256_signature_xml(
            &assertion,
            &assertion_id,
            &self.key,
            Some(&cert_pem_to_raw_b64(&self.cert)?),
        )?;
        let assertion = assertion.replace("</saml:Issuer>", &format!("</saml:Issuer>{signature}"));
        Ok(format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r_{assertion_id}" Version="2.0" IssueInstant="{at}"><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{ISSUER}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{assertion}</samlp:Response>"#
        ))
    }
}
