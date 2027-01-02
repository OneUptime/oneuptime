use super::*;

// ============================================================================
// 2. CaptchaVerifier (hCaptcha siteverify)
// ============================================================================

/// Default hCaptcha verification endpoint (`Captcha.ts`).
pub const HCAPTCHA_VERIFY_URL: &str = "https://hcaptcha.com/siteverify";

/// Default hCaptcha HTTP request timeout (`5s`).
pub const CAPTCHA_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors returned by `CaptchaVerifier::verify` (all map to HTTP `400 Bad Request`).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CaptchaError {
    /// Token missing or blank.
    #[error("Captcha token is missing. Please complete the verification challenge.")]
    MissingToken,
    /// Captcha enabled without a secret key, upstream failure, or `success != true`.
    #[error("Captcha verification failed. Please try again.")]
    VerificationFailed,
}

impl IntoResponse for CaptchaError {
    fn into_response(self) -> Response<Body> {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": self.to_string() })),
        )
            .into_response()
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct HCaptchaSiteVerifyResponse {
    #[serde(default)]
    pub(super) success: bool,
}

/// hCaptcha server-side `siteverify` POST client (`Captcha.ts` parity).
#[derive(Clone)]
pub struct CaptchaVerifier {
    pub(super) enabled: bool,
    pub(super) secret_key: Option<String>,
    pub(super) verify_url: String,
    pub(super) timeout: Duration,
}

/// The hCaptcha secret key is not printed.
impl std::fmt::Debug for CaptchaVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptchaVerifier")
            .field("enabled", &self.enabled)
            .field("has_secret_key", &self.secret_key.is_some())
            .field("verify_url", &self.verify_url)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl CaptchaVerifier {
    /// Creates a new `CaptchaVerifier` targeting the default hCaptcha endpoint with a 5s timeout.
    ///
    /// The secret is trimmed, unlike Node's `CAPTCHA_SECRET_KEY`, which is sent as
    /// written: whitespace around it is no part of the key hCaptcha issued, and
    /// sending it would only fail every verification.
    pub fn new(enabled: bool, secret_key: Option<String>) -> Self {
        Self {
            enabled,
            secret_key: secret_key
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            verify_url: HCAPTCHA_VERIFY_URL.to_string(),
            timeout: CAPTCHA_TIMEOUT,
        }
    }

    /// Loads `CAPTCHA_ENABLED` and `CAPTCHA_SECRET_KEY` from `env`.
    ///
    /// `CAPTCHA_ENABLED` is read as `parseBooleanEnvVar` reads it: `true` or `false`
    /// in any case, whitespace around it ignored. Anything else, `1` and `yes`
    /// included, keeps the default, off, and is logged with Node's warning.
    pub fn from_env(env: &EnvSource) -> Self {
        let enabled = parse_boolean(env, "CAPTCHA_ENABLED", false);
        let secret = env.get_non_empty("CAPTCHA_SECRET_KEY");
        Self::new(enabled, secret)
    }

    /// Overrides the verification endpoint URL (useful for local mock testing).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_verify_url(mut self, url: impl Into<String>) -> Self {
        self.verify_url = url.into();
        self
    }

    /// Overrides the HTTP timeout (defaults to 5 seconds).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Returns `true` when captcha is enabled and a secret key is configured.
    pub fn is_enabled(&self) -> bool {
        self.enabled && self.secret_key.is_some()
    }

    /// Verifies an hCaptcha response token against `siteverify`.
    pub async fn verify(
        &self,
        token: Option<&str>,
        remote_ip: Option<&str>,
    ) -> Result<(), CaptchaError> {
        if !self.enabled {
            return Ok(());
        }

        let Some(ref secret) = self.secret_key else {
            return Err(CaptchaError::VerificationFailed);
        };

        let trimmed = token.map(str::trim).unwrap_or("");
        if trimmed.is_empty() {
            return Err(CaptchaError::MissingToken);
        }

        let mut form: Vec<(&str, &str)> = vec![("secret", secret.as_str()), ("response", trimmed)];
        if let Some(ip) = remote_ip.map(str::trim).filter(|s| !s.is_empty()) {
            form.push(("remoteip", ip));
        }

        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(self.timeout)
            .build()
            .map_err(verification_failed)?;

        let resp = client
            .post(&self.verify_url)
            .form(&form)
            .send()
            .await
            .map_err(verification_failed)?;

        let body: HCaptchaSiteVerifyResponse = resp.json().await.map_err(verification_failed)?;

        if body.success {
            Ok(())
        } else {
            Err(CaptchaError::VerificationFailed)
        }
    }
}

/// hCaptcha could not be asked, or did not answer: `Captcha.ts` refuses with its
/// generic message, whatever went wrong.
pub(super) fn verification_failed(_: reqwest::Error) -> CaptchaError {
    CaptchaError::VerificationFailed
}

// ============================================================================
// 3. SameOriginRequest
// ============================================================================

/// Helpers verifying browser `Sec-Fetch-Site`, `Origin`, page-script headers, and JSON
/// content types (`SameOriginRequest.ts` parity).
#[derive(Debug, Clone, Copy)]
pub struct SameOriginRequest;

impl SameOriginRequest {
    /// Computes this OneUptime instance's normalized browser `Origin` from
    /// `http_protocol` (`"http"`/`"https"` or `"http://"`/`"https://"`) and `host`.
    pub fn instance_origin(http_protocol: &str, host: &str) -> Option<String> {
        let host = host.trim();
        if host.is_empty() {
            return None;
        }
        let proto = http_protocol.trim().trim_end_matches("://");
        origin_of(&format!("{proto}://{host}"))
    }

    /// Returns `true` when browser headers indicate the request came from a page other
    /// than `instance_origin`.
    pub fn is_foreign_page_request(headers: &HeaderMap, instance_origin: Option<&str>) -> bool {
        let fetch_site = joined_header_value(headers, "sec-fetch-site").to_ascii_lowercase();
        if !fetch_site.is_empty() && fetch_site != "same-origin" && fetch_site != "none" {
            return true;
        }

        let origin = joined_header_value(headers, "origin");
        if origin.is_empty() {
            return false;
        }
        if origin == "null" {
            return true;
        }

        let Some(req_origin) = origin_of(&origin) else {
            return true;
        };
        let Some(expected) = instance_origin else {
            return true;
        };
        req_origin != expected
    }

    /// Same-origin check for custom-domain pages: compares `Sec-Fetch-Site` and verifies
    /// that any `Origin` header's hostname matches `hostname` (case-insensitive).
    pub fn is_foreign_page_request_to_host(headers: &HeaderMap, hostname: Option<&str>) -> bool {
        let fetch_site = joined_header_value(headers, "sec-fetch-site").to_ascii_lowercase();
        if !fetch_site.is_empty() && fetch_site != "same-origin" && fetch_site != "none" {
            return true;
        }

        let origin = joined_header_value(headers, "origin");
        if origin.is_empty() {
            return false;
        }
        if origin == "null" {
            return true;
        }

        let Some(origin_url) = http_origin_url(&origin) else {
            return true;
        };
        let Some(target_host) = hostname.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        !origin_url.host.eq_ignore_ascii_case(target_host)
    }

    /// Returns `true` iff `headers` carries header `name` with exact value `expected_value`
    /// (repeated headers are joined with `,`, failing closed).
    pub fn has_page_script_header(headers: &HeaderMap, name: &str, expected_value: &str) -> bool {
        if expected_value.is_empty() {
            return false;
        }
        joined_header_value(headers, name) == expected_value
    }

    /// Returns `true` iff `Content-Type` has media type `"application/json"` (with or
    /// without parameters such as `; charset=utf-8`).
    ///
    /// Node's HTTP parser keeps the first `Content-Type` a request sends and
    /// drops the rest, so `isJsonContentType` reads only that one.
    pub fn is_json_content_type(headers: &HeaderMap) -> bool {
        let first = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let media = first.split(';').next().unwrap_or("").trim();
        media.eq_ignore_ascii_case("application/json")
    }

    /// Returns `true` iff `Content-Type` uses a CORS-safelisted simple media type
    /// (`text/plain`, `application/x-www-form-urlencoded`, or `multipart/form-data`)
    /// that browsers allow cross-origin HTML forms / simple fetches to send without
    /// a CORS preflight.
    pub fn is_csrf_simple_content_type(headers: &HeaderMap) -> bool {
        let first = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let media = first.split(';').next().unwrap_or("").trim();
        media.eq_ignore_ascii_case("text/plain")
            || media.eq_ignore_ascii_case("application/x-www-form-urlencoded")
            || media.eq_ignore_ascii_case("multipart/form-data")
    }

    /// Returns `true` when `headers` carries any OneUptime browser session or SSO cookie.
    ///
    /// Decodes raw `Cookie` header bytes as Latin-1 (matching `ou-base-api::auth::request_cookies`
    /// and `ou-realtime::access::parse_cookies`) so a non-ASCII cookie value (`>= 0x80`) in the
    /// same `Cookie` header line can never hide a session cookie from CSRF guards.
    pub fn has_browser_session_cookie(headers: &HeaderMap) -> bool {
        for raw in headers.get_all(header::COOKIE) {
            let text: String = raw.as_bytes().iter().copied().map(char::from).collect();
            for pair in text.split(';') {
                let Some((name, val)) = pair.split_once('=') else {
                    continue;
                };
                let name = name.trim();
                let val = val.trim();
                if val.is_empty() {
                    continue;
                }
                if name == "user-token"
                    || name == "user-refresh-token"
                    || name == "global-sso-token"
                    || name == "oneuptime-passkey-login"
                    || name.starts_with("sso-")
                    || name.starts_with("user-token-")
                    || name.starts_with("user-refresh-token-")
                    || name.starts_with("status-page-master-password-")
                    || name.starts_with("dashboard-private-user-token-")
                    || name.starts_with("dashboard-private-user-refresh-token-")
                    || name.starts_with("form-private-user-token-")
                    || name.starts_with("form-private-user-refresh-token-")
                    || name.starts_with("status-page-user-token-")
                    || name.starts_with("public-dashboard-user-token-")
                    || name.starts_with("form-user-token-")
                {
                    return true;
                }
            }
        }
        false
    }

    /// Returns `true` when `headers` carries credentials of its own, which no browser adds by itself.
    ///
    /// An `Authorization` header is none when its scheme is one that a browser signs in with by
    /// itself: once a person has answered the password prompt of a proxy in front of OneUptime, it
    /// goes with every request of theirs, whoever's page sends it.
    pub fn has_explicit_non_cookie_auth(headers: &HeaderMap) -> bool {
        const EXPLICIT_HEADERS: [&str; 3] = ["apikey", "x-oneuptime-api-key", "authorization"];
        const SCHEMES_OF_BROWSERS: [&str; 4] = ["basic", "digest", "negotiate", "ntlm"];
        EXPLICIT_HEADERS.iter().any(|name| {
            let value = headers.get(*name).and_then(|value| value.to_str().ok());
            let Some(scheme) = value.and_then(|value| value.split_whitespace().next()) else {
                return false;
            };
            *name != "authorization"
                || !SCHEMES_OF_BROWSERS
                    .iter()
                    .any(|of_browsers| scheme.eq_ignore_ascii_case(of_browsers))
        })
    }

    /// Returns `true` when a request relies on ambient browser session cookies without
    /// explicit API-key / Bearer headers.
    pub fn is_cookie_authenticated_browser_request(headers: &HeaderMap) -> bool {
        Self::has_browser_session_cookie(headers) && !Self::has_explicit_non_cookie_auth(headers)
    }

    /// Whether a browser sent this request for a page of another site. Asked where the browser signs
    /// a request by itself, with its cookies, whoever's page wants it.
    ///
    /// The browser says so in `Sec-Fetch-Site`, which no page can write and no proxy on the way
    /// changes: `same-origin`, or `none` for what its person asked for. It leaves that out on plain
    /// HTTP, and old browsers always do. Then the host in `Origin` has to be one that the request
    /// was sent to: `Host`, or, where a proxy writes a host of its own there (Nginx and Apache do,
    /// unless they are told otherwise), the one that it hands on in `X-Forwarded-Host`, or
    /// `installation_host`, the `HOST` of this installation. No page can have a browser send
    /// `X-Forwarded-Host` along with its cookies.
    ///
    /// A `Host` that is an address or a single word, such as `localhost`, and nothing else to go by,
    /// is a proxy's too, and says nothing of where the browser went. Such a request is let through:
    /// the cookies are `SameSite=Lax`, so browsers send them for a page of another site only when
    /// both names are of one domain, which an address and a single word have no others of.
    pub fn is_sent_for_another_site(
        headers: &HeaderMap,
        uri: &axum::http::Uri,
        installation_host: Option<&str>,
    ) -> bool {
        match joined_header_value(headers, "sec-fetch-site")
            .to_ascii_lowercase()
            .as_str()
        {
            "same-origin" | "none" => return false,
            "" => {}
            _ => return true,
        }

        let origin = joined_header_value(headers, "origin");
        if origin.is_empty() {
            return false;
        }
        let Some(origin) = http_origin_url(&origin) else {
            return true;
        };
        if origin.scheme == "http" && is_forwarded_as_https(headers) {
            return true;
        }

        let host = Self::request_hostname(headers, uri);
        let handed_on = headers
            .get("x-forwarded-host")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .and_then(hostname_in);
        let says_nothing = handed_on.is_none()
            && host
                .as_deref()
                .is_some_and(|host| !host.contains('.') || is_address(host));
        let page = origin.host.to_ascii_lowercase();
        let page = page.strip_suffix('.').unwrap_or(&page);
        let is_ours = [host, handed_on, installation_host.and_then(hostname_in)]
            .iter()
            .flatten()
            .any(|ours| ours == page);

        !is_ours && !says_nothing
    }

    /// Extracts the normalized request hostname from `Host` or the request URI authority.
    pub fn request_hostname(headers: &HeaderMap, uri: &axum::http::Uri) -> Option<String> {
        match headers.get(header::HOST) {
            Some(host) => hostname_in(host.to_str().ok()?),
            None => hostname_in(uri.authority()?.as_str()),
        }
    }

    /// Paths that legitimately receive cross-origin POST callbacks from external identity
    /// providers, third-party webhooks, ingest senders, or public status-page/form visitors
    /// even when the user's browser happens to hold a OneUptime session cookie.
    pub fn is_cross_origin_post_exempt(path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        if is_ingest_request_path(&lower) {
            return true;
        }
        const EXEMPT_PREFIXES: &[&str] = &[
            // Root-mounted SAML ACS/SLO & OIDC IdP callbacks
            "/idp-login",
            "/idp-logout",
            "/global-idp-login",
            "/global-idp-logout",
            "/status-page-idp-login",
            "/dashboard-idp-login",
            "/form-idp-login",
            "/sso/",
            "/global-sso/",
            "/status-page-sso/",
            "/dashboard-sso/",
            "/form-sso/",
            "/oidc-callback",
            "/global-oidc-callback",
            "/status-page-oidc-callback",
            "/dashboard-oidc-callback",
            "/form-oidc-callback",
            // Identity-mounted SAML ACS/SLO & OIDC IdP callbacks (never blanket `/identity/`
            // or `/api/identity/`, which also host authenticated session & MFA endpoints).
            "/identity/idp-login",
            "/identity/idp-logout",
            "/identity/global-idp-login",
            "/identity/global-idp-logout",
            "/identity/status-page-idp-login",
            "/identity/dashboard-idp-login",
            "/identity/form-idp-login",
            "/identity/oidc-callback",
            "/identity/global-oidc-callback",
            "/identity/status-page-oidc-callback",
            "/identity/dashboard-oidc-callback",
            "/identity/form-oidc-callback",
            "/api/identity/idp-login",
            "/api/identity/idp-logout",
            "/api/identity/global-idp-login",
            "/api/identity/global-idp-logout",
            "/api/identity/status-page-idp-login",
            "/api/identity/dashboard-idp-login",
            "/api/identity/form-idp-login",
            "/api/identity/oidc-callback",
            "/api/identity/global-oidc-callback",
            "/api/identity/status-page-oidc-callback",
            "/api/identity/dashboard-oidc-callback",
            "/api/identity/form-oidc-callback",
            // Notification provider webhooks (never `/sms/test`, `/call/test`,
            // `/call-sms-config/delivery-callback-url`, or `/telegram/connect`).
            "/api/notification/twilio",
            "/api/notification/slack",
            "/api/notification/email/events/",
            "/api/notification/sms/status-callback/",
            "/api/notification/sms/aws-status-callback/",
            "/api/notification/sms/telnyx-status-callback/",
            "/api/notification/sms/vonage-status-callback/",
            "/api/notification/sms/plivo-status-callback/",
            "/api/notification/sms/azure-acs-events/",
            "/api/notification/sms/sinch-status-callback/",
            "/api/notification/call/status-callback/",
            "/api/notification/call/amd-callback/",
            "/api/notification/call/telnyx-status-callback/",
            "/api/notification/call/vonage-status-callback/",
            "/api/notification/call/plivo-answer/",
            "/api/notification/call/plivo-status-callback/",
            "/api/notification/call/azure-acs-events/",
            "/api/notification/call/sinch-voice-callback",
            "/api/notification/call/pressed-key/",
            "/api/notification/call/sip-status-callback/",
            "/api/notification/call-and-sms-gateway/status-callback/",
            "/api/notification/incoming-call/",
            "/api/notification/whatsapp/webhook",
            "/api/notification/telegram/webhook",
            "/api/notification/sendgrid",
            "/api/notification/mailgun",
            "/api/notification/postmark",
            "/api/notification/resend",
            "/api/notification/sns",
            "/api/notification/push-relay",
            "/api/microsoft-bot/",
            "/api/github/",
            "/api/code-host/",
            "/api/billing/webhook",
            // Marketplace provider webhooks & signup redirects (never `/api/marketplace/purchase/*`).
            "/api/marketplace/aws/",
            "/api/marketplace/azure/",
            "/api/marketplace/google-cloud/",
            "/api/marketplace/vercel/",
            "/api/huntress/",
            // Workspace incoming webhook callbacks (never `/connect`, `/teams`, `/test`, `/sign-in-link`).
            "/api/matrix/appservice/",
            "/api/mattermost/interactive",
            "/api/mattermost/dialog",
            "/api/video-call-oauth/zoom/events",
            "/workflow/trigger",
            "/workflow/webhook",
            "/workflow/huntress",
            "/runbook/webhook",
            "/status-page-api/",
            "/public-dashboard-api/",
            // The links of a page that OneUptime sent somebody, and the buttons behind them: each
            // carries a key of its own, whoever is signed in where it is opened.
            "/api/user-notification-log-timeline/",
            "/api/custom-notification-channel/page/",
        ];
        if EXEMPT_PREFIXES.iter().any(|prefix| {
            if prefix.ends_with('/') {
                lower.starts_with(prefix)
            } else {
                lower == *prefix
                    || lower
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/'))
            }
        }) {
            return true;
        }
        matches!(
            lower.as_str(),
            "/api/form/custom-domain"
                | "/api/status-page/subscribe"
                | "/api/status-page/unsubscribe"
                | "/api/status-page/update-subscription"
                | "/api/status-page/confirm-subscription"
        ) || lower.starts_with("/api/form/custom-domain/")
            || lower.starts_with("/api/form/private-user/")
            || lower.starts_with("/api/status-page/subscribe/")
            || lower.starts_with("/api/status-page/unsubscribe/")
            || lower.starts_with("/api/status-page/update-subscription/")
            || lower.starts_with("/api/status-page/confirm-subscription/")
    }
}

/// The host in an authority (`host`, `host:port`), in lower case and without a trailing dot.
fn hostname_in(authority: &str) -> Option<String> {
    let authority = authority.trim();
    let is_refused = |c: char| c.is_whitespace() || "@,/?#".contains(c);
    if authority.is_empty() || authority.contains(is_refused) {
        return None;
    }
    let url = Url::parse(&format!("http://{authority}")).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    Some(host.strip_suffix('.').unwrap_or(&host).to_string()).filter(|host| !host.is_empty())
}

/// Whether a host, as [`hostname_in`] gives it, is an IPv4 or IPv6 address.
fn is_address(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<std::net::IpAddr>().is_ok()
}

/// Whether the proxy in front says that the browser came over HTTPS.
fn is_forwarded_as_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
}

pub(super) fn joined_header_value(headers: &HeaderMap, name: &str) -> String {
    let mut joined = String::new();
    for val in headers.get_all(name) {
        if !joined.is_empty() {
            joined.push(',');
        }
        joined.push_str(val.to_str().unwrap_or("<non-utf8>"));
    }
    joined.trim().to_string()
}

/// An `http` or `https` URL's scheme, host and explicit port.
pub(super) struct HttpOriginUrl {
    pub(super) scheme: String,
    pub(super) host: String,
    pub(super) port: Option<u16>,
}

pub(super) fn http_origin_url(raw_url: &str) -> Option<HttpOriginUrl> {
    let parsed = Url::parse(raw_url).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    Some(HttpOriginUrl {
        scheme: scheme.to_string(),
        host: parsed.host_str()?.to_string(),
        port: parsed.port(),
    })
}

pub(super) fn origin_of(raw_url: &str) -> Option<String> {
    let HttpOriginUrl { scheme, host, port } = http_origin_url(raw_url)?;
    match port {
        Some(port) => Some(format!("{scheme}://{host}:{port}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

// ============================================================================
// 4. CorsConfig & CloudEvents OPTIONS Bypass
// ============================================================================

/// Exact `Access-Control-Expose-Headers` list matching `CorsOptions.ts`.
pub const CORS_EXPOSED_HEADERS: &[&str] = &[
    "x-oneuptime-replay-directive",
    "x-oneuptime-replay-config-epoch",
    "x-oneuptime-replay-reason",
    "Retry-After",
    "x-oneuptime-fields-left-out",
    "x-oneuptime-write-warning",
    "x-request-id",
];

/// Exact preflight cache lifetime (`24 hours` = `86400` seconds).
pub const CORS_PREFLIGHT_MAX_AGE_SECONDS: u64 = 86_400;

/// CloudEvents 1.0 abuse-protection request origin header.
pub const CLOUD_EVENTS_REQUEST_ORIGIN_HEADER: &str = "webhook-request-origin";

/// CORS middleware configuration matching `CorsOptions.ts` + `CorsMiddleware.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsConfig {
    /// Comma-joined `Access-Control-Expose-Headers` value.
    pub exposed_headers: String,
    /// `Access-Control-Max-Age` in seconds (default `86400`).
    pub max_age_seconds: u64,
}

impl Default for CorsConfig {
    fn default() -> Self {
        Self {
            exposed_headers: CORS_EXPOSED_HEADERS.join(", "),
            max_age_seconds: CORS_PREFLIGHT_MAX_AGE_SECONDS,
        }
    }
}

impl CorsConfig {
    /// Returns `true` for a CloudEvents `OPTIONS` validation handshake
    /// (`WebHook-Request-Origin` present and `Access-Control-Request-Method` absent).
    ///
    /// Present means sent at all, as `WebhookVerification.isCloudEventsValidation`
    /// reads it: Node's HTTP parser hands it an empty value as `""` and a repeated
    /// one joined into one string, and neither is `null`.
    pub fn is_cloud_events_validation(method: &Method, headers: &HeaderMap) -> bool {
        method == Method::OPTIONS
            && headers.contains_key(CLOUD_EVENTS_REQUEST_ORIGIN_HEADER)
            && !headers.contains_key("access-control-request-method")
    }

    /// Whether an `OPTIONS` request to a path of Splunk's HTTP Event Collector is no browser's
    /// preflight. Docker's logging driver sends one before a container starts, and starts it only
    /// on a `200`, which is what Splunk answers.
    fn asks_for_splunk_collector(req: &Request<Body>) -> bool {
        !req.headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
            && is_splunk_collector_path(&compatible_path(req.uri().path()))
    }

    /// Axum CORS middleware:
    /// - Bypasses CORS for CloudEvents `OPTIONS` validation (letting the route answer with
    ///   `WebHook-Allowed-Origin`).
    /// - Answers browser `OPTIONS` preflights with `204`, reflecting
    ///   `Access-Control-Request-Headers`, `max-age: 86400`, and exact exposed headers.
    /// - Answers a sender that asks with `OPTIONS` whether Splunk's collector is there with `200`
    ///   and the same headers.
    /// - Attaches `Access-Control-Allow-Origin: *` and `Access-Control-Expose-Headers` on
    ///   all non-preflight responses; a route that exposes more headers has set its own list.
    pub async fn handle(self, req: Request<Body>, next: Next) -> Response<Body> {
        if Self::is_cloud_events_validation(req.method(), req.headers()) {
            return next.run(req).await;
        }

        if req.method() == Method::OPTIONS {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = if Self::asks_for_splunk_collector(&req) {
                StatusCode::OK
            } else {
                StatusCode::NO_CONTENT
            };
            let h = resp.headers_mut();
            h.insert(
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET,HEAD,PUT,PATCH,POST,DELETE"),
            );
            if let Some(req_headers) = req.headers().get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
                h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, req_headers.clone());
                h.insert(
                    header::VARY,
                    HeaderValue::from_static("Access-Control-Request-Headers"),
                );
            }
            h.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from(self.max_age_seconds),
            );
            if let Ok(exposed) = HeaderValue::from_str(&self.exposed_headers) {
                h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, exposed);
            }
            return resp;
        }

        let mut resp = next.run(req).await;
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        if let Ok(exposed) = HeaderValue::from_str(&self.exposed_headers) {
            resp.headers_mut()
                .entry(header::ACCESS_CONTROL_EXPOSE_HEADERS)
                .or_insert(exposed);
        }
        resp
    }
}

// ============================================================================
// 5. StatusPageContentSecurityPolicy
// ============================================================================

/// Exact fallback status-page CSP header value (`StatusPageContentSecurityPolicy.ts`).
pub const STATUS_PAGE_FALLBACK_CSP: &str =
    "script-src 'self' 'unsafe-inline' https:; script-src-attr 'none'; object-src 'none'; base-uri 'none'";

/// Fallback status-page Content-Security-Policy guard (applies ONLY to the index
/// document a status page renders at `/status-page`, `/status-page/`, and
/// `/status-page/*`).
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageContentSecurityPolicy;

impl StatusPageContentSecurityPolicy {
    /// Returns `true` iff `path` is `/status-page`, `/status-page/`, or `/status-page/*`.
    pub fn is_fallback_document_path(path: &str) -> bool {
        let normalized = path.split('?').next().unwrap_or("");
        normalized == "/status-page"
            || normalized == "/status-page/"
            || normalized.starts_with("/status-page/")
    }

    /// Sets the fallback policy on the index document rendered for `path`, as
    /// `applyStatusPageContentSecurityPolicy` does: Node calls it only while it
    /// renders a status page's index document, so its feed, `llms.txt`, assets and
    /// API answers never carry the policy.
    pub fn apply(path: &str, headers: &mut HeaderMap) {
        if Self::is_fallback_document_path(path) {
            headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP),
            );
        }
    }
}

#[cfg(test)]
mod round2_csrf_tests {
    use super::*;

    #[test]
    fn recognizes_real_private_user_session_cookie_prefixes() {
        for cookie in [
            "user-token=abc",
            "user-refresh-token=abc",
            "global-sso-token=abc",
            "oneuptime-passkey-login=abc",
            "sso-proj1=abc",
            "user-token-sp1=abc",
            "user-refresh-token-sp1=abc",
            "status-page-master-password-sp1=abc",
            "dashboard-private-user-token-d1=abc",
            "dashboard-private-user-refresh-token-d1=abc",
            "form-private-user-token-f1=abc",
            "form-private-user-refresh-token-f1=abc",
        ] {
            let mut h = HeaderMap::new();
            h.insert(header::COOKIE, HeaderValue::from_static(cookie));
            assert!(
                SameOriginRequest::has_browser_session_cookie(&h),
                "must detect session cookie: {cookie}"
            );
        }
        let mut benign = HeaderMap::new();
        benign.insert(header::COOKIE, HeaderValue::from_static("theme=dark"));
        assert!(!SameOriginRequest::has_browser_session_cookie(&benign));

        // Non-ASCII obs-text byte in a sibling cookie must never hide a session cookie.
        let mut non_ascii = HeaderMap::new();
        if let Ok(raw) = HeaderValue::from_bytes(b"pref=\xc3\xa9; user-token=abc") {
            non_ascii.insert(header::COOKIE, raw);
            assert!(SameOriginRequest::has_browser_session_cookie(&non_ascii));
        }
    }

    #[test]
    fn narrows_csrf_exemptions_away_from_authenticated_management_routes() {
        for must_protect in [
            "/identity/logout",
            "/api/identity/logout",
            "/api/identity/sessions/revoke-others",
            "/api/identity/sessions/123/revoke",
            "/api/identity/refresh-token",
            "/api/identity/verify-totp-auth",
            "/api/matrix/connect",
            "/api/matrix/test",
            "/api/matrix/sign-in-link",
            "/api/mattermost/connect",
            "/api/mattermost/teams",
            "/api/mattermost/channels/test",
            "/api/mattermost/sign-in-link",
            "/api/notification/sms/test",
            "/api/notification/call/test",
            "/api/notification/call-sms-config/delivery-callback-url",
            "/api/notification/telegram/connect",
            "/api/notification/telegram/webhook-info",
            "/api/mattermost/interactive-admin",
            "/api/marketplace/purchase/complete",
            "/api/marketplace/purchase/details",
            "/api/marketplace/purchase/dismiss",
        ] {
            assert!(
                !SameOriginRequest::is_cross_origin_post_exempt(must_protect),
                "authenticated route must NOT be CSRF-exempt: {must_protect}"
            );
        }
        for must_exempt in [
            "/idp-login/proj/prov",
            "/api/identity/idp-login/proj/prov",
            "/identity/global-idp-logout/prov",
            "/api/identity/status-page-idp-login/sp/prov",
            "/api/matrix/appservice/proj/_matrix/app/v1/transactions/1",
            "/api/mattermost/interactive",
            "/api/mattermost/dialog",
            "/api/notification/sms/status-callback/id/tok",
            "/api/notification/call/sinch-voice-callback",
            "/api/notification/call-and-sms-gateway/status-callback/sms/id/tok",
            "/api/notification/incoming-call/voice",
            "/api/notification/telegram/webhook",
            "/api/marketplace/aws/events",
            "/api/marketplace/azure/webhook",
            "/api/marketplace/google-cloud/events",
            "/api/marketplace/vercel/webhook",
            "/api/video-call-oauth/zoom/events",
        ] {
            assert!(
                SameOriginRequest::is_cross_origin_post_exempt(must_exempt),
                "external webhook/IdP route must remain CSRF-exempt: {must_exempt}"
            );
        }
    }
}
