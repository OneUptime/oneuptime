//! Outbound proxy routing (`HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`),
//! `OwnServiceHosts` direct bypass, and `ProxyTunnelRefusal` error sanitization.

use crate::ssrf::AllowlistEntry;
use std::collections::BTreeMap;
use std::net::IpAddr;
use url::Url;

/// Outbound proxy environment configuration.
#[derive(Debug, Clone, Default)]
pub struct ProxyConfig {
    /// Proxy URL for `http:` requests.
    pub http_proxy: Option<String>,
    /// Proxy URL for `https:` requests.
    pub https_proxy: Option<String>,
    /// Fallback proxy URL for both schemes.
    pub all_proxy: Option<String>,
    /// Comma-separated `NO_PROXY` entries.
    pub no_proxy: Vec<String>,
    /// Internal OneUptime service hostnames that always bypass proxies.
    pub own_service_hosts: Vec<String>,
    /// Kubernetes cluster domain (default `"cluster.local"`).
    pub cluster_domain: String,
}

impl ProxyConfig {
    /// Reads proxy settings from a key-value map (`http_proxy` lowercase before uppercase).
    pub fn from_map(env: &BTreeMap<String, String>) -> Self {
        let pick = |lo: &str, hi: &str| -> Option<String> {
            env.get(lo)
                .or_else(|| env.get(hi))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let no_proxy_raw = pick("no_proxy", "NO_PROXY").unwrap_or_default();
        let no_proxy = no_proxy_raw
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let own_keys = [
            "SERVER_APP_HOSTNAME",
            "SERVER_HOME_HOSTNAME",
            "DATABASE_HOST",
            "DATABASE_READ_REPLICA_HOST",
            "CLICKHOUSE_HOST",
            "CLICKHOUSE_READ_HOST",
            "VALKEY_HOST",
            "REDIS_HOST",
            "VALKEY_QUEUE_HOST",
            "REDIS_QUEUE_HOST",
        ];
        let own_service_hosts = own_keys
            .iter()
            .filter_map(|k| env.get(*k))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let cluster_domain = env
            .get("KUBERNETES_CLUSTER_DOMAIN")
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "cluster.local".to_string());
        Self {
            http_proxy: pick("http_proxy", "HTTP_PROXY"),
            https_proxy: pick("https_proxy", "HTTPS_PROXY"),
            all_proxy: pick("all_proxy", "ALL_PROXY"),
            no_proxy,
            own_service_hosts,
            cluster_domain,
        }
    }

    /// Resolves the outbound proxy URL for `target_url`, or `None` for direct connection.
    pub fn proxy_for(&self, target_url: &Url) -> Option<&str> {
        let host = target_url
            .host_str()?
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or_else(|| target_url.host_str().unwrap_or(""))
            .to_ascii_lowercase();
        let port = target_url.port_or_known_default();

        if self.is_own_or_local_host(&host) || self.matches_no_proxy(&host, port) {
            return None;
        }

        let candidate = match target_url.scheme() {
            "https" => self.https_proxy.as_deref().or(self.all_proxy.as_deref()),
            "http" => self.http_proxy.as_deref().or(self.all_proxy.as_deref()),
            _ => None,
        }?;

        let parsed = Url::parse(candidate).ok()?;
        if matches!(parsed.scheme(), "http" | "https") {
            Some(candidate)
        } else {
            None
        }
    }

    fn is_own_or_local_host(&self, host: &str) -> bool {
        let trimmed = host.trim_end_matches('.');
        if trimmed == "localhost"
            || trimmed.ends_with(".localhost")
            || trimmed.ends_with(".svc")
            || trimmed.ends_with(&format!(".svc.{}", self.cluster_domain))
            || self.own_service_hosts.iter().any(|h| h == trimmed)
        {
            return true;
        }
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return ip.is_loopback() || ip.is_unspecified();
        }
        false
    }

    fn matches_no_proxy(&self, host: &str, port: Option<u16>) -> bool {
        let ip_opt = host.parse::<IpAddr>().ok();
        for entry in &self.no_proxy {
            if entry == "*" {
                return true;
            }
            if let Some(ip) = ip_opt {
                if let Some(cidr) = AllowlistEntry::parse(entry) {
                    if cidr.matches_ip(ip) {
                        return true;
                    }
                }
            }
            let (entry_host, entry_port) = match entry.rsplit_once(':') {
                Some((h, p)) if !h.contains(':') => (h, p.parse::<u16>().ok()),
                _ => (entry.as_str(), None),
            };
            if let Some(ep) = entry_port {
                if port != Some(ep) {
                    continue;
                }
            }
            let normalized = entry_host.trim_start_matches('*');
            if let Some(suffix) = normalized.strip_prefix('.') {
                if host == suffix || host.ends_with(&format!(".{suffix}")) {
                    return true;
                }
            } else if host == normalized || host.ends_with(&format!(".{normalized}")) {
                return true;
            }
        }
        false
    }
}

/// Formats a sanitized proxy tunnel refusal error matching `ProxyTunnelRefusal.ts`
/// (stripping proxy URLs/credentials and avoiding `word:` log-redaction triggers).
pub fn format_proxy_tunnel_refusal(destination: &str, proxy_status: u16) -> String {
    if proxy_status == 407 {
        format!(
            "Outbound proxy rejected credentials (HTTP 407) while connecting to {destination}; check HTTPS_PROXY, HTTP_PROXY, or ALL_PROXY."
        )
    } else {
        format!("Outbound proxy refused tunnel to {destination} with HTTP {proxy_status}.")
    }
}
