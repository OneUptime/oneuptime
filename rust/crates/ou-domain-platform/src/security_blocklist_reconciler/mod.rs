//! Full Security Blocklist reconciler across all 8 destination kinds (`#10338`, `#14476`,
//! `#14511`):
//!
//! - Cloudflare (IP Lists + Custom Rules + IP Access Rules + ASN + teardown settle)
//! - AWS WAF (shared IP sets + Web ACL rules)
//! - Azure WAF (Application Gateway & Front Door WAF policies)
//! - Google Cloud Armor (Rules & Enterprise Address Groups)
//! - Firewall Blocklist Feeds (pull-based confirmation via `servedValues` / `servedConfirmedAt`)
//! - Microsoft Defender for Endpoint (indicators + `BlockAndRemediate` + `moveEnds`)
//! - CrowdStrike Falcon (custom file IOCs + `moveEnds`)
//! - CrowdSec Local API (bans, captchas, ASNs, allowlist checks, rolling 7d renewal via `moveEnds`)
//!
//! Also provides `queue_due_projects` (`SecurityBlocklist:ReconcileSecurityBlocklist`), queueing
//! one deduplicated `SecurityBlocklist:ReconcileProject` job per due project across the 10-minute
//! UUID sweep, due enforcement rows (respecting `retryAt`, 5-minute read-back interval, pending
//! watch, and feed lag), and Cloudflare connections with pending setup/check/removal work.

pub mod cloud_wafs;
pub mod cloudflare;
pub mod crowdsec;
pub mod crowdstrike;
pub mod defender;
pub mod feed;
pub mod types;

mod reconcile;
mod storage;
mod unusable;

pub use reconcile::reconcile_project;
pub use storage::{find_project_ids_due, find_project_ids_with_work, queue_due_projects};

use crate::live_data_source::resolve_and_validate_url;
use crate::security_protected_addresses::ProtectedAddresses;
use async_trait::async_trait;
use http::{HeaderMap, HeaderName, HeaderValue};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::{CertificateCheck, PinnedRequest, RetryConfig, SsrfPolicy};
use ou_security_connectors::transport::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError, MAX_RESPONSE_BYTES,
};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;

// ============================================================================
// SSRF-Policy-backed ConnectorTransport
// ============================================================================

/// [`ConnectorTransport`] backed by `ou_http_kit::PinnedRequest` and an [`SsrfPolicy`],
/// supporting custom CA and mTLS client certificates (`HttpRequest.tls`).
#[derive(Debug, Clone)]
pub struct PolicyTransport {
    policy: SsrfPolicy,
    user_agent: String,
}

impl PolicyTransport {
    /// Creates a new transport enforcing `policy`.
    pub fn new(policy: SsrfPolicy) -> Self {
        Self {
            policy,
            user_agent: format!("OneUptime/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

#[async_trait]
impl ConnectorTransport for PolicyTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let (parsed, ips) = resolve_and_validate_url(&request.url, &self.policy)
            .await
            .map_err(TransportError::new)?;

        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let (Ok(header), Ok(mut hv)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) else {
                return Err(TransportError::new(format!(
                    "Could not reach data source: the {name} header holds characters a header cannot."
                )));
            };
            hv.set_sensitive(true);
            headers.insert(header, hv);
        }
        if let Ok(ua) = HeaderValue::from_str(&self.user_agent) {
            headers.entry(http::header::USER_AGENT).or_insert(ua);
        }
        let body = match request.body {
            Some(HttpBody::Form(fields)) => {
                headers.insert(
                    http::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                );
                Some(
                    url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(fields)
                        .finish(),
                )
            }
            Some(HttpBody::Text(text)) => {
                headers
                    .entry(http::header::CONTENT_TYPE)
                    .or_insert(HeaderValue::from_static("application/json"));
                Some(text)
            }
            None => None,
        };

        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: request.timeout,
            max_response_bytes: request.max_response_bytes.unwrap_or(MAX_RESPONSE_BYTES),
            ..RetryConfig::default()
        };
        let pinned = PinnedRequest {
            method: request.method,
            url: parsed.as_str(),
            resolved_ips: ips,
            headers,
            body: body.map(Into::into),
            certificate_check: CertificateCheck::of_process(),
            tls_options: request.tls,
        };
        let answer = tokio::time::timeout(request.timeout, pinned.send(&self.policy, &retry))
            .await
            .map_err(|_| TransportError::new("Could not reach data source: Timeout Error."))?
            .map_err(|err| TransportError::new(format!("Could not reach data source: {err}")))?;

        let mut resp_headers = BTreeMap::new();
        for name in answer.headers.keys() {
            let joined = answer
                .headers
                .get_all(name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect::<Vec<_>>()
                .join(", ");
            resp_headers.insert(name.as_str().to_lowercase(), joined);
        }
        Ok(HttpResponse::new(
            answer.status.as_u16(),
            String::from_utf8_lossy(&answer.body),
            resp_headers,
        ))
    }
}

// ============================================================================
// Reconciler Dependencies
// ============================================================================

/// Dependencies for running blocklist reconciliation and due-project queueing.
#[derive(Clone)]
pub struct ReconcileDeps {
    /// PostgreSQL pool.
    pub pool: PgPool,
    /// `PgService` (used for case timeline writes).
    pub service: Arc<PgService>,
    /// Environment source.
    pub env: Arc<EnvSource>,
    /// Primary `ENCRYPTION_SECRET`.
    pub encryption_secret: String,
    /// Optional rotated `ENCRYPTION_SECRET_PREVIOUS`.
    pub previous_encryption_secret: Option<String>,
    /// Cache backend (for queueing whole-pass flags).
    pub cache: Arc<dyn CacheBackend>,
    /// Atomic lock backend (for per-destination mutexes and `take_whole_pass_request`).
    pub lock_cache: Option<Arc<dyn AtomicCacheBackend>>,
    /// Cloud API client (`AWS`, `Azure`, `GCP`) for Cloud WAF destinations.
    pub clouds: Option<Arc<Clouds>>,
    /// HTTP transport for Cloudflare, Defender, CrowdStrike, and CrowdSec.
    pub transport: Arc<dyn ConnectorTransport>,
    /// Protected addresses checker for held-back protection (`#10640`).
    pub protected_addresses: Arc<ProtectedAddresses>,
    /// Shortens bulk-operation polling waits in local tests.
    pub fast_polling: bool,
    /// How many rows one statement of a pass reads.
    pub rows_per_page: usize,
}

impl std::fmt::Debug for ReconcileDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReconcileDeps")
            .field("has_lock_cache", &self.lock_cache.is_some())
            .field("fast_polling", &self.fast_polling)
            .finish_non_exhaustive()
    }
}

impl ReconcileDeps {
    /// Builds [`ReconcileDeps`] from [`ExecutorDeps`] and an [`SsrfPolicy`].
    pub fn from_executor_deps(deps: &ExecutorDeps, ssrf_policy: SsrfPolicy) -> Self {
        let ip_whitelist = deps.env.get_non_empty("IP_WHITELIST").unwrap_or_default();
        let protected = Arc::new(
            ProtectedAddresses::new(deps.pool.clone(), ip_whitelist, ssrf_policy.clone())
                .with_oneuptime_hosts(
                    deps.env.get_non_empty("HOST").unwrap_or_default(),
                    deps.env
                        .get_non_empty("STATUS_PAGE_CNAME_RECORD")
                        .unwrap_or_default(),
                ),
        );
        let clouds = Clouds::new(Arc::clone(&deps.env), Some(Arc::clone(&deps.cache)))
            .ok()
            .map(Arc::new);
        let transport: Arc<dyn ConnectorTransport> = Arc::new(PolicyTransport::new(ssrf_policy));
        Self {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            env: Arc::clone(&deps.env),
            encryption_secret: deps.service.encryption_secret().to_string(),
            previous_encryption_secret: deps.env.previous_encryption_secret(),
            cache: Arc::clone(&deps.cache),
            lock_cache: Some(deps.effective_claims()),
            clouds,
            transport,
            protected_addresses: protected,
            fast_polling: false,
            rows_per_page: types::SECURITY_BLOCKLIST_ROWS_PER_PAGE,
        }
    }

    /// Overrides the `Clouds` instance (e.g., `Clouds::local(...)` in tests).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Overrides the HTTP transport (e.g., mock server transport in tests).
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// Overrides the atomic lock cache backend (e.g., `LocalCacheBackend` in tests).
    #[must_use]
    pub fn with_lock_cache(mut self, lock_cache: Option<Arc<dyn AtomicCacheBackend>>) -> Self {
        self.lock_cache = lock_cache;
        self
    }

    /// Enables fast bulk-operation polling for tests.
    #[must_use]
    pub fn with_fast_polling(mut self, fast: bool) -> Self {
        self.fast_polling = fast;
        self
    }

    /// Reads fewer rows with one statement, for tests.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_rows_per_page(mut self, rows: usize) -> Self {
        self.rows_per_page = rows.max(1);
        self
    }
}

/// Test-only [`ConnectorTransport`] wrapper that rewrites official provider URL prefixes
/// (e.g. `https://api.cloudflare.com/client/v4`, `https://login.microsoftonline.com`) to local
/// mock HTTP servers without ever accepting host overrides from database configuration.
#[cfg(any(test, feature = "testkit"))]
#[derive(Clone)]
pub struct RewriteHostTransport {
    inner: Arc<dyn ConnectorTransport>,
    rewrites: Vec<(String, String)>,
}

#[cfg(any(test, feature = "testkit"))]
impl std::fmt::Debug for RewriteHostTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RewriteHostTransport")
            .field("rewrites", &self.rewrites)
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl RewriteHostTransport {
    /// Creates a transport that replaces the first matching `(from_prefix, to_prefix)` pair on
    /// outgoing request URLs before delegating to `inner`.
    pub fn new(
        inner: Arc<dyn ConnectorTransport>,
        rewrites: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        Self {
            inner,
            rewrites: rewrites
                .into_iter()
                .map(|(from, to)| {
                    (
                        from.into().trim_end_matches('/').to_string(),
                        to.into().trim_end_matches('/').to_string(),
                    )
                })
                .collect(),
        }
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ConnectorTransport for RewriteHostTransport {
    async fn send(&self, mut request: HttpRequest) -> Result<HttpResponse, TransportError> {
        for (from, to) in &self.rewrites {
            if let Some(rest) = request.url.strip_prefix(from.as_str()) {
                if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') {
                    request.url = format!("{to}{rest}");
                    break;
                }
            }
        }
        self.inner.send(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_cloud_waf::service::{
        blocklist_mutex_key, SECURITY_BLOCKLIST_LOCK_TIMEOUT,
    };
    use crate::security_data_hooks::security_blocklist_jobs::{
        queue_reconciles, take_whole_pass_request, ReconcileOptions,
    };
    use chrono::Utc;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use ou_runtime::job_failures::heard;

    #[tokio::test]
    async fn from_executor_deps_wires_oneuptime_hosts_into_protected_addresses(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let env = Arc::new(EnvSource::from_pairs([
            ("HOST", "status.acme.example"),
            ("STATUS_PAGE_CNAME_RECORD", "pages.acme.example"),
        ]));
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(16)))
            .with_env(Arc::clone(&env));

        let reconcile_deps = ReconcileDeps::from_executor_deps(&deps, SsrfPolicy::default());
        assert_eq!(
            reconcile_deps.protected_addresses.oneuptime_hosts(),
            ("status.acme.example", "pages.acme.example")
        );
        Ok(())
    }

    /// On a server without Valkey a whole pass that was asked for is run once, and not each
    /// minute, and one pass at a time writes to a destination (#17585).
    #[tokio::test]
    async fn without_valkey_a_pass_reads_the_servers_own_cache(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(16));
        let deps = ExecutorDeps::new(pool, service, cache.clone()).with_claims(cache);
        let pass = || ReconcileDeps::from_executor_deps(&deps, SsrfPolicy::default());
        let passes = [pass(), pass()];
        let project = "11111111-1111-4111-8111-111111111111";
        let claims = passes[0].lock_cache.as_deref();
        assert!(!take_whole_pass_request(claims, project).await);

        let asked = ReconcileOptions::default();
        queue_reconciles(None, Some(passes[1].cache.as_ref()), &[project], asked).await;
        assert!(take_whole_pass_request(claims, project).await);
        assert!(!take_whole_pass_request(claims, project).await);

        let key = blocklist_mutex_key("crowdsec:edge");
        let mut held = Vec::new();
        for pass in &passes {
            let locks = pass.lock_cache.as_ref().ok_or("nothing to lock with")?;
            let token = "a pass".to_string();
            held.push(
                locks
                    .set_if_absent(&key, token, SECURITY_BLOCKLIST_LOCK_TIMEOUT)
                    .await?,
            );
        }
        assert_eq!(held, [true, false]);
        Ok(())
    }

    #[tokio::test]
    async fn queue_due_projects_reports_failure_when_database_is_closed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        pool.close().await;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(16));
        let deps = ExecutorDeps::new(pool, service, cache.clone()).with_claims(cache);
        let reconcile_deps = ReconcileDeps::from_executor_deps(&deps, SsrfPolicy::default());
        let (queued, failures) = heard(queue_due_projects(&reconcile_deps, Utc::now())).await;
        assert_eq!(queued?, 0);
        assert!(
            failures
                .iter()
                .any(|failure| failure.what == "blocklist sources"),
            "{failures:?}"
        );
        Ok(())
    }
}
