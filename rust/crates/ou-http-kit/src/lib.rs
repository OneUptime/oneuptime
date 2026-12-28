//! Shared SSRF-safe HTTP client, proxy routing, retry/backoff, webhook HMAC
//! signing/verification and AWS Signature Version 4 kit (`ou-http-kit`).

pub mod aws_sigv4;
mod body_budget;
pub mod client;
pub mod cluster_key;
mod connect;
pub mod content_negotiation;
mod database_answers;
pub mod egress;
mod form;
pub mod guarded;
mod header_texts;
pub mod metrics;
mod outbound_target;
pub mod proxy;
pub mod request_host;
pub mod ssrf;
mod step_failure;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tls;
pub mod uri;
mod user_agent;
pub mod webhook;
mod webhook_allowlist;

pub use aws_sigv4::{sign_aws_request, AwsSignInput};
pub use body_budget::{BodyBudget, BodyMemory};
pub use client::{
    backoff_delay, causes, certificate_name_mismatch, certificate_problem, is_retryable_status,
    node_dial_order, parse_retry_after, read_answer, refused_tunnel, send_pinned_request,
    send_pinned_request_direct, tls_error, tls_failure_code, unanswered_code, unanswered_reason,
    BoundedResponse, HttpClientError, PinnedRequest, PinnedRequestError, RetryConfig, Unanswered,
    WEBHOOK_MAX_RESPONSE_BYTES,
};
pub use cluster_key::{
    encode_cluster_key_header_value, is_shipped_secret_value, post_internal_with_cluster_key,
    post_internal_with_cluster_key_for_answer, ClusterKeyError, InternalServiceClient,
    CLUSTER_KEY_HEADER, SHIPPED_SECRET_FALLBACK, SHIPPED_SECRET_PLACEHOLDER_MARK,
};
pub use connect::{connect_in_turn, connect_to_one_of, connecting_within};
pub use database_answers::{behind_a_port, AnswerSize, CountedAnswers};
pub use form::{
    multipart_form, multipart_form_of_script, multipart_form_of_text, script_fields,
    url_encoded_form, FormTooLarge, MultipartForm, UrlEncodedForm, MAX_FORM_MB,
};
pub use guarded::{GuardedClient, NoAnswer};
pub use header_texts::header_texts;
pub use metrics::MeasuredRequestExt;
pub use ou_connect::{
    given_up_after, in_nodes_order, most_telling, NotConnected, TunnelRefused, Unreached,
};
pub use outbound_target::OutboundTarget;
pub use proxy::{
    through_the_outbound_proxy, through_the_proxies, through_twilios_proxy, ProxyConfig,
    ProxySettingError,
};
pub use request_host::{normalize_request_host, request_host};
pub use ssrf::{
    classify_ip, classify_ip_with_k8s_host, classify_ipv4, classify_ipv6, is_forbidden_hostname,
    is_private_hostname, pinned_client, pinned_client_direct, AddressTier, AllowlistEntry,
    SsrfError, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT,
};
pub use step_failure::{
    answer_too_large, not_sent, StepCaVariable, StepCertificateCheck, StepFailure, StepRequest,
};
pub use tls::{
    node_tls_config, node_tls_config_trusting, node_tls_config_with, node_tls_config_with_options,
    trusting_only, trusting_process_roots, warn_if_nothing_is_checked, with_process_roots,
    with_roots, CertificateCheck, CertificateProblem, ClientTls, NameMismatch,
    PresentedCertificate, TlsError, TlsOptions, TlsStream, TrustRoots, CHECKS_NOTHING,
};
pub use uri::encode_uri_component;
pub use user_agent::{outbound_user_agent, program_user_agent};
pub use webhook::{
    is_within_timestamp_tolerance, sign_oneuptime_webhook, sign_timestamped_v1,
    verify_sha256_signature, verify_slack_signature, verify_standard_webhook,
    verify_timestamped_v1, DEFAULT_TIMESTAMP_TOLERANCE_SECS,
};
pub use webhook_allowlist::WebhookAllowlist;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{header, HeaderMap, Method, StatusCode},
        response::IntoResponse,
        routing::get,
        Router,
    };
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use bytes::Bytes;
    use chrono::TimeZone;
    use hmac::{Hmac, Mac};
    use std::collections::BTreeMap;
    use std::future::IntoFuture;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use url::Url;

    #[test]
    fn ssrf_ipv4_ipv6_transition_and_allowlist_rules() -> Result<(), Box<dyn std::error::Error>> {
        // IPv4 Forbidden ranges & cloud IMDS
        for ip in [
            Ipv4Addr::new(0, 0, 0, 0),
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(169, 254, 169, 254),
            Ipv4Addr::new(100, 100, 100, 200),
            Ipv4Addr::new(168, 63, 129, 16),
            Ipv4Addr::new(192, 0, 0, 192),
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(255, 255, 255, 255),
        ] {
            assert_eq!(classify_ipv4(ip), AddressTier::Forbidden, "{ip}");
        }

        // IPv4 Private ranges (including GKE Autopilot Services CIDR 34.118.224.0/20)
        for ip in [
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(172, 16, 5, 4),
            Ipv4Addr::new(192, 168, 1, 1),
            Ipv4Addr::new(100, 64, 0, 1),
            Ipv4Addr::new(192, 0, 0, 1),
            Ipv4Addr::new(198, 18, 0, 1),
            Ipv4Addr::new(192, 0, 2, 1),
            Ipv4Addr::new(198, 51, 100, 1),
            Ipv4Addr::new(203, 0, 113, 1),
            Ipv4Addr::new(34, 118, 224, 0),
            Ipv4Addr::new(34, 118, 224, 1),
            Ipv4Addr::new(34, 118, 239, 255),
        ] {
            assert_eq!(classify_ipv4(ip), AddressTier::Private, "{ip}");
        }
        for ip in [
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(34, 118, 223, 255),
            Ipv4Addr::new(34, 118, 240, 0),
        ] {
            assert_eq!(classify_ipv4(ip), AddressTier::Public, "{ip}");
        }

        // IPv6 Forbidden, Transition Prefixes, Private & Public
        for s in [
            "::",
            "::1",
            "::ffff:0:10.0.0.1",
            "64:ff9b:1::1",
            "fd00:ec2::254",
            "fd20:ce::254",
            "fe80::1",
            "ff02::1",
            "::ffff:169.254.169.254",
            "64:ff9b::127.0.0.1",
            "::127.0.0.1",
            "2002:7f00:0001::1",
            // Teredo with server=8.8.8.8, inverted client=127.0.0.1 (~0x7f000001 = 0x80fffffe)
            "2001:0000:0808:0808:0000:0000:80ff:fffe",
        ] {
            let ip: Ipv6Addr = s.parse()?;
            assert_eq!(classify_ipv6(ip), AddressTier::Forbidden, "{s}");
        }
        for s in [
            "fc00::1",
            "fec0::1",
            "2001:db8::1",
            "::ffff:10.0.0.5",
            "::ffff:34.118.224.1",
        ] {
            let ip: Ipv6Addr = s.parse()?;
            assert_eq!(classify_ipv6(ip), AddressTier::Private, "{s}");
        }
        assert_eq!(
            classify_ipv6("2606:4700:4700::1111".parse()?),
            AddressTier::Public
        );

        // Policy validation, hostnames, protocols, allowlists, opaque errors
        let strict = SsrfPolicy::default();
        assert!(strict
            .validate_url_and_ips("file:///etc/passwd", &[])
            .is_err());
        assert!(strict.validate_url_and_ips("not a url", &[]).is_err());
        assert!(strict
            .validate_url_and_ips("https://localhost/x", &[])
            .is_err());
        assert!(strict
            .validate_url_and_ips("https://metadata.google.internal/", &[])
            .is_err());
        assert!(strict
            .validate_url_and_ips("https://169.254.169.254/", &[])
            .is_err());
        assert!(strict
            .validate_url_and_ips(
                "https://example.com/",
                &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]
            )
            .is_err());
        assert!(strict
            .validate_url_and_ips("https://example.com/", &[])
            .is_err());
        assert!(strict
            .validate_url_and_ips(
                "https://example.com/",
                &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]
            )
            .is_ok());

        // Allowlist overrides + private network opt-in + opaque error suppression
        let mut custom = SsrfPolicy {
            allow_private_networks: true,
            allowlist: [
                "169.254.169.254/32",
                "fd00:ec2::/32",
                "10.0.0.5",
                "2001:db8::1",
                "*.internal.corp",
                "exact.local",
                "0.0.0.0/0",
            ]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        assert!(AllowlistEntry::parse("").is_none());
        assert!(AllowlistEntry::parse("1.2.3.4/99").is_none());
        assert!(AllowlistEntry::parse("::1/200").is_none());
        assert!(AllowlistEntry::parse("notip/8").is_none());
        assert!(AllowlistEntry::parse("*.").is_none());

        assert!(custom
            .validate_url_and_ips(
                "https://api.internal.corp/hook",
                &[IpAddr::V4(Ipv4Addr::LOCALHOST)]
            )
            .is_ok());
        assert!(custom
            .validate_url_and_ips(
                "https://exact.local/hook",
                &[IpAddr::V4(Ipv4Addr::LOCALHOST)]
            )
            .is_ok());
        assert!(custom
            .validate_url_and_ips("https://[fd00:ec2::254]/", &[])
            .is_ok());

        custom.allowlist.clear();
        assert!(custom
            .validate_url_and_ips(
                "https://svc.local/",
                &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]
            )
            .is_ok());
        let opaque_block = custom.validate_url_and_ips("https://localhost/", &[]);
        assert_eq!(
            opaque_block.err().map(|e| e.to_string()),
            Some("Target could not be reached.".to_string())
        );
        // A name found at a refused address is not told from one that is not found (#17279).
        let refused = custom.validate_url_and_ips(
            "https://no-dns.example/",
            &[IpAddr::V4(Ipv4Addr::LOCALHOST)],
        );
        assert_eq!(refused, Err(SsrfError::Unreachable));
        assert_eq!(
            custom.not_found("no such host".to_string()),
            SsrfError::Unreachable
        );
        let opaque_dns = custom.validate_url_and_ips("https://no-dns.example/", &[]);
        assert_eq!(
            opaque_dns.err().map(|e| e.to_string()),
            Some("Target could not be reached.".to_string())
        );

        Ok(())
    }

    #[test]
    fn ssrf_gke_k8s_and_cloud_metadata_hardening() -> Result<(), Box<dyn std::error::Error>> {
        let strict = SsrfPolicy::default();
        let allow_private = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        let public_ip = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
        let gke_svc_ip = IpAddr::V4(Ipv4Addr::new(34, 118, 224, 1));
        let k8s_v4 = IpAddr::V4(Ipv4Addr::new(34, 118, 224, 1));
        let k8s_custom_public = IpAddr::V4(Ipv4Addr::new(198, 19, 10, 1));

        // Cloud metadata and container-host aliases are always Forbidden, even
        // when allow_private_networks is enabled.
        for host in [
            "metadata",
            "metadata.",
            "metadata.goog",
            "metadata.google.internal",
            "compute.google.internal",
            "instance-data",
            "instance-data.ec2.internal",
            "host.docker.internal",
            "gateway.docker.internal",
        ] {
            assert!(is_forbidden_hostname(host), "expected forbidden: {host}");
            assert!(!is_private_hostname(host), "not merely private: {host}");
            let url = format!("http://{host}/");
            assert!(strict.validate_url_and_ips(&url, &[public_ip]).is_err());
            assert!(allow_private
                .validate_url_and_ips(&url, &[public_ip])
                .is_err());
        }

        // Cluster DNS suffixes and single-label dotless service names are
        // Private: refused by default (even before DNS) and permitted with
        // allow_private_networks or an explicit allowlist entry.
        for host in [
            "kubernetes.default.svc.cluster.local",
            "oneuptime-postgresql.default.svc",
            "oneuptime-postgresql",
            "redis",
            "clickhouse",
        ] {
            assert!(!is_forbidden_hostname(host), "not forbidden: {host}");
            assert!(is_private_hostname(host), "expected private: {host}");
            let url = format!("http://{host}:5432/");
            assert!(
                strict.validate_url_and_ips(&url, &[]).is_err(),
                "strict must reject {host} without DNS"
            );
            assert!(
                strict.validate_url_and_ips(&url, &[public_ip]).is_err(),
                "strict must reject {host}"
            );
            assert!(
                allow_private
                    .validate_url_and_ips(&url, &[gke_svc_ip])
                    .is_ok(),
                "allow_private should permit {host}"
            );
        }

        // GKE Autopilot Services CIDR (34.118.224.0/20) is Private by default
        // and blocked by both SsrfPolicy and egress::check_address.
        assert!(strict
            .validate_url_and_ips_with_k8s_host("https://34.118.224.5/", &[], None)
            .is_err());
        assert!(strict
            .validate_url_and_ips_with_k8s_host("https://example.com/", &[gke_svc_ip], None)
            .is_err());
        assert!(allow_private
            .validate_url_and_ips_with_k8s_host("https://34.118.224.5/", &[], None)
            .is_ok());
        assert_eq!(
            egress::check_address_with_k8s_host(gke_svc_ip, true, None)
                .map(|b| b.is_private_network),
            Some(true)
        );
        assert_eq!(
            egress::check_address_with_k8s_host(gke_svc_ip, false, None),
            None
        );

        // Runtime KUBERNETES_SERVICE_HOST is ALWAYS Forbidden (even when
        // allow_private_networks is true or egress block_private is false),
        // including via IPv4-mapped IPv6, unless explicitly allowlisted.
        assert_eq!(
            classify_ip_with_k8s_host(k8s_v4, Some(k8s_v4)),
            AddressTier::Forbidden
        );
        let mapped_k8s: IpAddr = "::ffff:34.118.224.1".parse()?;
        assert_eq!(
            classify_ip_with_k8s_host(mapped_k8s, Some(k8s_v4)),
            AddressTier::Forbidden
        );
        assert!(allow_private
            .validate_url_and_ips_with_k8s_host("https://34.118.224.1/", &[], Some(k8s_v4))
            .is_err());
        assert!(allow_private
            .validate_url_and_ips_with_k8s_host("https://[::ffff:34.118.224.1]/", &[], Some(k8s_v4))
            .is_err());
        assert_eq!(
            egress::check_address_with_k8s_host(k8s_custom_public, false, Some(k8s_custom_public))
                .map(|b| b.is_private_network),
            Some(false)
        );

        let allowlisted_k8s = SsrfPolicy {
            allowlist: AllowlistEntry::parse("34.118.224.1/32")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        };
        assert!(allowlisted_k8s
            .validate_url_and_ips_with_k8s_host("https://34.118.224.1/", &[], Some(k8s_v4))
            .is_ok());

        Ok(())
    }

    #[test]
    fn proxy_routing_and_no_proxy() -> Result<(), Box<dyn std::error::Error>> {
        let mut env = BTreeMap::new();
        env.insert("http_proxy".to_string(), "http://proxy:8080".to_string());
        env.insert(
            "HTTPS_PROXY".to_string(),
            "http://user:pass@proxy:8443".to_string(),
        );
        env.insert(
            "NO_PROXY".to_string(),
            ".internal.test,exact.test:8080,10.0.0.0/8".to_string(),
        );
        env.insert("DATABASE_HOST".to_string(), "pg-primary".to_string());
        let cfg = ProxyConfig::from_map(&env);

        assert_eq!(
            way(&cfg, "https://api.github.com/repos")?.as_deref(),
            Some("http://user:pass@proxy:8443/")
        );
        assert_eq!(
            way(&cfg, "http://example.com/")?.as_deref(),
            Some("http://proxy:8080/")
        );
        // Own service hosts, k8s svc, loopback, NO_PROXY domain/port/CIDR bypass proxy
        for direct in [
            "https://pg-primary:5432/",
            "http://app.default.svc.cluster.local/",
            "http://127.0.0.1:8080/",
            "https://sub.internal.test/",
            "http://exact.test:8080/",
            "http://10.1.2.3/",
            "ftp://example.com/",
        ] {
            assert_eq!(way(&cfg, direct)?, None, "{direct}");
        }
        assert_eq!(
            way(&cfg, "http://exact.test:9090/")?.as_deref(),
            Some("http://proxy:8080/")
        );

        let mut star_env = BTreeMap::new();
        star_env.insert("ALL_PROXY".to_string(), "socks5://bad".to_string());
        star_env.insert("NO_PROXY".to_string(), "*".to_string());
        let star_cfg = ProxyConfig::from_map(&star_env);
        assert_eq!(way(&star_cfg, "https://example.com/")?, None);
        // A proxy no request can go through is no reason to go around it.
        let mut bad_scheme_env = BTreeMap::new();
        bad_scheme_env.insert("ALL_PROXY".to_string(), "socks5://bad".to_string());
        assert_eq!(
            ProxyConfig::from_map(&bad_scheme_env).proxy_for(&Url::parse("https://example.com/")?),
            Err(ProxySettingError::NotHttp)
        );
        Ok(())
    }

    /// The proxy `cfg` sends a request to `url` through.
    fn way(cfg: &ProxyConfig, url: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(cfg.proxy_for(&Url::parse(url)?)?.map(String::from))
    }

    #[test]
    fn webhook_signing_and_verification_for_all_providers() -> Result<(), Box<dyn std::error::Error>>
    {
        let body = br#"{"event":"incident.created"}"#;
        let now = 1_700_000_000;

        let sig = sign_oneuptime_webhook("sec", body);
        assert!(verify_sha256_signature("sec", body, &sig));
        assert!(!verify_sha256_signature("wrong", body, &sig));
        assert!(!verify_sha256_signature("sec", body, "bad-prefix"));
        assert!(!verify_sha256_signature("sec", body, "sha256=not-hex!"));

        let timed = sign_timestamped_v1("sec", now, body);
        assert!(verify_timestamped_v1("sec", body, &timed, now + 60, 300));
        assert!(!verify_timestamped_v1("sec", body, &timed, now + 400, 300));
        assert!(!verify_timestamped_v1("sec", body, "v1=abcd", now, 300));
        assert!(!verify_timestamped_v1(
            "sec",
            body,
            "t=1700000000",
            now,
            300
        ));

        // Slack v0
        let slack_msg = format!("v0:{now}:{}", std::str::from_utf8(body).unwrap_or(""));
        let slack_sig =
            sign_oneuptime_webhook("slack-sec", slack_msg.as_bytes()).replacen("sha256=", "v0=", 1);
        assert!(verify_slack_signature(
            "slack-sec",
            body,
            &now.to_string(),
            &slack_sig,
            now,
            300
        ));
        assert!(!verify_slack_signature(
            "slack-sec",
            body,
            "notanint",
            &slack_sig,
            now,
            300
        ));
        assert!(!verify_slack_signature(
            "slack-sec",
            body,
            &now.to_string(),
            &slack_sig,
            now + 500,
            300
        ));
        assert!(!verify_slack_signature(
            "slack-sec",
            body,
            &now.to_string(),
            "bad",
            now,
            300
        ));

        // Standard Webhooks / Svix
        let raw_key = [7u8; 32];
        let whsec = format!("whsec_{}", STANDARD.encode(raw_key));
        let mut msg = format!("msg_123.{now}.").into_bytes();
        msg.extend_from_slice(body);
        let mut m = Hmac::<sha2::Sha256>::new_from_slice(&raw_key)?;
        m.update(&msg);
        let b64 = STANDARD.encode(m.finalize().into_bytes());
        let hdr = format!("v1,badb64 v1,{b64}");
        assert!(verify_standard_webhook(
            &whsec,
            "msg_123",
            &now.to_string(),
            &hdr,
            body,
            now,
            300
        ));
        assert!(!verify_standard_webhook(
            &whsec, "msg_123", "badts", &hdr, body, now, 300
        ));
        assert!(!verify_standard_webhook(
            &whsec,
            "msg_123",
            &now.to_string(),
            &hdr,
            body,
            now + 500,
            300
        ));
        assert!(!verify_standard_webhook(
            "!!!",
            "msg_123",
            &now.to_string(),
            &hdr,
            body,
            now,
            300
        ));
        assert!(!verify_standard_webhook(
            &STANDARD.encode([1u8; 4]),
            "msg_123",
            &now.to_string(),
            &hdr,
            body,
            now,
            300
        ));
        let many_sigs = "v1,!!!bad-b64 v1,AAAA v1,BBBB v1,CCCC v1,DDDD v1,EEEE v2,ignored";
        assert!(!verify_standard_webhook(
            &whsec,
            "msg_123",
            &now.to_string(),
            many_sigs,
            body,
            now,
            300
        ));
        // > MAX_DIGESTS_PER_SIGNATURE in verify_timestamped_v1
        assert!(!verify_timestamped_v1(
            "sec",
            body,
            &format!("t={now},v1=a,v1=b,v1=c,v1=d,v1=e,v1=f,unknown=1"),
            now,
            300
        ));
        // Exercise >64-byte webhook secret for RFC 2104 key hashing branch
        let long_secret = "s".repeat(80);
        let long_sig = sign_oneuptime_webhook(&long_secret, body);
        assert!(verify_sha256_signature(&long_secret, body, &long_sig));
        // Non-matching CIDR + unparseable CIDR entry in NO_PROXY
        let cidr_proxy = ProxyConfig {
            http_proxy: Some("http://proxy.internal:3128".to_string()),
            no_proxy: vec!["10.0.0.0/8".to_string(), "bad/cidr/entry".to_string()],
            ..ProxyConfig::default()
        };
        assert_eq!(
            way(&cidr_proxy, "http://192.168.1.5/")?.as_deref(),
            Some("http://proxy.internal:3128/")
        );
        Ok(())
    }

    #[test]
    fn standard_webhook_checks_only_v1_signatures() -> Result<(), Box<dyn std::error::Error>> {
        // StandardWebhookSignature.verify: the header holds space-separated "<version>,<sig>"
        // entries and only "v1" ones are compared, so an entry of another version (such as
        // the asymmetric "v1a") is passed over, and never accepted, even with the right digest.
        let raw_key = [9u8; 32];
        let secret = format!("whsec_{}", STANDARD.encode(raw_key));
        let body = br#"{"type":"email.delivered"}"#;
        let now: i64 = 1_700_000_000;
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&raw_key)?;
        mac.update(format!("msg_2.{now}.").as_bytes());
        mac.update(body);
        let digest = STANDARD.encode(mac.finalize().into_bytes());
        let ts = now.to_string();

        let with_v1 = format!("v1a,{digest} v1,{digest}");
        assert!(verify_standard_webhook(
            &secret, "msg_2", &ts, &with_v1, body, now, 300
        ));
        let other_version_only = format!("v1a,{digest} v2,{digest}");
        assert!(!verify_standard_webhook(
            &secret,
            "msg_2",
            &ts,
            &other_version_only,
            body,
            now,
            300
        ));
        Ok(())
    }

    #[tokio::test]
    async fn pinned_client_retries_blocks_redirects_and_caps_response_size(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Test Retry-After parsing and backoff math
        let now = chrono::Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .ok_or("ts")?;
        assert_eq!(
            parse_retry_after("3", now, Duration::from_secs(10)),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            parse_retry_after("99", now, Duration::from_secs(10)),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            parse_retry_after(
                "Thu, 01 Jan 2026 00:00:05 +0000",
                now,
                Duration::from_secs(10)
            ),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            parse_retry_after("invalid-date", now, Duration::from_secs(10)),
            None
        );
        assert_eq!(
            backoff_delay(Duration::from_millis(10), Duration::from_millis(50), 2),
            Duration::from_millis(40)
        );
        assert!(is_retryable_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(!is_retryable_status(StatusCode::OK));

        // Spin up local Axum server on 127.0.0.1 to test DNS pinning, retries, redirect refusal, size cap
        let hits = Arc::new(AtomicU32::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = Router::new()
            .route(
                "/flaky",
                get(move || {
                    let c = Arc::clone(&hits_clone);
                    async move {
                        if c.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                [(header::RETRY_AFTER, "0")],
                                "retry",
                            )
                                .into_response()
                        } else {
                            (StatusCode::OK, "ok-after-retry").into_response()
                        }
                    }
                }),
            )
            .route(
                "/redirect",
                get(|| async {
                    (StatusCode::FOUND, [(header::LOCATION, "/flaky")]).into_response()
                }),
            )
            .route("/large", get(|| async { "X".repeat(2048) }));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server_task = tokio::spawn(axum::serve(listener, app).into_future());

        let policy = SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("pinned.test".to_string())],
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig {
            max_attempts: 3,
            base_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(50),
            request_timeout: Duration::from_secs(5),
            max_response_bytes: 256,
        };

        // 1. Pinned DNS resolution to 127.0.0.1 + retry on 503 with Retry-After: 0
        let resp = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &format!("http://pinned.test:{port}/flaky"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            Some(Bytes::new()),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.body, Bytes::from_static(b"ok-after-retry"));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // 2. Redirects are NOT followed
        let redir = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &format!("http://pinned.test:{port}/redirect"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await?;
        assert_eq!(redir.status, StatusCode::FOUND);

        // 3. Oversized body is refused
        let too_big = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &format!("http://pinned.test:{port}/large"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await;
        assert!(matches!(
            too_big,
            Err(HttpClientError::ResponseTooLarge { .. })
        ));

        // 4. A client that takes no proxy finds the name it is pinned to and no other.
        let pinned = pinned_client_direct(
            trusting_process_roots(reqwest::Client::builder()),
            "allowed.test",
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        )
        .build()?;
        let answered = pinned.get(format!("http://allowed.test:{port}/large"));
        assert!(answered.send().await.is_ok());
        let wrong_name = pinned.get(format!("http://evil.test:{port}/large"));
        assert!(wrong_name
            .send()
            .await
            .is_err_and(|error| error.is_connect()));

        // 5. Additional edge coverage: RetryConfig::default, 503 without Retry-After (backoff),
        // chunked body exceeding max_response_bytes, transport error, IPv6 classify_ip,
        // custom cluster domain proxy, CIDR no_proxy miss, missing-host URL, and >5 webhook digests.
        let def = RetryConfig::default();
        assert_eq!(def.max_attempts, 3);
        assert_eq!(
            classify_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            AddressTier::Forbidden
        );
        assert!(AllowlistEntry::parse("::/0")
            .is_some_and(|e| e.matches_ip(IpAddr::V6(Ipv6Addr::LOCALHOST))));
        let data_policy = SsrfPolicy {
            allowed_protocols: vec!["data".to_string()],
            ..SsrfPolicy::default()
        };
        assert!(data_policy
            .validate_url_and_ips("data:text/plain,hi", &[])
            .is_err());

        let proxy_cfg = ProxyConfig::from_map(&std::collections::BTreeMap::from([
            (
                "HTTPS_PROXY".to_string(),
                "http://proxy.corp:8080".to_string(),
            ),
            ("NO_PROXY".to_string(), "10.0.0.0/8".to_string()),
            // As the Helm chart sets it on a cluster with a domain of its own.
            (
                "SERVER_APP_HOSTNAME".to_string(),
                "oneuptime-app.ns.svc.custom.local".to_string(),
            ),
        ]));
        assert_eq!(
            way(&proxy_cfg, "https://[2606:4700:4700::1111]/")?.as_deref(),
            Some("http://proxy.corp:8080/")
        );
        assert_eq!(way(&proxy_cfg, "https://svc.ns.svc.custom.local/")?, None);

        assert!(!verify_timestamped_v1(
            "secret",
            b"body",
            "t=100,v1=aa,v1=bb,v1=cc,v1=dd,v1=ee,v1=ff",
            100,
            300
        ));
        assert!(!verify_standard_webhook(
            "whsec_MDEyMzQ1Njc4OWFiY2RlZg==",
            "msg",
            "100",
            "v1,AAAA",
            b"body",
            100,
            300
        ));

        let streamed_hits = Arc::new(AtomicU32::new(0));
        let streamed_hits_c = Arc::clone(&streamed_hits);
        let extra_app = Router::new().route(
            "/backoff",
            get(move || {
                let c = Arc::clone(&streamed_hits_c);
                async move {
                    if c.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::BAD_GATEWAY, "retry-without-header").into_response()
                    } else {
                        (StatusCode::OK, "ok").into_response()
                    }
                }
            }),
        );
        let extra_listener = TcpListener::bind("127.0.0.1:0").await?;
        let extra_port = extra_listener.local_addr()?.port();
        let extra_task = tokio::spawn(axum::serve(extra_listener, extra_app).into_future());

        let backoff_resp = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &format!("http://pinned.test:{extra_port}/backoff"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await?;
        assert_eq!(backoff_resp.status, StatusCode::OK);
        extra_task.abort();

        // Raw chunked response without Content-Length exceeding max_response_bytes
        let raw_listener = TcpListener::bind("127.0.0.1:0").await?;
        let raw_port = raw_listener.local_addr()?.port();
        let raw_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let (mut sock, _) = raw_listener.accept().await?;
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await?;
            let chunk1 = "A".repeat(150);
            let chunk2 = "B".repeat(200);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{chunk1}\r\n{:x}\r\n{chunk2}\r\n0\r\n\r\n",
                chunk1.len(),
                chunk2.len()
            );
            sock.write_all(resp.as_bytes()).await
        });
        let chunked_err = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &format!("http://pinned.test:{raw_port}/chunked-big"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await;
        assert!(matches!(
            chunked_err,
            Err(HttpClientError::ResponseTooLarge { .. })
        ));
        tokio::time::timeout(Duration::from_secs(20), raw_task).await???;
        // Transport error against a closed port
        let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let closed_port = closed_listener.local_addr()?.port();
        drop(closed_listener);
        let transport_err = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &format!("http://pinned.test:{closed_port}/down"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await;
        assert!(matches!(transport_err, Err(HttpClientError::Transport(_))));

        // Direct IP literal URL skips DNS resolver pinning (client.rs:125 false branch)
        let ip_policy = SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let ip_resp = send_pinned_request(
            &ip_policy,
            &retry,
            Method::GET,
            &format!("http://127.0.0.1:{port}/flaky"),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            HeaderMap::new(),
            None,
        )
        .await?;
        assert_eq!(ip_resp.status, StatusCode::OK);

        server_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn cluster_key_enforces_shipped_refusal_uri_encoding_and_no_redirects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(is_shipped_secret_value(None));
        assert!(is_shipped_secret_value(Some("")));
        assert!(is_shipped_secret_value(Some("   ")));
        assert!(is_shipped_secret_value(Some("secret")));
        assert!(is_shipped_secret_value(Some(" secret ")));
        assert!(is_shipped_secret_value(Some(
            "please-change-this-to-random-value"
        )));
        assert!(!is_shipped_secret_value(Some("prod-key+1/2=3")));

        assert_eq!(
            encode_cluster_key_header_value("secret"),
            Err(ClusterKeyError::ShippedOrEmpty)
        );
        assert_eq!(
            encode_cluster_key_header_value("k+1/2=?& -_.!~*'()"),
            Ok("k%2B1%2F2%3D%3F%26%20-_.!~*'()".to_string())
        );

        let seen_header: Arc<tokio::sync::Mutex<Option<String>>> =
            Arc::new(tokio::sync::Mutex::new(None));
        let seen_c = Arc::clone(&seen_header);
        let redirect_hits = Arc::new(AtomicU32::new(0));
        let redirect_hits_c = Arc::clone(&redirect_hits);

        let app = Router::new()
            .route(
                "/ok",
                axum::routing::post(move |headers: HeaderMap| {
                    let s = Arc::clone(&seen_c);
                    async move {
                        let val = headers
                            .get(CLUSTER_KEY_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .map(ToString::to_string);
                        *s.lock().await = val;
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/redir",
                axum::routing::post(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "/stolen")],
                        "redirect",
                    )
                }),
            )
            .route(
                "/stolen",
                axum::routing::post(move || {
                    let h = Arc::clone(&redirect_hits_c);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx_srv, rx_srv) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx_srv.await;
                })
                .await;
        });

        // Prove `/stolen` detector increments on direct call, then reset before redirect test
        let payload = serde_json::json!({"ok": true});
        post_internal_with_cluster_key(
            &format!("http://{addr}/stolen"),
            None,
            &payload,
            Duration::from_secs(5),
        )
        .await?;
        assert_eq!(redirect_hits.swap(0, Ordering::SeqCst), 1);
        post_internal_with_cluster_key(
            &format!("http://{addr}/ok"),
            Some("my+secret/key=1"),
            &payload,
            Duration::from_secs(5),
        )
        .await?;
        assert_eq!(
            seen_header.lock().await.as_deref(),
            Some("my%2Bsecret%2Fkey%3D1")
        );

        // None omits the header
        post_internal_with_cluster_key(
            &format!("http://{addr}/ok"),
            None,
            &payload,
            Duration::from_secs(5),
        )
        .await?;
        assert_eq!(seen_header.lock().await.as_deref(), None);

        // Shipped secret refused before hitting the wire
        assert_eq!(
            post_internal_with_cluster_key(
                &format!("http://{addr}/ok"),
                Some("please-change-this-to-random-value"),
                &payload,
                Duration::from_secs(5),
            )
            .await,
            Err(ClusterKeyError::ShippedOrEmpty)
        );

        // 302 redirect is NOT followed (header never leaks)
        assert_eq!(
            post_internal_with_cluster_key(
                &format!("http://{addr}/redir"),
                Some("prod-random-key"),
                &payload,
                Duration::from_secs(5),
            )
            .await,
            Err(ClusterKeyError::UpstreamStatus(302))
        );
        assert_eq!(redirect_hits.load(Ordering::SeqCst), 0);

        // Transport error on closed port
        let closed = TcpListener::bind("127.0.0.1:0").await?;
        let closed_addr = closed.local_addr()?;
        drop(closed);
        assert!(matches!(
            post_internal_with_cluster_key(
                &format!("http://{closed_addr}/ok"),
                Some("prod-random-key"),
                &payload,
                Duration::from_secs(2),
            )
            .await,
            Err(ClusterKeyError::Transport(_))
        ));

        let _ = tx_srv.send(());
        let _ = tokio::time::timeout(Duration::from_secs(20), srv).await?;
        Ok(())
    }

    #[test]
    fn webhook_timestamp_overflow_and_negative_tolerance_never_panic_or_bypass(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = 1_700_000_000_i64;
        let body = br#"{"event":"alert"}"#;
        let secret = "whsec_dGVzdC1zZWNyZXQtMTIzNDU2Nzg5MDEyMzQ1Ng==";

        assert!(is_within_timestamp_tolerance(now, now, 0));
        assert!(is_within_timestamp_tolerance(now, now + 300, 300));
        assert!(is_within_timestamp_tolerance(now, now - 300, 300));
        assert!(!is_within_timestamp_tolerance(now, now + 301, 300));
        assert!(!is_within_timestamp_tolerance(now, now, -1));
        assert!(!is_within_timestamp_tolerance(now, now, i64::MIN));

        for bad_ts in [
            i64::MIN,
            i64::MAX,
            now.wrapping_sub(i64::MIN),
            now.wrapping_add(i64::MIN),
            0_i64,
        ] {
            assert!(!is_within_timestamp_tolerance(now, bad_ts, 300));

            let timed = sign_timestamped_v1("sec", bad_ts, body);
            assert!(
                !verify_timestamped_v1("sec", body, &timed, now, 300),
                "verify_timestamped_v1 accepted {bad_ts}"
            );

            let ts_str = bad_ts.to_string();
            let mut slack_msg = format!("v0:{ts_str}:").into_bytes();
            slack_msg.extend_from_slice(body);
            let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(b"slack-sec")?;
            mac.update(&slack_msg);
            let slack_sig = format!("v0={}", hex::encode(mac.finalize().into_bytes()));
            assert!(
                !verify_slack_signature("slack-sec", body, &ts_str, &slack_sig, now, 300),
                "verify_slack_signature accepted {bad_ts}"
            );

            let raw_key = STANDARD.decode("dGVzdC1zZWNyZXQtMTIzNDU2Nzg5MDEyMzQ1Ng==")?;
            let mut std_msg = format!("msg_1.{ts_str}.").into_bytes();
            std_msg.extend_from_slice(body);
            let mut std_mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&raw_key)?;
            std_mac.update(&std_msg);
            let std_sig = format!("v1,{}", STANDARD.encode(std_mac.finalize().into_bytes()));
            assert!(
                !verify_standard_webhook(secret, "msg_1", &ts_str, &std_sig, body, now, 300),
                "verify_standard_webhook accepted {bad_ts}"
            );
        }

        // Negative tolerance must reject even an exact timestamp match.
        let exact = sign_timestamped_v1("sec", now, body);
        assert!(!verify_timestamped_v1("sec", body, &exact, now, -5));
        Ok(())
    }

    #[test]
    fn no_proxy_handles_ipv6_brackets_and_rejects_invalid_ports(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let env = BTreeMap::from([
            ("HTTP_PROXY".to_string(), "http://proxy.corp:3128".to_string()),
            ("HTTPS_PROXY".to_string(), "http://proxy.corp:3128".to_string()),
            (
                "NO_PROXY".to_string(),
                "[fd00::1]:8080, [fd00::2], 2001:db8::5, badport.example:notaport, zeroport.example:0, emptyport.example:, goodport.example:8443".to_string(),
            ),
        ]);
        let cfg = ProxyConfig::from_map(&env);

        let proxy = Some("http://proxy.corp:3128/");

        // Bracketed IPv6 with port matches ONLY that port.
        assert_eq!(way(&cfg, "http://[fd00::1]:8080/a")?, None);
        assert_eq!(way(&cfg, "http://[fd00::1]:9090/a")?.as_deref(), proxy);

        // Bracketed IPv6 without port matches any port (and expanded IPv6 equivalence).
        assert_eq!(way(&cfg, "http://[fd00::2]:1234/a")?, None);
        assert_eq!(way(&cfg, "https://[fd00:0::2]/a")?, None);

        // Bare IPv6 without brackets matches any port.
        assert_eq!(way(&cfg, "https://[2001:db8::5]:443/a")?, None);

        // Invalid / zero / empty port entries must NOT silently match all ports.
        for url in [
            "http://badport.example:80/",
            "https://badport.example:443/",
            "http://zeroport.example:80/",
            "http://emptyport.example:80/",
        ] {
            assert_eq!(
                way(&cfg, url)?.as_deref(),
                proxy,
                "expected proxy for malformed NO_PROXY entry on {url}"
            );
        }

        // Valid host:port matches only the specified port.
        assert_eq!(way(&cfg, "https://goodport.example:8443/")?, None);
        assert_eq!(
            way(&cfg, "https://goodport.example:443/")?.as_deref(),
            proxy
        );
        Ok(())
    }
}
