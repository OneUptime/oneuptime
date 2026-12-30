use super::*;
use crate::another_try::AnotherTry;
use crate::smtp_egress::{addresses_allowed_by, SystemResolver};
use ou_runtime::job_places::WaitsOutside;

// ============================================================================
// 4. RFC 5322 MIME Builder + Pure-Rust SMTP + XOAUTH2 OAuth Service
// ============================================================================

/// Formats an RFC 5322 mailbox (`Name <email>`, `"Name" <email>` or `email`)
/// as Node gives a sender to an HTTP mail API (`formatMailbox`): a name of
/// atoms and spaces as it is, any other in quotes. A name in any script goes
/// as it is: Postmark and Resend take it in their JSON's UTF-8.
#[cfg(any(test, feature = "testkit"))]
pub fn format_mailbox(email: &str, name: Option<&str>) -> String {
    crate::email_providers::api_mailbox(email, name, false)
}

/// The MIME message of `msg` as Node composes it for Mailgun's `messages.mime`
/// (`MimeMessage.compose`, nodemailer's `MailComposer`): the sender's name and the
/// subject on one line, the text written from the HTML unless it is given, those
/// copied and where a reply goes as Node reads them.
#[cfg(any(test, feature = "testkit"))]
pub fn build_mime_message(msg: &EmailMessage) -> String {
    compose_for_api(msg, Utc::now(), &MimeIds::random()).message
}

/// The text alternative of `msg`: as given, or written from its HTML
/// (`EmailPlainText.fromHtml`).
pub(crate) fn text_of(msg: &EmailMessage) -> String {
    msg.text
        .clone()
        .unwrap_or_else(|| EmailPlainText::from_html(&msg.html, None))
}

/// `msg` composed as `MimeMessage.compose` composes it, at `now` with `ids`.
pub(crate) fn compose_for_api(
    msg: &EmailMessage,
    now: DateTime<Utc>,
    ids: &MimeIds,
) -> ComposedMessage {
    let from_name = to_one_line(msg.from_name.as_deref().unwrap_or_default());
    let subject = to_one_line(&msg.subject);
    compose_with(msg, &from_name, &subject, now, ids)
}

/// `msg` composed with `from_name` and `subject` as nodemailer is handed them.
pub(super) fn compose_with(
    msg: &EmailMessage,
    from_name: &str,
    subject: &str,
    now: DateTime<Utc>,
    ids: &MimeIds,
) -> ComposedMessage {
    let text = text_of(msg);
    let cc = cc_addresses(&msg.to, &msg.cc);
    let reply_to = reply_to_address(msg.reply_to.as_deref());
    compose_mime(
        &MimeMail {
            from_name,
            from_address: &msg.from_email,
            to: &msg.to,
            cc: &cc,
            reply_to: reply_to.as_deref(),
            subject,
            text: &text,
            html: &msg.html,
            inline_images: &msg.inline_images,
            attachments: &msg.attachments,
            headers: &msg.headers,
        },
        now,
        ids,
    )
}

/// SMTP OAuth2 grant mode (`client_credentials` or RS256 `jwt-bearer`).
#[derive(Clone)]
pub enum SmtpOAuthGrant {
    /// Standard OAuth2 `client_credentials` grant.
    ClientCredentials {
        /// OAuth2 client secret.
        client_secret: String,
    },
    /// RFC 7523 `urn:ietf:params:oauth:grant-type:jwt-bearer` with RS256 private key PEM.
    JwtBearer {
        /// RSA private key PEM (PKCS#8 `PRIVATE KEY` or PKCS#1 `RSA PRIVATE KEY`)
        /// used to sign the RS256 JWT assertion.
        private_key_pem: String,
        /// Subject (`sub`): the mailbox to impersonate (e.g. Google Workspace).
        /// Required: [`SmtpOAuthService::get_access_token`] refuses a config without one.
        subject: Option<String>,
    },
}

impl std::fmt::Debug for SmtpOAuthGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClientCredentials { .. } => f
                .debug_struct("ClientCredentials")
                .field("client_secret", &"[REDACTED]")
                .finish(),
            Self::JwtBearer { subject, .. } => f
                .debug_struct("JwtBearer")
                .field("private_key_pem", &"[REDACTED]")
                .field("subject", subject)
                .finish(),
        }
    }
}

/// Configuration for [`SmtpOAuthService`].
#[derive(Debug, Clone)]
pub struct SmtpOAuthConfig {
    /// OAuth2 token endpoint URL.
    pub token_url: String,
    /// OAuth2 client ID (also `iss` for `jwt-bearer`).
    pub client_id: String,
    /// Space-delimited OAuth2 scope (e.g. `https://outlook.office365.com/.default`).
    pub scope: String,
    /// Grant method (`ClientCredentials` or `JwtBearer`).
    pub grant: SmtpOAuthGrant,
}

/// An OAuth error saying `what` failed and why, for `map_err`.
pub(super) fn oauth_error<E: std::fmt::Display>(
    what: &'static str,
) -> impl FnOnce(E) -> EmailError {
    move |e| EmailError::OAuth(format!("{what}: {e}"))
}

/// Why nobody was signed in, in these `words`: refused, or for now only.
fn oauth_failure(passes: bool, words: String) -> EmailError {
    if passes {
        EmailError::SignInNotAnswered(words)
    } else {
        EmailError::OAuth(words)
    }
}

/// A transport error saying `what` failed and why, for `map_err`.
pub(super) fn transport_error<E: std::fmt::Display>(
    what: &str,
) -> impl FnOnce(E) -> EmailError + '_ {
    move |e| EmailError::Transport(format!("{what}: {e}"))
}

/// How long a `jwt-bearer` assertion is valid (`3600s`, Node's `JWT_EXPIRY_SECONDS`).
pub(super) const JWT_BEARER_LIFETIME_SECS: i64 = 3_600;
/// How long before its expiry a cached token is dropped (`300s`, Node's `TOKEN_BUFFER_SECONDS`).
pub(super) const OAUTH_TOKEN_EXPIRY_BUFFER_SECS: u64 = 300;
/// The shortest time a token is cached (`60s`, as Node caches it).
pub(super) const OAUTH_TOKEN_MIN_CACHE_SECS: u64 = 60;
/// How long a token request may take (`30s`, Node's `FETCH_TIMEOUT_MS`).
pub(super) const OAUTH_TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum bytes read from an OAuth2 token endpoint response (`64 KiB`).
pub(super) const MAX_OAUTH_RESPONSE_BYTES: usize = 64 * 1024;
/// Maximum characters reflected from an external OAuth2 error description.
pub(super) const MAX_OAUTH_ERROR_DETAIL_CHARS: usize = 200;

/// What a refusal calls a token URL (`targetLabel`).
const OAUTH_TOKEN_URL_LABEL: &str = "OAuth token URL";

/// Checks where a token URL leads, as Node's `DataSourceEgressGuard.assertUrlAllowedAndPin` does
/// and in its words, and builds a client that connects to the addresses it was found at and
/// follows no redirect: neither a redirect nor a second look at the name can take the client's
/// secret elsewhere.
pub(super) async fn build_pinned_oauth_client(
    policy: &SsrfPolicy,
    raw_url: &str,
    timeout: Duration,
) -> Result<(Url, Client), EmailError> {
    let url =
        Url::parse(raw_url).map_err(|e| EmailError::OAuth(format!("invalid token URL: {e}")))?;
    let scheme = url.scheme();
    if !policy.allowed_protocols.iter().any(|p| p == scheme) {
        return Err(EmailError::OAuth(format!(
            "{OAUTH_TOKEN_URL_LABEL} must use http or https (got {scheme})."
        )));
    }
    let host = url
        .host_str()
        .ok_or_else(|| EmailError::OAuth("token URL is missing a host".to_owned()))?;
    let addresses = addresses_allowed_by(policy, host, OAUTH_TOKEN_URL_LABEL, &SystemResolver)
        .await
        .map_err(|refusal| oauth_failure(refusal.may_pass, refusal.words))?;
    let builder = trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(timeout);
    let client = pinned_client(builder, &url, addresses)
        .build()
        .map_err(|e| EmailError::OAuth(format!("failed to build OAuth HTTP client: {e}")))?;
    Ok((url, client))
}

/// Reads at most `max_bytes` from an OAuth HTTP response body.
pub(super) async fn read_bounded_oauth_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, EmailError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| EmailError::SignInNotAnswered(format!("failed to read token response: {e}")))?
    {
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Sanitizes and truncates an external OAuth2 error body so internal HTML/raw
/// HTTP responses are never reflected verbatim to callers.
pub(super) fn sanitize_oauth_error_detail(raw_body: &str) -> String {
    let parsed: Value = serde_json::from_str(raw_body).unwrap_or(Value::Null);
    let candidate = parsed
        .get("error_description")
        .or_else(|| parsed.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let raw_detail = match candidate {
        Some(detail) => detail,
        None => {
            let trimmed = raw_body.trim();
            if trimmed.is_empty() {
                return "empty error response".to_owned();
            }
            if trimmed.starts_with('<') {
                return "unexpected non-JSON error response".to_owned();
            }
            trimmed
        }
    };

    let collapsed = raw_detail
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    if collapsed.chars().count() <= MAX_OAUTH_ERROR_DETAIL_CHARS {
        collapsed
    } else {
        let truncated: String = collapsed
            .chars()
            .take(MAX_OAUTH_ERROR_DETAIL_CHARS)
            .collect();
        format!("{truncated}...")
    }
}

/// OAuth2 access token manager for SMTP `AUTH XOAUTH2`, caching tokens in `ou-cache`.
///
/// The cache key covers everything that decides which token the provider issues,
/// the client secret or private key included, and is an HMAC keyed by a secret of
/// the service's, so the cache never holds a credential or a plain hash of one
/// (Node's `SMTPOAuthService.getCacheKey`).
#[derive(Clone)]
pub struct SmtpOAuthService {
    pub(super) ssrf_policy: SsrfPolicy,
    pub(super) cache: Arc<dyn CacheBackend>,
    pub(super) cache_key_secret: lc_hmac::Key,
}

impl std::fmt::Debug for SmtpOAuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpOAuthService").finish_non_exhaustive()
    }
}

impl SmtpOAuthService {
    /// Creates a new `SmtpOAuthService` backed by an `ou-cache` backend, keying its
    /// token cache with a random secret of this process (its tokens are not shared
    /// with other processes; see [`Self::with_cache_key_secret`]).
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        let secret = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
        Self::with_cache_key_secret(cache, &secret)
    }

    /// Creates a `SmtpOAuthService` whose token cache keys are HMAC'd with `secret`
    /// (the instance's `ENCRYPTION_SECRET`), so every process sharing the cache
    /// shares the tokens it fetched.
    pub fn with_cache_key_secret(cache: Arc<dyn CacheBackend>, secret: &[u8]) -> Self {
        Self {
            ssrf_policy: SsrfPolicy::default(),
            cache,
            cache_key_secret: lc_hmac::Key::new(lc_hmac::HMAC_SHA256, secret),
        }
    }

    /// Where a token URL may lead, instead of to public addresses alone.
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
    }

    /// Signs a compact RS256 JWT assertion for OAuth2 `jwt-bearer` grant using `aws-lc-rs`.
    ///
    /// The claims are Node's, in its order (`iss`, `sub`, `scope`, `aud`, `iat`,
    /// `exp = iat + 3600`); `sub` falls back to `client_id` when `subject` is `None`.
    /// `private_key_pem` is PKCS#8 (`PRIVATE KEY`) or PKCS#1 (`RSA PRIVATE KEY`).
    pub fn sign_rs256_jwt_assertion(
        private_key_pem: &str,
        client_id: &str,
        token_url: &str,
        scope: &str,
        subject: Option<&str>,
        now_secs: i64,
    ) -> Result<String, EmailError> {
        let key_pair = if private_key_pem.contains("BEGIN RSA PRIVATE KEY") {
            RsaKeyPair::from_der(&decode_pem_block(private_key_pem, "RSA PRIVATE KEY")?)
        } else {
            RsaKeyPair::from_pkcs8(&decode_pem_block(private_key_pem, "PRIVATE KEY")?)
        }
        .map_err(oauth_error("invalid RSA private key"))?;

        let header = r#"{"alg":"RS256","typ":"JWT"}"#;
        let claims = format!(
            r#"{{"iss":{},"sub":{},"scope":{},"aud":{},"iat":{now_secs},"exp":{}}}"#,
            Value::from(client_id),
            Value::from(subject.unwrap_or(client_id)),
            Value::from(scope),
            Value::from(token_url),
            now_secs + JWT_BEARER_LIFETIME_SECS,
        );
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.as_bytes()),
            URL_SAFE_NO_PAD.encode(claims.as_bytes()),
        );
        let mut sig = vec![0u8; key_pair.public_modulus_len()];
        // Fails only for a signature buffer of the wrong size or a broken RNG.
        let signed = key_pair.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        );
        signed.map_err(oauth_error("RS256 signing failed"))?;

        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
    }

    /// The token cache key of `cfg`: an HMAC of every field that decides the token.
    pub(super) fn cache_key(&self, cfg: &SmtpOAuthConfig) -> String {
        let (grant_type, secret, subject) = match &cfg.grant {
            SmtpOAuthGrant::ClientCredentials { client_secret } => {
                ("client_credentials", client_secret.as_str(), None)
            }
            SmtpOAuthGrant::JwtBearer {
                private_key_pem,
                subject,
            } => ("jwt-bearer", private_key_pem.as_str(), subject.as_deref()),
        };
        // JSON-encoded, so a separator inside a value cannot make two tuples alike.
        let tuple = json!([
            grant_type,
            cfg.token_url,
            cfg.client_id,
            secret,
            cfg.scope,
            subject
        ]);
        let mac = lc_hmac::sign(&self.cache_key_secret, tuple.to_string().as_bytes());
        format!("smtp-oauth:{}", hex::encode(mac))
    }

    /// Fetches (or returns cached) an OAuth2 access token for `AUTH XOAUTH2`.
    pub async fn get_access_token(&self, cfg: &SmtpOAuthConfig) -> Result<String, EmailError> {
        // Checked before the cache, so a cache hit never skips it (Node's
        // `assertConfigIsUsable`).
        if let SmtpOAuthGrant::JwtBearer { subject, .. } = &cfg.grant {
            if subject.as_deref().is_none_or(|s| s.trim().is_empty()) {
                return Err(EmailError::OAuth(
                    "Username (subject) is required for JWT Bearer OAuth. This is typically the email address or user identifier to impersonate.".to_owned(),
                ));
            }
        }

        let cache_key = self.cache_key(cfg);
        if let Ok(Some(cached)) = self.cache.get(&cache_key).await {
            return Ok(cached);
        }

        let form: Vec<(&str, String)> = match &cfg.grant {
            SmtpOAuthGrant::ClientCredentials { client_secret } => vec![
                ("client_id", cfg.client_id.clone()),
                ("client_secret", client_secret.clone()),
                ("scope", cfg.scope.clone()),
                ("grant_type", "client_credentials".to_owned()),
            ],
            SmtpOAuthGrant::JwtBearer {
                private_key_pem,
                subject,
            } => vec![
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:jwt-bearer".to_owned(),
                ),
                (
                    "assertion",
                    Self::sign_rs256_jwt_assertion(
                        private_key_pem,
                        &cfg.client_id,
                        &cfg.token_url,
                        &cfg.scope,
                        subject.as_deref(),
                        Utc::now().timestamp(),
                    )?,
                ),
            ],
        };

        let (validated_url, client) =
            build_pinned_oauth_client(&self.ssrf_policy, &cfg.token_url, OAUTH_TOKEN_TIMEOUT)
                .await?;
        let resp = client
            .post(validated_url)
            .form(&form)
            .send()
            .outside()
            .await
            .map_err(|e| oauth_failure(!e.is_builder(), e.to_string()))?;
        let status = resp.status();
        let text = read_bounded_oauth_body(resp, MAX_OAUTH_RESPONSE_BYTES).await?;
        if !status.is_success() {
            let detail = sanitize_oauth_error_detail(&text);
            let status = status.as_u16();
            return Err(oauth_failure(
                AnotherTry::after_status(status).is_due(),
                format!("token endpoint returned HTTP {status}: {detail}"),
            ));
        }
        let body: Value = serde_json::from_str(&text)
            .map_err(|e| EmailError::SignInNotAnswered(format!("invalid token JSON: {e}")))?;
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                EmailError::SignInNotAnswered("token response missing access_token".to_owned())
            })?
            .to_owned();
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        // Dropped from the cache before the token expires, as Node caches it.
        let ttl_secs = expires_in
            .saturating_sub(OAUTH_TOKEN_EXPIRY_BUFFER_SECS)
            .max(OAUTH_TOKEN_MIN_CACHE_SECS);
        let _ = self
            .cache
            .set(&cache_key, token.clone(), Duration::from_secs(ttl_secs))
            .await;
        Ok(token)
    }
}

/// SMTP TLS transport security mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTlsMode {
    /// Plain TCP, upgraded with `STARTTLS` when the server offers it, its
    /// certificate not checked: a server whose settings do not ask for a secure
    /// connection, on any port but 465 (nodemailer's opportunistic STARTTLS with
    /// `rejectUnauthorized: false`).
    None,
    /// Plain TCP that must be upgraded with `STARTTLS`, its certificate checked:
    /// a secure connection on any port but 465 (`requireTLS`).
    StartTls,
    /// Implicit TLS immediately on connect, its certificate checked (port 465,
    /// secure).
    ImplicitTls,
    /// Implicit TLS on port 465 for a server whose settings do not ask for a
    /// secure connection: its certificate is not checked.
    ImplicitTlsUnverified,
}

/// SMTP authentication mechanism.
#[derive(Clone)]
pub enum SmtpAuth {
    /// No SMTP authentication.
    None,
    /// `AUTH PLAIN` with username and password.
    Plain {
        /// SMTP username.
        username: String,
        /// SMTP password.
        password: String,
    },
    /// `AUTH XOAUTH2` using a pre-fetched bearer token or [`SmtpOAuthService`].
    XOAuth2 {
        /// Mailbox username.
        username: String,
        /// Static access token (if not using `oauth_config`).
        access_token: Option<String>,
        /// Dynamic OAuth2 configuration.
        oauth_config: Option<SmtpOAuthConfig>,
    },
}

impl std::fmt::Debug for SmtpAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Plain { username, .. } => f
                .debug_struct("Plain")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::XOAuth2 {
                username,
                access_token,
                oauth_config,
            } => f
                .debug_struct("XOAuth2")
                .field("username", username)
                .field("access_token", &access_token.as_ref().map(|_| "[REDACTED]"))
                .field("oauth_config", oauth_config)
                .finish(),
        }
    }
}

/// Pure-Rust async RFC 5321 SMTP transport (TCP / STARTTLS / implicit TLS 465 + XOAUTH2).
#[derive(Debug, Clone)]
pub struct SmtpTransport {
    /// SMTP server host.
    pub host: String,
    /// SMTP server port (25 / 465 / 587).
    pub port: u16,
    /// The addresses the host was checked at, the only ones the session may connect
    /// to (Node's pinned socket for a project's SMTP server); empty, the host is
    /// looked up as it connects.
    pub pinned_addresses: Vec<std::net::IpAddr>,
    /// TLS mode.
    pub tls_mode: SmtpTlsMode,
    /// Authentication credentials.
    pub auth: SmtpAuth,
    /// EHLO domain name.
    pub ehlo_domain: String,
    /// Optional OAuth service for dynamic `AUTH XOAUTH2` tokens.
    pub oauth_service: Option<SmtpOAuthService>,
    /// How long the session waits on the server.
    pub timeouts: SmtpTimeouts,
    /// How often a send is tried.
    pub retries: SmtpRetries,
}

/// How often an SMTP send is tried, as Node's MailService tries one
/// (`transportMail`): three times, the second after a second and the third after
/// two, each wait with up to another second at random. A server that refused
/// the email for its images is not asked again: it goes once more without them
/// ([`send_even_without_images`]).
#[derive(Debug, Clone, Copy)]
pub struct SmtpRetries {
    /// Tries in all (`3`).
    pub attempts: u32,
    /// The wait before the second try, doubled for each one after it; up to as
    /// long again is added at random (`1s`).
    pub base_delay: Duration,
}

impl Default for SmtpRetries {
    fn default() -> Self {
        let tries = WayOut::Smtp.tries();
        Self {
            attempts: tries.most,
            base_delay: tries.first_wait,
        }
    }
}

/// How long an SMTP session waits on the server before it fails the send, so
/// a server that stalls cannot hold it forever. The defaults are what Node's
/// MailService gives nodemailer's SMTP transport (`createTransporter`).
#[derive(Debug, Clone, Copy)]
pub struct SmtpTimeouts {
    /// Connecting: the DNS lookup, the TCP connection and the handshake of an
    /// implicit-TLS port. The greeting and a STARTTLS upgrade must be done by
    /// then too (`connectionTimeout`, 60s).
    pub connection: Duration,
    /// Waiting for the greeting, and for the handshake of a STARTTLS upgrade
    /// (`greetingTimeout`, 30s).
    pub greeting: Duration,
    /// Silence on the open connection: no reply arriving, or a write making no
    /// progress (`socketTimeout`, 60s).
    pub socket: Duration,
}

impl Default for SmtpTimeouts {
    fn default() -> Self {
        Self {
            connection: Duration::from_secs(60),
            greeting: Duration::from_secs(30),
            socket: Duration::from_secs(60),
        }
    }
}

/// The most bytes one reply may take, its lines together: nodemailer's
/// `maxResponseSize`, which stops a server that never ends a reply.
pub(super) const MAX_SMTP_REPLY_BYTES: usize = 1024 * 1024;

/// The most bytes written at once, each lot within the socket timeout: as
/// nodemailer's timer restarts whenever a write goes out, a large message to
/// a slow server is not cut off for taking long overall.
pub(super) const SMTP_WRITE_CHUNK_BYTES: usize = 64 * 1024;

/// A connection an SMTP session runs over: plain TCP, or TLS over it.
pub(super) trait SmtpStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SmtpStream for T {}

/// An SMTP connection, read a reply line at a time, that gives up on a server
/// silent for `idle`.
pub(super) struct SmtpConnection {
    pub(super) reader: BufReader<Box<dyn SmtpStream>>,
    pub(super) idle: Duration,
}

/// The instant `wait` from now; for a `wait` too long to add to the clock
/// (`Duration::MAX`, say), one a century off, which no session outlives.
pub(super) fn instant_after(wait: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(wait)
        .unwrap_or_else(|| now + Duration::from_secs(100 * 365 * 24 * 60 * 60))
}

/// `io`, failed as timed out when it is not done by `deadline`.
pub(super) async fn by_deadline<T>(
    deadline: Instant,
    io: impl Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    timeout_at(deadline, io).await?
}

/// How an SMTP session is secured.
pub(super) enum SmtpSecurity {
    Plain,
    /// TLS from the start, its certificate checked or not.
    ImplicitTls(bool),
    StartTls,
}

/// The login an SMTP session sends after `EHLO`, its token already fetched.
pub(super) enum SmtpLogin<'a> {
    None,
    Plain {
        username: &'a str,
        password: &'a str,
    },
    XOAuth2 {
        username: &'a str,
        token: String,
    },
}

/// `AUTH PLAIN` with the user name and password in its one line.
pub(super) fn auth_plain(username: &str, password: &str) -> String {
    let raw = format!("\0{username}\0{password}");
    format!("AUTH PLAIN {}", STANDARD.encode(raw.as_bytes()))
}

/// `AUTH XOAUTH2` with the user name and the access token in its one line.
pub(super) fn auth_xoauth2(username: &str, token: &str) -> String {
    let raw = format!("user={username}\x01auth=Bearer {token}\x01\x01");
    format!("AUTH XOAUTH2 {}", STANDARD.encode(raw.as_bytes()))
}

/// The TLS of an SMTP session. With `verify` it trusts this process's roots (the web
/// PKI's and those of the file `NODE_EXTRA_CA_CERTS` names) and checks as the installation
/// says ([`CertificateCheck::of_process`]), as nodemailer does; without,
/// it takes any certificate, as nodemailer does for a server whose settings do not
/// ask for a secure connection (`tls: { rejectUnauthorized: false }`).
pub(super) fn tls_of(verify: bool) -> Result<ClientTls, String> {
    let check = if verify {
        CertificateCheck::of_process()
    } else {
        CertificateCheck::Skipped
    };
    node_tls_config(check)?.offering(&[])
}

/// Secures `stream`, a connection to `host`, with `tls` (made by [`tls_of`]),
/// the handshake done by `deadline`, for a session that gives up on silence
/// after `idle`; `what` names the step in an error.
pub(super) async fn smtp_tls(
    tls: Result<ClientTls, String>,
    host: &str,
    stream: Box<dyn SmtpStream>,
    what: &str,
    deadline: Instant,
    idle: Duration,
) -> Result<SmtpConnection, EmailError> {
    let handshake = async {
        let tls = tls.map_err(std::io::Error::other)?;
        by_deadline(deadline, tls.connect(host, stream)).await
    };
    let tls = handshake.await.map_err(transport_error(what))?;
    Ok(SmtpConnection {
        reader: BufReader::new(Box::new(tls)),
        idle,
    })
}

/// Reads one line of a reply, its line break included, as the server sends
/// it, refusing a line that takes the reply past `room` more bytes.
pub(super) async fn smtp_read_line(
    conn: &mut SmtpConnection,
    room: usize,
) -> Result<Vec<u8>, EmailError> {
    let mut line = Vec::new();
    loop {
        let chunk = by_deadline(instant_after(conn.idle), conn.reader.fill_buf())
            .await
            .map_err(transport_error("SMTP read error"))?;
        if chunk.is_empty() {
            return Err(EmailError::Transport(
                "SMTP connection closed unexpectedly".to_owned(),
            ));
        }
        let end = chunk
            .iter()
            .position(|&b| b == b'\n')
            .map_or(chunk.len(), |at| at + 1);
        line.extend_from_slice(&chunk[..end]);
        conn.reader.consume(end);
        if line.len() > room {
            return Err(EmailError::Transport(format!(
                "SMTP reply over {MAX_SMTP_REPLY_BYTES} bytes"
            )));
        }
        if line.ends_with(b"\n") {
            return Ok(line);
        }
    }
}

/// Reads one (possibly multi-line) SMTP reply: its code and its lines.
pub(super) async fn smtp_read_reply(
    conn: &mut SmtpConnection,
) -> Result<(u16, String), EmailError> {
    let mut full = Vec::new();
    let mut code = 0u16;
    let mut room = MAX_SMTP_REPLY_BYTES;
    loop {
        let mut line = smtp_read_line(conn, room).await?;
        room -= line.len();
        while line.last().is_some_and(|b| matches!(b, b'\r' | b'\n')) {
            line.pop();
        }
        // A reply whose first three bytes are not all digits has no code.
        code = line
            .get(..3)
            .and_then(|c| std::str::from_utf8(c).ok())
            .and_then(|c| c.parse().ok())
            .unwrap_or(code);
        if !full.is_empty() {
            full.push(b'\n');
        }
        full.extend_from_slice(&line);
        if !smtp_reply_continues(&line) {
            break;
        }
    }
    Ok((code, smtp_reply_text(&full)))
}

/// Whether more of a reply follows `line`, as nodemailer tells
/// (`isPartialLine`, `/^\d+-/`): it starts with digits, then a hyphen.
pub(super) fn smtp_reply_continues(line: &[u8]) -> bool {
    let digits = line.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && line.get(digits) == Some(&b'-')
}

/// A reply's text as nodemailer reads it (`decodeServerResponse`): its bytes
/// as UTF-8 when they are UTF-8 without U+FFFD, else each byte as the Latin-1
/// character it stands for, so an 8-bit reply reads as the server wrote it
/// and the send goes on.
pub(super) fn smtp_reply_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\u{FFFD}') => text.to_owned(),
        _ => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Writes `bytes` to the server and flushes them (a TLS stream holds them
/// until then), each lot of them taken by the server within the socket timeout.
pub(super) async fn smtp_write(conn: &mut SmtpConnection, bytes: &[u8]) -> Result<(), EmailError> {
    let idle = conn.idle;
    let stream = conn.reader.get_mut();
    let written = async {
        for chunk in bytes.chunks(SMTP_WRITE_CHUNK_BYTES) {
            by_deadline(instant_after(idle), stream.write_all(chunk)).await?;
        }
        by_deadline(instant_after(idle), stream.flush()).await
    }
    .await;
    written.map_err(|e| EmailError::Transport(format!("SMTP write error: {e}")))
}

/// Reads the server's greeting, which must come by `deadline` and be `220`
/// (`_actionGreeting`). A server that will not talk refused the connection,
/// never the email's images.
pub(super) async fn smtp_greeting(
    conn: &mut SmtpConnection,
    deadline: Instant,
) -> Result<(), EmailError> {
    let (code, greeting) = timeout_at(deadline, smtp_read_reply(conn))
        .await
        .map_err(|_| EmailError::Transport("SMTP greeting: timed out".to_owned()))??;
    if !greeting.starts_with("220") {
        return Err(EmailError::Smtp {
            response_code: Some(code),
            message: format!("Invalid greeting. response={greeting}: {greeting}"),
            response: greeting,
            refused_inline_images: false,
        });
    }
    Ok(())
}

/// What the errors begin with of a mail server that took the sender (`MAIL FROM`): it refused
/// every recipient, to be given the message, or the message.
pub(crate) const NO_RECIPIENT_TAKEN: &str = "Can't send mail - all recipients were rejected";
pub(crate) const DATA_REFUSED: &str = "Data command failed";
pub(crate) const MESSAGE_REFUSED: &str = "Message failed";

/// The error of a reply that was not the one expected, worded as nodemailer
/// words it (`_formatError`): `what`, then the server's reply.
pub(super) fn smtp_error(what: &str, code: u16, reply: String) -> EmailError {
    EmailError::Smtp {
        response_code: Some(code),
        refused_inline_images: InlineImageRefusal::is_smtp_refusal(Some(code), &reply),
        message: format!("{what}: {reply}"),
        response: reply,
    }
}

/// Sends one command line and reads its reply.
pub(super) async fn smtp_exchange(
    conn: &mut SmtpConnection,
    cmd: &str,
) -> Result<(u16, String), EmailError> {
    smtp_write(conn, format!("{cmd}\r\n").as_bytes()).await?;
    smtp_read_reply(conn).await
}

/// What a server's `EHLO` reply says it can do (`_parseEhloExtensions`).
#[derive(Debug, Default)]
pub(super) struct SmtpExtensions {
    pub(super) starttls: bool,
    pub(super) allows_auth: bool,
    pub(super) auth: Vec<&'static str>,
    pub(super) smtputf8: bool,
}

/// Whether `reply` names `keyword` after a space or a hyphen (`/[ -]KEYWORD\b/i`).
pub(super) fn names_extension(reply: &str, keyword: &str) -> bool {
    let upper = reply.to_ascii_uppercase();
    upper.match_indices(keyword).any(|(at, _)| {
        let before = upper[..at].ends_with([' ', '-']);
        let after = upper[at + keyword.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        before && after
    })
}

/// The extensions and login mechanisms an `EHLO` reply lists, the mechanisms in
/// nodemailer's order of preference.
pub(super) fn parse_ehlo(reply: &str) -> SmtpExtensions {
    let mut mechanisms: Vec<String> = Vec::new();
    let lines = reply.split('\n').map(|line| {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let rest = &line[digits..];
        let rest = if digits > 0 {
            rest.strip_prefix([' ', '-']).unwrap_or(rest)
        } else {
            rest
        };
        rest.trim()
    });
    for line in lines.filter(|l| !l.is_empty()).skip(1) {
        let upper = line.to_ascii_uppercase();
        if let Some(rest) = upper
            .strip_prefix("AUTH")
            .filter(|r| r.starts_with(|c: char| c.is_whitespace() || c == '='))
        {
            mechanisms.extend(
                rest.split(|c: char| c.is_whitespace() || c == '=')
                    .map(str::to_owned),
            );
        }
    }
    SmtpExtensions {
        starttls: names_extension(reply, "STARTTLS"),
        allows_auth: names_extension(reply, "AUTH"),
        auth: ["PLAIN", "LOGIN", "CRAM-MD5", "XOAUTH2"]
            .into_iter()
            .filter(|m| mechanisms.iter().any(|x| x == m))
            .collect(),
        smtputf8: names_extension(reply, "SMTPUTF8"),
    }
}

/// Greets the server (`EHLO`, else `HELO` unless TLS is required) and reads what
/// it can do; after `HELO` a login is tried as if it were offered.
pub(super) async fn smtp_hello(
    conn: &mut SmtpConnection,
    name: &str,
    require_tls: bool,
) -> Result<SmtpExtensions, EmailError> {
    let (code, reply) = smtp_exchange(conn, &format!("EHLO {name}")).await?;
    if reply.starts_with("421") {
        let what = format!("Server terminates connection. response={reply}");
        return Err(smtp_error(&what, code, reply));
    }
    if code / 100 == 2 {
        return Ok(parse_ehlo(&reply));
    }
    if require_tls {
        let what =
            format!("EHLO failed but HELO does not support required STARTTLS. response={reply}");
        return Err(smtp_error(&what, code, reply));
    }
    let (code, reply) = smtp_exchange(conn, &format!("HELO {name}")).await?;
    if code / 100 != 2 {
        return Err(smtp_error(
            &format!("Invalid HELO. response={reply}"),
            code,
            reply,
        ));
    }
    Ok(SmtpExtensions {
        allows_auth: true,
        ..SmtpExtensions::default()
    })
}

/// Logs in as nodemailer does: only when the server offers it, with the first
/// mechanism of `PLAIN`, `LOGIN` and `CRAM-MD5` it lists (`PLAIN` when it lists
/// none), or `XOAUTH2` with a token. A challenge where an answer was due is
/// answered empty, then the login must be taken.
pub(super) async fn smtp_login(
    conn: &mut SmtpConnection,
    login: &SmtpLogin<'_>,
    extensions: &SmtpExtensions,
) -> Result<(), EmailError> {
    let (code, reply) = match login {
        _ if !extensions.allows_auth => return Ok(()),
        SmtpLogin::None => return Ok(()),
        SmtpLogin::Plain { username, password } => {
            let method = extensions.auth.iter().find(|m| **m != "XOAUTH2");
            match method.copied() {
                Some("LOGIN") => smtp_login_steps(conn, username, password).await?,
                Some("CRAM-MD5") => smtp_cram_md5(conn, username, password).await?,
                _ => smtp_exchange(conn, &auth_plain(username, password)).await?,
            }
        }
        SmtpLogin::XOAuth2 { username, token } => {
            smtp_exchange(conn, &auth_xoauth2(username, token)).await?
        }
    };
    let (code, reply) = if reply.starts_with("334") {
        smtp_exchange(conn, "").await?
    } else {
        (code, reply)
    };
    if code / 100 != 2 {
        return Err(smtp_error("Invalid login", code, reply));
    }
    Ok(())
}

/// `AUTH LOGIN`: the user name, then the password, each asked for with `334`.
pub(super) async fn smtp_login_steps(
    conn: &mut SmtpConnection,
    username: &str,
    password: &str,
) -> Result<(u16, String), EmailError> {
    let waiting = |code: u16, reply: String, prompt: &str| {
        let what = format!("Invalid login sequence while waiting for \"334 {prompt}\"");
        smtp_error(&what, code, reply)
    };
    let (code, reply) = smtp_exchange(conn, "AUTH LOGIN").await?;
    if !is_334(&reply) {
        return Err(waiting(code, reply, "VXNlcm5hbWU6"));
    }
    let (code, reply) = smtp_exchange(conn, &STANDARD.encode(username)).await?;
    if !is_334(&reply) {
        return Err(waiting(code, reply, "UGFzc3dvcmQ6"));
    }
    smtp_exchange(conn, &STANDARD.encode(password)).await
}

/// Whether a reply is `334` followed by a space or a hyphen.
pub(super) fn is_334(reply: &str) -> bool {
    reply.starts_with("334 ") || reply.starts_with("334-")
}

/// HMAC-MD5 (RFC 2104) of `data` under `key`, as `crypto.createHmac("md5", key)`
/// makes it: a key longer than MD5's 64-byte block is hashed first.
pub(super) fn hmac_md5(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..16].copy_from_slice(&md5::Md5::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let padded = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = md5::Md5::new()
        .chain_update(padded(0x36))
        .chain_update(data)
        .finalize();
    md5::Md5::new()
        .chain_update(padded(0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

/// `AUTH CRAM-MD5`: the user name and the HMAC-MD5 of the server's challenge.
pub(super) async fn smtp_cram_md5(
    conn: &mut SmtpConnection,
    username: &str,
    password: &str,
) -> Result<(u16, String), EmailError> {
    let (code, reply) = smtp_exchange(conn, "AUTH CRAM-MD5").await?;
    let challenge = reply
        .strip_prefix("334")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty() && !rest.contains('\n'));
    let Some(challenge) = challenge else {
        let what = "Invalid login sequence while waiting for server challenge string";
        return Err(smtp_error(what, code, reply));
    };
    // Read as Node's `ascii` reads bytes: each without its high bit.
    let decoded: Vec<u8> = decode_base64(challenge).iter().map(|b| b & 0x7f).collect();
    let answer = format!(
        "{username} {}",
        hex::encode(hmac_md5(password.as_bytes(), &decoded))
    );
    let (code, reply) = smtp_exchange(conn, &STANDARD.encode(answer)).await?;
    let complete = reply
        .strip_prefix("235")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace));
    if !complete {
        let what = "Invalid login sequence while waiting for \"235\"";
        return Err(smtp_error(what, code, reply));
    }
    Ok((code, reply))
}

/// An email a mail server took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpDelivery {
    /// The provider's id of the message, when it says one.
    pub message_id: Option<String>,
    /// Who the server would not take it for, the others getting it: each address, and what
    /// the server said.
    pub refused: Vec<(String, String)>,
}

/// Result of [`smtp_send_message`] when sending fails, noting whether failure happened on
/// `MAIL FROM` (before any `RCPT TO` or `DATA` was sent) so a pooled connection that went stale
/// can safely be replaced with a fresh session.
struct SmtpSendError {
    error: EmailError,
    failed_before_rcpt: bool,
}

impl From<EmailError> for SmtpSendError {
    fn from(error: EmailError) -> Self {
        Self {
            error,
            failed_before_rcpt: false,
        }
    }
}

/// Sends the envelope and the message (`MAIL FROM`, `RCPT TO`, `DATA`, body) without closing
/// the connection with `QUIT`, so a pooled session can be returned to the idle list after `250`.
async fn smtp_send_message(
    conn: &mut SmtpConnection,
    composed: &ComposedMessage,
    extensions: &SmtpExtensions,
) -> Result<(String, Vec<(String, String)>), SmtpSendError> {
    let international = std::iter::once(&composed.envelope_from)
        .chain(&composed.envelope_to)
        .any(|address| !address.is_ascii());
    let utf8 = if international && extensions.smtputf8 {
        " SMTPUTF8"
    } else {
        ""
    };
    let mail_from = format!("MAIL FROM:<{}>{utf8}", composed.envelope_from);
    let (code, reply) = smtp_exchange(conn, &mail_from)
        .await
        .map_err(|error| SmtpSendError {
            error,
            failed_before_rcpt: true,
        })?;
    if code / 100 != 2 {
        let refused_utf8 =
            !utf8.is_empty() && reply.starts_with("550 ") && !composed.envelope_from.is_ascii();
        let what = if refused_utf8 {
            "Internationalized mailbox name not allowed"
        } else {
            "Mail command failed"
        };
        return Err(SmtpSendError {
            error: smtp_error(what, code, reply),
            failed_before_rcpt: true,
        });
    }
    let mut refused = Vec::new();
    let mut deferred: Option<(u16, String)> = None;
    let mut last = (code, reply);
    for recipient in &composed.envelope_to {
        let (code, reply) = smtp_exchange(conn, &format!("RCPT TO:<{recipient}>")).await?;
        if code / 100 != 2 {
            refused.push((recipient.clone(), reply.clone()));
            if code < 500 && deferred.is_none() {
                deferred = Some((code, reply.clone()));
            }
        }
        last = (code, reply);
    }
    if refused.len() == composed.envelope_to.len() {
        let (code, reply) = deferred.unwrap_or(last);
        return Err(smtp_error(NO_RECIPIENT_TAKEN, code, reply).into());
    }
    let (code, reply) = smtp_exchange(conn, "DATA").await?;
    if !matches!(code / 100, 2 | 3) {
        return Err(smtp_error(DATA_REFUSED, code, reply).into());
    }
    smtp_write(conn, &smtp_data(composed.message.as_bytes())).await?;
    let (code, reply) = smtp_read_reply(conn).await.map_err(|error| match error {
        EmailError::Transport(why) => EmailError::Unanswered(why),
        other => other,
    })?;
    if code / 100 != 2 {
        return Err(smtp_error(MESSAGE_REFUSED, code, reply).into());
    }
    Ok((reply, refused))
}

/// Sends the envelope and the message (`send`): `MAIL FROM`, a `RCPT TO` for each
/// recipient - the email goes when the server takes one of them - then `DATA` and `QUIT`.
/// Answers the server's reply to the message, and who it refused with what it said.
pub(super) async fn smtp_send(
    conn: &mut SmtpConnection,
    composed: &ComposedMessage,
    extensions: &SmtpExtensions,
) -> Result<(String, Vec<(String, String)>), EmailError> {
    let sent = smtp_send_message(conn, composed, extensions)
        .await
        .map_err(|err| err.error)?;
    let _ = smtp_exchange(conn, "QUIT").await;
    Ok(sent)
}

/// Maximum number of idle signed-in SMTP connections kept per mail server configuration.
const MAX_SMTP_IDLE_SESSIONS: usize = 32;

/// How long an idle pooled SMTP session is kept before being closed.
const SMTP_IDLE_TTL: Duration = Duration::from_secs(60);

/// Maximum number of emails sent over one pooled SMTP connection before closing it
/// (matches nodemailer's `maxMessages: 100`).
const SMTP_MAX_MESSAGES_PER_SESSION: usize = 100;

struct IdleSmtpSession {
    conn: SmtpConnection,
    extensions: SmtpExtensions,
    sent_count: usize,
    returned_at: Instant,
}

/// Reusable pool of signed-in SMTP sessions with a bounded concurrency semaphore
/// per `(server, credentials, TLS)` configuration (`#21681`, matching nodemailer `pool: true`).
pub struct SmtpSessionPool {
    slots: Arc<Semaphore>,
    idle: Arc<Mutex<Vec<IdleSmtpSession>>>,
    reaper_active: Arc<std::sync::atomic::AtomicBool>,
    idle_ttl: Duration,
    max_messages: usize,
}

impl std::fmt::Debug for SmtpSessionPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpSessionPool")
            .field("available_permits", &self.slots.available_permits())
            .field("idle_sessions", &self.idle.lock().len())
            .finish()
    }
}

impl SmtpSessionPool {
    /// Creates a new SMTP session pool allowing at most `max_concurrent` active sessions.
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(max_concurrent.max(1))),
            idle: Arc::new(Mutex::new(Vec::new())),
            reaper_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            idle_ttl: SMTP_IDLE_TTL,
            max_messages: SMTP_MAX_MESSAGES_PER_SESSION,
        }
    }

    /// Creates a pool with custom idle TTL and max messages per session (for tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_limits(max_concurrent: usize, idle_ttl: Duration, max_messages: usize) -> Self {
        Self {
            idle_ttl,
            max_messages: max_messages.max(1),
            ..Self::new(max_concurrent)
        }
    }

    /// Number of currently cached idle sessions (for diagnostics and tests).
    pub fn idle_count(&self) -> usize {
        self.idle.lock().len()
    }

    fn take_idle(&self) -> Option<IdleSmtpSession> {
        let mut guard = self.idle.lock();
        let now = Instant::now();
        while let Some(session) = guard.pop() {
            if now.saturating_duration_since(session.returned_at) < self.idle_ttl
                && session.sent_count < self.max_messages
            {
                return Some(session);
            }
        }
        None
    }

    /// Returns a healthy session to the idle list if it has room and remaining message budget;
    /// otherwise returns the session so the caller can close it cleanly with `QUIT`.
    fn put_idle(&self, mut session: IdleSmtpSession) -> Option<IdleSmtpSession> {
        if session.sent_count >= self.max_messages {
            return Some(session);
        }
        session.returned_at = Instant::now();
        let overflow = {
            let mut guard = self.idle.lock();
            let now = session.returned_at;
            guard.retain(|s| {
                now.saturating_duration_since(s.returned_at) < self.idle_ttl
                    && s.sent_count < self.max_messages
            });
            if guard.len() >= MAX_SMTP_IDLE_SESSIONS {
                Some(session)
            } else {
                guard.push(session);
                None
            }
        };
        if overflow.is_none() {
            self.ensure_reaper();
        }
        overflow
    }

    fn ensure_reaper(&self) {
        use std::sync::atomic::Ordering;
        if self
            .reaper_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let idle = Arc::downgrade(&self.idle);
        let active = Arc::downgrade(&self.reaper_active);
        let ttl = self.idle_ttl;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(ttl).await;
                let (Some(idle), Some(active)) = (idle.upgrade(), active.upgrade()) else {
                    return;
                };
                let empty = {
                    let mut guard = idle.lock();
                    let now = Instant::now();
                    guard.retain(|s| now.saturating_duration_since(s.returned_at) < ttl);
                    guard.is_empty()
                };
                if empty {
                    active.store(false, Ordering::Release);
                    // Re-check in case a session was returned right as we released the flag.
                    if idle.lock().is_empty()
                        || active
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                    {
                        return;
                    }
                }
            }
        });
    }
}

/// Whether an error on `MAIL FROM` of a reused pooled connection indicates the server closed
/// or timed out the idle socket and we should immediately retry once on a fresh connection.
fn is_stale_pooled_error(err: &EmailError) -> bool {
    matches!(
        err,
        EmailError::Transport(_)
            | EmailError::Smtp {
                response_code: Some(421),
                ..
            }
    )
}

impl SmtpTransport {
    /// How the session is secured; a host no certificate can name is refused
    /// before anything is sent, where one is checked.
    pub(super) fn security(&self) -> Result<SmtpSecurity, EmailError> {
        let security = match self.tls_mode {
            SmtpTlsMode::None => SmtpSecurity::Plain,
            SmtpTlsMode::ImplicitTls => SmtpSecurity::ImplicitTls(true),
            SmtpTlsMode::ImplicitTlsUnverified => SmtpSecurity::ImplicitTls(false),
            SmtpTlsMode::StartTls => SmtpSecurity::StartTls,
        };
        if matches!(
            security,
            SmtpSecurity::ImplicitTls(true) | SmtpSecurity::StartTls
        ) {
            ServerName::try_from(self.host.as_str())
                .map_err(|e| EmailError::Validation(format!("invalid TLS host: {e}")))?;
        }
        Ok(security)
    }

    /// The login to send, fetching an XOAUTH2 token when the config asks for one.
    pub(super) async fn login(&self) -> Result<SmtpLogin<'_>, EmailError> {
        Ok(match &self.auth {
            SmtpAuth::None => SmtpLogin::None,
            SmtpAuth::Plain { username, password } => SmtpLogin::Plain { username, password },
            SmtpAuth::XOAuth2 {
                username,
                access_token,
                oauth_config,
            } => {
                let token = if let Some(tok) = access_token {
                    tok.clone()
                } else if let (Some(svc), Some(cfg)) = (&self.oauth_service, oauth_config) {
                    svc.get_access_token(cfg).await?
                } else {
                    return Err(EmailError::OAuth(
                        "XOAUTH2 requires access_token or oauth_service + oauth_config".to_owned(),
                    ));
                };
                SmtpLogin::XOAuth2 { username, token }
            }
        })
    }

    /// The message as Node's MailService hands it to nodemailer for SMTP: the
    /// sender's name on one line, the subject as written (nodemailer makes each
    /// line break a space), composed at `now` with `ids`.
    pub fn compose(
        &self,
        message: &EmailMessage,
        now: DateTime<Utc>,
        ids: &MimeIds,
    ) -> ComposedMessage {
        let from_name = to_one_line(message.from_name.as_deref().unwrap_or_default());
        compose_with(message, &from_name, &message.subject, now, ids)
    }

    /// The name nodemailer greets a server with when given none: this machine's
    /// host name when fully qualified, else `[127.0.0.1]`.
    pub fn default_ehlo_domain() -> String {
        smtp_client_name(&local_hostname())
    }
}

#[async_trait]
impl MailTransport for SmtpTransport {
    fn provider_name(&self) -> &'static str {
        "SMTP"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(self.deliver(message).await?.message_id)
    }
}

impl SmtpTransport {
    /// [`MailTransport::send_mail`], with who the server did not take the email for.
    pub async fn deliver(&self, message: &EmailMessage) -> Result<SmtpDelivery, EmailError> {
        let security = self.security()?;
        let login = self.login().await?;
        let composed = self.compose(message, Utc::now(), &MimeIds::random());
        if composed.envelope_to.is_empty() {
            return Err(EmailError::Validation("no recipients defined".to_owned()));
        }
        let attempts = self.retries.attempts.max(1);
        let mut attempt = 1;
        loop {
            let err = match self.session(&security, &login, &composed).outside().await {
                Ok(delivery) => return Ok(delivery),
                Err(err) => err,
            };
            let refused_images = !message.inline_images.is_empty()
                && matches!(
                    err,
                    EmailError::Smtp {
                        refused_inline_images: true,
                        ..
                    }
                );
            if refused_images || attempt >= attempts {
                return Err(err);
            }
            let base = self.retries.base_delay * 2u32.saturating_pow(attempt - 1);
            let jitter = self.retries.base_delay.mul_f64(rand::random::<f64>());
            tokio::time::sleep(base + jitter).outside().await;
            attempt += 1;
        }
    }

    /// Sends `message` reusing signed-in sessions from `pool` (`#21681`).
    pub async fn send_mail_pooled(
        &self,
        pool: &SmtpSessionPool,
        message: &EmailMessage,
    ) -> Result<Option<String>, EmailError> {
        Ok(self.deliver_pooled(pool, message).await?.message_id)
    }

    /// [`Self::deliver`] backed by a reusable [`SmtpSessionPool`]: reuses idle signed-in
    /// sessions, transparently retries once on a fresh connection when a kept socket was closed
    /// before `RCPT TO`, and closes sessions on any error, idle expiry, or after 100 emails.
    pub async fn deliver_pooled(
        &self,
        pool: &SmtpSessionPool,
        message: &EmailMessage,
    ) -> Result<SmtpDelivery, EmailError> {
        let _permit = pool
            .slots
            .acquire()
            .await
            .map_err(|_| EmailError::Transport("SMTP connection pool closed".to_owned()))?;
        let security = self.security()?;
        let composed = self.compose(message, Utc::now(), &MimeIds::random());
        if composed.envelope_to.is_empty() {
            return Err(EmailError::Validation("no recipients defined".to_owned()));
        }
        let attempts = self.retries.attempts.max(1);
        let mut attempt = 1;
        loop {
            let err = match self
                .pooled_session(pool, &security, &composed)
                .outside()
                .await
            {
                Ok(delivery) => return Ok(delivery),
                Err(err) => err,
            };
            let refused_images = !message.inline_images.is_empty()
                && matches!(
                    err,
                    EmailError::Smtp {
                        refused_inline_images: true,
                        ..
                    }
                );
            if refused_images || attempt >= attempts {
                return Err(err);
            }
            let base = self.retries.base_delay * 2u32.saturating_pow(attempt - 1);
            let jitter = self.retries.base_delay.mul_f64(rand::random::<f64>());
            tokio::time::sleep(base + jitter).outside().await;
            attempt += 1;
        }
    }

    async fn pooled_session(
        &self,
        pool: &SmtpSessionPool,
        security: &SmtpSecurity,
        composed: &ComposedMessage,
    ) -> Result<SmtpDelivery, EmailError> {
        if let Some(mut idle) = pool.take_idle() {
            idle.conn.idle = self.timeouts.socket;
            match smtp_send_message(&mut idle.conn, composed, &idle.extensions).await {
                Ok((reply, refused)) => {
                    idle.sent_count += 1;
                    if let Some(mut retired) = pool.put_idle(idle) {
                        let _ = smtp_exchange(&mut retired.conn, "QUIT").await;
                    }
                    return Ok(SmtpDelivery {
                        message_id: smtp_answer_message_id(&reply, &composed.message_id),
                        refused,
                    });
                }
                Err(err) if err.failed_before_rcpt && is_stale_pooled_error(&err.error) => {
                    // The server closed or timed out this idle connection before taking the
                    // envelope; drop it and immediately retry once on a fresh connection.
                    drop(idle);
                }
                Err(err) => {
                    drop(idle);
                    return Err(err.error);
                }
            }
        }
        let login = self.login().await?;
        let (mut conn, extensions) = self.signed_in(security, &login).await?;
        let (reply, refused) = smtp_send_message(&mut conn, composed, &extensions)
            .await
            .map_err(|err| err.error)?;
        let session = IdleSmtpSession {
            conn,
            extensions,
            sent_count: 1,
            returned_at: Instant::now(),
        };
        if let Some(mut retired) = pool.put_idle(session) {
            let _ = smtp_exchange(&mut retired.conn, "QUIT").await;
        }
        Ok(SmtpDelivery {
            message_id: smtp_answer_message_id(&reply, &composed.message_id),
            refused,
        })
    }

    /// One try: a session from the connection to the server's answer to the
    /// message.
    pub(super) async fn session(
        &self,
        security: &SmtpSecurity,
        login: &SmtpLogin<'_>,
        composed: &ComposedMessage,
    ) -> Result<SmtpDelivery, EmailError> {
        let (mut conn, extensions) = self.signed_in(security, login).await?;
        let (reply, refused) = smtp_send(&mut conn, composed, &extensions).await?;
        Ok(SmtpDelivery {
            message_id: smtp_answer_message_id(&reply, &composed.message_id),
            refused,
        })
    }

    /// EHLO and AUTH with the settings the emails go out with, then QUIT, and no message
    /// (nodemailer's `transporter.verify()`).
    pub(super) async fn verify(&self) -> Result<(), EmailError> {
        let security = self.security()?;
        let login = self.login().await?;
        let (mut conn, _) = self.signed_in(&security, &login).await?;
        let _ = smtp_exchange(&mut conn, "QUIT").await;
        Ok(())
    }

    /// SMTP: whether the mail server still takes the credentials the emails go out with,
    /// asked with EHLO and AUTH and no message (`checkSmtp`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let secrets: Vec<&str> = match &self.auth {
            SmtpAuth::None => Vec::new(),
            SmtpAuth::Plain { password, .. } => vec![password.as_str()],
            SmtpAuth::XOAuth2 {
                access_token,
                oauth_config,
                ..
            } => {
                let secret = oauth_config.as_ref().map(|config| match &config.grant {
                    SmtpOAuthGrant::ClientCredentials { client_secret } => client_secret.as_str(),
                    SmtpOAuthGrant::JwtBearer {
                        private_key_pem, ..
                    } => private_key_pem.as_str(),
                });
                access_token.as_deref().into_iter().chain(secret).collect()
            }
        };
        run(&secrets, async {
            Ok(match self.verify().await {
                Ok(()) => CredentialsCheckOutcome::accepted(),
                Err(err) => {
                    let response_code = match &err {
                        EmailError::Smtp { response_code, .. } => *response_code,
                        _ => None,
                    };
                    read_smtp_failure(response_code, &mail_error_words(&err))
                }
            })
        })
        .await
    }

    /// A session signed in: from the connection to the answer to its AUTH.
    pub(super) async fn signed_in(
        &self,
        security: &SmtpSecurity,
        login: &SmtpLogin<'_>,
    ) -> Result<(SmtpConnection, SmtpExtensions), EmailError> {
        let SmtpTimeouts {
            connection,
            greeting,
            socket: idle,
        } = self.timeouts;
        // Setting the session up, from the DNS lookup to the end of a STARTTLS
        // upgrade, is done by then, as nodemailer's connectionTimeout has it;
        // the greeting and the upgrade each also get at most `greeting`.
        let deadline = instant_after(connection);
        let step_deadline = || instant_after(greeting).min(deadline);

        let addr = format!("{}:{}", self.host, self.port);
        let pinned: Vec<std::net::SocketAddr> = self
            .pinned_addresses
            .iter()
            .map(|ip| std::net::SocketAddr::new(*ip, self.port))
            .collect();
        let connecting = async {
            if pinned.is_empty() {
                let found = tokio::net::lookup_host(addr.as_str()).await?;
                connect_to_one_of(&found.collect::<Vec<_>>()).await
            } else {
                connect_to_one_of(&pinned).await
            }
        };
        let tcp = by_deadline(deadline, connecting)
            .await
            .map_err(|e| EmailError::Transport(format!("SMTP connect {addr}: {e}")))?;
        let tcp: Box<dyn SmtpStream> = Box::new(tcp);
        let mut conn = match security {
            SmtpSecurity::ImplicitTls(verify) => {
                smtp_tls(
                    tls_of(*verify),
                    &self.host,
                    tcp,
                    "SMTP TLS handshake",
                    deadline,
                    idle,
                )
                .await?
            }
            SmtpSecurity::Plain | SmtpSecurity::StartTls => SmtpConnection {
                reader: BufReader::new(tcp),
                idle,
            },
        };
        smtp_greeting(&mut conn, step_deadline()).await?;
        let require_tls = matches!(security, SmtpSecurity::StartTls);
        let mut extensions = smtp_hello(&mut conn, &self.ehlo_domain, require_tls).await?;
        let secure = matches!(security, SmtpSecurity::ImplicitTls(_));
        if !secure && (extensions.starttls || require_tls) {
            let (code, reply) = smtp_exchange(&mut conn, "STARTTLS").await?;
            if code / 100 != 2 {
                return Err(smtp_error(
                    "Error upgrading connection with STARTTLS",
                    code,
                    reply,
                ));
            }
            let tcp = conn.reader.into_inner();
            let handshake_deadline = step_deadline();
            conn = smtp_tls(
                tls_of(require_tls),
                &self.host,
                tcp,
                "STARTTLS handshake",
                handshake_deadline,
                idle,
            )
            .await?;
            extensions = smtp_hello(&mut conn, &self.ehlo_domain, require_tls).await?;
        }
        smtp_login(&mut conn, login, &extensions).await?;
        Ok((conn, extensions))
    }
}
