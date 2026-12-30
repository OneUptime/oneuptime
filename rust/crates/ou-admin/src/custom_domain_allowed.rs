//! WHETHER A NAME IS A CUSTOM DOMAIN OF THIS INSTALLATION,
//! `GET /api/status-page/custom-domain-allowed?domain=` (#12177,
//! `App/API/CustomDomainAllowed.ts`).
//!
//! An ingress in front of OneUptime that issues certificates on demand (Caddy's
//! `on_demand_tls ask`) asks here before it orders one: `200` for a status
//! page's, dashboard's or form's domain whose CNAME is verified, `404` for any
//! other name, and never a body. Anyone can ask, so a question is counted
//! against its address first, 300 a minute, and the answer for a name is kept
//! a minute: asking again and again reads the database once a minute.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_security::{
    count_client_request, sanitize_key_segment, seconds_until_window_end, window_index_for,
    ClientCounterSpec, ClientIpResolver, RateLimitStore,
};
use parking_lot::Mutex;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::certificates::CustomDomainKind;
use crate::clock::{Clock, TtlCache};
use crate::text::js_trim;
use crate::AdminState;

/// How long a name's answer is kept.
pub const CUSTOM_DOMAIN_ALLOWED_CACHE_MS: u64 = 60 * 1000;

/// The names whose answers one process keeps at most.
pub const CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES: usize = 10_000;

/// How many questions one address may ask a minute.
pub const CUSTOM_DOMAIN_ALLOWED_LIMIT_PER_MINUTE: u64 = 300;

const RATE_LIMIT_WINDOW_SECONDS: u64 = 60;

/// Keys outlive their window by one, so a request on a boundary never reads
/// a reclaimed key.
const RATE_LIMIT_TTL_MULTIPLIER: u64 = 2;

const RATE_LIMIT_KEY_PREFIX: &str = "cdallowed:rl:";

const RATE_LIMIT_SCOPE: &str = "custom-domain-allowed";

const COUNTER_UNAVAILABLE_LOG_INTERVAL_MS: u64 = 60 * 1000;

/// The longest name DNS has room for.
const MAX_DOMAIN_LENGTH: usize = 253;

/// Whether `label` is one DNS label (`/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/`).
fn is_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    let is_end = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=63).contains(&bytes.len())
        && bytes.first().is_some_and(is_end)
        && bytes.last().is_some_and(is_end)
        && bytes.iter().all(|b| is_end(b) || *b == b'-')
}

/// The name a question asks about, in lower case and without the dot DNS
/// may end it with, or `None` when it names no domain: no string, an IP
/// address, one label, or anything DNS has no room for
/// (`domainAskedAbout`).
pub fn domain_asked_about(value: Option<&str>) -> Option<String> {
    let lowered = js_trim(value?).to_lowercase();
    let name = lowered.strip_suffix('.').unwrap_or(&lowered);
    let labels: Vec<&str> = name.split('.').collect();
    let last = labels.last().copied().unwrap_or_default();
    // An IPv4 address is no domain: its last label is all digits.
    let ip_like = last.bytes().all(|b| b.is_ascii_digit());
    (!name.is_empty()
        && name.encode_utf16().count() <= MAX_DOMAIN_LENGTH
        && labels.len() >= 2
        && labels.iter().all(|label| is_label(label))
        && !ip_like)
        .then(|| name.to_string())
}

/// Reads whether a name is the domain of a status page, dashboard or form
/// whose CNAME is verified.
#[async_trait]
pub trait CustomDomainLookup: Send + Sync + std::fmt::Debug {
    /// Whether `domain` is one, or why it could not be read.
    async fn is_verified_custom_domain(&self, domain: &str) -> Result<bool, String>;
}

/// The custom domains in PostgreSQL, as Node's services read them: a status
/// page's, then a dashboard's, then a form's.
#[derive(Debug, Clone)]
pub struct PgCustomDomainLookup {
    pool: PgPool,
}

/// A custom domain's row, as Node's services find one by its name: the page
/// it opens, whether its CNAME is verified, and whether the project's
/// `Domain` it is under is verified - a deleted `Domain` is not.
///
/// The one read of these rows: what each of Node's questions about a name
/// asks of them (this route's, and the frontend's which page a name opens)
/// is asked of the rows this reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomDomainRow {
    /// The status page, dashboard or form the domain opens.
    pub page_id: Uuid,
    /// `isCnameVerified`.
    pub is_cname_verified: bool,
    /// Whether the `Domain` row it is under is verified (`domain.isVerified`).
    pub is_domain_verified: bool,
}

impl PgCustomDomainLookup {
    /// The domains of the database `pool` connects to.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The rows of `kind` named `domain`, as it is stored, that are not
    /// deleted: those `findOneBy({ fullDomain })` finds its first among.
    pub async fn rows(
        &self,
        kind: CustomDomainKind,
        domain: &str,
    ) -> Result<Vec<CustomDomainRow>, sqlx::Error> {
        let sql = format!(
            "SELECT c.\"{}\" AS \"pageId\", c.\"isCnameVerified\", \
                    COALESCE(d.\"isVerified\", false) AS \"isDomainVerified\" \
             FROM \"{}\" c LEFT JOIN \"Domain\" d \
               ON d.\"_id\" = c.\"domainId\" AND d.\"deletedAt\" IS NULL \
             WHERE c.\"fullDomain\" = $1 AND c.\"deletedAt\" IS NULL",
            kind.page_column(),
            kind.table()
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(domain)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(custom_domain_row).collect()
    }
}

fn custom_domain_row(row: &PgRow) -> Result<CustomDomainRow, sqlx::Error> {
    Ok(CustomDomainRow {
        page_id: row.try_get("pageId")?,
        is_cname_verified: row.try_get("isCnameVerified")?,
        is_domain_verified: row.try_get("isDomainVerified")?,
    })
}

fn describe(err: impl std::fmt::Display) -> String {
    err.to_string()
}

#[async_trait]
impl CustomDomainLookup for PgCustomDomainLookup {
    async fn is_verified_custom_domain(&self, domain: &str) -> Result<bool, String> {
        for kind in CustomDomainKind::ALL {
            let rows = self.rows(kind, domain).await.map_err(describe)?;
            if rows.iter().any(|row| row.is_cname_verified) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The answers for names, kept a minute each, and one read at a time for a
/// name however many ask it at once (`CustomDomainAllowedReader`).
#[derive(Debug)]
pub struct CustomDomainAllowedReader {
    lookup: Arc<dyn CustomDomainLookup>,
    clock: Clock,
    kept: Mutex<TtlCache<bool>>,
    reading: Mutex<HashMap<String, Arc<OnceCell<bool>>>>,
}

impl CustomDomainAllowedReader {
    /// A reader of `lookup` keeping at most `max_entries` answers.
    pub fn new(lookup: Arc<dyn CustomDomainLookup>, clock: Clock, max_entries: usize) -> Self {
        Self {
            lookup,
            clock,
            kept: Mutex::new(TtlCache::new(max_entries)),
            reading: Mutex::new(HashMap::new()),
        }
    }

    /// Whether `domain` is a verified custom domain: the answer kept, else
    /// the one read now. A failed read answers no, and is not kept.
    pub async fn is_allowed(&self, domain: &str) -> bool {
        if let Some(kept) = self.kept.lock().get(domain, self.clock.now_ms()) {
            return kept;
        }
        let pending = Arc::clone(self.reading.lock().entry(domain.to_string()).or_default());
        let allowed = *pending.get_or_init(|| self.read_and_keep(domain)).await;
        let mut reading = self.reading.lock();
        if reading
            .get(domain)
            .is_some_and(|current| Arc::ptr_eq(current, &pending))
        {
            reading.remove(domain);
        }
        allowed
    }

    async fn read_and_keep(&self, domain: &str) -> bool {
        match self.lookup.is_verified_custom_domain(domain).await {
            Ok(allowed) => {
                self.kept.lock().set(
                    domain,
                    allowed,
                    CUSTOM_DOMAIN_ALLOWED_CACHE_MS,
                    self.clock.now_ms(),
                );
                allowed
            }
            Err(err) => {
                tracing::error!(
                    "GET /status-page-api/custom-domain-allowed: whether {domain} is a custom domain could not be read, so it answers no."
                );
                tracing::error!("{err}");
                false
            }
        }
    }
}

/// How the route counts questions: against each address's minute, in the
/// counter OneUptime's other limits keep in Valkey.
#[derive(Debug)]
pub struct CustomDomainAllowedRateLimit {
    store: Option<Arc<dyn RateLimitStore>>,
    clock: Clock,
    unavailable_logged_at: AtomicU64,
}

/// A question counted: whether it is refused, and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateLimitAnswer {
    /// It may be answered.
    Allowed,
    /// Over the limit: refused for the rest of the minute.
    Refused {
        /// Seconds until the minute is over, at least one.
        retry_after_seconds: u64,
        /// Only for the question that first went over the limit in its minute.
        is_first_refusal_in_window: bool,
        /// The IPv6 `/64` whose limit refused it, when that one did.
        ipv6_network_64: Option<String>,
    },
}

impl CustomDomainAllowedRateLimit {
    /// Counting in `store`; with none (no Valkey), nothing is refused.
    pub fn new(store: Option<Arc<dyn RateLimitStore>>, clock: Clock) -> Self {
        Self {
            store,
            clock,
            unavailable_logged_at: AtomicU64::new(0),
        }
    }

    /// The address to count a question against, from the trusted end of
    /// X-Forwarded-For; an address that cannot be told shares one bucket.
    pub fn client_key(client_ip: Option<&str>) -> String {
        client_ip.map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(ip, false),
        )
    }

    /// Counts one question, and decides. Without a counter, nothing is refused.
    pub async fn consume(&self, client_key: &str) -> RateLimitAnswer {
        let Some(store) = self.store.as_deref() else {
            self.log_counter_unavailable(None);
            return RateLimitAnswer::Allowed;
        };
        let now = self.clock.now_ms();
        let counter = ClientCounterSpec {
            scope: RATE_LIMIT_SCOPE,
            limit: CUSTOM_DOMAIN_ALLOWED_LIMIT_PER_MINUTE,
            ipv6_network_limit: None,
            key_prefix: RATE_LIMIT_KEY_PREFIX.to_string(),
            window_index: window_index_for(now, RATE_LIMIT_WINDOW_SECONDS),
        };
        let ttl_seconds = RATE_LIMIT_WINDOW_SECONDS * RATE_LIMIT_TTL_MULTIPLIER;
        match count_client_request(store, client_key, ttl_seconds, &[], &[counter]).await {
            Ok(None) => RateLimitAnswer::Allowed,
            Ok(Some(refusal)) => RateLimitAnswer::Refused {
                retry_after_seconds: seconds_until_window_end(
                    self.clock.now_ms(),
                    RATE_LIMIT_WINDOW_SECONDS,
                ),
                is_first_refusal_in_window: refusal.is_first_refusal_in_window,
                ipv6_network_64: refusal.ipv6_network_64,
            },
            Err(err) => {
                self.log_counter_unavailable(Some(&err.to_string()));
                RateLimitAnswer::Allowed
            }
        }
    }

    fn log_counter_unavailable(&self, err: Option<&str>) {
        let now = self.clock.now_ms();
        let last = self.unavailable_logged_at.load(Ordering::Relaxed);
        if now.saturating_sub(last) < COUNTER_UNAVAILABLE_LOG_INTERVAL_MS {
            return;
        }
        self.unavailable_logged_at.store(now, Ordering::Relaxed);
        tracing::warn!(
            "GET /status-page-api/custom-domain-allowed: the rate limit counter is unavailable, so questions are answered without a limit."
        );
        if let Some(err) = err {
            tracing::warn!("{err}");
        }
    }
}

/// What the route reads: the names' answers, the questions' counter, and
/// the addresses they come from.
#[derive(Debug, Clone)]
pub struct CustomDomainAllowedState {
    /// The answers for names.
    pub reader: Arc<CustomDomainAllowedReader>,
    /// The questions' counter.
    pub rate_limit: Arc<CustomDomainAllowedRateLimit>,
    /// The addresses questions come from.
    pub client_ip: ClientIpResolver,
}

/// What the route answers: a status, and never a body.
fn answer(status: StatusCode, retry_after_seconds: Option<u64>) -> Response {
    let mut response = status.into_response();
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex"),
    );
    if let Some(seconds) = retry_after_seconds {
        headers.insert(axum::http::header::RETRY_AFTER, HeaderValue::from(seconds));
    }
    response
}

/// `req.query.domain`, as Express's query parser leaves it: the one value of
/// `domain`, or `None` for none or for a list of them.
pub fn query_domain(query: Option<&str>) -> Option<String> {
    let mut values = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter(|(name, _)| name == "domain")
        .map(|(_, value)| value.into_owned());
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

/// `GET /api/status-page/custom-domain-allowed`.
pub(crate) async fn handle(State(state): State<AdminState>, request: Request) -> Response {
    let state = &state.custom_domain_allowed;
    let peer_ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let client_ip = state.client_ip.resolve(request.headers(), peer_ip);
    let client_key = CustomDomainAllowedRateLimit::client_key(client_ip.as_deref());

    if let RateLimitAnswer::Refused {
        retry_after_seconds,
        is_first_refusal_in_window,
        ipv6_network_64,
    } = state.rate_limit.consume(&client_key).await
    {
        // The question that crossed the limit only: which address.
        if is_first_refusal_in_window {
            let limit = ipv6_network_64.map_or_else(
                || format!("{RATE_LIMIT_SCOPE} limit"),
                |network| format!("{RATE_LIMIT_SCOPE} limit of {network}"),
            );
            tracing::warn!(
                "GET /status-page-api/custom-domain-allowed: refused questions from {client_key} ({limit})."
            );
        }
        return answer(StatusCode::TOO_MANY_REQUESTS, Some(retry_after_seconds));
    }

    let Some(domain) = domain_asked_about(query_domain(request.uri().query()).as_deref()) else {
        return answer(StatusCode::NOT_FOUND, None);
    };
    if state.reader.is_allowed(&domain).await {
        answer(StatusCode::OK, None)
    } else {
        answer(StatusCode::NOT_FOUND, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_about_domains_alone() {
        let asked = |value: &str| domain_asked_about(Some(value));
        assert_eq!(
            asked(" Status.Acme.COM. ").as_deref(),
            Some("status.acme.com")
        );
        assert_eq!(asked("a-1.b2.example").as_deref(), Some("a-1.b2.example"));
        for refused in [
            "",
            " ",
            ".",
            "localhost",
            "10.0.0.1",
            "acme.123",
            "-acme.com",
            "acme-.com",
            "ac_me.com",
            "acme..com",
            "acme.com..",
            "exämple.com",
            "[::1]",
        ] {
            assert_eq!(asked(refused), None, "{refused}");
        }
        let long_label = "a".repeat(64);
        assert_eq!(asked(&format!("{long_label}.com")), None);
        let longest = format!("{}.com", vec!["a".repeat(63); 4].join("."));
        assert!(longest.len() > MAX_DOMAIN_LENGTH);
        assert_eq!(asked(&longest), None);
        assert_eq!(domain_asked_about(None), None);
    }

    #[test]
    fn reads_the_one_domain_of_the_query() {
        assert_eq!(query_domain(Some("domain=a.com")).as_deref(), Some("a.com"));
        assert_eq!(
            query_domain(Some("x=1&domain=A%2Ecom+")).as_deref(),
            Some("A.com ")
        );
        assert_eq!(query_domain(Some("domain=a.com&domain=b.com")), None);
        assert_eq!(query_domain(Some("domain[]=a.com")), None);
        assert_eq!(query_domain(Some("domain")).as_deref(), Some(""));
        assert_eq!(query_domain(None), None);
    }

    #[test]
    fn counts_each_address_under_a_key_of_its_own() {
        assert_eq!(CustomDomainAllowedRateLimit::client_key(None), "unknown");
        assert_eq!(
            CustomDomainAllowedRateLimit::client_key(Some("203.0.113.9")),
            "203.0.113.9"
        );
        assert_eq!(
            CustomDomainAllowedRateLimit::client_key(Some("a b/c")),
            "a_b_c"
        );
    }
}
