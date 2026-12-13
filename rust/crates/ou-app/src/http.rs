//! What Node's `StartServer` puts in front of every route, outermost first:
//! the request id (`RequestId`), CORS (`CorsMiddleware`), the headers every
//! answer carries (`setDefaultHeaders`: `X-Content-Type-Options`, and HSTS
//! on an HTTPS installation's own address), `no-store` by default under
//! `/api` (`NoStoreByDefault`), and the request body limit; and behind every
//! route, the answer to a request none of them takes (`addDefaultRoutes`).

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{
    CACHE_CONTROL, EXPIRES, PRAGMA, RETRY_AFTER, STRICT_TRANSPORT_SECURITY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_config::{AppConfig, EnvSource};
use ou_frontend_host::ingress::{resolve_request_id, HEADER_X_REQUEST_ID};
use ou_security::http_guards::{CorsConfig, RequestBodyLimit};
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Value};

/// What `/api` answers carry when their route says nothing of caching
/// (Node's `NO_STORE_BY_DEFAULT_HEADERS`).
pub const NO_STORE_BY_DEFAULT_HEADERS: [(&str, &str); 3] = [
    ("cache-control", "no-store, no-cache, must-revalidate"),
    ("pragma", "no-cache"),
    ("expires", "0"),
];

/// How long a browser keeps to HTTPS when `HSTS_MAX_AGE_SECONDS` says
/// nothing usable: a year.
pub const DEFAULT_HSTS_MAX_AGE_SECONDS: u64 = 365 * 24 * 60 * 60;

/// The middleware's settings, read once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSettings {
    /// The largest request body a route reads (`REQUEST_BODY_MAX_BYTES`).
    pub body_limit: usize,
    /// The installation's own host name, when it is served over HTTPS and
    /// is a name a browser may be pinned to; and the `max-age` it is pinned for.
    pub hsts: Option<(String, u64)>,
}

impl HttpSettings {
    /// The settings `config` and `env` give.
    pub fn new(config: &AppConfig, env: &EnvSource) -> Self {
        let hsts = (config.http_protocol == "https")
            .then(|| hostname_of(&config.host))
            .flatten()
            .filter(|host| !is_never_pinned(host))
            .map(|host| (host, hsts_max_age(env.get("HSTS_MAX_AGE_SECONDS"))));
        Self {
            body_limit: RequestBodyLimit::ordinary_from_env(env).bytes,
            hsts,
        }
    }
}

/// `HSTS_MAX_AGE_SECONDS` as Node reads it: digits, or a year.
pub fn hsts_max_age(raw: Option<&str>) -> u64 {
    let trimmed = raw.unwrap_or_default().trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return DEFAULT_HSTS_MAX_AGE_SECONDS;
    }
    trimmed.parse().unwrap_or(DEFAULT_HSTS_MAX_AGE_SECONDS)
}

/// The host name in an authority (`host[:port]`), lowercased and without a
/// trailing dot, as Node's `RequestTransport.hostnameOf` reads it.
pub fn hostname_of(authority: &str) -> Option<String> {
    let value = authority.trim();
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | ',' | '\\'))
    {
        return None;
    }
    let host = if let Some(rest) = value.strip_prefix('[') {
        let end = rest.find(']')?;
        format!("[{}]", &rest[..end])
    } else {
        value.split(':').next().unwrap_or_default().to_string()
    };
    let host = host.to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host).to_string();
    (!host.is_empty()).then_some(host)
}

/// A host a browser is never pinned to HTTPS for: `localhost`, and addresses.
pub fn is_never_pinned(hostname: &str) -> bool {
    if hostname == "localhost" || hostname.ends_with(".localhost") {
        return true;
    }
    let address = hostname
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(hostname);
    address.parse::<std::net::IpAddr>().is_ok()
}

/// `router` behind Node's middleware.
pub fn wrap(router: Router, settings: &HttpSettings) -> Router {
    router
        .layer(middleware::from_fn(no_store_by_default))
        .layer(middleware::from_fn_with_state(
            Arc::new(settings.clone()),
            default_headers,
        ))
        .layer(middleware::from_fn(cors))
        .layer(middleware::from_fn(request_id))
        .layer(DefaultBodyLimit::max(settings.body_limit))
}

/// Keeps a well-formed `X-Request-Id`, or makes one, and answers with it.
async fn request_id(mut request: Request, next: Next) -> Response {
    let id = resolve_request_id(
        request
            .headers()
            .get(&HEADER_X_REQUEST_ID)
            .and_then(|value| value.to_str().ok()),
    );
    let value = HeaderValue::from_str(&id).unwrap_or(HeaderValue::from_static("unknown"));
    request
        .headers_mut()
        .insert(HEADER_X_REQUEST_ID.clone(), value.clone());
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(HEADER_X_REQUEST_ID.clone(), value);
    response
}

async fn cors(request: Request, next: Next) -> Response {
    CorsConfig::default().handle(request, next).await
}

/// `X-Content-Type-Options: nosniff` on every answer, and HSTS on an HTTPS
/// installation's own address.
async fn default_headers(
    State(settings): State<Arc<HttpSettings>>,
    request: Request,
    next: Next,
) -> Response {
    let pinned = settings.hsts.as_ref().and_then(|(host, max_age)| {
        let requested = request
            .headers()
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok())
            .and_then(hostname_of);
        (requested.as_deref() == Some(host.as_str())).then(|| format!("max-age={max_age}"))
    });
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Some(value) = pinned.and_then(|value| HeaderValue::from_str(&value).ok()) {
        headers.insert(STRICT_TRANSPORT_SECURITY, value);
    }
    response
}

/// Whether `path` is under Node's `app.use("/api", ...)`.
pub fn is_api_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/api" || lower.starts_with("/api/")
}

/// Under `/api`, an answer that says nothing of caching is not kept.
async fn no_store_by_default(request: Request, next: Next) -> Response {
    let is_api = is_api_path(request.uri().path());
    let mut response = next.run(request).await;
    if is_api && !response.headers().contains_key(CACHE_CONTROL) {
        let headers = response.headers_mut();
        for (name, value) in [
            (CACHE_CONTROL, NO_STORE_BY_DEFAULT_HEADERS[0].1),
            (PRAGMA, NO_STORE_BY_DEFAULT_HEADERS[1].1),
            (EXPIRES, NO_STORE_BY_DEFAULT_HEADERS[2].1),
        ] {
            if !headers.contains_key(&name) {
                headers.insert(name, HeaderValue::from_static(value));
            }
        }
    }
    response
}

/// Node's answer to a request no route takes (`addDefaultRoutes`): for
/// `GET`, `HEAD`, `POST`, `PUT` and `DELETE`, 404 and
/// `{"message": "Page not found - <url>"}`; for any other method, Express's
/// own 404.
pub fn not_found(method: &Method, uri: &axum::http::Uri) -> Response {
    if ![
        Method::GET,
        Method::HEAD,
        Method::POST,
        Method::PUT,
        Method::DELETE,
    ]
    .contains(method)
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let error = build_error_response(
        ExceptionCode::NotFoundException,
        &format!("Page not found - {uri}"),
        ErrorField::Message,
        None,
        None,
        None,
    );
    (
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::NOT_FOUND),
        Json(Value::Object(error.body)),
    )
        .into_response()
}

/// What a route answers before the boot has mounted it: 503, to be asked
/// again, as the boot gate in front of it answers meanwhile.
pub fn not_ready() -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "message": "The app is starting. Please try again in a few seconds." })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("5"));
    response
}
