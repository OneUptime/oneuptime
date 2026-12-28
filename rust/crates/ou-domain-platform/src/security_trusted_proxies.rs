//! The proxies a project trusts to say where a request came from (`SecurityTrustedProxies.ts`,
//! `TrustedProxySources.ts`, `SecurityEdgeRanges.ts`, `SecurityTrustedProxiesAPI.ts`):
//! - the addresses its Trusted Proxies list;
//! - the published ranges of the edge it connected (Cloudflare);
//! - the project's own application load balancers, dedicated proxy-only/gateway subnets, and
//!   Google's front ends when brought by a GCP ALB and not withheld (`security_own_load_balancers`);
//! - private addresses unless the project turned that off (`securityTrustPrivateAddresses`);
//! - minus `untrusted`: where pass-on load balancers connect from (never trusted even when listed
//!   or private).

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::custom_domain_readiness::no_cache_json;
use crate::security_detection::default_ssrf_policy;
use crate::security_own_load_balancers::{
    get_trusted_blocks, read_own_load_balancers, PassOnLoadBalancerReading, SecurityOwnLoadBalancer,
};
use crate::state::PlatformDomainState;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::log_parsers::access_log_format::{read_access_log_format, AccessLogFormat};
use ou_security::log_parsers::client_address_trust::{
    get_security_address_scope, to_trusted_proxies, NetworkAddressBlock, SecurityAddressScope,
    TrustedProxies,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long a project's proxies are kept (`TRUSTED_PROXIES_CACHE_TTL_MS`).
const TRUSTED_PROXIES_CACHE_TTL: Duration = Duration::from_secs(60);
const MAX_CACHED_PROJECTS: usize = 10_000;

/// Cloudflare's published ranges, read again daily, an hour after a read that failed.
const CLOUDFLARE_RANGE_URLS: [&str; 2] = [
    "https://www.cloudflare.com/ips-v4",
    "https://www.cloudflare.com/ips-v6",
];
const EDGE_RANGES_REFRESH: Duration = Duration::from_secs(24 * 60 * 60);
const EDGE_RANGES_RETRY: Duration = Duration::from_secs(60 * 60);
const EDGE_RANGES_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_EDGE_RANGES: usize = 1000;

/// The ranges this was written with, for when Cloudflare cannot be asked (`knownRanges`).
pub const CLOUDFLARE_KNOWN_RANGES: [&str; 22] = [
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

static AUTOMATIC_CHECKS: [Check; 3] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
];

struct CachedRanges {
    blocks: Vec<NetworkAddressBlock>,
    read_again_at: Instant,
}

static PROJECTS: LazyLock<Mutex<HashMap<Uuid, (Instant, TrustedProxies)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CLOUDFLARE: LazyLock<Mutex<Option<CachedRanges>>> = LazyLock::new(|| Mutex::new(None));

/// Clears cached trusted proxies and own load balancer reads (for tests).
#[cfg(any(test, feature = "testkit"))]
pub fn clear_cache() {
    PROJECTS.lock().clear();
    crate::security_own_load_balancers::clear_cache();
}

fn blocks_of<'a>(ranges: impl Iterator<Item = &'a str>) -> Vec<NetworkAddressBlock> {
    ranges.filter_map(NetworkAddressBlock::parse).collect()
}

/// The ranges a list of them holds, one a line; none when a line is no range.
fn read_range_list(text: &str) -> Result<Vec<NetworkAddressBlock>, String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            NetworkAddressBlock::parse(line).ok_or_else(|| {
                format!(
                    "\"{}\" is no range",
                    line.chars().take(60).collect::<String>()
                )
            })
        })
        .collect()
}

async fn fetch_cloudflare_ranges(policy: &SsrfPolicy) -> Result<Vec<NetworkAddressBlock>, String> {
    let mut blocks = Vec::new();
    for url in CLOUDFLARE_RANGE_URLS {
        let text = tokio::time::timeout(
            EDGE_RANGES_TIMEOUT,
            crate::security_detection::http_get_text(policy, url, None),
        )
        .await
        .map_err(|_| format!("{url} did not answer in time"))??;
        blocks.extend(read_range_list(&text).map_err(|error| format!("{url}: {error}"))?);
    }
    if blocks.is_empty() || blocks.len() > MAX_EDGE_RANGES {
        return Err(format!("Cloudflare listed {} ranges", blocks.len()));
    }
    Ok(blocks)
}

/// Cloudflare's ranges (`SecurityEdgeRanges.getRanges`): as it publishes them, or those this was
/// written with while it cannot be asked.
pub async fn cloudflare_ranges(policy: &SsrfPolicy) -> Vec<NetworkAddressBlock> {
    if let Some(cached) = CLOUDFLARE.lock().as_ref() {
        if Instant::now() < cached.read_again_at {
            return cached.blocks.clone();
        }
    }
    let (blocks, read_again_in) = match fetch_cloudflare_ranges(policy).await {
        Ok(blocks) => (blocks, EDGE_RANGES_REFRESH),
        Err(error) => {
            tracing::warn!(error = %error, "SecurityEdgeRanges: could not read Cloudflare's ranges; the ranges this was written with stand in for them");
            (
                blocks_of(CLOUDFLARE_KNOWN_RANGES.into_iter()),
                EDGE_RANGES_RETRY,
            )
        }
    };
    *CLOUDFLARE.lock() = Some(CachedRanges {
        blocks: blocks.clone(),
        read_again_at: Instant::now() + read_again_in,
    });
    blocks
}

/// Whether the project connected Cloudflare, turned on or off
/// (`SecurityEdgeRanges.findConnectedEdges`).
///
/// Matches `provider = 'cloudflare'` case-insensitively because `SecurityEventConnectorProvider`
/// stores `'cloudflare'` in lowercase.
pub(crate) async fn is_behind_cloudflare(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND LOWER("provider") = 'cloudflare' AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

/// Where the proxies a project trusts come from (`TrustedProxySources`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrustedProxySources {
    /// The project's Trusted Proxies.
    pub listed: Vec<NetworkAddressBlock>,
    /// The ranges of the edge it connected, by the edge's name.
    pub edges: Vec<(&'static str, Vec<NetworkAddressBlock>)>,
    /// Addresses of the project's own application load balancers and dedicated proxy subnets.
    pub own_load_balancers: Vec<NetworkAddressBlock>,
    /// Google's front ends when brought by a GCP ALB and not withheld.
    pub google_front_ends: Vec<NetworkAddressBlock>,
    /// Where pass-on load balancers connect from (never trusted, whatever lists them).
    pub untrusted: Vec<NetworkAddressBlock>,
    /// Whether an address is trusted for being private.
    pub trusts_private_addresses: bool,
    /// Whether the project's access logs end with the X-Forwarded-For header.
    pub reads_access_log_forwarded_for: bool,
    /// The project's own access log format.
    pub access_log_format: Option<AccessLogFormat>,
}

/// Why a proxy is trusted (`TrustedProxyReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedProxyReason {
    /// The proxy.
    pub address: String,
    /// `listed`, `edge`, `own-load-balancer`, `google-front-end`, or `private` (`TrustedProxySource`).
    pub source: &'static str,
    /// The edge, when it is one.
    pub edge_name: &'static str,
}

impl TrustedProxySources {
    /// As the scans trust them (`trustedProxiesOf`).
    pub fn proxies(&self) -> TrustedProxies {
        TrustedProxies {
            blocks: self
                .listed
                .iter()
                .chain(self.edges.iter().flat_map(|(_, blocks)| blocks))
                .chain(self.own_load_balancers.iter())
                .chain(self.google_front_ends.iter())
                .cloned()
                .collect(),
            untrusted_blocks: self.untrusted.clone(),
            trusts_private_addresses: Some(self.trusts_private_addresses),
            reads_access_log_forwarded_for: Some(self.reads_access_log_forwarded_for),
            access_log_format: self.access_log_format.clone(),
        }
    }

    /// Why an address is trusted (`findTrustedProxySource`); `None` when it is not.
    pub fn reason_of(&self, address: &str) -> Option<TrustedProxyReason> {
        let scope = get_security_address_scope(address)?;
        let holds =
            |blocks: &[NetworkAddressBlock]| blocks.iter().any(|block| block.contains(address));
        if holds(&self.untrusted) {
            return None;
        }
        let reason = |source, edge_name| TrustedProxyReason {
            address: address.to_string(),
            source,
            edge_name,
        };
        if holds(&self.listed) {
            return Some(reason("listed", ""));
        }
        if let Some((name, _)) = self.edges.iter().find(|(_, blocks)| holds(blocks)) {
            return Some(reason("edge", name));
        }
        if holds(&self.own_load_balancers) {
            return Some(reason("own-load-balancer", ""));
        }
        if holds(&self.google_front_ends) {
            return Some(reason("google-front-end", ""));
        }
        (scope != SecurityAddressScope::Public && self.trusts_private_addresses)
            .then(|| reason("private", ""))
    }
}

/// Where the proxies a project trusts come from, and whether everything that says so could be
/// read (`SecurityTrustedProxies.readSources`). Of a project whose settings cannot be read nothing
/// is trusted.
pub async fn read_sources(
    pool: &PgPool,
    policy: &SsrfPolicy,
    project_id: Uuid,
) -> (TrustedProxySources, bool) {
    let row = sqlx::query(
        r#"SELECT "securityTrustedProxies", "securityTrustOwnLoadBalancers",
                  "securityTrustPrivateAddresses", "securityReadAccessLogForwardedFor",
                  "securityAccessLogFormat"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!(%project_id, error = %error, "SecurityTrustedProxies: could not read the project's trusted proxies; its scans trust no proxy until they can");
            return (TrustedProxySources::default(), false);
        }
    };
    let text = |column: &str| -> String {
        row.as_ref()
            .and_then(|row| row.try_get::<Option<String>, _>(column).ok().flatten())
            .unwrap_or_default()
    };
    let switch = |column: &str| -> Option<bool> {
        row.as_ref()
            .and_then(|row| row.try_get::<Option<bool>, _>(column).ok().flatten())
    };
    let trusts_own = switch("securityTrustOwnLoadBalancers") != Some(false);
    let mut sources = TrustedProxySources {
        listed: to_trusted_proxies(&text("securityTrustedProxies")).blocks,
        edges: Vec::new(),
        own_load_balancers: Vec::new(),
        google_front_ends: Vec::new(),
        untrusted: Vec::new(),
        trusts_private_addresses: switch("securityTrustPrivateAddresses") != Some(false),
        reads_access_log_forwarded_for: switch("securityReadAccessLogForwardedFor") == Some(true),
        // A format that cannot be read is none, as Node reads it.
        access_log_format: read_access_log_format(&text("securityAccessLogFormat"))
            .ok()
            .flatten(),
    };
    match is_behind_cloudflare(pool, project_id).await {
        Ok(false) => {}
        Ok(true) => sources
            .edges
            .push(("Cloudflare", cloudflare_ranges(policy).await)),
        Err(error) => {
            tracing::warn!(%project_id, error = %error, "SecurityTrustedProxies: could not read the edges the project sits behind; its scans trust its Trusted Proxies alone until they can");
            sources.trusts_private_addresses = false;
            return (sources, false);
        }
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    match get_trusted_blocks(&service, project_id, None).await {
        Ok(own) => {
            if trusts_own {
                sources.own_load_balancers = own.load_balancers;
                sources.google_front_ends = own.google_front_ends;
            }
            sources.untrusted = own.untrusted;
            (sources, true)
        }
        Err(error) => {
            tracing::warn!(%project_id, error = %error, "SecurityTrustedProxies: could not read the project's load balancers; its scans trust its Trusted Proxies and its edges until they can");
            sources.trusts_private_addresses = false;
            (sources, false)
        }
    }
}

/// What a scan says that stores nothing until the proxies can be read again.
pub(crate) const PROXIES_NOT_READ: &str =
    "The proxies the project trusts could not be read just now.";

/// The proxies a project trusts (`SecurityTrustedProxies.getForProject`), kept for a minute, and
/// whether they are all of them: false when some could not be read.
pub(crate) async fn read_trusted_proxies(
    deps: &ExecutorDeps,
    project_id: Uuid,
) -> (TrustedProxies, bool) {
    if let Some((read_at, proxies)) = PROJECTS.lock().get(&project_id) {
        if read_at.elapsed() < TRUSTED_PROXIES_CACHE_TTL {
            return (proxies.clone(), true);
        }
    }
    let (sources, is_complete) =
        read_sources(&deps.pool, &default_ssrf_policy(deps), project_id).await;
    let proxies = sources.proxies();
    if is_complete {
        let mut projects = PROJECTS.lock();
        if projects.len() >= MAX_CACHED_PROJECTS {
            projects.retain(|_, (read_at, _)| read_at.elapsed() < TRUSTED_PROXIES_CACHE_TTL);
        }
        projects.insert(project_id, (Instant::now(), proxies.clone()));
    }
    (proxies, is_complete)
}

/// `POST /api/security-trusted-proxies/automatic` (`SecurityTrustedProxiesAPI.ts`):
/// returns the edges, own application load balancers, Google front ends, and pass-on load
/// balancers that Security Events discovers automatically for the project.
pub(crate) async fn post_automatic(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = first_refusal(
        &AUTOMATIC_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &HashMap::new(),
        &Value::Null,
    )
    .await
    {
        return refused;
    }

    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return no_cache_json(json!({
            "edges": [],
            "loadBalancers": [],
            "googleFrontEnds": null,
            "passOnLoadBalancers": [],
            "areLoadBalancersRead": true,
            "areLoadBalancersComplete": true,
        }));
    };

    let Some(pool) = state.store.pg_pool() else {
        return no_cache_json(json!({
            "edges": [],
            "loadBalancers": [],
            "googleFrontEnds": null,
            "passOnLoadBalancers": [],
            "areLoadBalancersRead": true,
            "areLoadBalancersComplete": true,
        }));
    };

    let service = state.hooked_service.clone().unwrap_or_else(|| {
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        ))
    });

    let mut load_balancers: Vec<Value> = Vec::new();
    let mut google_front_ends: Value = Value::Null;
    let mut pass_on_load_balancers: Vec<Value> = Vec::new();
    let mut are_load_balancers_read = true;
    let mut are_load_balancers_complete = true;

    match read_own_load_balancers(
        &service,
        project_id,
        &props,
        state.own_load_balancer_dns.as_deref(),
    )
    .await
    {
        Ok(read) => {
            load_balancers = read
                .load_balancers
                .iter()
                .map(SecurityOwnLoadBalancer::to_json)
                .collect();
            are_load_balancers_complete = read.is_complete;
            google_front_ends = read
                .google_front_ends
                .as_ref()
                .map_or(Value::Null, |gfe| gfe.to_json());
            pass_on_load_balancers = read
                .pass_on_load_balancers
                .iter()
                .map(PassOnLoadBalancerReading::to_json)
                .collect();
        }
        Err(error) => {
            tracing::debug!(
                %project_id,
                error = %error,
                "SecurityTrustedProxiesAPI: could not list the load balancers of project for this reader"
            );
            are_load_balancers_read = false;
        }
    }

    let mut edges: Vec<Value> = Vec::new();
    match is_behind_cloudflare(pool, project_id).await {
        Ok(true) => {
            let count = cloudflare_ranges(&SsrfPolicy::default()).await.len();
            edges.push(json!({
                "name": "Cloudflare",
                "rangeCount": count,
            }));
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(
                %project_id,
                error = %error,
                "SecurityTrustedProxiesAPI: could not list the edges project sits behind"
            );
        }
    }

    no_cache_json(json!({
        "edges": edges,
        "loadBalancers": load_balancers,
        "googleFrontEnds": google_front_ends,
        "passOnLoadBalancers": pass_on_load_balancers,
        "areLoadBalancersRead": are_load_balancers_read,
        "areLoadBalancersComplete": are_load_balancers_complete,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_is_trusted_for_being_listed_then_edges_own_lb_gfe_then_private_and_never_untrusted()
    {
        let sources = TrustedProxySources {
            listed: blocks_of(["10.9.0.0/16"].into_iter()),
            edges: vec![("Cloudflare", blocks_of(CLOUDFLARE_KNOWN_RANGES.into_iter()))],
            own_load_balancers: blocks_of(["198.51.100.10"].into_iter()),
            google_front_ends: blocks_of(["35.191.0.0/16"].into_iter()),
            untrusted: blocks_of(["10.9.9.9", "192.168.50.0/24"].into_iter()),
            trusts_private_addresses: true,
            ..TrustedProxySources::default()
        };
        let reason = |address: &str| {
            sources
                .reason_of(address)
                .map(|reason| (reason.source, reason.edge_name))
        };
        assert_eq!(reason("10.9.1.1"), Some(("listed", "")));
        assert_eq!(reason("10.9.9.9"), None);
        assert_eq!(reason("192.168.50.12"), None);
        assert_eq!(reason("104.16.0.9"), Some(("edge", "Cloudflare")));
        assert_eq!(reason("198.51.100.10"), Some(("own-load-balancer", "")));
        assert_eq!(reason("35.191.1.2"), Some(("google-front-end", "")));
        assert_eq!(reason("192.168.0.4"), Some(("private", "")));
        assert_eq!(reason("203.0.113.7"), None);
        assert_eq!(reason("not an address"), None);
        // A project whose settings could not be read trusts nothing.
        assert_eq!(
            TrustedProxySources::default()
                .proxies()
                .trusts_private_addresses,
            Some(false)
        );
    }

    #[test]
    fn a_list_of_ranges_is_read_whole_or_not_at_all() {
        let read = read_range_list("# ranges\n10.0.0.0/8\n\n2400:cb00::/32\n");
        assert_eq!(read.map(|blocks| blocks.len()), Ok(2));
        assert!(read_range_list("10.0.0.0/8\n<html>blocked</html>").is_err());
        assert_eq!(
            blocks_of(CLOUDFLARE_KNOWN_RANGES.into_iter()).len(),
            CLOUDFLARE_KNOWN_RANGES.len()
        );
    }
}
