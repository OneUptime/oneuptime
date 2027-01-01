//! The identity routes' attempt limits, kept as Node's `IdentityRateLimit`
//! middleware keeps them: the first thing a credential route does is count
//! the attempt against its bucket, per account from the client and per
//! client, so a flood is refused before it costs a lookup or a password
//! check. An attempt over either limit is refused (`429`, with
//! `Retry-After`), and every attempt is refused while the count cannot be
//! kept (`503`): the count is all that bounds the guesses.

use crate::router::posted_fields;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ou_config::EnvSource;
use ou_security::{
    build_rate_limit_response, ClientIp, ClientIpResolver, IdentityRateLimit,
    IdentityRateLimitBucket, IdentityRateLimitConfig, IdentityRateLimitScope,
    InMemoryRateLimitStore, RateLimitDecision,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a bucket's lost count is logged (Node's
/// `COUNTER_UNAVAILABLE_LOG_INTERVAL_MS`): while it lasts every attempt is
/// refused, and a line a minute says so without burying everything else.
const UNAVAILABLE_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// What the identity routes' attempts are counted by, and how a request's
/// client is told apart (`TRUSTED_PROXY_HOPS`).
#[derive(Debug)]
pub struct AttemptLimits {
    counts: Arc<IdentityRateLimit>,
    client_ip: ClientIpResolver,
    unavailable_logged_at: Mutex<HashMap<IdentityRateLimitBucket, Instant>>,
}

impl Default for AttemptLimits {
    /// Node's limits (`IDENTITY_*_RATE_LIMIT_*`) and client
    /// (`TRUSTED_PROXY_HOPS`), read from the environment, counted in this
    /// process. Node counts in Valkey, so every server shares one count: a
    /// deployment of more than one gives [`AttemptLimits::new`] a shared
    /// store (`ou_security::CacheRateLimitStore`).
    fn default() -> Self {
        let env = EnvSource::new();
        Self::new(
            Arc::new(IdentityRateLimit::new(
                Arc::new(InMemoryRateLimitStore::new()),
                IdentityRateLimitConfig::from_env(&env),
            )),
            ClientIpResolver::from_env(&env),
        )
    }
}

impl AttemptLimits {
    /// Attempts counted by `counts`, each billed to the client `client_ip`
    /// tells.
    pub fn new(counts: Arc<IdentityRateLimit>, client_ip: ClientIpResolver) -> Self {
        Self {
            counts,
            client_ip,
            unavailable_logged_at: Mutex::new(HashMap::new()),
        }
    }

    /// Number of trusted reverse proxies configured (`TRUSTED_PROXY_HOPS`).
    pub fn trusted_proxy_hops(&self) -> usize {
        self.client_ip.trusted_proxy_hops
    }

    /// Resolves the trusted client IP from headers and optional peer address.
    pub fn resolve_client_ip(
        &self,
        headers: &HeaderMap,
        peer: Option<std::net::IpAddr>,
    ) -> Option<String> {
        self.client_ip.resolve(headers, peer)
    }

    /// The answer to an attempt at `bucket` for `account` from `client` that
    /// is refused, or `None` for one that may go on.
    pub(crate) async fn refusal(
        &self,
        bucket: IdentityRateLimitBucket,
        account: &str,
        client: &str,
    ) -> Option<Response> {
        let (rate_limited, unavailable) = bucket.refusal_messages();
        match self.counts.consume(bucket, account, client).await {
            RateLimitDecision::Allowed => None,
            RateLimitDecision::RateLimited {
                scope,
                retry_after_seconds,
                ipv6_network_64,
                is_first_rejection_in_window,
            } => {
                // Once a window: the caller keeps knocking, and a line an
                // attempt would bury the rest of the log.
                if is_first_rejection_in_window {
                    let limit = describe_limit(scope, ipv6_network_64.as_deref());
                    let name = bucket.as_str();
                    tracing::warn!("IdentityRateLimit: rejected {name} attempt for {account} from {client} ({limit})");
                }
                // The same answer whichever count refused it, and whether
                // or not the account exists.
                Some(build_rate_limit_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    rate_limited,
                    Some(retry_after_seconds),
                ))
            }
            RateLimitDecision::CounterUnavailable => {
                if self.is_unavailable_unlogged(bucket) {
                    let name = bucket.as_str();
                    tracing::error!("IdentityRateLimit: rate limit counter unavailable, refusing {name} attempts");
                }
                Some(build_rate_limit_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    unavailable,
                    None,
                ))
            }
        }
    }

    /// Whether `bucket`'s lost count has gone unlogged for a minute; if so,
    /// it counts as logged from now.
    fn is_unavailable_unlogged(&self, bucket: IdentityRateLimitBucket) -> bool {
        let now = Instant::now();
        let mut logged_at = self.unavailable_logged_at.lock();
        let is_recent = logged_at
            .get(&bucket)
            .is_some_and(|at| now.duration_since(*at) < UNAVAILABLE_LOG_INTERVAL);
        if !is_recent {
            logged_at.insert(bucket, now);
        }
        !is_recent
    }
}

/// The middleware that counts a route's attempts against `bucket` before
/// the route reads anything (Node's `IdentityRateLimit.getMiddleware`).
///
/// The account is read from the body as Express's parsers leave it on
/// `req.body`. A body Express refuses before any route sees it is not
/// counted, and is handed on to be refused as the route refuses it: one
/// larger than the route takes, or JSON its strict parser does not read.
pub(crate) async fn count_attempt(
    State((limits, bucket)): State<(Arc<AttemptLimits>, IdentityRateLimitBucket)>,
    request: Request,
    next: Next,
) -> Response {
    let client = ClientIp(limits.client_ip.resolve_from_request(&request));
    let (parts, body) = request.into_parts();
    let body = match Bytes::from_request(Request::from_parts(parts.clone(), body), &()).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Some(fields) = attempt_fields(&parts.headers, &body) {
        let account = IdentityRateLimit::resolve_account_key(&fields);
        let refusal = limits
            .refusal(bucket, &account, client.as_rate_limit_key())
            .await;
        if let Some(refusal) = refusal {
            return refusal;
        }
    }
    next.run(Request::from_parts(parts, Body::from(body))).await
}

/// The fields an attempt names its account in, as Express's parsers leave
/// them on `req.body` (`posted_fields`; nothing for an empty body), or
/// `None` for a body Express's JSON parser refuses: one that does not parse,
/// or (its strict mode) whose top level is no object or array.
fn attempt_fields(headers: &HeaderMap, body: &[u8]) -> Option<Value> {
    if body.is_empty() {
        return Some(Value::Null);
    }
    posted_fields(headers, body)
        .ok()
        .filter(|fields| fields.is_object() || fields.is_array())
}

/// Which count refused an attempt, in Node's words (`describeLimit`).
fn describe_limit(scope: IdentityRateLimitScope, network: Option<&str>) -> String {
    let scope = match scope {
        IdentityRateLimitScope::Account => "account",
        IdentityRateLimitScope::Ip => "ip",
    };
    match network {
        Some(network) => format!("{scope} limit of {network}"),
        None => format!("{scope} limit"),
    }
}
