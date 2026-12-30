//! Sending an email as Node's `MailService.send` sends it
//! (`App/FeatureSet/Notification/Services/MailService.ts`): rendered with the
//! server's branding, its images attached within the size limit, sent with the
//! project's mail server or the server's own settings, sent again without its images
//! when the mail service refuses them, and kept in the project's Email Log, the
//! server's own email log and the on-call page's timeline as Node keeps it. An email
//! sent in this process for a project a master admin blocked is refused first, as Node's
//! `MailService.sendMail` refuses it (`BlockedProjectNotifications`); the Mail API's
//! route sends what it is posted, as Node's does.
//!
//! Each email is counted for OneUptime Health > Delivery as Node's `measureDispatch`
//! counted it (`ou_delivery_ledger`): sent once the mail service took it, failed with
//! the mail server's reply code or the HTTP status its API answered, and not sent for
//! a blocked project; on the project's own mail server when the caller handed one.
//!
//! Operator-uploaded product branding and status-page logos are carried inline as CID
//! attachments (`EmailLogos`, `EmailCarriedLogos` + `EmailSize::attach_within_limit`), and Amazon SES
//! project IAM roles are assumed with same-account refusal and `#10405` ExternalId checks.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_pg::DbError;
use ou_delivery_ledger::{
    reason, DeliveryChannel, DeliveryConfig, DeliveryDispatch, DeliveryProvider,
};
use ou_markdown::{
    parse_inline_image_data_uri, CarriedLogo, EmailCarriedLogos, EmailInlineImage,
    EmailInlineImages, EmailPlainText, EmailSize, MAX_CARRIED_LOGOS_PER_EMAIL, MAX_EMAIL_BYTES,
};
use ou_runtime::job_places::WaitsOutside;
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

use crate::another_try::DATABASE_NOT_READ;
use crate::aws_sign_in::AwsSignIn;
use crate::aws_sts::AwsStsClient;
use crate::blocked_projects::{refusal, BlockedProjectCache};
use crate::credentials_checks::{CredentialsCheckOutcome, SERVER_CREDENTIALS_CHECK_TIMEOUT};
use crate::email::{
    EmailError, EmailFileAttachment, EmailMessage, HttpMailApi, MailTransport, SmtpAuth,
    SmtpOAuthConfig, SmtpOAuthGrant, SmtpOAuthService, SmtpRetries, SmtpSessionPool, SmtpTimeouts,
    SmtpTlsMode, SmtpTransport,
};
use crate::email_address::{
    is_valid_email_address, new_email, read_email_address, read_email_addresses, to_email,
};
use crate::email_log::{
    failure_status_message, is_kept_in_server_email_log, sent_status_message, server_email_log_row,
    without_recipient, EmailAbout, EmailLogRow, MailStatus, ServerEmailLogFacts,
};
use crate::email_logos::{EmailLogos, Logo};
use crate::email_providers::{
    AmazonSesTransport, GraphOAuth, MailgunTransport, MicrosoftGraphTransport, PostmarkTransport,
    ResendTransport, SendGridTransport, MICROSOFT_GRAPH_ORIGIN, POSTMARK_ORIGIN, RESEND_ORIGIN,
    SENDGRID_ORIGIN,
};
use crate::email_settings::{
    email_server_type, global_email_provider_server, global_smtp_config,
    project_smtp_config_to_email_server, sendgrid_config, EmailServer, EmailServerType,
    MailTransportType, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettingsRead,
    AMAZON_SES_SERVER_IAM_ROLE, OAUTH_JWT_BEARER, SERVER_EMAIL_NOT_SET_UP_MESSAGE, SMTP_AUTH_OAUTH,
    SMTP_AUTH_USERNAME_AND_PASSWORD,
};
use crate::email_settings::{js_text, js_truthy, posted_email_server, posts_email_server};
use crate::email_store::EmailStore;
use crate::email_templates::{
    record_link, render_email, EmailBranding, EmailEnvelope, EmailRenderError, EmailRenderSettings,
    RenderedEmail,
};
use crate::handlebars::{escape_html, is_js_space};
use crate::project_sending::{ProjectFailure, ProjectMessage, ProjectSendingOutcome};
use crate::sending_health::ServerSendingChannel;
use crate::smtp_egress::{allowed_addresses, EgressPolicy, HostResolver, SMTP_SERVER_LABEL};
use crate::whose_failure::{went_out, FailedSend};

/// Maximum concurrent SMTP connections per mail server configuration (matches Node's
/// nodemailer pool `maxConnections = 100`, `#14452` Finding 6).
const MAX_SMTP_CONCURRENT_CONNECTIONS: usize = 100;

/// How long the name, logo and support address saved in `GlobalConfig` are kept before they are
/// read again.
const BRANDING_CACHE_TTL: Duration = Duration::from_secs(30);

/// How soon they are read again after a read that failed.
const BRANDING_RETRY_AFTER_FAILURE: Duration = Duration::from_secs(5);

/// Pooled wrapper around [`SmtpTransport`] reusing signed-in SMTP sessions and
/// enforcing bounded parallel connections per server configuration (`#14452`, `#21681`).
#[derive(Debug, Clone)]
pub struct PooledSmtpTransport {
    inner: SmtpTransport,
    pool: Arc<SmtpSessionPool>,
}

#[async_trait]
impl MailTransport for PooledSmtpTransport {
    fn provider_name(&self) -> &'static str {
        self.inner.provider_name()
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        self.inner.check_credentials().await
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.inner.send_mail_pooled(&self.pool, message).await
    }
}

/// How long nodemailer waits for an SMTP server's greeting at most
/// (`DEFAULT_SMTP_GREETING_TIMEOUT_MS`).
const SMTP_GREETING_TIMEOUT: Duration = Duration::from_secs(30);

/// How long an SMTP session waits on the server by default (`connectionTimeout`
/// and `DEFAULT_SMTP_SOCKET_TIMEOUT_MS`).
const SMTP_DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// nodemailer's implicit-TLS port.
const IMPLICIT_TLS_PORT: u16 = 465;

/// What an SMTP server without a host or port is refused with
/// (`resolveConnectionSettings`).
pub const SMTP_HOST_AND_PORT_REQUIRED_MESSAGE: &str = "SMTP transport requires Hostname and Port. If you intended to use Microsoft Graph, set Transport to 'Microsoft Graph'.";

/// What an SMTP server signing in with OAuth is refused with when a setting is blank.
pub const SMTP_OAUTH_INCOMPLETE_MESSAGE: &str = "OAuth configuration is incomplete. Please provide Client ID, Client Secret, Token URL, and Scope.";

/// What an SMTP server signing in with OAuth is refused with without a username.
pub const SMTP_OAUTH_USERNAME_REQUIRED_MESSAGE: &str =
    "Username (email address) is required for OAuth authentication.";

/// What a project's SendGrid without a key is refused with
/// (`transportViaProjectSendGrid`).
pub const PROJECT_SENDGRID_KEY_REQUIRED_MESSAGE: &str = "SendGrid needs an API Key.";

/// What an email is refused with when nothing would send it.
pub const EMAIL_SERVER_NOT_FOUND_MESSAGE: &str = "Email server not found";

/// What a project's Amazon SES config signing in with the server's IAM role is
/// refused with.
pub const AMAZON_SES_PROJECT_IAM_ROLE_MESSAGE: &str = "A project's Amazon SES config signs in with an access key. Only this server's own email settings may sign in with its IAM role.";

/// What the server's Amazon SES signing in with its IAM role is refused with without
/// a Region.
pub const AMAZON_SES_IAM_ROLE_REGION_MESSAGE: &str =
    "Amazon SES needs a Region to sign in with this server's IAM role.";

/// What an Amazon SES config signing in with a project's role is refused with when a
/// setting is blank (`AMAZON_SES_ROLE_CONFIG_INCOMPLETE`).
pub const AMAZON_SES_ROLE_CONFIG_INCOMPLETE_MESSAGE: &str =
    "Amazon SES needs a Role ARN and a Region to sign in with an IAM role.";

/// An email to send: Node's `EmailMessage` (`Common/Types/Email/EmailMessage.ts`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutgoingEmail {
    /// Who it goes to (`toEmail`).
    pub to_email: String,
    /// What it says before it is rendered.
    pub envelope: EmailEnvelope,
    /// What the project's Email Log names it by, when not its subject
    /// (`projectLogSubject`).
    pub project_log_subject: Option<String>,
    /// Who else it goes to (`ccEmails`).
    pub cc_emails: Vec<String>,
    /// Where a reply goes (`replyToEmail`).
    pub reply_to_email: Option<String>,
    /// The files it carries (`attachments`).
    pub attachments: Vec<EmailFileAttachment>,
}

/// How an email is sent, and what it is about: `MailService.send`'s options.
#[derive(Debug, Clone, Default)]
pub struct EmailSendOptions {
    /// The project it is sent for, whose Email Log keeps it (`projectId`).
    pub project_id: Option<String>,
    /// The project's own mail server, else the server's settings send it
    /// (`emailServer`).
    pub email_server: Option<EmailServer>,
    /// How long the mail service is waited on (`timeout`).
    pub timeout: Option<Duration>,
    /// The records it is about (`incidentId`, `userOnCallLogTimelineId`, ...); its
    /// mail server's id is taken from `email_server`.
    pub about: EmailAbout,
}

#[derive(Debug, Clone, Copy)]
struct SendMode<'a> {
    headers: &'a BTreeMap<String, String>,
    checks_afresh: bool,
}

/// Why an email was not sent, as Node's exceptions say it.
#[derive(Debug, Error)]
pub enum EmailSendError {
    /// A `BadDataException`: a setting or a field the caller can fix.
    #[error("{0}")]
    BadData(String),
    /// Answered as [`Self::BadData`], for a reason that passes: the mail server's name was not
    /// found, or what signs the email in was not reached.
    #[error("{0}")]
    NotNow(String),
    /// The mail service's refusal, or a failure to reach it.
    #[error("{}", mail_error_message(.0))]
    Mail(EmailError),
    /// A template that does not render.
    #[error("{0}")]
    Render(#[from] EmailRenderError),
    /// A read of Node's tables that failed. The email's line does not have the database's own
    /// words, and the server's log does ([`settings_not_read`]).
    #[error("{}", DATABASE_NOT_READ)]
    Store(#[source] DbError),
    /// A plain `Error`: a request Node cannot read.
    #[error("{0}")]
    Failed(String),
    /// Nothing is sent for a project a master admin blocked: Node's sender answers 403
    /// with this reason (`BlockedProjectNotifications.getRefusal`).
    #[error("{0}")]
    ProjectBlocked(String),
}

impl EmailSendError {
    /// The exception Node throws for it, which `expressErrorHandler` answers with its
    /// status and message; `None` for a plain `Error`, answered as unexplained.
    pub const fn exception_code(&self) -> Option<ExceptionCode> {
        match self {
            Self::BadData(_)
            | Self::NotNow(_)
            | Self::Mail(
                EmailError::Validation(_)
                | EmailError::Provider { .. }
                | EmailError::OAuth(_)
                | EmailError::SignInNotAnswered(_),
            ) => Some(ExceptionCode::BadDataException),
            Self::ProjectBlocked(_) => Some(ExceptionCode::ForbiddenException),
            Self::Mail(_) | Self::Render(_) | Self::Failed(_) => None,
            Self::Store(error) => Some(error.exception_code()),
        }
    }
}

/// What a mail service's error says, as Node's error says it (`err.message`).
fn mail_error_message(error: &EmailError) -> &str {
    match error {
        EmailError::Template(message)
        | EmailError::Validation(message)
        | EmailError::OAuth(message)
        | EmailError::SignInNotAnswered(message)
        | EmailError::Transport(message)
        | EmailError::Unanswered(message)
        | EmailError::Provider { message, .. }
        | EmailError::Smtp { message, .. } => message,
    }
}

/// An email that was not sent.
struct Unsent {
    why: Box<EmailSendError>,
    /// The address it was sent from, once its mail service was asked to take it.
    asked_from: Option<String>,
}

impl<E: Into<EmailSendError>> From<E> for Unsent {
    /// It failed before a mail service was asked.
    fn from(why: E) -> Self {
        Self {
            why: Box::new(why.into()),
            asked_from: None,
        }
    }
}

impl Unsent {
    /// The mail service was asked to take it from this address, and it failed.
    fn asked(why: EmailSendError, from: &str) -> Self {
        Self {
            why: Box::new(why),
            asked_from: Some(from.to_owned()),
        }
    }
}

/// The database did not answer the settings an email is sent with.
fn settings_not_read(error: DbError) -> EmailSendError {
    tracing::error!(%error, "The settings an email is sent with could not be read");
    EmailSendError::Store(error)
}

/// Why an email cannot be handed to its mail service, in these `words`: for good, or for now.
fn not_ready(passes: bool, words: String) -> EmailSendError {
    if passes {
        EmailSendError::NotNow(words)
    } else {
        EmailSendError::BadData(words)
    }
}

/// What an email that was not sent says of itself (the `catch` of `sendInternal`).
fn failure_status(error: &EmailSendError) -> String {
    failure_status_message(&error.to_string())
}

/// The server's log says it when nothing else can.
fn not_written(what: &str, error: &DbError) {
    tracing::error!(%error, "It could not be written down that {what}");
}

/// A setting JavaScript reads as filled in: set, and not empty.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

/// The mail services an email goes through.
#[async_trait]
pub trait MailTransports: Send + Sync + fmt::Debug {
    /// The transport an email sent with `server` goes through (`transportMail`, and
    /// `createMailer` for SMTP), the server's settings checked as Node checks them.
    async fn transport(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError>;

    /// Like [`Self::transport`], but checks any project IAM role trust policy afresh
    /// (bypassing cached sessions and verdicts, used by `POST /smtp-config/test`).
    async fn transport_checking_afresh(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        self.transport(server, timeout).await
    }

    /// The server's own SendGrid (`SendGridMailProvider` with its `SendGridConfig`).
    fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport>;
}

/// The real mail services: SMTP, Microsoft Graph and the HTTP APIs, as Node's
/// `MailService` and its providers reach them.
#[derive(Debug, Clone)]
pub struct ProviderMailTransports {
    /// The HTTP client the API providers share, with its per-config send slots.
    pub api: HttpMailApi,
    /// Where SMTP and Microsoft Graph OAuth tokens are fetched and cached.
    pub oauth: SmtpOAuthService,
    /// Which SMTP servers a project's email may reach.
    pub egress: EgressPolicy,
    /// Where an SMTP server's host is looked up.
    pub resolver: Arc<dyn HostResolver>,
    /// Microsoft Graph's origin.
    pub graph_origin: String,
    /// SendGrid's origin.
    pub sendgrid_origin: String,
    /// Postmark's origin.
    pub postmark_origin: String,
    /// Resend's origin.
    pub resend_origin: String,
    /// Mailgun's origin, else its region's.
    pub mailgun_origin: Option<String>,
    /// Amazon SES's origin, else its region's.
    pub amazon_ses_origin: Option<String>,
    /// AWS STS client used for Amazon SES server IAM role and project cross-account role sign-in.
    pub aws_sts: AwsStsClient,
    /// Per-SMTP-server reusable session pools (`<= 100` concurrent sessions per server).
    smtp_pools: Arc<Mutex<HashMap<String, Arc<SmtpSessionPool>>>>,
}

impl ProviderMailTransports {
    /// The mail services at their own addresses: OAuth tokens cached in `cache`, and a
    /// project's SMTP server and token URL reached only as `egress` allows.
    pub fn new(cache: Arc<dyn CacheBackend>, egress: EgressPolicy) -> Self {
        let mut aws_sts = AwsStsClient::default();
        aws_sts.set_role_check_cache(Arc::clone(&cache));
        Self {
            api: HttpMailApi::default(),
            oauth: SmtpOAuthService::new(cache).with_ssrf_policy(egress.ssrf_policy()),
            egress,
            resolver: Arc::new(crate::smtp_egress::SystemResolver),
            graph_origin: MICROSOFT_GRAPH_ORIGIN.to_string(),
            sendgrid_origin: SENDGRID_ORIGIN.to_string(),
            postmark_origin: POSTMARK_ORIGIN.to_string(),
            resend_origin: RESEND_ORIGIN.to_string(),
            mailgun_origin: None,
            amazon_ses_origin: None,
            aws_sts,
            smtp_pools: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn smtp_pool_for(&self, server: &EmailServer) -> Arc<SmtpSessionPool> {
        let mut fingerprint = String::new();
        for part in [
            server.id.as_deref().unwrap_or("server"),
            server.host.as_deref().unwrap_or(""),
            &server.port.unwrap_or(0).to_string(),
            &server.secure.unwrap_or(false).to_string(),
            server.auth_type.as_deref().unwrap_or(""),
            server.username.as_deref().unwrap_or(""),
            server.password.as_deref().unwrap_or(""),
            server.client_id.as_deref().unwrap_or(""),
            server.client_secret.as_deref().unwrap_or(""),
            server.token_url.as_deref().unwrap_or(""),
            server.scope.as_deref().unwrap_or(""),
            server.oauth_provider_type.as_deref().unwrap_or(""),
        ] {
            fingerprint.push_str(&part.len().to_string());
            fingerprint.push(':');
            fingerprint.push_str(part);
            fingerprint.push('\0');
        }
        let key = ou_http_kit::aws_sigv4::sha256_hex(fingerprint.as_bytes());
        let mut pools = self.smtp_pools.lock();
        if pools.len() >= 256 && !pools.contains_key(&key) {
            pools.retain(|_, pool| pool.idle_count() > 0 || Arc::strong_count(pool) > 1);
        }
        Arc::clone(
            pools
                .entry(key)
                .or_insert_with(|| Arc::new(SmtpSessionPool::new(MAX_SMTP_CONCURRENT_CONNECTIONS))),
        )
    }

    /// The HTTP client the API providers use, waiting `timeout` when one is
    /// given: either way on this transport's per-config gates.
    fn api_for(&self, timeout: Option<Duration>) -> HttpMailApi {
        timeout.map_or_else(
            || self.api.clone(),
            |timeout| self.api.with_timeout(timeout),
        )
    }

    /// The addresses a project's SMTP server may be reached at, or `None` for the
    /// server's own settings, whose host is looked up as it connects
    /// (`assertMailServerHostIsAllowed`).
    async fn pinned_addresses(&self, server: &EmailServer) -> Result<Vec<IpAddr>, EmailSendError> {
        let host = server.host.as_deref().unwrap_or_default();
        if server.id.is_none() || host.is_empty() {
            return Ok(Vec::new());
        }
        allowed_addresses(host, SMTP_SERVER_LABEL, self.egress, self.resolver.as_ref())
            .await
            .map_err(|refusal| not_ready(refusal.may_pass, refusal.words))
    }

    /// The OAuth settings a server signs in with (`SMTPOAuthService.getAccessToken`'s
    /// config), `subject` the user JWT Bearer acts as.
    fn oauth_config(server: &EmailServer, subject: &str) -> SmtpOAuthConfig {
        let secret = server.client_secret.clone().unwrap_or_default();
        let grant = if server.oauth_provider_type.as_deref() == Some(OAUTH_JWT_BEARER) {
            SmtpOAuthGrant::JwtBearer {
                private_key_pem: secret,
                subject: Some(subject.to_string()),
            }
        } else {
            SmtpOAuthGrant::ClientCredentials {
                client_secret: secret,
            }
        };
        SmtpOAuthConfig {
            token_url: server.token_url.clone().unwrap_or_default(),
            client_id: server.client_id.clone().unwrap_or_default(),
            scope: server.scope.clone().unwrap_or_default(),
            grant,
        }
    }

    /// The SMTP session an email to `server` goes through (`getTransporter`,
    /// `createTransporter`, `getOrCreateOAuthTransporter`), its host checked and
    /// pinned for a project's server.
    pub async fn smtp_transport(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
    ) -> Result<SmtpTransport, EmailSendError> {
        let auth_type = filled(&server.auth_type).unwrap_or(SMTP_AUTH_USERNAME_AND_PASSWORD);
        let auth = if auth_type == SMTP_AUTH_OAUTH {
            let complete = [
                &server.client_id,
                &server.client_secret,
                &server.token_url,
                &server.scope,
            ]
            .into_iter()
            .all(|value| filled(value).is_some());
            if !complete {
                return Err(EmailSendError::BadData(
                    SMTP_OAUTH_INCOMPLETE_MESSAGE.to_string(),
                ));
            }
            let username = filled(&server.username).ok_or(EmailSendError::BadData(
                SMTP_OAUTH_USERNAME_REQUIRED_MESSAGE.to_string(),
            ))?;
            let config = Self::oauth_config(server, username);
            let token = self
                .oauth
                .get_access_token(&config)
                .await
                .map_err(EmailSendError::Mail)?;
            SmtpAuth::XOAuth2 {
                username: username.to_string(),
                access_token: Some(token),
                oauth_config: Some(config),
            }
        } else {
            match (filled(&server.username), filled(&server.password)) {
                (Some(username), Some(password))
                    if auth_type == SMTP_AUTH_USERNAME_AND_PASSWORD =>
                {
                    SmtpAuth::Plain {
                        username: username.to_string(),
                        password: password.to_string(),
                    }
                }
                _ => SmtpAuth::None,
            }
        };
        let pinned_addresses = self.pinned_addresses(server).await?;
        let (Some(host), Some(port)) = (filled(&server.host), server.port.filter(|port| *port > 0))
        else {
            return Err(EmailSendError::BadData(
                SMTP_HOST_AND_PORT_REQUIRED_MESSAGE.to_string(),
            ));
        };
        let wants_secure = server.secure == Some(true);
        let tls_mode = match (port == IMPLICIT_TLS_PORT, wants_secure) {
            (true, true) => SmtpTlsMode::ImplicitTls,
            (true, false) => SmtpTlsMode::ImplicitTlsUnverified,
            (false, true) => SmtpTlsMode::StartTls,
            (false, false) => SmtpTlsMode::None,
        };
        let connection = timeout.unwrap_or(SMTP_DEFAULT_TIMEOUT);
        Ok(SmtpTransport {
            host: host.to_string(),
            port,
            pinned_addresses,
            tls_mode,
            auth,
            ehlo_domain: SmtpTransport::default_ehlo_domain(),
            oauth_service: Some(self.oauth.clone()),
            timeouts: SmtpTimeouts {
                connection,
                greeting: connection.min(SMTP_GREETING_TIMEOUT),
                socket: connection,
            },
            retries: SmtpRetries::default(),
        })
    }

    /// The Amazon SES transport for `server` (`AmazonSesMailProvider.send`'s sign-in):
    /// supports static access keys, the server's own IAM role (`AMAZON_SES_SERVER_IAM_ROLE`),
    /// and cross-account project IAM role assumption via AWS STS `AssumeRole` (`#14452` F3, `#10405`).
    fn amazon_ses(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
        checks_afresh: bool,
    ) -> Result<AmazonSesTransport, EmailSendError> {
        let trimmed = |value: &Option<String>| {
            value
                .as_deref()
                .map(|text| {
                    text.trim_matches(crate::handlebars::is_js_space)
                        .to_string()
                })
                .unwrap_or_default()
        };
        let region = trimmed(&server.aws_region).to_lowercase();
        let refused = |message: &str| Err(EmailSendError::BadData(message.to_string()));
        let signed_in = |region: String, sign_in: AwsSignIn| AmazonSesTransport {
            region,
            sign_in,
            base_url: self.amazon_ses_origin.clone(),
            api: self.api_for(timeout),
        };
        if server.aws_authentication_type.as_deref() == Some(AMAZON_SES_SERVER_IAM_ROLE) {
            if server.id.is_some() {
                return refused(AMAZON_SES_PROJECT_IAM_ROLE_MESSAGE);
            }
            if region.is_empty() {
                return refused(AMAZON_SES_IAM_ROLE_REGION_MESSAGE);
            }
            return Ok(signed_in(region, AwsSignIn::Server(self.aws_sts.clone())));
        }
        let role_arn = trimmed(&server.aws_role_arn);
        if !role_arn.is_empty() {
            let role_project_id = trimmed(&server.aws_role_project_id);
            let config_id = server.id.as_deref().map(str::trim).unwrap_or_default();
            let complete =
                !config_id.is_empty() && !role_project_id.is_empty() && !region.is_empty();
            if !complete {
                return refused(AMAZON_SES_ROLE_CONFIG_INCOMPLETE_MESSAGE);
            }
            let role = AwsSignIn::ProjectRole {
                sts: self.aws_sts.clone(),
                project_id: role_project_id,
                config_id: config_id.to_owned(),
                role_arn,
                checks_afresh,
            };
            return Ok(signed_in(region, role));
        }
        let key = AwsSignIn::access_key(
            trimmed(&server.aws_access_key_id),
            trimmed(&server.aws_secret_access_key),
        );
        Ok(signed_in(region, key))
    }

    async fn transport_with_mode(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
        checks_afresh: bool,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        let key = server.api_key.clone().unwrap_or_default();
        let api = self.api_for(timeout);
        Ok(match server.transport_type {
            MailTransportType::Smtp => Box::new(PooledSmtpTransport {
                inner: self.smtp_transport(server, timeout).await?,
                pool: self.smtp_pool_for(server),
            }),
            MailTransportType::MicrosoftGraph => {
                let subject = server
                    .username
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&server.from_email);
                Box::new(MicrosoftGraphTransport {
                    access_token: String::new(),
                    oauth: Some(GraphOAuth {
                        service: self.oauth.clone(),
                        config: Self::oauth_config(server, subject),
                    }),
                    base_url: self.graph_origin.clone(),
                    api,
                })
            }
            MailTransportType::AmazonSes => {
                Box::new(self.amazon_ses(server, timeout, checks_afresh)?)
            }
            MailTransportType::Mailgun => {
                let region = server.mailgun_region.unwrap_or_default();
                Box::new(MailgunTransport {
                    domain: server.mailgun_domain.clone().unwrap_or_default(),
                    api_key: key,
                    region,
                    base_url: self
                        .mailgun_origin
                        .clone()
                        .unwrap_or_else(|| region.api_base_url().to_string()),
                    api,
                })
            }
            MailTransportType::Postmark => Box::new(PostmarkTransport {
                server_token: key,
                base_url: self.postmark_origin.clone(),
                api,
            }),
            MailTransportType::Resend => Box::new(ResendTransport {
                api_key: key,
                base_url: self.resend_origin.clone(),
                api,
            }),
            MailTransportType::SendGrid => {
                if key.is_empty() {
                    return Err(EmailSendError::BadData(
                        PROJECT_SENDGRID_KEY_REQUIRED_MESSAGE.to_string(),
                    ));
                }
                Box::new(SendGridTransport {
                    api_key: key,
                    base_url: self.sendgrid_origin.clone(),
                    is_project_config: true,
                    api,
                })
            }
        })
    }
}

#[async_trait]
impl MailTransports for ProviderMailTransports {
    async fn transport(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        self.transport_with_mode(server, timeout, false).await
    }

    async fn transport_checking_afresh(
        &self,
        server: &EmailServer,
        timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        self.transport_with_mode(server, timeout, true).await
    }

    fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(SendGridTransport {
            api_key: config.api_key.clone(),
            base_url: self.sendgrid_origin.clone(),
            is_project_config: false,
            api: self.api.clone(),
        })
    }
}

/// What a sent email is made of before it goes: its subject, HTML and images.
#[derive(Debug, Clone)]
struct Prepared {
    subject: String,
    html: String,
    inline_images: Vec<EmailInlineImage>,
}

/// The mail server an email goes out with, what it is, and whether it is the server's own.
struct Sender {
    transport: Box<dyn MailTransport>,
    /// The mail service, as `notification.send.count` names it (`getMailProvider`).
    provider: DeliveryProvider,
    from_email: String,
    from_name: String,
    is_server_settings: bool,
}

/// What `GlobalConfig` said of the installation's name, logo and support address, and what the
/// license allowed when it was read.
#[derive(Debug, Clone)]
struct CachedBranding {
    read_again_at: Instant,
    branding: Option<EmailBranding>,
    support_email: Option<String>,
    help_and_support_active: bool,
    own_branding_active: bool,
}

/// Node's `MailService`: sends an email and keeps what Node keeps of it.
#[derive(Debug, Clone)]
pub struct MailService {
    store: Arc<dyn EmailStore>,
    transports: Arc<dyn MailTransports>,
    environment: ServerEmailEnvironmentReading,
    render_settings: EmailRenderSettings,
    admin_dashboard_url: String,
    blocked_projects: Arc<BlockedProjectCache>,
    branding_cache: Arc<Mutex<Option<CachedBranding>>>,
    logos: Arc<EmailLogos>,
}

impl MailService {
    /// The mail service reading and writing Node's tables through `store`, sending
    /// through `transports`, with the server's `GLOBAL_EMAIL_` variables as
    /// `environment` read them, its branding and kind in `render_settings`, and the
    /// Admin Dashboard's address the settings' messages send the admin to.
    pub fn new(
        store: Arc<dyn EmailStore>,
        transports: Arc<dyn MailTransports>,
        environment: ServerEmailEnvironmentReading,
        render_settings: EmailRenderSettings,
        admin_dashboard_url: String,
    ) -> Self {
        Self {
            store,
            transports,
            environment,
            render_settings,
            admin_dashboard_url,
            blocked_projects: Arc::default(),
            branding_cache: Arc::new(Mutex::new(None)),
            logos: Arc::new(EmailLogos::of_this_server()),
        }
    }

    pub(crate) fn store(&self) -> &dyn EmailStore {
        self.store.as_ref()
    }

    /// The same with its logos drawn by `painter`, as the server's own binary draws them there.
    #[cfg(feature = "testkit")]
    pub fn with_logo_painter(self, painter: crate::email_logos::LogoPainter) -> Self {
        Self {
            logos: Arc::new(EmailLogos::drawn_by(Some(painter))),
            ..self
        }
    }

    /// What an email is rendered with now: this server's kind, and the name, logo and support
    /// address saved in the Admin Dashboard, as far as the license allows them.
    ///
    /// The license is asked for every email, before anything read earlier is used, so one that
    /// lapses or is renewed counts from the next email on. It is the only way branding gets
    /// into an email: a `branding` in the settings this service was made with is not used.
    async fn effective_render_settings(&self) -> EmailRenderSettings {
        let help_and_support_active = self.store.is_help_and_support_active();
        let own_branding_active = self.store.is_own_branding_active();
        let cached = self.branding_cache.lock().clone();
        let current = match cached.filter(|cached| {
            cached.help_and_support_active == help_and_support_active
                && cached.own_branding_active == own_branding_active
                && Instant::now() < cached.read_again_at
        }) {
            Some(current) => current,
            None => {
                self.read_branding(help_and_support_active, own_branding_active)
                    .await
            }
        };
        EmailRenderSettings {
            branding: current.branding,
            server_support_email: self
                .render_settings
                .server_support_email
                .clone()
                .or(current.support_email),
            ..self.render_settings.clone()
        }
    }

    /// Reads the saved name, logo and support address, and keeps them for the next emails.
    ///
    /// When they cannot be read, what was read before stays - what the license still allows of
    /// it - and they are read again soon: a database that is away for a moment does not change
    /// the name the installation's emails go by.
    async fn read_branding(
        &self,
        help_and_support_active: bool,
        own_branding_active: bool,
    ) -> CachedBranding {
        let (branding, support_email, kept_for) = match self.store.saved_email_branding().await {
            Ok(saved) => {
                let (branding, support_email) = saved.unzip();
                (branding, support_email.flatten(), BRANDING_CACHE_TTL)
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Could not read the branding settings; emails keep what was read earlier until they can be read"
                );
                let (branding, support_email) = self
                    .branding_cache
                    .lock()
                    .clone()
                    .map(|earlier| (earlier.branding, earlier.support_email))
                    .unzip();
                (
                    branding.flatten().filter(|_| own_branding_active),
                    support_email.flatten().filter(|_| help_and_support_active),
                    BRANDING_RETRY_AFTER_FAILURE,
                )
            }
        };
        let read = CachedBranding {
            read_again_at: Instant::now() + kept_for,
            branding,
            support_email,
            help_and_support_active,
            own_branding_active,
        };
        *self.branding_cache.lock() = Some(read.clone());
        read
    }

    /// `envelope` as this service would send it, without sending it (`MailService.render`): what
    /// a preview shows.
    pub async fn render(
        &self,
        envelope: &EmailEnvelope,
    ) -> Result<RenderedEmail, EmailRenderError> {
        let render_settings = self.effective_render_settings().await;
        render_email(envelope, &render_settings, true)
    }

    /// The server's own email settings, read as a send reads them: the `GLOBAL_EMAIL_`
    /// variables once `GLOBAL_EMAIL_SERVER_TYPE` is set, else the saved ones.
    pub async fn read_server_email_settings(&self) -> Result<ServerEmailSettingsRead, DbError> {
        let saved = if self.environment.is_set {
            None
        } else {
            self.store.saved_server_email_settings().await?
        };
        Ok(ServerEmailSettingsRead::new(&self.environment, saved))
    }

    /// The server's email, checked through what it is sent with (`checkEmail`): the Email
    /// Server Type picked - SendGrid, Amazon SES, Mailgun, Postmark or Resend - and Custom
    /// SMTP when none is, over SMTP or through Microsoft Graph. Nothing is sent. `None` when
    /// there is nothing to ask; settings a send would refuse could not be checked, and say
    /// why, as the send would.
    pub async fn check_server_credentials(
        &self,
        read: &ServerEmailSettingsRead,
    ) -> Option<CredentialsCheckOutcome> {
        let options = EmailSendOptions {
            timeout: Some(SERVER_CREDENTIALS_CHECK_TIMEOUT),
            ..EmailSendOptions::default()
        };
        let sender = self
            .sender(read, email_server_type(read), &options, false)
            .await;
        match sender.map_err(|unsent| *unsent.why) {
            Ok(sender) => sender.transport.check_credentials().await,
            Err(EmailSendError::BadData(words) | EmailSendError::NotNow(words)) => {
                Some(CredentialsCheckOutcome::unchecked(words))
            }
            Err(err) => {
                tracing::warn!("Could not check the credentials of this server's email: {err}");
                None
            }
        }
    }

    /// Sends `email` for whoever sends one in this process, as Node's
    /// `MailService.sendMail` hands it to the Mail API: refused first for a project a
    /// master admin blocked, the page's timeline told why
    /// (`BlockedProjectNotifications.getRefusal`); else sent and kept as
    /// `MailService.send` sends and keeps it.
    pub async fn send(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
    ) -> Result<(), EmailSendError> {
        let empty = BTreeMap::new();
        self.send_with_mode(
            email,
            options,
            SendMode {
                headers: &empty,
                checks_afresh: false,
            },
        )
        .await
    }

    /// Like [`Self::send`], attaching custom MIME `headers` (e.g. RFC 8058 `List-Unsubscribe`
    /// and `List-Unsubscribe-Post`).
    pub async fn send_with_headers(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
        headers: &BTreeMap<String, String>,
    ) -> Result<(), EmailSendError> {
        self.send_with_mode(
            email,
            options,
            SendMode {
                headers,
                checks_afresh: false,
            },
        )
        .await
    }

    /// Like [`Self::send`], but probes any project Amazon SES IAM role afresh (used by
    /// `POST /smtp-config/test` so a newly fixed or broken trust policy takes effect immediately).
    pub async fn send_checking_role_afresh(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
    ) -> Result<(), EmailSendError> {
        let empty = BTreeMap::new();
        self.send_with_mode(
            email,
            options,
            SendMode {
                headers: &empty,
                checks_afresh: true,
            },
        )
        .await
    }

    async fn send_with_mode(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
        mode: SendMode<'_>,
    ) -> Result<(), EmailSendError> {
        if let Some(reason) = refusal(
            &self.blocked_projects,
            self.store.as_ref(),
            "Email",
            options.project_id.as_deref(),
            options.about.user_on_call_log_timeline_id.as_deref(),
        )
        .await
        {
            // Never reaches the sender that counts the rest (`getRefusal`'s `deliveryChannel`).
            ou_delivery_ledger::count_not_sent(
                DeliveryDispatch::start(DeliveryChannel::Email)
                    .on_call_page(options.about.user_on_call_log_timeline_id.is_some()),
            );
            return Err(EmailSendError::ProjectBlocked(reason));
        }
        self.deliver_with_mode(email, options, mode).await
    }

    /// Sends `email` as the Mail API's `MailService.send` sends it, and keeps what Node
    /// keeps of it: what `/email/send` is posted, with no check of the project's block,
    /// as Node's route makes none.
    pub(crate) async fn deliver(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
    ) -> Result<(), EmailSendError> {
        let empty = BTreeMap::new();
        self.deliver_with_mode(
            email,
            options,
            SendMode {
                headers: &empty,
                checks_afresh: false,
            },
        )
        .await
    }

    async fn deliver_with_mode(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
        mode: SendMode<'_>,
    ) -> Result<(), EmailSendError> {
        // How it went, for OneUptime Health > Delivery (`measureDispatch`): a mail server
        // the caller handed over is a project's own.
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Email)
            .on_call_page(options.about.user_on_call_log_timeline_id.is_some())
            .for_project(options.project_id.as_deref())
            .on_settings(if options.email_server.is_some() {
                DeliveryConfig::Project
            } else {
                DeliveryConfig::Server
            });
        let delivered = self
            .deliver_measured(email, options, mode, &mut dispatch)
            .await;
        if let Err(error) = &delivered {
            dispatch.set_failure_reason(email_failure_reason(error));
        }
        dispatch.end_as_sent(delivered.is_ok());
        delivered
    }

    /// [`Self::deliver`], telling `dispatch` once the mail service took the email.
    async fn deliver_measured(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
        mode: SendMode<'_>,
        dispatch: &mut DeliveryDispatch,
    ) -> Result<(), EmailSendError> {
        if !is_valid_email_address(&email.to_email) {
            return Err(EmailSendError::BadData(format!(
                "Email {} is not in valid format.",
                email.to_email
            )));
        }
        let mut email_log = options.project_id.as_deref().map(|project_id| {
            let mut about = options.about.clone();
            about.project_smtp_config_id = options
                .email_server
                .as_ref()
                .and_then(|server| server.id.clone());
            EmailLogRow::new(
                project_id,
                &email.to_email,
                &email.envelope.subject,
                email.project_log_subject.as_deref(),
                email.envelope.template_type.as_deref(),
                about,
            )
        });
        let mut server_log_subject = email.envelope.subject.clone();
        let timeline = options.about.user_on_call_log_timeline_id.as_deref();
        let attempt = self
            .attempt(
                email,
                options,
                mode,
                &mut email_log,
                &mut server_log_subject,
                dispatch,
            )
            .await;
        let to = email.to_email.as_str();
        let Err(Unsent {
            why: error,
            asked_from,
        }) = attempt
        else {
            self.record_sending_outcome(options, to, None).await;
            return Ok(());
        };
        let status_message = failure_status(&error);
        // Settings left blank are "not set up", and no failure of what they name.
        if let Some(from) = &asked_from {
            self.record_sending_outcome(options, to, Some((&error, from)))
                .await;
        }
        tracing::error!("An email was not sent: {status_message}");
        // A page's email that may go out another time stays on its way: who sent it tries again.
        if let Some(timeline) = timeline.filter(|_| !error.another_try().is_due()) {
            let written = self
                .store
                .record_send_result(timeline, false, &status_message)
                .await;
            if let Err(error) = written {
                not_written("a page's email was not sent", &error);
            }
        }
        self.record_in_server_email_log(
            email,
            options,
            &server_log_subject,
            false,
            &status_message,
        )
        .await;
        if let Some(mut row) = email_log {
            row.status = MailStatus::Error;
            row.status_message = status_message;
            let written = self.store.create_email_log(&row).await;
            written.unwrap_or_else(|error| not_written("an email was not sent", &error));
        }
        Err(*error)
    }

    /// One of the server's own emails, as the identity routes send theirs through
    /// `MailService.sendMail`: `template` (`EmailTemplateType`, a file name such as
    /// `ForgotPassword.hbs`) with its `vars`, under `subject`, to `recipient` as
    /// `new Email` reads an address, for no project. What an
    /// `ou_auth::account_mail::AccountMailer` sends an account's email with.
    pub async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
    ) -> Result<(), EmailSendError> {
        self.send_template_with_options(
            recipient,
            subject,
            template,
            vars,
            &EmailSendOptions::default(),
        )
        .await
    }

    /// Sends a Handlebars template email with caller-provided [`EmailSendOptions`]
    /// (such as project context and a project's custom [`EmailServer`]).
    pub async fn send_template_with_options(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        options: &EmailSendOptions,
    ) -> Result<(), EmailSendError> {
        let email = OutgoingEmail {
            to_email: to_email(recipient).map_err(EmailSendError::BadData)?,
            envelope: EmailEnvelope {
                subject: subject.to_string(),
                template_type: Some(template.to_string()),
                vars,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        self.send(&email, options).await
    }

    /// Whether the server's own email delivery settings (from `GLOBAL_EMAIL_*` or
    /// `GlobalConfig`) are complete enough to send email.
    pub async fn is_server_email_configured(&self) -> Result<bool, DbError> {
        let read = self.read_server_email_settings().await?;
        let admin = self.admin_dashboard_url.as_str();
        let configured = match email_server_type(&read) {
            Some(EmailServerType::Sendgrid) => sendgrid_config(&read).is_some_and(|config| {
                !config.api_key.is_empty()
                    && !config.from_email.is_empty()
                    && !config.from_name.is_empty()
            }),
            Some(other) => match MailTransportType::of_server_type(other) {
                Some(transport) => global_email_provider_server(&read, transport, admin).is_ok(),
                None => global_smtp_config(&read, admin).ok().flatten().is_some(),
            },
            None => false,
        };
        Ok(configured)
    }

    /// Reads and validates a saved `ProjectSMTPConfig` row from the backing
    /// [`EmailStore`], converting it to an [`EmailServer`].
    pub async fn project_smtp_config_server(
        &self,
        smtp_config_id: &str,
    ) -> Result<Option<EmailServer>, EmailSendError> {
        let row = self.store.project_smtp_config(smtp_config_id).await;
        let Some(row) = row.map_err(settings_not_read)? else {
            return Ok(None);
        };
        project_smtp_config_to_email_server(&row)
            .map(Some)
            .map_err(|err| EmailSendError::BadData(err.0))
    }

    /// Reads a raw saved `ProjectSMTPConfig` row (including its `projectId` for
    /// authorization checks in HTTP handlers).
    pub async fn project_smtp_config_row(
        &self,
        smtp_config_id: &str,
    ) -> Result<Option<ou_db_pg::PgRow>, DbError> {
        self.store.project_smtp_config(smtp_config_id).await
    }

    /// The `try` of `sendInternal`: renders, sends, and keeps what was sent.
    async fn attempt(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
        mode: SendMode<'_>,
        email_log: &mut Option<EmailLogRow>,
        server_log_subject: &mut String,
        dispatch: &mut DeliveryDispatch,
    ) -> Result<(), Unsent> {
        let read = self.read_server_email_settings().await;
        let read = read.map_err(settings_not_read)?;
        let server_type = email_server_type(&read);
        let render_settings = self.effective_render_settings().await;
        let prepared = self.prepare(&email.envelope, &render_settings).await?;
        server_log_subject.clone_from(&prepared.subject);
        // The server's SendGrid is its provider before its settings are read, as Node's
        // `setProvider` made it: one left blank fails there.
        if options.email_server.is_none() && server_type == Some(EmailServerType::Sendgrid) {
            dispatch.set_provider(DeliveryProvider::SendGrid);
        }
        let sender = self
            .sender(&read, server_type, options, mode.checks_afresh)
            .await?;
        dispatch.set_provider(sender.provider);
        if let Some(row) = email_log.as_mut() {
            row.from_email = Some(sender.from_email.clone());
        }
        let message = EmailMessage {
            to: email.to_email.clone(),
            cc: email.cc_emails.clone(),
            from_email: sender.from_email.clone(),
            from_name: Some(sender.from_name.clone()),
            reply_to: email.reply_to_email.clone(),
            subject: prepared.subject.clone(),
            html: prepared.html.clone(),
            text: Some(EmailPlainText::from_html(&prepared.html, None)),
            inline_images: prepared.inline_images.clone(),
            attachments: email.attachments.clone(),
            headers: mode.headers.clone(),
            idempotency_key: None,
        };
        let (provider_message_id, images_refused) = self
            .send_even_without_images(
                sender.transport.as_ref(),
                message,
                &email.envelope,
                &render_settings,
            )
            .await
            .map_err(|why| Unsent::asked(why, &sender.from_email))?;
        // The mail service took it: sent, whatever fails after (`markSucceeded`). A log that
        // cannot be written makes it no failure, for it would be sent again.
        dispatch.mark_sent();
        let status_message = sent_status_message(images_refused.as_deref());
        self.record_in_server_email_log(email, options, server_log_subject, true, &status_message)
            .await;
        if let Some(row) = email_log.as_mut() {
            row.status = MailStatus::Success;
            row.status_message.clone_from(&status_message);
            // Only the server's own mail service's id names the email (#12950).
            if sender.is_server_settings {
                row.provider_message_id.clone_from(&provider_message_id);
            }
            let written = self.store.create_email_log(row).await;
            written.unwrap_or_else(|error| not_written("an email was sent", &error));
        }
        if let Some(timeline) = options.about.user_on_call_log_timeline_id.as_deref() {
            let written = self
                .store
                .record_send_result(timeline, true, &status_message)
                .await;
            if let Err(error) = written {
                not_written("a page's email was sent", &error);
            }
        }
        Ok(())
    }

    /// The email rendered with OneUptime's logo, carried product/status-page logos
    /// embedded inline (`EmailCarriedLogos`), its images attached within `MAX_EMAIL_BYTES`,
    /// and its cut text's note linking to its record (`MailService.ts:2240-2265`).
    async fn prepare(
        &self,
        envelope: &EmailEnvelope,
        render_settings: &EmailRenderSettings,
    ) -> Result<Prepared, EmailSendError> {
        let rendered = render_email(envelope, render_settings, true)?;
        let (carried_html, carried_logos) = self.carry_logos(&rendered.body, render_settings).await;
        let attached =
            EmailSize::attach_within_limit(&carried_html, MAX_EMAIL_BYTES, &carried_logos);
        let html = if attached.was_fitted {
            tracing::warn!(
                "An email was more than {MAX_EMAIL_BYTES} bytes with its images ({} characters of HTML), and was cut to fit.",
                rendered.body.encode_utf16().count()
            );
            EmailSize::link_truncated_text_notes(
                &attached.html,
                record_link(&envelope.vars).as_deref(),
            )
        } else {
            attached.html
        };
        Ok(Prepared {
            subject: rendered.subject,
            html,
            inline_images: attached.inline_images,
        })
    }

    /// Resolves operator-uploaded product branding and status-page logos referenced in
    /// `html` into inline CID [`CarriedLogo`]s (`MailService.readCarriedLogo`, `A4-T3-11`).
    async fn carry_logos(
        &self,
        html: &str,
        render_settings: &EmailRenderSettings,
    ) -> (String, Vec<CarriedLogo>) {
        // 1. Collect unique candidate web `<img src>` URLs via `EmailCarriedLogos` (up to 50).
        let mut web_addresses: Vec<String> = Vec::new();
        let _ = EmailCarriedLogos::carry(html, |address| {
            web_addresses.push(address.to_owned());
            None
        });

        let expected_origin = origin_of_url(&self.admin_dashboard_url);
        let mut resolved: HashMap<String, CarriedLogo> = HashMap::new();
        for address in &web_addresses {
            if resolved.len() >= MAX_CARRIED_LOGOS_PER_EMAIL {
                break;
            }
            if let Some(logo) = self
                .read_carried_logo(address, expected_origin.as_deref())
                .await
            {
                resolved.insert(address.clone(), logo);
            }
        }

        let carried = EmailCarriedLogos::carry(html, |address| resolved.get(address).cloned());
        let mut html = carried.html;
        let mut logos = carried.logos;

        // 2. The installation's own logo is in the header as the image itself, escaped as every
        //    variable is (a `=` at its end is `&#x3D;`). Written as it is and among the carried
        //    logos, `EmailSize::attach_within_limit` attaches it, and never leaves it out.
        let saved_logo = render_settings
            .branding
            .as_ref()
            .and_then(|branding| branding.email_logo_url.as_deref())
            .and_then(parse_inline_image_data_uri);
        let brand_logo = match &saved_logo {
            Some(saved) => {
                let logo = Logo::Installation(saved.data_uri.clone());
                let file = async { Ok(STANDARD.decode(&saved.base64).ok()) };
                self.logos.get(&logo, file).await
            }
            None => None,
        };
        if let (Some(saved), Some(brand_logo)) = (saved_logo, brand_logo) {
            let as_escaped = escape_html(&saved.data_uri);
            html = EmailInlineImages::replace_image_sources(&html, |source| {
                (source == as_escaped).then(|| brand_logo.data_uri.clone())
            });
            if !logos
                .iter()
                .any(|kept| kept.data_uri == brand_logo.data_uri)
            {
                logos.push(brand_logo);
            }
        }

        (html, logos)
    }

    async fn read_carried_logo(
        &self,
        address: &str,
        expected_origin: Option<&str>,
    ) -> Option<CarriedLogo> {
        let status_page_id = status_page_id_from_logo_address(address, expected_origin)?;
        let file = self.store.status_page_logo_bytes(&status_page_id);
        self.logos
            .get(&Logo::StatusPage(status_page_id.clone()), file)
            .await
    }

    /// The mail server the email goes out with: the project's, else the server's own
    /// settings, refused in Node's words when they cannot send it.
    async fn sender(
        &self,
        read: &ServerEmailSettingsRead,
        server_type: Option<EmailServerType>,
        options: &EmailSendOptions,
        checks_afresh: bool,
    ) -> Result<Sender, Unsent> {
        let not_set_up = || EmailSendError::BadData(SERVER_EMAIL_NOT_SET_UP_MESSAGE.to_string());
        let admin = self.admin_dashboard_url.as_str();
        let server = match (&options.email_server, server_type) {
            (Some(server), _) => server.clone(),
            (None, Some(EmailServerType::Sendgrid)) => {
                let config = sendgrid_config(read)
                    .filter(|config| {
                        !config.api_key.is_empty()
                            && !config.from_email.is_empty()
                            && !config.from_name.is_empty()
                    })
                    .ok_or_else(|| {
                        tracing::warn!("Email is set to go out through SendGrid, but its API key, From Email or From Name is not set in the Admin Dashboard.");
                        not_set_up()
                    })?;
                return Ok(Sender {
                    transport: self.transports.server_sendgrid(&config),
                    provider: DeliveryProvider::SendGrid,
                    from_email: config.from_email,
                    from_name: config.from_name,
                    is_server_settings: true,
                });
            }
            (None, Some(other)) => match MailTransportType::of_server_type(other) {
                Some(transport) => global_email_provider_server(read, transport, admin)
                    .map_err(|_| not_set_up())?,
                // Custom SMTP: SendGrid, the other type without a provider transport, has
                // its own path above.
                None => match global_smtp_config(read, admin) {
                    Ok(Some(server)) => server,
                    _ => {
                        if let Some(bad_port) = read
                            .settings
                            .as_ref()
                            .filter(|s| s.smtp_transport_type.as_deref() != Some("Microsoft Graph"))
                            .and_then(|s| s.invalid_smtp_port)
                        {
                            return Err(EmailSendError::BadData(format!(
                                "Invalid server SMTP port ({bad_port}): Port must be a whole number between 0 and 65535."
                            ))
                            .into());
                        }
                        return Err(not_set_up().into());
                    }
                },
            },
            (None, None) => {
                let not_found = EMAIL_SERVER_NOT_FOUND_MESSAGE.to_string();
                return Err(EmailSendError::BadData(not_found).into());
            }
        };
        let transport = if checks_afresh {
            self.transports
                .transport_checking_afresh(&server, options.timeout)
                .await
        } else {
            self.transports
                .transport(&server, options.timeout)
                .outside()
                .await
        };
        Ok(Sender {
            transport: transport.map_err(|why| Unsent::asked(why, &server.from_email))?,
            provider: server.transport_type.delivery_provider(),
            from_email: server.from_email,
            from_name: server.from_name,
            is_server_settings: options.email_server.is_none(),
        })
    }

    /// Sends `message`, and once more without its images when the mail service
    /// refused them (`sendEvenWithoutImages`): the id the mail service gave it, and
    /// the refusal when it went without them.
    async fn send_even_without_images(
        &self,
        transport: &dyn MailTransport,
        mut message: EmailMessage,
        envelope: &EmailEnvelope,
        render_settings: &EmailRenderSettings,
    ) -> Result<(Option<String>, Option<String>), EmailSendError> {
        let refusal = match transport.send_mail(&message).outside().await {
            Ok(id) => return Ok((id, None)),
            Err(error) if !message.inline_images.is_empty() && error.refused_inline_images() => {
                mail_error_message(&error).to_string()
            }
            Err(error) => return Err(EmailSendError::Mail(error)),
        };
        tracing::error!(
            "The mail service refused an email for its inline images, so it is sent again without them: {refusal}"
        );
        message.html = self.render_without_images(envelope, render_settings)?;
        message.text = Some(EmailPlainText::from_html(&message.html, None));
        message.inline_images.clear();
        let id = transport
            .send_mail(&message)
            .outside()
            .await
            .map_err(EmailSendError::Mail)?;
        Ok((id, Some(refusal)))
    }

    /// The email again without any image to attach (`renderWithoutImages`): rendered
    /// without OneUptime's logo, every inline image left out, and cut to fit.
    fn render_without_images(
        &self,
        envelope: &EmailEnvelope,
        render_settings: &EmailRenderSettings,
    ) -> Result<String, EmailSendError> {
        let rendered = render_email(envelope, render_settings, false)?;
        let html = EmailInlineImages::leave_out(&rendered.body);
        let fitted = EmailSize::cut_html(&html, MAX_EMAIL_BYTES);
        Ok(if fitted == html {
            html
        } else {
            EmailSize::link_truncated_text_notes(&fitted, record_link(&envelope.vars).as_deref())
        })
    }

    /// Records the real send outcome in `GlobalConfig.serverSendingHealth` (for server
    /// mail settings) or `ProjectSMTPConfig.sendingHealth` (for a project's custom SMTP,
    /// `#14455` Finding 2): that the email went out `to` this address, or `failed` with this
    /// error, from this address. Never fails the email send on bookkeeping errors.
    async fn record_sending_outcome(
        &self,
        options: &EmailSendOptions,
        to: &str,
        failed: Option<(&EmailSendError, &str)>,
    ) {
        let Some(server) = &options.email_server else {
            let channel = ServerSendingChannel::Email;
            let outcome = failed.map_or_else(
                || went_out(channel, to),
                |(error, from)| {
                    let failed = FailedSend::of_email(error, from, &failure_status(error));
                    failed.outcome(channel, to)
                },
            );
            return self.store.record_server_email_outcome(&outcome).await;
        };
        // A mail server that is not saved has nothing kept on it.
        let id = |id: Option<&str>| Uuid::try_parse(id?.trim()).ok();
        let ids = id(options.project_id.as_deref()).zip(id(server.id.as_deref()));
        let Some((project_id, sender_id)) = ids else {
            return;
        };
        let outcome = ProjectSendingOutcome {
            project_id,
            sender_id,
            message: ProjectMessage::Email,
            failed: failed
                .map(|(error, from)| ProjectFailure::of_email(error, from, &failure_status(error))),
            at: Utc::now(),
        };
        self.store.record_project_email_outcome(&outcome).await;
    }

    /// Keeps the email in the server's own log when it is one the log keeps
    /// (`ServerEmailLogRecorder.record`): a failure to write it leaves the email be.
    async fn record_in_server_email_log(
        &self,
        email: &OutgoingEmail,
        options: &EmailSendOptions,
        subject: &str,
        is_sent: bool,
        status_message: &str,
    ) {
        let facts = ServerEmailLogFacts {
            is_server_settings: options.email_server.is_none(),
            to_email: email.to_email.clone(),
            subject: Some(subject.to_string()),
            template_type: email.envelope.template_type.clone(),
            project_id: options.project_id.clone(),
            is_sent,
            status_message: Some(status_message.to_string()),
        };
        if is_kept_in_server_email_log(
            facts.is_server_settings,
            facts.project_id.is_some(),
            facts.is_sent,
        ) {
            if let Err(error) = self
                .store
                .create_server_email_log(server_email_log_row(&facts))
                .await
            {
                let reason = without_recipient(&error.to_string(), facts.to_email.trim());
                tracing::error!("The server's email log could not keep an email's row: {reason}");
            }
        }
    }
}

/// Extracts normalized `scheme://host[:port]` origin from a configured server URL.
fn origin_of_url(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let mut origin = format!("{}://{host}", parsed.scheme());
    if let Some(port) = parsed.port() {
        origin.push(':');
        origin.push_str(&port.to_string());
    }
    Some(origin)
}

/// Extracts a status page UUID from a server-origin status-page logo address
/// (`StatusPageEmailLogo.readLogoAddress`: `/status-page-api/logo/<uuid>` or
/// `/api/status-page/logo/<uuid>`, no query, fragment, or userinfo).
fn status_page_id_from_logo_address(
    address: &str,
    expected_origin: Option<&str>,
) -> Option<String> {
    let parsed = Url::parse(address.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    if let Some(expected) = expected_origin {
        let actual = origin_of_url(address)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return None;
        }
    }
    let path = parsed.path();
    let id_raw = path
        .strip_prefix("/status-page-api/logo/")
        .or_else(|| path.strip_prefix("/api/status-page/logo/"))?;
    if id_raw.contains('/') {
        return None;
    }
    Uuid::parse_str(id_raw).ok().map(|u| u.to_string())
}

/// Why an email failed, as OneUptime Health > Delivery counts it
/// (`NotificationDeliveryReason.fromError`): the mail server's reply code, or the HTTP
/// status the mail service's API answered. `None` when it says neither.
pub fn email_failure_reason(error: &EmailSendError) -> Option<String> {
    match error {
        EmailSendError::Mail(EmailError::Smtp {
            response_code: Some(code),
            ..
        }) => reason::of(reason::ReasonSource::Smtp, &code.to_string()),
        EmailSendError::Mail(EmailError::Provider {
            status_code: Some(status),
            ..
        }) => reason::of_http_status(*status),
        _ => None,
    }
}

/// The only kinds of file an email carries (`EMAIL_ATTACHMENT_MIME_TYPES`).
pub const EMAIL_ATTACHMENT_MIME_TYPES: [&str; 1] = ["text/csv"];

/// How many files an email carries at most (`EMAIL_ATTACHMENTS_MAX_COUNT`).
pub const EMAIL_ATTACHMENTS_MAX_COUNT: usize = 3;

/// How many bytes an email's files hold together at most
/// (`EMAIL_ATTACHMENTS_MAX_BYTES`).
pub const EMAIL_ATTACHMENTS_MAX_BYTES: usize = 512 * 1024;

/// The longest file name an attachment keeps, in UTF-16 units.
const MAX_ATTACHMENT_FILE_NAME_LENGTH: usize = 120;

/// A value as `String(value || "")` writes it.
fn js_text_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|value| js_truthy(value))
        .map(js_text)
        .unwrap_or_default()
}

/// A file name an email may carry (`toEmailAttachmentFileName`): its last part after
/// a slash, without control characters or `"<>:|?*`, trimmed and cut to 120.
pub fn to_email_attachment_file_name(value: &str) -> String {
    let last = value.rsplit(['/', '\\']).next().unwrap_or_default();
    let kept: String = last
        .chars()
        .filter(|c| u32::from(*c) >= 32 && !"\"<>:|?*".contains(*c))
        .collect();
    let name = crate::email_log::js_slice(
        kept.trim_matches(is_js_space),
        MAX_ATTACHMENT_FILE_NAME_LENGTH,
    );
    if name.is_empty() {
        "attachment".to_string()
    } else {
        name
    }
}

/// How many bytes a base64 text holds (`getBase64ByteLength`).
fn base64_byte_length(text: &str) -> usize {
    let padding = if text.ends_with("==") {
        2
    } else {
        usize::from(text.ends_with('='))
    };
    (text.len() * 3 / 4).saturating_sub(padding)
}

/// Whether a text is base64 as `/^[A-Za-z0-9+/]*={0,2}$/` has it.
fn is_base64(text: &str) -> bool {
    let body = text.trim_end_matches('=');
    text.len() - body.len() <= 2
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
}

/// The files a request asks an email to carry (`readEmailAttachments`): CSV files with
/// base64 content, three at most and 512 KiB together, the rest left out.
pub fn read_email_attachments(value: Option<&Value>) -> Vec<EmailFileAttachment> {
    let mut attachments = Vec::new();
    let mut bytes = 0usize;
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        if attachments.len() >= EMAIL_ATTACHMENTS_MAX_COUNT {
            break;
        }
        let Some(record) = item.as_object() else {
            continue;
        };
        let mime_type = js_text_or_empty(record.get("mimeType"))
            .trim_matches(is_js_space)
            .to_lowercase();
        let content: String = js_text_or_empty(record.get("contentBase64"))
            .chars()
            .filter(|c| !is_js_space(*c))
            .collect();
        if !EMAIL_ATTACHMENT_MIME_TYPES.contains(&mime_type.as_str())
            || content.is_empty()
            || !is_base64(&content)
        {
            continue;
        }
        let size = base64_byte_length(&content);
        if bytes + size > EMAIL_ATTACHMENTS_MAX_BYTES {
            continue;
        }
        bytes += size;
        attachments.push(EmailFileAttachment {
            file_name: to_email_attachment_file_name(&js_text_or_empty(record.get("fileName"))),
            mime_type,
            base64: content,
        });
    }
    attachments
}

/// The ids `/email/send` reads, by the option they set (`sendMailOfRequestBody`).
const ABOUT_FIELDS: [&str; 10] = [
    "incidentId",
    "alertId",
    "scheduledMaintenanceId",
    "statusPageId",
    "statusPageAnnouncementId",
    "userId",
    "onCallPolicyId",
    "onCallPolicyEscalationRuleId",
    "onCallScheduleId",
    "teamId",
];

/// Sends the email a request to `/email/send` asks for, as Node's
/// `sendMailOfRequestBody` reads it: its recipient as `new Email` reads one, its
/// template or body, the project's mail server when it posts `SMTP_` fields, and the
/// records it is about.
pub async fn send_mail_of_request_body(
    service: &MailService,
    body: &Value,
) -> Result<(), EmailSendError> {
    let empty = Map::new();
    let fields = body.as_object().unwrap_or(&empty);
    let text = |name: &str| fields.get(name).and_then(Value::as_str).map(str::to_string);
    let id = |name: &str| {
        fields
            .get(name)
            .filter(|value| js_truthy(value))
            .map(js_text)
    };
    let to_email = new_email(fields.get("toEmail")).map_err(EmailSendError::BadData)?;
    let email = OutgoingEmail {
        to_email,
        envelope: EmailEnvelope {
            subject: text("subject").unwrap_or_default(),
            is_subject_literal: fields.get("isSubjectLiteral") == Some(&Value::Bool(true)),
            template_type: fields
                .get("templateType")
                .filter(|value| !value.is_null())
                .map(js_text),
            vars: fields
                .get("vars")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            body: text("body"),
            language: text("language"),
        },
        project_log_subject: text("projectLogSubject"),
        cc_emails: read_email_addresses(fields.get("ccEmails")),
        reply_to_email: read_email_address(fields.get("replyToEmail")),
        attachments: read_email_attachments(fields.get("attachments")),
    };
    let email_server = if posts_email_server(fields) {
        Some(posted_email_server(fields).map_err(|refused| EmailSendError::BadData(refused.0))?)
    } else {
        None
    };
    let mut about = EmailAbout {
        user_on_call_log_timeline_id: id("userOnCallLogTimelineId"),
        ..EmailAbout::default()
    };
    for (field, value) in ABOUT_FIELDS.iter().map(|field| (*field, id(field))) {
        let slot = match field {
            "incidentId" => &mut about.incident_id,
            "alertId" => &mut about.alert_id,
            "scheduledMaintenanceId" => &mut about.scheduled_maintenance_id,
            "statusPageId" => &mut about.status_page_id,
            "statusPageAnnouncementId" => &mut about.status_page_announcement_id,
            "userId" => &mut about.user_id,
            "onCallPolicyId" => &mut about.on_call_duty_policy_id,
            "onCallPolicyEscalationRuleId" => &mut about.on_call_duty_policy_escalation_rule_id,
            "onCallScheduleId" => &mut about.on_call_duty_policy_schedule_id,
            _ => &mut about.team_id,
        };
        *slot = value;
    }
    let options = EmailSendOptions {
        project_id: id("projectId"),
        email_server,
        timeout: None,
        about,
    };
    service.deliver(&email, &options).await
}

#[cfg(test)]
mod email_service_unit_tests {
    use super::*;
    use crate::credentials_checks::CredentialsCheckResult;
    use crate::email::{EmailError, EmailMessage, MailTransport};
    use crate::email_log::EmailLogRow;
    use crate::email_settings::{
        EmailServerType, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
    };
    use crate::email_store::EmailStore;
    use crate::notification_records::NotificationRecords;
    use crate::server_test_sends::send_server_test_email;
    use ou_db_pg::{DbError, PgRow};

    #[derive(Debug)]
    struct StubEmailStore;

    #[async_trait]
    impl NotificationRecords for StubEmailStore {
        async fn is_project_blocked(&self, _: &str) -> Result<bool, DbError> {
            Ok(false)
        }
        async fn record_send_result(&self, _: &str, _: bool, _: &str) -> Result<bool, DbError> {
            Ok(true)
        }
    }

    #[async_trait]
    impl EmailStore for StubEmailStore {
        async fn saved_server_email_settings(
            &self,
        ) -> Result<Option<ServerEmailSettings>, DbError> {
            Ok(None)
        }
        async fn create_email_log(&self, _: &EmailLogRow) -> Result<(), DbError> {
            Ok(())
        }
        async fn create_server_email_log(&self, _: PgRow) -> Result<(), DbError> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct CheckingTransport {
        fail_send: bool,
    }

    #[async_trait]
    impl MailTransport for CheckingTransport {
        fn provider_name(&self) -> &'static str {
            "CheckingTest"
        }
        async fn send_mail(&self, _: &EmailMessage) -> Result<Option<String>, EmailError> {
            if self.fail_send {
                Err(EmailError::Transport("refused".to_owned()))
            } else {
                Ok(Some("id-1".to_owned()))
            }
        }
        async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
            Some(CredentialsCheckOutcome::accepted())
        }
    }

    #[derive(Debug)]
    struct CheckingTransports {
        fail_send: bool,
    }

    #[async_trait]
    impl MailTransports for CheckingTransports {
        async fn transport(
            &self,
            _: &EmailServer,
            _: Option<Duration>,
        ) -> Result<Box<dyn MailTransport>, EmailSendError> {
            Ok(Box::new(CheckingTransport {
                fail_send: self.fail_send,
            }))
        }
        fn server_sendgrid(&self, _: &SendGridConfig) -> Box<dyn MailTransport> {
            Box::new(CheckingTransport {
                fail_send: self.fail_send,
            })
        }
    }

    #[tokio::test]
    async fn read_settings_check_server_credentials_and_server_test_send_answers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store_empty = Arc::new(StubEmailStore);
        assert!(store_empty.project_smtp_config("any").await?.is_none());
        let svc_empty = MailService::new(
            store_empty,
            Arc::new(CheckingTransports { fail_send: false }),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://app.test".to_owned(),
        );
        let read_empty = svc_empty.read_server_email_settings().await?;
        let checked_empty = svc_empty.check_server_credentials(&read_empty).await;
        assert!(checked_empty.is_some());
        let not_set_up = send_server_test_email(&svc_empty, "u@example.test").await?;
        assert_eq!(not_set_up.to_json()["result"], "not-set-up");

        let settings = ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_owned()),
            sendgrid_api_key: Some("SG.test".to_owned()),
            sendgrid_from_email: Some("noreply@example.test".to_owned()),
            sendgrid_from_name: Some("OneUptime".to_owned()),
            ..ServerEmailSettings::default()
        };
        let env = ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(settings),
            problems: Vec::new(),
            ignored: Vec::new(),
        };
        let svc_refuse = MailService::new(
            Arc::new(StubEmailStore),
            Arc::new(CheckingTransports { fail_send: true }),
            env,
            EmailRenderSettings::default(),
            "https://app.test".to_owned(),
        );
        let read_sg = svc_refuse.read_server_email_settings().await?;
        let checked_sg = svc_refuse.check_server_credentials(&read_sg).await;
        assert_eq!(
            checked_sg.map(|c| c.result),
            Some(CredentialsCheckResult::Accepted)
        );
        let refused = send_server_test_email(&svc_refuse, "u@example.test").await?;
        assert_eq!(refused.to_json()["result"], "refused");
        assert_eq!(refused.to_json()["sentThrough"], "SendGrid");
        assert!(svc_refuse
            .project_smtp_config_server("missing")
            .await?
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a4_t3_11_prepare_embeds_carried_product_and_status_page_logos_as_cid_attachments(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Minimal valid 1x1 PNG (67 bytes).
        const PNG_1X1: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x60, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0xE2, 0x21, 0xBC, 0x33, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];

        #[derive(Debug)]
        struct LogoStore {
            page_id: String,
        }

        #[async_trait]
        impl crate::notification_records::NotificationRecords for LogoStore {
            async fn is_project_blocked(&self, _: &str) -> Result<bool, DbError> {
                Ok(false)
            }
            async fn record_send_result(&self, _: &str, _: bool, _: &str) -> Result<bool, DbError> {
                Ok(false)
            }
        }

        #[async_trait]
        impl EmailStore for LogoStore {
            async fn saved_server_email_settings(
                &self,
            ) -> Result<Option<ServerEmailSettings>, DbError> {
                Ok(None)
            }
            async fn create_email_log(&self, _: &EmailLogRow) -> Result<(), DbError> {
                Ok(())
            }
            async fn create_server_email_log(&self, _: ou_db_pg::PgRow) -> Result<(), DbError> {
                Ok(())
            }
            async fn status_page_logo_bytes(
                &self,
                status_page_id: &str,
            ) -> Result<Option<Vec<u8>>, DbError> {
                Ok((status_page_id == self.page_id).then(|| PNG_1X1.to_vec()))
            }
        }

        let page_id = Uuid::new_v4().to_string();
        let brand_url = format!("data:image/png;base64,{}", STANDARD.encode(PNG_1X1));
        let sp_url = format!("https://status.example.test/status-page-api/logo/{page_id}");
        let evil_url = format!("https://evil.example.test/status-page-api/logo/{page_id}");

        let render_settings = EmailRenderSettings {
            branding: Some(EmailBranding {
                product_name: Some("Acme Status".to_owned()),
                website_url: Some("https://acme.test".to_owned()),
                email_logo_url: Some(brand_url.clone()),
            }),
            ..EmailRenderSettings::default()
        };
        let svc = MailService::new(
            Arc::new(LogoStore {
                page_id: page_id.clone(),
            }),
            Arc::new(CheckingTransports { fail_send: false }),
            ServerEmailEnvironmentReading::default(),
            render_settings.clone(),
            "https://status.example.test/admin".to_owned(),
        );

        let envelope = EmailEnvelope {
            subject: "Logo test".to_owned(),
            body: Some(format!(
                r#"<html><body><img src="{brand_url}" /><img src="{sp_url}" /><img src="{evil_url}" /></body></html>"#
            )),
            ..EmailEnvelope::default()
        };
        let prepared = svc.prepare(&envelope, &render_settings).await?;

        // Product & status-page logos on our origin must be rewritten to `cid:...` attachments;
        // the foreign-origin URL must NOT be carried.
        assert!(
            !prepared.html.contains(&brand_url),
            "the product logo should be replaced by cid"
        );
        assert!(
            !prepared.html.contains(&sp_url),
            "status page logo URL should be replaced by cid"
        );
        assert!(
            prepared.html.contains(&evil_url),
            "cross-origin URL must never be carried as a status-page logo"
        );
        assert!(
            !prepared.inline_images.is_empty(),
            "expected carried logo CID inline attachment"
        );
        assert!(prepared.html.contains("cid:"));
        Ok(())
    }

    #[tokio::test]
    async fn mail_service_forwards_custom_headers_from_options_to_transport(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::email::list_unsubscribe_headers;

        #[derive(Debug, Default)]
        struct CaptureTransport {
            captured: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
        }

        #[async_trait]
        impl MailTransport for CaptureTransport {
            fn provider_name(&self) -> &'static str {
                "SendGrid"
            }

            async fn send_mail(
                &self,
                message: &EmailMessage,
            ) -> Result<Option<String>, EmailError> {
                self.captured.lock().push(message.headers.clone());
                Ok(Some("msg-headers-1".to_owned()))
            }
        }

        #[derive(Debug)]
        struct CaptureTransports {
            captured: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
        }

        #[async_trait]
        impl MailTransports for CaptureTransports {
            async fn transport(
                &self,
                _: &EmailServer,
                _: Option<Duration>,
            ) -> Result<Box<dyn MailTransport>, EmailSendError> {
                Ok(Box::new(CaptureTransport {
                    captured: Arc::clone(&self.captured),
                }))
            }

            fn server_sendgrid(&self, _: &SendGridConfig) -> Box<dyn MailTransport> {
                Box::new(CaptureTransport {
                    captured: Arc::clone(&self.captured),
                })
            }
        }

        let captured = Arc::new(Mutex::new(Vec::new()));
        let settings = ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_owned()),
            sendgrid_api_key: Some("SG.test".to_owned()),
            sendgrid_from_email: Some("status@example.com".to_owned()),
            sendgrid_from_name: Some("Status".to_owned()),
            ..ServerEmailSettings::default()
        };
        let svc = MailService::new(
            Arc::new(StubEmailStore),
            Arc::new(CaptureTransports {
                captured: Arc::clone(&captured),
            }),
            ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(EmailServerType::Sendgrid),
                settings: Some(settings),
                problems: Vec::new(),
                ignored: Vec::new(),
            },
            EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_owned(),
        );

        let url = "https://oneuptime.test/api/status-page/unsubscribe/p1/s1/tok1";
        let headers = list_unsubscribe_headers(url);
        let email = OutgoingEmail {
            to_email: "reader@example.com".to_owned(),
            envelope: EmailEnvelope {
                subject: "Incident".to_owned(),
                body: Some("<p>Outage</p>".to_owned()),
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions::default();
        svc.send_with_headers(&email, &options, &headers).await?;

        let seen = captured.lock();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0], headers);
        Ok(())
    }
}
