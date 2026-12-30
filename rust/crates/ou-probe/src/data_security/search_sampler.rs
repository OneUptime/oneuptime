//! Read-only Elasticsearch / OpenSearch cluster sampler on the probe (shared with the server in
//! [`ou_data_source_reader::search_cluster`]).
//!
//! Enforces probe SSRF policy and DNS pinning before handing the built `reqwest::Client` to
//! [`sample_search_cluster`].

use super::*;
use ou_data_source_reader::search_cluster::{
    read_search_connection, sample_search_cluster, search_connection_secrets, ClusterTls,
    SearchConnection, SearchScanConfig, SearchScanLimits, STATEMENT_TIMEOUT,
};
use ou_http_kit::{classify_ip, pinned_client, trusting_only, AddressTier, SsrfPolicy};
use reqwest::{Certificate, Client};
use std::net::IpAddr;
use url::Url;

/// Default SSRF policy for probe-side search cluster sampling (matching Node's
/// `createProbeSearchTransport` in `SearchStoreHttp.ts`): allows public and RFC1918/RFC4193
/// private LAN clusters reachable from a customer's network while rejecting loopback,
/// link-local, cloud metadata, IPv6 transition/mapped forbidden targets, and forbidden hostnames.
pub fn probe_search_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy::egress(false)
}

fn is_search_ip_allowed(ip: IpAddr, policy: &SsrfPolicy) -> bool {
    if policy.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
        return true;
    }
    match classify_ip(ip) {
        AddressTier::Public => true,
        AddressTier::Private => policy.allow_private_networks,
        AddressTier::Forbidden => false,
    }
}

/// Validates a search cluster URL's host against `policy`, resolves DNS when needed, rejects any
/// disallowed or forbidden IP address, and returns deduplicated IPv4-first pinned addresses.
pub(super) async fn resolve_and_pin_search_host(
    url: &Url,
    policy: &SsrfPolicy,
) -> Result<Vec<IpAddr>, String> {
    let raw_host = url
        .host_str()
        .ok_or_else(|| "Search cluster URL has no host.".to_string())?;
    let bare = raw_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if bare.is_empty() {
        return Err("Search cluster host is empty.".to_string());
    }

    let literal_candidate = bare.split('%').next().unwrap_or(bare);
    if let Ok(ip) = literal_candidate.parse::<IpAddr>() {
        if !is_search_ip_allowed(ip, policy) {
            return Err(format!(
                "Refused connection to disallowed search cluster address {bare} (SSRF policy)."
            ));
        }
        if literal_candidate == bare {
            return Ok(vec![ip]);
        }
    }

    if !policy
        .allowlist
        .iter()
        .any(|entry| entry.matches_host(bare))
    {
        match policy.tier_of_name(bare) {
            AddressTier::Forbidden => {
                return Err(format!(
                    "Refused connection to forbidden search cluster host {bare} (SSRF policy)."
                ));
            }
            AddressTier::Private if !policy.allow_private_networks => {
                return Err(format!(
                    "Refused connection to private search cluster host {bare} (SSRF policy)."
                ));
            }
            AddressTier::Private | AddressTier::Public => {}
        }
    }

    let port = url.port_or_known_default().unwrap_or(9200);
    let lookup = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((bare, port)))
        .await
        .map_err(|_| format!("Timed out resolving search cluster host {bare}."))?
        .map_err(|err| format!("Could not resolve search cluster host {bare}: {err}"))?;

    let mut ipv4 = Vec::new();
    let mut ipv6 = Vec::new();
    let mut saw_any = false;
    for addr in lookup {
        saw_any = true;
        let ip = addr.ip();
        if !is_search_ip_allowed(ip, policy) {
            return Err(format!(
                "Refused connection to search cluster host {bare}: resolved to disallowed address {ip} (SSRF policy)."
            ));
        }
        if ip.is_ipv4() {
            if !ipv4.contains(&ip) {
                ipv4.push(ip);
            }
        } else if !ipv6.contains(&ip) {
            ipv6.push(ip);
        }
    }
    if !saw_any {
        return Err(format!(
            "Search cluster host {bare} resolved to no IP addresses."
        ));
    }
    ipv4.extend(ipv6);
    Ok(ipv4)
}

async fn build_search_http_client(
    connection: &SearchConnection,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
    secrets: &[String],
) -> Result<Client, String> {
    let clean = |err: &str| sanitize_error_message(err, secrets);
    let parsed_url = Url::parse(&connection.base_url)
        .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
    let pinned_ips = resolve_and_pin_search_host(&parsed_url, policy)
        .await
        .map_err(|e| format!("Could not connect to the cluster: {}", clean(&e)))?;

    let is_https = connection.is_https();
    let mut builder = match &connection.tls {
        // Its own CA alone, as Node's client given one.
        ClusterTls::Ca(pem) if is_https => {
            Certificate::from_pem(pem.as_bytes())
                .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
            trusting_only(Client::builder(), pem.as_bytes())
        }
        _ => trusted_cas.trusted_by(Client::builder()),
    };
    if is_https && matches!(connection.tls, ClusterTls::Unverified) {
        builder = builder.danger_accept_invalid_certs(true);
    }
    pinned_client(
        builder
            .redirect(reqwest::redirect::Policy::none())
            .timeout(STATEMENT_TIMEOUT),
        &parsed_url,
        pinned_ips,
    )
    .build()
    .map_err(|e| {
        format!(
            "Could not connect to the cluster: {}",
            clean(&e.to_string())
        )
    })
}

pub(super) async fn sample_search_store_with_policy(
    kind: &str,
    connection_string: &str,
    options: &CompiledScanOptions,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<ContentScanResult, String> {
    let secrets = search_connection_secrets(connection_string);
    let clean = |err: &str| sanitize_error_message(err, &secrets);
    let mut result = ContentScanResult::before_reading(options);

    if Utc::now() >= options.deadline {
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        result.is_complete = false;
        return Ok(result);
    }

    let connection = read_search_connection(connection_string)
        .map_err(|err| format!("Could not read the connection: {}", clean(&err)))?;
    let http = build_search_http_client(&connection, trusted_cas, policy, &secrets).await?;

    let config = SearchScanConfig {
        kind,
        connection: &connection,
        secrets: &secrets,
        read_from: "Network",
        exclusions: &options.exclusions,
        scanner: &options.scanner,
        shadow_detectors: &options.shadow_detectors,
        fingerprint_key: &options.fingerprint_key,
        limits: SearchScanLimits {
            max_rows_per_table: options.limits.max_rows_per_table,
            max_tables: options.limits.max_tables,
            max_bytes_total: options.limits.max_bytes_total,
            deadline: options.deadline,
        },
        places: options.places.clone(),
        known_password_fields: &options.password_fields,
        model: options.model.as_ref(),
    };
    let output = sample_search_cluster(&http, &config).await?;

    result.posture = output.posture;
    result.locations = output.locations;
    result.read_log = output.read_log;
    result.objects_read = output.objects_read;
    result.rows_read = output.rows_read;
    result.bytes_read = output.bytes_read;
    result.warnings = output.warnings;
    result.fingerprints = output.fingerprints;
    result.plaintext_password_fields = output.plaintext_password_fields;
    result.sensitive_records = output.sensitive_records;
    result.estimated_records =
        (result.objects_read > 0).then(|| result.sensitive_records.values().sum());
    result.is_complete = output.is_complete;
    result.unplaced_fields = output.unplaced_fields;
    if !options.shadow_detectors.is_empty() {
        result.shadow_counts = Some(output.shadow_counts);
    }
    result.next_state = next_state_at(&output.next_places);
    Ok(result)
}
