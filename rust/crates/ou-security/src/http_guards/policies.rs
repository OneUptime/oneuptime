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

/// CloudEvents 1.0 abuse-protection response allowed-origin header.
pub const CLOUD_EVENTS_ALLOWED_ORIGIN_HEADER: &str = "webhook-allowed-origin";

/// CloudEvents 1.0 abuse-protection response allowed-rate header.
pub const CLOUD_EVENTS_ALLOWED_RATE_HEADER: &str = "webhook-allowed-rate";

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

    /// Builds the CloudEvents 1.0 `OPTIONS` validation `200 OK` response echoing a
    /// validated DNS hostname in `WebHook-Allowed-Origin`, or `None` if invalid.
    pub fn cloud_events_validation_response(headers: &HeaderMap) -> Option<Response<Body>> {
        let origin = single_header(headers, CLOUD_EVENTS_REQUEST_ORIGIN_HEADER)?;
        if !is_valid_hostname(&origin) {
            return None;
        }
        let origin_val = HeaderValue::from_str(&origin).ok()?;
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::OK;
        resp.headers_mut().insert(
            HeaderName::from_static(CLOUD_EVENTS_ALLOWED_ORIGIN_HEADER),
            origin_val,
        );
        resp.headers_mut().insert(
            HeaderName::from_static(CLOUD_EVENTS_ALLOWED_RATE_HEADER),
            HeaderValue::from_static("*"),
        );
        resp.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static("GET, POST, OPTIONS"),
        );
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        Some(resp)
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

pub(super) fn single_header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&HeaderValue> = headers.get_all(name).iter().collect();
    if values.len() != 1 {
        return None;
    }
    values[0]
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(super) fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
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

/// Marks a response as the index document a status page renders, the one Node
/// renders through `getVariablesToRenderIndexPage`. Only a response carrying it
/// is given the fallback policy by [`StatusPageContentSecurityPolicy::handle`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusPageIndexDocument;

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

    /// Axum middleware giving the fallback policy to the index document a status
    /// page renders (a response marked [`StatusPageIndexDocument`]) at a
    /// `/status-page*` path, and to nothing else.
    pub async fn handle(req: Request<Body>, next: Next) -> Response<Body> {
        let path = req.uri().path().to_string();
        let mut resp = next.run(req).await;
        if resp.extensions().get::<StatusPageIndexDocument>().is_some() {
            Self::apply(&path, resp.headers_mut());
        }
        resp
    }
}

// ============================================================================
// 6. RedirectTarget
// ============================================================================

/// Errors returned when validating an untrusted redirect target.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RedirectTargetError {
    /// Redirect target was empty, external, protocol-relative, contained backslashes,
    /// control characters, or a dangerous scheme.
    #[error("unsafe redirect target: {0}")]
    UnsafeTarget(&'static str),
}

/// Safe same-origin redirect validation and raw query preservation (`RedirectTarget.ts`).
#[derive(Debug, Clone, Copy)]
pub struct RedirectTarget;

impl RedirectTarget {
    /// Validates that `target` is a safe same-origin relative path starting with a single `/`.
    ///
    /// Rejects:
    /// - empty targets
    /// - control characters (`<= 0x1f` or `0x7f`)
    /// - backslashes (`\`)
    /// - scheme-relative URLs (`//evil.com`)
    /// - absolute URLs / dangerous schemes (`https://evil.com`, `javascript:`, `data:`)
    pub fn validate_same_origin(target: &str) -> Result<String, RedirectTargetError> {
        if target.is_empty() {
            return Err(RedirectTargetError::UnsafeTarget("empty redirect target"));
        }
        if target.bytes().any(|b| b <= 0x1f || b == 0x7f) {
            return Err(RedirectTargetError::UnsafeTarget(
                "control characters are not allowed",
            ));
        }
        if target.contains('\\') {
            return Err(RedirectTargetError::UnsafeTarget(
                "backslashes are not allowed",
            ));
        }
        if !target.starts_with('/') {
            return Err(RedirectTargetError::UnsafeTarget(
                "redirect must start with '/'",
            ));
        }
        if target.starts_with("//") {
            return Err(RedirectTargetError::UnsafeTarget(
                "scheme-relative redirects are not allowed",
            ));
        }
        Ok(target.to_string())
    }

    /// Appends the raw query string from `original_url` verbatim to `target`
    /// (`RedirectTarget.withQueryOf` parity).
    pub fn with_query_of(original_url: &str, target: &str) -> String {
        let Some((_, query)) = original_url.split_once('?') else {
            return target.to_string();
        };
        if query.is_empty() {
            return target.to_string();
        }
        let sep = if target.contains('?') { '&' } else { '?' };
        format!("{target}{sep}{query}")
    }
}
