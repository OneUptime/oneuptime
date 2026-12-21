//! A client for many requests, of bodies of any size, to a host a person named (Node's
//! `DataSourceEgressGuard.createGuardedAgentsForNodeHttp`, which the backups' storage clients
//! send with): it keeps its connections open between requests, and every one goes only to an
//! address the egress policy allows.

use crate::client::causes;
use crate::metrics::MeasuredRequestExt;
use crate::proxy::ProxyConfig;
use crate::ssrf::{SsrfError, SsrfPolicy};
use crate::tls::trusting_process_roots;
use bytes::Bytes;
use http::{HeaderMap, Method};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Client, Response};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use url::Url;

/// Why a request had no answer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NoAnswer {
    /// The egress policy refused where it would go, or that could not be looked up.
    #[error(transparent)]
    Refused(#[from] SsrfError),
    /// What stopped it, in the words of its first cause: never its URL, which may hold a secret.
    #[error("{0}")]
    Unreachable(String),
}

impl NoAnswer {
    /// Whether the same request may be answered a little later, with no setting changed.
    pub fn is_worth_another_try(&self) -> bool {
        matches!(
            self,
            Self::Unreachable(_) | Self::Refused(SsrfError::ResolutionFailed(_))
        )
    }

    fn of(error: &reqwest::Error) -> Self {
        let refused = causes(error).find_map(|cause| cause.downcast_ref::<SsrfError>());
        match refused {
            Some(refused) => Self::Refused(refused.clone()),
            None => Self::Unreachable(
                causes(error)
                    .last()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ),
        }
    }
}

/// Looks `host`, the one of `url`, up, and answers its addresses when `policy` allows every one
/// of them.
async fn allowed_addresses(
    policy: &SsrfPolicy,
    url: &str,
    host: &str,
) -> Result<Vec<SocketAddr>, SsrfError> {
    let looked_up = tokio::net::lookup_host((host, 0)).await;
    let found: Vec<SocketAddr> = looked_up
        .map_err(|err| SsrfError::ResolutionFailed(format!("{host} was not found: {err}")))?
        .collect();
    let addresses: Vec<IpAddr> = found.iter().map(SocketAddr::ip).collect();
    policy.validate_url_and_ips(url, &addresses)?;
    Ok(found)
}

/// Looks `host` up and validates every resolved IP against `policy` (after the request's full
/// URL scheme and hostname have already been validated).
async fn allowed_host_addresses(
    policy: &SsrfPolicy,
    host: &str,
) -> Result<Vec<SocketAddr>, SsrfError> {
    let looked_up = tokio::net::lookup_host((host, 0)).await;
    let found: Vec<SocketAddr> = looked_up
        .map_err(|err| SsrfError::ResolutionFailed(format!("{host} was not found: {err}")))?
        .collect();
    let addresses: Vec<IpAddr> = found.iter().map(SocketAddr::ip).collect();
    policy.validate_host_and_ips(host, &addresses)?;
    Ok(found)
}

/// The resolver for direct (non-proxied) connections of a [`GuardedClient`]: every hostname is
/// looked up and checked against `policy` as a connection opens, with zero proxy-host exemptions.
#[derive(Debug)]
struct GuardedResolver {
    policy: SsrfPolicy,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_ascii_lowercase();
        let policy = self.policy.clone();
        Box::pin(async move {
            let addresses = allowed_host_addresses(&policy, &host).await?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

/// The resolver for proxied connections of a [`GuardedClient`]: resolves ONLY configured outbound
/// proxy hosts (the destination URL and its resolved IPs are validated before handing the request
/// to the proxy client) and refuses any non-proxy host as defense-in-depth.
#[derive(Debug)]
struct ProxyOnlyResolver {
    proxy_hosts: Vec<String>,
}

impl Resolve for ProxyOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_ascii_lowercase();
        let is_proxy = self.proxy_hosts.contains(&host);
        Box::pin(async move {
            if !is_proxy {
                return Err(Box::new(SsrfError::Blocked(format!(
                    "host '{host}' is not a configured outbound proxy"
                )))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let addresses: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

/// See the module's description.
#[derive(Debug, Clone)]
pub struct GuardedClient {
    direct_client: Client,
    proxy_client: Client,
    policy: SsrfPolicy,
    proxies: ProxyConfig,
}

impl GuardedClient {
    /// A client whose connections `policy` decides, and which sends through the proxy `proxies`
    /// names for a URL, if any. A connection on which nothing arrives for `idle` is given up; no
    /// redirect is followed.
    pub fn new(policy: SsrfPolicy, proxies: ProxyConfig, idle: Duration) -> reqwest::Result<Self> {
        let named = [
            &proxies.http_proxy,
            &proxies.https_proxy,
            &proxies.all_proxy,
        ];
        let proxy_hosts = named
            .into_iter()
            .flatten()
            .filter_map(|proxy| {
                let host = Url::parse(proxy).ok()?.host_str()?.to_ascii_lowercase();
                Some(
                    host.trim_start_matches('[')
                        .trim_end_matches(']')
                        .to_string(),
                )
            })
            .collect();
        let direct_resolver = GuardedResolver {
            policy: policy.clone(),
        };
        let direct_client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .no_proxy()
            .read_timeout(idle)
            .connect_timeout(idle)
            .dns_resolver(Arc::new(direct_resolver))
            .build()?;

        let proxy_resolver = ProxyOnlyResolver { proxy_hosts };
        let routes = proxies.clone();
        let proxy_client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .read_timeout(idle)
            .connect_timeout(idle)
            .proxy(reqwest::Proxy::custom(move |url| {
                routes.proxy_for(url).map(str::to_string)
            }))
            .dns_resolver(Arc::new(proxy_resolver))
            .build()?;

        Ok(Self {
            direct_client,
            proxy_client,
            policy,
            proxies,
        })
    }

    /// Sends a request, and answers once the headers of its answer are there: the body is read
    /// from it as it arrives. The full URL (scheme, hostname, and IP literal if any) is always
    /// validated first; proxied requests also validate all resolved destination IPs upfront, while
    /// direct requests validate resolved IPs at dial time without any proxy-host exemptions.
    pub async fn send(
        &self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<Response, NoAnswer> {
        self.policy.validate_url(url.as_str())?;
        let host = url.host_str().unwrap_or_default();
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let client = if self.proxies.proxy_for(&url).is_some() {
            allowed_addresses(&self.policy, url.as_str(), bare).await?;
            &self.proxy_client
        } else {
            &self.direct_client
        };
        let request = client.request(method, url).headers(headers).body(body);
        request
            .send_measured()
            .await
            .map_err(|err| NoAnswer::of(&err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssrf::AllowlistEntry;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn policy(allowed: &str) -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse(allowed).into_iter().collect(),
            ..SsrfPolicy::default()
        }
    }

    fn client(allowed: &str, proxies: ProxyConfig) -> reqwest::Result<GuardedClient> {
        GuardedClient::new(policy(allowed), proxies, Duration::from_secs(5))
    }

    async fn get(client: &GuardedClient, url: &str) -> Result<String, NoAnswer> {
        let url = Url::parse(url).map_err(|err| NoAnswer::Unreachable(err.to_string()))?;
        let answer = client
            .send(Method::GET, url, HeaderMap::new(), Bytes::new())
            .await?;
        let text = answer.text().await;
        Ok(text.unwrap_or_default())
    }

    /// A server that answers each request with the URL it was asked for, as a proxy reads it.
    async fn echo() -> std::io::Result<(u16, Arc<AtomicUsize>)> {
        let connections = Arc::new(AtomicUsize::new(0));
        let app = Router::new().fallback(|uri: http::Uri| async move { uri.to_string() });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let counted = Arc::clone(&connections);
        let listener = axum::serve::ListenerExt::tap_io(listener, move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok((port, connections))
    }

    #[tokio::test]
    async fn a_name_or_an_address_the_policy_refuses_gets_no_connection() -> TestResult {
        let (port, connections) = echo().await?;
        let blocked = client("another.test", ProxyConfig::default())?;
        for url in [
            format!("http://127.0.0.1:{port}/"),
            format!("http://localhost:{port}/"),
            format!("http://[::1]:{port}/"),
        ] {
            let refused = get(&blocked, &url).await;
            assert!(
                matches!(&refused, Err(NoAnswer::Refused(SsrfError::Blocked(_)))),
                "{url}: {refused:?}"
            );
            assert!(refused.is_err_and(|err| !err.is_worth_another_try()));
        }
        assert_eq!(connections.load(Ordering::SeqCst), 0);

        // One connection for every request to a host it allows.
        let allowed = client("localhost", ProxyConfig::default())?;
        for path in ["/one", "/two"] {
            let url = format!("http://localhost:{port}{path}");
            assert_eq!(get(&allowed, &url).await?, path);
        }
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn what_cannot_be_reached_is_worth_another_try_and_says_no_url() -> TestResult {
        let client = client("127.0.0.1", ProxyConfig::default())?;
        let refused = get(&client, "http://127.0.0.1:1/?sig=secret").await;
        assert_eq!(
            refused,
            Err(NoAnswer::Unreachable(
                "Connection refused (os error 111)".to_string()
            ))
        );
        assert!(refused.is_err_and(|err| err.is_worth_another_try()));
        let unknown = get(&client, "http://nowhere.invalid/?sig=secret").await;
        assert!(
            matches!(&unknown, Err(NoAnswer::Refused(SsrfError::ResolutionFailed(words)))
                if words.starts_with("nowhere.invalid was not found: ")),
            "{unknown:?}"
        );
        assert!(unknown.is_err_and(|err| err.is_worth_another_try()));
        Ok(())
    }

    #[tokio::test]
    async fn a_proxy_is_sent_only_what_the_policy_allows() -> TestResult {
        let (port, connections) = echo().await?;
        let proxies = ProxyConfig {
            http_proxy: Some(format!("http://localhost:{port}")),
            ..ProxyConfig::default()
        };
        // The proxy is on this server, which the policy would refuse as a destination.
        let client = client("another.test", proxies)?;
        assert_eq!(
            get(&client, "http://192.0.2.7/file").await?,
            "http://192.0.2.7/file"
        );
        for (url, is_refused) in [
            ("http://169.254.169.254/latest/meta-data", true),
            ("http://nowhere.invalid/", false),
        ] {
            let answer = get(&client, url).await;
            assert_eq!(
                matches!(&answer, Err(NoAnswer::Refused(SsrfError::Blocked(_)))),
                is_refused,
                "{answer:?}"
            );
            assert!(answer.is_err());
        }
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn enforces_allowed_protocols_on_direct_and_proxied_requests() -> TestResult {
        let (port, connections) = echo().await?;

        // HTTPS-only policy MUST refuse plaintext http:// even when host is allowlisted.
        let https_only = SsrfPolicy {
            allowed_protocols: vec!["https".to_string()],
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("localhost").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let https_client =
            GuardedClient::new(https_only, ProxyConfig::default(), Duration::from_secs(5))?;
        let refused = get(&https_client, &format!("http://localhost:{port}/plain")).await;
        assert!(
            matches!(
                &refused,
                Err(NoAnswer::Refused(SsrfError::DisallowedProtocol(ref proto))) if proto == "http"
            ),
            "expected DisallowedProtocol(http), got {refused:?}"
        );
        assert_eq!(connections.load(Ordering::SeqCst), 0);

        // HTTP-only policy MUST succeed for http:// (resolver must not hardcode https://).
        let http_only = SsrfPolicy {
            allowed_protocols: vec!["http".to_string()],
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("localhost").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let http_client =
            GuardedClient::new(http_only, ProxyConfig::default(), Duration::from_secs(5))?;
        assert_eq!(
            get(
                &http_client,
                &format!("http://localhost:{port}/allowed-http")
            )
            .await?,
            "/allowed-http"
        );
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn proxy_hostname_is_not_exempt_from_ssrf_on_direct_requests() -> TestResult {
        let (proxy_port, proxy_connections) = echo().await?;
        let (admin_port, admin_connections) = echo().await?;

        // `localhost` is configured as the HTTP proxy, but is NOT allowlisted in `SsrfPolicy`.
        let proxies = ProxyConfig {
            http_proxy: Some(format!("http://localhost:{proxy_port}")),
            no_proxy: vec!["localhost".to_string()],
            ..ProxyConfig::default()
        };
        let guarded = client("another.test", proxies)?;

        // Direct requests targeting the proxy host itself (on proxy port or another port, http or https)
        // must be refused by SSRF policy rather than inheriting a proxy-host exemption.
        for target in [
            format!("http://localhost:{admin_port}/admin"),
            format!("http://localhost:{proxy_port}/direct"),
            format!("https://localhost:{admin_port}/tls-admin"),
        ] {
            let refused = get(&guarded, &target).await;
            assert!(
                matches!(&refused, Err(NoAnswer::Refused(SsrfError::Blocked(_)))),
                "expected Blocked for {target}, got {refused:?}"
            );
        }
        assert_eq!(admin_connections.load(Ordering::SeqCst), 0);
        assert_eq!(proxy_connections.load(Ordering::SeqCst), 0);

        // An allowed destination routed through the proxy still succeeds via proxy_client.
        assert_eq!(
            get(&guarded, "http://192.0.2.9/proxied").await?,
            "http://192.0.2.9/proxied"
        );
        assert_eq!(proxy_connections.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
