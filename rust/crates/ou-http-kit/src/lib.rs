//! Shared SSRF-safe HTTP client, proxy routing, retry/backoff, and webhook
//! HMAC signing/verification kit (`ou-http-kit`).

pub mod client;
pub mod proxy;
pub mod ssrf;
pub mod webhook;

pub use client::{
    backoff_delay, is_retryable_status, parse_retry_after, send_pinned_request, BoundedResponse,
    HttpClientError, RetryConfig, WEBHOOK_MAX_RESPONSE_BYTES,
};
pub use proxy::{format_proxy_tunnel_refusal, ProxyConfig};
pub use ssrf::{
    classify_ip, classify_ipv4, classify_ipv6, is_forbidden_hostname, AddressTier, AllowlistEntry,
    PinnedDnsResolver, SsrfError, SsrfPolicy,
};
pub use webhook::{
    sign_oneuptime_webhook, sign_timestamped_v1, verify_sha256_signature, verify_slack_signature,
    verify_standard_webhook, verify_timestamped_v1, DEFAULT_TIMESTAMP_TOLERANCE_SECS,
};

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
    use std::collections::BTreeMap;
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

        // IPv4 Private ranges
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
        ] {
            assert_eq!(classify_ipv4(ip), AddressTier::Private, "{ip}");
        }
        assert_eq!(
            classify_ipv4(Ipv4Addr::new(8, 8, 8, 8)),
            AddressTier::Public
        );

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
        for s in ["fc00::1", "fec0::1", "2001:db8::1", "::ffff:10.0.0.5"] {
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
        let opaque_dns = custom.validate_url_and_ips("https://no-dns.example/", &[]);
        assert_eq!(
            opaque_dns.err().map(|e| e.to_string()),
            Some("Target could not be reached.".to_string())
        );

        Ok(())
    }

    #[test]
    fn proxy_routing_no_proxy_and_refusal_formatting() -> Result<(), Box<dyn std::error::Error>> {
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
            cfg.proxy_for(&Url::parse("https://api.github.com/repos")?),
            Some("http://user:pass@proxy:8443")
        );
        assert_eq!(
            cfg.proxy_for(&Url::parse("http://example.com/")?),
            Some("http://proxy:8080")
        );
        // Own service hosts, k8s svc, loopback, NO_PROXY domain/port/CIDR bypass proxy
        assert_eq!(
            cfg.proxy_for(&Url::parse("https://pg-primary:5432/")?),
            None
        );
        assert_eq!(
            cfg.proxy_for(&Url::parse("http://app.default.svc.cluster.local/")?),
            None
        );
        assert_eq!(cfg.proxy_for(&Url::parse("http://127.0.0.1:8080/")?), None);
        assert_eq!(
            cfg.proxy_for(&Url::parse("https://sub.internal.test/")?),
            None
        );
        assert_eq!(cfg.proxy_for(&Url::parse("http://exact.test:8080/")?), None);
        assert_eq!(
            cfg.proxy_for(&Url::parse("http://exact.test:9090/")?),
            Some("http://proxy:8080")
        );
        assert_eq!(cfg.proxy_for(&Url::parse("http://10.1.2.3/")?), None);
        assert_eq!(cfg.proxy_for(&Url::parse("ftp://example.com/")?), None);

        let mut star_env = BTreeMap::new();
        star_env.insert("ALL_PROXY".to_string(), "socks5://bad".to_string());
        star_env.insert("NO_PROXY".to_string(), "*".to_string());
        let star_cfg = ProxyConfig::from_map(&star_env);
        assert_eq!(
            star_cfg.proxy_for(&Url::parse("https://example.com/")?),
            None
        );
        let mut bad_scheme_env = BTreeMap::new();
        bad_scheme_env.insert("ALL_PROXY".to_string(), "socks5://bad".to_string());
        assert_eq!(
            ProxyConfig::from_map(&bad_scheme_env).proxy_for(&Url::parse("https://example.com/")?),
            None
        );

        let msg_407 = format_proxy_tunnel_refusal("api.github.com:443", 407);
        assert!(msg_407.contains("407") && msg_407.contains("HTTPS_PROXY"));
        let msg_403 = format_proxy_tunnel_refusal("api.github.com:443", 403);
        assert!(msg_403.contains("403") && msg_403.contains("api.github.com:443"));
        Ok(())
    }

    #[test]
    fn webhook_signing_and_verification_for_all_providers() {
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
        use hmac::{Hmac, Mac};
        let mac = Hmac::<sha2::Sha256>::new_from_slice(&raw_key).ok();
        if let Some(mut m) = mac {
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
            assert!(!verify_standard_webhook(
                &whsec,
                "msg_123",
                &now.to_string(),
                "v2,ignored",
                body,
                now,
                300
            ));
        }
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
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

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

        // 4. PinnedDnsResolver rejects unexpected hostnames
        use reqwest::dns::Resolve as _;
        let resolver =
            PinnedDnsResolver::new("allowed.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let wrong_name: reqwest::dns::Name = "evil.test".parse()?;
        assert!(resolver.resolve(wrong_name).await.is_err());

        server_task.abort();
        Ok(())
    }
}
