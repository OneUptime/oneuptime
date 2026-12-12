//! Deep end-to-end tests for `ou_frontend_host::tls`, `ou_frontend_host::ingress`,
//! and live HTTP/HTTPS listeners in `ou_frontend_host::lib`.

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use axum::routing::{delete, get, post};
use axum::Router;
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_config::EnvSource;
use ou_frontend_host::ingress::{
    accepted_encodings, apply_static_asset_headers, classify_ingress_route,
    classify_realtime_routing, content_type_for_path, gzip_bytes_level5, is_no_log_credential_url,
    is_primary_host, is_status_page_micro_cache_eligible, is_valid_request_id,
    maybe_gzip_response_body, parse_upstream_cache_ttl, resolve_compressible_file,
    serve_precompressed_file, static_asset_cache_key, upstream_unavailable_response, CacheStatus,
    CachedStaticAsset, MicroCacheKey, PrecompressedEncoding, RealtimeRouting, StaticAssetCache,
    StatusPageMicroCache, UpstreamTarget, BODY_LIMIT_16_MIB, BODY_LIMIT_4_MIB, BODY_LIMIT_50_MIB,
};
use ou_frontend_host::tls::{
    acme_dns01_record_name, acme_dns01_txt_value, certificate_covers_host, compile_certified_key,
    fetch_certificates_ndjson, generate_self_signed_placeholder, generate_self_signed_with_window,
    is_valid_cert_domain, named_group_display, parse_certificate_ndjson, parse_pem_blocks,
    parse_proxy_protocol, parse_ssl_ecdh_curve, parse_x509_der, summarize_tls_policy,
    validate_own_cert_files, validate_own_cert_pem, AcmeChallengeStore, AcmeClient, AcmeConfig,
    AcmeOrderDecision, CertFindingLevel, CertificateSource, CertificateSyncResult, CidrEntry,
    CloudflareDns01Provider, Dns01Provider, IngressReadiness, KeyExchangeGroup, ListenerRole,
    ListenerTopology, NdjsonCertRecord, ParsedX509Info, ProxyProtocolVersion, Route53Dns01Provider,
    SniCertResolver, TlsError, TlsPolicy, TlsProtocolPolicy, TrustedProxyAllowlist,
    MAXIMUM_CERT_FILE_BYTES, NAMED_GROUP_SECP384R1_MLKEM1024, SECP384R1MLKEM1024, SECP521R1,
};
use ou_frontend_host::{
    build_ingress_router, build_otlp_grpc_h2c_router, FrontendHostServer, FrontendHostState,
    IngressConfig,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, NamedGroup, SignatureScheme};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_rustls::TlsConnector;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct AcceptAnyCertForTest;

impl ServerCertVerifier for AcceptAnyCertForTest {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::ED25519,
        ]
    }
}

#[derive(Debug)]
struct MockDns01Provider {
    verify_result: bool,
    deleted: Arc<AtomicUsize>,
}

#[async_trait]
impl Dns01Provider for MockDns01Provider {
    async fn create_txt_record(&self, _domain: &str, _txt_value: &str) -> Result<String, TlsError> {
        Ok("rec-mock-1".to_string())
    }

    async fn verify_txt_record(&self, _domain: &str, _txt_value: &str) -> Result<bool, TlsError> {
        Ok(self.verify_result)
    }

    async fn delete_txt_record(&self, _domain: &str, _record_id: &str) -> Result<(), TlsError> {
        self.deleted.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn tls_policy_pqc_groups_and_custom_kx_exchange() -> TestResult {
    // Protocol policy edge cases
    assert_eq!(
        TlsProtocolPolicy::parse_env(Some("")).0,
        TlsProtocolPolicy::Tls12And13
    );
    assert_eq!(
        TlsProtocolPolicy::parse_env(Some("TLSv1.3")).0,
        TlsProtocolPolicy::Tls13Only
    );
    assert_eq!(
        TlsProtocolPolicy::parse_env(Some("TLSv1.2 TLSv1.3")).0,
        TlsProtocolPolicy::Tls12And13
    );
    assert!(TlsProtocolPolicy::parse_env(Some("TLSv1.1")).1.is_some());
    assert!(TlsProtocolPolicy::parse_env(Some("TLSv1.0 TLSv1.2"))
        .1
        .is_some());
    assert!(TlsProtocolPolicy::parse_env(Some("TLSv1.2")).1.is_some());

    // Curve parsing edge cases (all aliases, whitespace rejection, empty/bad names)
    let (all_groups, warn) = parse_ssl_ecdh_curve(Some(
        "X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024:X25519:prime256v1:secp384r1:secp521r1",
    ));
    assert!(warn.is_none());
    assert_eq!(all_groups.len(), 7);
    assert!(KeyExchangeGroup::parse("P-256").is_some());
    assert!(KeyExchangeGroup::parse("P-384").is_some());
    assert!(KeyExchangeGroup::parse("P-521").is_some());
    assert!(KeyExchangeGroup::parse("X25519MLKEM768").is_some());

    let (fallback_ws, warn_ws) = parse_ssl_ecdh_curve(Some("X25519 ; drop"));
    assert!(warn_ws.is_some());
    assert_eq!(fallback_ws, KeyExchangeGroup::DEFAULT_ORDER);

    let (fallback_unknown, warn_unk) = parse_ssl_ecdh_curve(Some("unknown_curve"));
    assert!(warn_unk.is_some());
    assert_eq!(fallback_unknown, KeyExchangeGroup::DEFAULT_ORDER);

    // Exercise custom kx group implementations directly (SECP384R1MLKEM1024 KEM & SECP521R1 DH)
    assert_eq!(SECP384R1MLKEM1024.name(), NAMED_GROUP_SECP384R1_MLKEM1024);
    let _ = SECP384R1MLKEM1024.fips();
    let client_pqc = SECP384R1MLKEM1024.start()?;
    assert_eq!(client_pqc.group(), NAMED_GROUP_SECP384R1_MLKEM1024);
    let server_pqc = SECP384R1MLKEM1024.start_and_complete(client_pqc.pub_key())?;
    let client_ss = client_pqc.complete(&server_pqc.pub_key)?;
    assert_eq!(client_ss.secret_bytes(), server_pqc.secret.secret_bytes());
    let alice_bad = SECP384R1MLKEM1024.start()?;
    assert!(alice_bad.complete(&[1, 2, 3]).is_err());

    assert_eq!(SECP521R1.name(), NamedGroup::secp521r1);
    let alice_521 = SECP521R1.start()?;
    let bob_521 = SECP521R1.start()?;
    let bob_521_pub = bob_521.pub_key().to_vec();
    let alice_521_pub = alice_521.pub_key().to_vec();
    let ss1 = alice_521.complete(&bob_521_pub)?;
    let ss2 = bob_521.complete(&alice_521_pub)?;
    assert_eq!(ss1.secret_bytes(), ss2.secret_bytes());
    let bad_521 = SECP521R1.start()?;
    assert!(bad_521.complete(&[0u8; 4]).is_err());

    // Named group display & policy summary
    for g in [
        NamedGroup::X25519MLKEM768,
        NamedGroup::secp256r1MLKEM768,
        NAMED_GROUP_SECP384R1_MLKEM1024,
        NamedGroup::X25519,
        NamedGroup::secp256r1,
        NamedGroup::secp384r1,
        NamedGroup::secp521r1,
        NamedGroup::Unknown(0x9999),
    ] {
        assert!(!named_group_display(g).is_empty());
    }
    let pol = TlsPolicy::from_env_values(Some("TLSv1.3"), Some("X25519"), Some("off"));
    assert!(!pol.http2_enabled);
    let summary = summarize_tls_policy(&pol);
    assert_eq!(summary.get("http2").map(String::as_str), Some("false"));

    Ok(())
}

#[test]
fn x509_own_cert_validation_findings_and_sni_resolver() -> TestResult {
    let now = Utc::now();

    // Valid 90-day cert + IP SAN + wildcard SAN
    let valid = generate_self_signed_with_window(
        "oneuptime.example.com",
        &["oneuptime.example.com"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(90),
    )?;
    let val = validate_own_cert_pem(
        &valid.certificate_pem,
        &valid.private_key_pem,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(val.is_servable());
    assert!(val.has_finding("own-certificate-valid"));
    assert!(val.findings.iter().all(|f| f.level == CertFindingLevel::Ok));
    assert!(val.expires_at.is_some());

    // Verify PEM parsing & X.509 DER fields
    let blocks = parse_pem_blocks(&valid.certificate_pem);
    assert_eq!(blocks.len(), 1);
    let der = blocks[0].1.as_ref().map_err(|e| e.to_string())?;
    let info = parse_x509_der(der)?;
    assert!(!info.issuer_display().is_empty());
    assert!(!info.covered_names().is_empty());
    assert!(certificate_covers_host(&info, "oneuptime.example.com"));
    assert!(!certificate_covers_host(&info, "other.example.com"));

    // IPv4 and IPv6 SAN certificates
    let ip4_cert = generate_self_signed_placeholder("127.0.0.1")?;
    assert!(validate_own_cert_pem(
        &ip4_cert.certificate_pem,
        &ip4_cert.private_key_pem,
        "127.0.0.1",
        "tls.crt",
        "tls.key",
        now
    )
    .is_servable());
    let ip6_cert = generate_self_signed_placeholder("[::1]")?;
    assert!(validate_own_cert_pem(
        &ip6_cert.certificate_pem,
        &ip6_cert.private_key_pem,
        "[::1]",
        "tls.crt",
        "tls.key",
        now
    )
    .is_servable());

    // Wildcard SAN matching rules
    let wild_info = ParsedX509Info {
        not_before: now - ChronoDuration::days(1),
        not_after: now + ChronoDuration::days(30),
        issuer_org: None,
        issuer_cn: Some("Test CA".to_string()),
        subject_cn: Some("fallback.example.com".to_string()),
        san_dns_names: vec!["*.acme.test".to_string()],
        san_ip_addrs: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    };
    assert_eq!(wild_info.issuer_display(), "Test CA");
    assert!(certificate_covers_host(&wild_info, "status.acme.test"));
    assert!(!certificate_covers_host(&wild_info, "a.b.acme.test"));
    assert!(!certificate_covers_host(&wild_info, "acme.test"));
    assert!(certificate_covers_host(&wild_info, "127.0.0.1"));

    // CN fallback when SANs are empty
    let cn_only = ParsedX509Info {
        not_before: now - ChronoDuration::days(1),
        not_after: now + ChronoDuration::days(30),
        issuer_org: None,
        issuer_cn: None,
        subject_cn: Some("cn-only.test".to_string()),
        san_dns_names: Vec::new(),
        san_ip_addrs: Vec::new(),
    };
    assert_eq!(cn_only.issuer_display(), "an unnamed issuer");
    assert!(certificate_covers_host(&cn_only, "cn-only.test"));
    assert_eq!(cn_only.covered_names(), vec!["cn-only.test".to_string()]);

    // Expired cert
    let expired = generate_self_signed_with_window(
        "oneuptime.example.com",
        &["oneuptime.example.com"],
        now - ChronoDuration::days(10),
        now - ChronoDuration::days(1),
    )?;
    let exp_res = validate_own_cert_pem(
        &expired.certificate_pem,
        &expired.private_key_pem,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!exp_res.is_servable());
    assert!(exp_res.has_finding("own-certificate-expired"));

    // Not-yet-valid cert
    let future = generate_self_signed_with_window(
        "oneuptime.example.com",
        &["oneuptime.example.com"],
        now + ChronoDuration::days(5),
        now + ChronoDuration::days(35),
    )?;
    let fut_res = validate_own_cert_pem(
        &future.certificate_pem,
        &future.private_key_pem,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!fut_res.is_servable());
    assert!(fut_res.has_finding("own-certificate-not-yet-valid"));

    // Expiring soon warning (<= 14d, still servable!)
    let soon = generate_self_signed_with_window(
        "oneuptime.example.com",
        &["oneuptime.example.com"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(7),
    )?;
    let soon_res = validate_own_cert_pem(
        &soon.certificate_pem,
        &soon.private_key_pem,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(soon_res.is_servable());
    assert!(soon_res
        .findings
        .iter()
        .any(|f| f.level == CertFindingLevel::Warn));

    // Wrong hostname
    let wrong_name = validate_own_cert_pem(
        &valid.certificate_pem,
        &valid.private_key_pem,
        "different.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!wrong_name.is_servable());
    assert!(wrong_name.has_finding("own-certificate-wrong-name"));

    // Key mismatch (cert from valid, key from another)
    let other = generate_self_signed_placeholder("other.example.com")?;
    let mismatch = validate_own_cert_pem(
        &valid.certificate_pem,
        &other.private_key_pem,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!mismatch.is_servable());
    assert!(mismatch.has_finding("own-certificate-key-mismatch"));

    // Leaf not first (intermediate/other cert before leaf)
    let reversed_chain = format!("{}\n{}", other.certificate_pem, valid.certificate_pem);
    let not_first = validate_own_cert_pem(
        &reversed_chain,
        &valid.private_key_pem,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!not_first.is_servable());
    assert!(not_first.has_finding("own-certificate-not-first"));

    // Encrypted passphrase private key
    let enc_key =
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n";
    let pass_res = validate_own_cert_pem(
        &valid.certificate_pem,
        enc_key,
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!pass_res.is_servable());
    assert!(pass_res.has_finding("own-certificate-key-passphrase"));

    // Corrupted cert / empty PEM
    let bad_pem = validate_own_cert_pem(
        "not-pem",
        "not-key",
        "oneuptime.example.com",
        "tls.crt",
        "tls.key",
        now,
    );
    assert!(!bad_pem.is_servable());
    assert!(compile_certified_key("not-pem", "not-key").is_err());

    // File validation: missing file, oversized (> 1 MiB), valid file, and SniCertResolver hot-reload
    let dir = tempdir()?;
    let cert_path = dir.path().join("tls.crt");
    let key_path = dir.path().join("tls.key");
    let missing_res = validate_own_cert_files(&cert_path, &key_path, "oneuptime.example.com", now);
    assert!(!missing_res.is_servable());

    let big_path = dir.path().join("big.crt");
    std::fs::write(
        &big_path,
        vec![b'A'; (MAXIMUM_CERT_FILE_BYTES + 16) as usize],
    )?;
    std::fs::write(&key_path, &valid.private_key_pem)?;
    let big_res = validate_own_cert_files(&big_path, &key_path, "oneuptime.example.com", now);
    assert!(!big_res.is_servable());

    std::fs::write(&cert_path, &valid.certificate_pem)?;
    let sni = SniCertResolver::new("oneuptime.example.com")?;
    assert!(!sni.has_own_cert());
    let ok_reload = sni.reload_own_cert_from_files(&cert_path, &key_path, now);
    assert!(ok_reload.is_servable());
    assert!(sni.has_own_cert());

    // Bad reload MUST keep existing valid own cert active!
    std::fs::write(&cert_path, "corrupt")?;
    let bad_reload = sni.reload_own_cert_from_files(&cert_path, &key_path, now);
    assert!(!bad_reload.is_servable());
    assert!(sni.has_own_cert());

    // Custom domain cert precedence: uploaded CustomDomain overrides Acme, internal ACME account skipped
    assert!(is_valid_cert_domain("status.acme.test"));
    assert!(!is_valid_cert_domain("bad domain!.test"));
    assert!(!is_valid_cert_domain(""));
    let cust_acme = generate_self_signed_placeholder("status.acme.test")?;
    let cust_uploaded = generate_self_signed_placeholder("status.acme.test")?;
    let ndjson = format!(
        "{}\n{}\n{}\nnot-json\n",
        json!({
            "domain": "__acme_account__",
            "certificate": cust_acme.certificate_pem,
            "privateKey": cust_acme.private_key_pem,
            "source": "AcmeCertificate",
            "isAccountKey": true
        }),
        json!({
            "domain": "status.acme.test",
            "certificate": cust_acme.certificate_pem,
            "privateKey": cust_acme.private_key_pem,
            "source": "AcmeCertificate"
        }),
        json!({
            "domain": "status.acme.test",
            "certificate": cust_uploaded.certificate_pem,
            "privateKey": cust_uploaded.private_key_pem,
            "source": "StatusPageDomain"
        }),
    );
    let parsed_records = parse_certificate_ndjson(&ndjson);
    assert_eq!(parsed_records.len(), 2);
    assert_eq!(sni.apply_ndjson_records(&parsed_records), 1);
    assert!(sni.readiness().has_completed_first_sync());
    let resolved_cust = sni.resolve_for_host(Some("status.acme.test"));
    assert!(!resolved_cust.cert.is_empty());

    // Invalid domain rejected by upsert_domain_cert
    assert!(sni
        .upsert_domain_cert(
            "bad host!",
            CertificateSource::AcmeCertificate,
            &cust_acme.certificate_pem,
            &cust_acme.private_key_pem,
        )
        .is_err());

    // Grace-expired readiness probe
    let ready_zero = IngressReadiness::with_grace(Duration::ZERO);
    assert!(ready_zero.is_ready());
    let _ = NdjsonCertRecord {
        domain: "a.test".to_string(),
        certificate: String::new(),
        private_key: String::new(),
        source: CertificateSource::AcmeCertificate,
        is_account_key: false,
    };

    Ok(())
}

#[tokio::test]
async fn ndjson_sync_acme_client_dns01_and_proxy_protocol() -> TestResult {
    // 1. Mock NDJSON certificate sync server (200 -> 304 -> 500)
    let cert_pair = generate_self_signed_placeholder("sync.acme.test")?;
    let line = serde_json::to_string(&json!({
        "domain": "sync.acme.test",
        "certificate": cert_pair.certificate_pem,
        "privateKey": cert_pair.private_key_pem,
        "source": "AcmeCertificate"
    }))?;
    let feed_line = Arc::new(line);
    let mock_app = Router::new()
        .route(
            "/api/ingress/certificates",
            get({
                let feed_line = Arc::clone(&feed_line);
                move |headers: HeaderMap| {
                    let feed_line = Arc::clone(&feed_line);
                    async move {
                        if headers
                            .get(header::IF_NONE_MATCH)
                            .and_then(|v| v.to_str().ok())
                            == Some("\"etag-v1\"")
                        {
                            return (StatusCode::NOT_MODIFIED, HeaderMap::new(), String::new());
                        }
                        let mut h = HeaderMap::new();
                        h.insert(header::ETAG, HeaderValue::from_static("\"etag-v1\""));
                        (StatusCode::OK, h, format!("{feed_line}\n"))
                    }
                }
            }),
        )
        .route(
            "/api/ingress/fail",
            get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        // Mock Cloudflare DNS-01 endpoints
        .route(
            "/cf/zones/{zone}/dns_records",
            post(|| async {
                (
                    StatusCode::OK,
                    axum::Json(json!({"result": {"id": "cf-rec-1"}})),
                )
            })
            .get(|| async {
                let expected = acme_dns01_txt_value("keyauth-cf");
                (
                    StatusCode::OK,
                    axum::Json(json!({"result": [{"content": expected}]})),
                )
            }),
        )
        .route(
            "/cf/zones/{zone}/dns_records/{id}",
            delete(|| async { StatusCode::OK }),
        )
        // Mock Route53 DNS-01 endpoints
        .route(
            "/r53/2013-04-01/hostedzone/{zone}/rrset/",
            post(|| async { (StatusCode::OK, "<ChangeInfo/>") }),
        )
        .route(
            "/r53/2013-04-01/hostedzone/{zone}/rrset",
            get(|| async {
                let expected = acme_dns01_txt_value("keyauth-r53");
                (StatusCode::OK, format!("<Value>\"{expected}\"</Value>"))
            }),
        );

    let mock_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = mock_listener.local_addr()?;
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    let base = format!("http://{mock_addr}");
    let secret = "custom-non-shipped-cluster-secret-0123456789abcdef";
    let res1 = fetch_certificates_ndjson(
        &format!("{base}/api/ingress/certificates"),
        secret,
        None,
        Duration::from_secs(5),
    )
    .await?;
    match res1 {
        CertificateSyncResult::Updated { etag, records } => {
            assert_eq!(etag, "\"etag-v1\"");
            assert_eq!(records.len(), 1);
        }
        CertificateSyncResult::NotModified => return Err("expected Updated".into()),
    }

    let res2 = fetch_certificates_ndjson(
        &format!("{base}/api/ingress/certificates"),
        secret,
        Some("\"etag-v1\""),
        Duration::from_secs(5),
    )
    .await?;
    assert_eq!(res2, CertificateSyncResult::NotModified);

    assert!(fetch_certificates_ndjson(
        &format!("{base}/api/ingress/fail"),
        secret,
        None,
        Duration::from_secs(5),
    )
    .await
    .is_err());

    // 2. ACME config validation, EAB JWS, cooldown, peer lock, DNS-01 mock + CF + Route53
    let bad_http = AcmeConfig {
        directory_url: "http://insecure.example/directory".to_string(),
        ..Default::default()
    };
    assert!(bad_http.validate().is_err());
    let half_eab = AcmeConfig {
        eab_kid: Some("kid-1".to_string()),
        eab_hmac_key: None,
        ..Default::default()
    };
    assert!(half_eab.validate().is_err());

    let eab_cfg = AcmeConfig {
        directory_url: "https://acme-v02.api.letsencrypt.org/directory".to_string(),
        eab_kid: Some("kid-1".to_string()),
        eab_hmac_key: Some("c2VjcmV0a2V5".to_string()),
        ..Default::default()
    };
    let deleted_cnt = Arc::new(AtomicUsize::new(0));
    let dns_mock = Arc::new(MockDns01Provider {
        verify_result: true,
        deleted: Arc::clone(&deleted_cnt),
    });
    let lock = Arc::new(LocalCacheBackend::new(1024));
    let acme = AcmeClient::new(
        eab_cfg,
        AcmeChallengeStore::new(),
        lock.clone(),
        Some(dns_mock),
    )?;
    assert!(acme.config().uses_lets_encrypt_budget());
    assert!(acme.challenges().get("none").is_none());
    let jws = acme.build_eab_jws(r#"{"kty":"EC"}"#)?;
    assert!(jws.is_some());

    let t0 = Instant::now();
    let (dec1, lease1) = acme.try_begin_order("alpha.acme.test", t0).await?;
    assert_eq!(dec1, AcmeOrderDecision::Proceed);
    assert!(lease1.is_some());
    // Same domain within 15m -> InCooldownWindow
    let (dec_cool, _) = acme
        .try_begin_order("alpha.acme.test", t0 + Duration::from_secs(60))
        .await?;
    assert_eq!(dec_cool, AcmeOrderDecision::InCooldownWindow);
    // Peer-locked domain -> LockedByPeer
    let _peer_lease = lock
        .acquire("acme:order:locked.acme.test", Duration::from_secs(60))
        .await?;
    let (dec_lock, _) = acme.try_begin_order("locked.acme.test", t0).await?;
    assert_eq!(dec_lock, AcmeOrderDecision::LockedByPeer);
    // Invalid domain
    assert!(acme.try_begin_order("not valid!", t0).await.is_err());

    // DNS-01 lifecycle with mock, Cloudflare, and Route53
    assert!(acme.run_dns01_lifecycle("host.acme.test", "ka-1").await?);
    assert_eq!(deleted_cnt.load(Ordering::Relaxed), 1);

    let cf = CloudflareDns01Provider::new("zone-1", "tok-1", Some(format!("{base}/cf")))?;
    let cf_acme = AcmeClient::new(
        AcmeConfig::default(),
        AcmeChallengeStore::new(),
        Arc::new(LocalCacheBackend::new(1024)),
        Some(Arc::new(cf)),
    )?;
    assert!(
        cf_acme
            .run_dns01_lifecycle("cf.acme.test", "keyauth-cf")
            .await?
    );

    let r53 = Route53Dns01Provider::new(
        "Z123",
        "AKIAEXAMPLE",
        "secret-key",
        Some(format!("{base}/r53")),
    )?;
    let r53_acme = AcmeClient::new(
        AcmeConfig::default(),
        AcmeChallengeStore::new(),
        Arc::new(LocalCacheBackend::new(1024)),
        Some(Arc::new(r53)),
    )?;
    assert!(
        r53_acme
            .run_dns01_lifecycle("r53.acme.test", "keyauth-r53")
            .await?
    );
    assert_eq!(
        acme_dns01_record_name("*.wild.acme.test"),
        "_acme-challenge.wild.acme.test"
    );

    mock_task.abort();

    // 3. PROXY protocol v1 & v2, CIDR IPv4/IPv6, ListenerTopology
    let v1_4 = parse_proxy_protocol(b"PROXY TCP4 203.0.113.5 10.0.0.1 54321 443\r\nGET /")?;
    assert_eq!(v1_4.version, ProxyProtocolVersion::V1);
    assert_eq!(
        v1_4.client_addr.map(|a| a.ip()),
        Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5)))
    );
    let v1_6 = parse_proxy_protocol(b"PROXY TCP6 2001:db8::1 2001:db8::2 1234 443\r\n")?;
    assert!(v1_6.client_addr.is_some());
    let v1_unk = parse_proxy_protocol(b"PROXY UNKNOWN\r\n")?;
    assert!(v1_unk.client_addr.is_none());
    assert!(parse_proxy_protocol(b"GARBAGE").is_err());

    // Binary PROXY v2 IPv4
    let mut v2_4 = Vec::from(&b"\r\n\r\n\0\r\nQUIT\n"[..]);
    v2_4.extend_from_slice(&[0x21, 0x11, 0x00, 12]);
    v2_4.extend_from_slice(&[198, 51, 100, 7, 10, 0, 0, 2]);
    v2_4.extend_from_slice(&12345u16.to_be_bytes());
    v2_4.extend_from_slice(&443u16.to_be_bytes());
    let parsed_v2_4 = parse_proxy_protocol(&v2_4)?;
    assert_eq!(parsed_v2_4.version, ProxyProtocolVersion::V2);
    assert_eq!(
        parsed_v2_4.client_addr.map(|a| a.ip()),
        Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)))
    );

    // Binary PROXY v2 IPv6
    let mut v2_6 = Vec::from(&b"\r\n\r\n\0\r\nQUIT\n"[..]);
    v2_6.extend_from_slice(&[0x21, 0x21, 0x00, 36]);
    v2_6.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
    v2_6.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
    v2_6.extend_from_slice(&4000u16.to_be_bytes());
    v2_6.extend_from_slice(&443u16.to_be_bytes());
    assert!(parse_proxy_protocol(&v2_6)?.client_addr.is_some());

    // Binary PROXY v2 LOCAL
    let mut v2_local = Vec::from(&b"\r\n\r\n\0\r\nQUIT\n"[..]);
    v2_local.extend_from_slice(&[0x20, 0x00, 0x00, 0x00]);
    assert!(parse_proxy_protocol(&v2_local)?.client_addr.is_none());

    // CIDR allowlist IPv4 + IPv6 + warnings + resolve_client_ip
    let allow = TrustedProxyAllowlist::parse_env(Some("10.0.0.0/8, fd00::/8, invalid-cidr"));
    assert_eq!(allow.entries().len(), 2);
    assert_eq!(allow.warnings().len(), 1);
    assert!(CidrEntry::parse("2001:db8::/32")
        .ok_or("v6 cidr")?
        .contains(IpAddr::V6("2001:db8::42".parse()?)));
    let trusted_peer = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5));
    let untrusted_peer = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 99));
    assert_eq!(
        allow.resolve_client_ip(trusted_peer, Some(&v1_4)),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5))
    );
    assert_eq!(
        allow.resolve_client_ip(untrusted_peer, Some(&v1_4)),
        untrusted_peer
    );

    // ListenerTopology planning
    let topo = ListenerTopology {
        explicit_bind_addr: None,
        enable_ipv6: true,
        otlp_grpc_enabled: true,
        http2_enabled: true,
        proxy_protocol_enabled: true,
        ..Default::default()
    };
    let listeners = topo.planned_listeners();
    assert!(listeners
        .iter()
        .any(|l| l.role == ListenerRole::Http && l.requires_proxy_protocol));
    assert!(listeners.iter().any(|l| l.role == ListenerRole::Https));
    assert!(listeners
        .iter()
        .any(|l| l.role == ListenerRole::OtlpGrpcH2c));
    assert!(listeners
        .iter()
        .any(|l| l.role == ListenerRole::LocalBypass && !l.requires_proxy_protocol));

    Ok(())
}

#[tokio::test]
async fn ingress_full_routing_caches_precompressed_and_live_https_http_servers() -> TestResult {
    // 1. Complete route classification matrix
    assert_eq!(
        classify_ingress_route("/otlp/v1/traces", true, true, false).max_body_bytes,
        BODY_LIMIT_4_MIB
    );
    assert_eq!(
        classify_ingress_route("/pyroscope/ingest", true, true, false).max_body_bytes,
        BODY_LIMIT_16_MIB
    );
    assert_eq!(
        classify_ingress_route("/probe-ingest/x", true, true, false).max_body_bytes,
        BODY_LIMIT_50_MIB
    );
    assert_eq!(
        classify_ingress_route("/fluentd/logs", true, true, false).rewritten_path,
        "/fluentd/v1/logs"
    );
    assert_eq!(
        classify_ingress_route("/heartbeat/abc", true, true, false).rewritten_path,
        "/incoming-request/abc"
    );
    assert_eq!(
        classify_ingress_route("/file/123", true, true, false).rewritten_path,
        "/api/file/123"
    );
    assert_eq!(
        classify_ingress_route("/l/short1", true, true, false).rewritten_path,
        "/api/short-link/redirect-to-shortlink/short1"
    );
    assert_eq!(
        classify_ingress_route("/status-page-api/overview/1", true, true, false).rewritten_path,
        "/api/status-page/overview/1"
    );
    assert_eq!(
        classify_ingress_route("/status-page-sso-api/login", true, true, false).rewritten_path,
        "/api/identity/status-page-sso/login"
    );
    assert_eq!(
        classify_ingress_route("/status-page-oidc-api/cb", true, true, false).rewritten_path,
        "/api/identity/status-page-oidc/cb"
    );
    assert_eq!(
        classify_ingress_route("/status-page-identity-api/me", true, true, false).rewritten_path,
        "/api/identity/status-page/me"
    );
    assert_eq!(
        classify_ingress_route("/public-dashboard-api/1", true, true, false).rewritten_path,
        "/api/dashboard/1"
    );
    assert_eq!(
        classify_ingress_route("/identity/login", true, true, false).rewritten_path,
        "/api/identity/login"
    );
    assert_eq!(
        classify_ingress_route("/notification/test", true, true, false).rewritten_path,
        "/api/notification/test"
    );
    assert_eq!(
        classify_ingress_route("/workers/status", true, true, false).rewritten_path,
        "/api/workers/status"
    );
    assert_eq!(
        classify_ingress_route("/sitemap-docs.xml", true, true, false).rewritten_path,
        "/docs/sitemap.xml"
    );
    assert_eq!(
        classify_ingress_route("/sitemap-reference.xml", true, true, false).rewritten_path,
        "/reference/sitemap.xml"
    );
    assert!(classify_ingress_route("/mcp/sse", true, true, false).unbuffered);
    assert_eq!(
        classify_ingress_route("/.well-known/oauth-authorization-server", true, true, false).target,
        UpstreamTarget::App
    );
    assert_eq!(
        classify_ingress_route("/.well-known/assetlinks.json", true, true, false).target,
        UpstreamTarget::Home
    );
    assert_eq!(
        classify_ingress_route("/", true, true, true).target,
        UpstreamTarget::Home
    );
    assert_eq!(
        classify_ingress_route("/", true, true, false).target,
        UpstreamTarget::Spa
    );
    assert!(classify_ingress_route("/incidents", false, false, true).redirect_to_https);
    assert!(
        !classify_ingress_route("/.well-known/acme-challenge/tok", false, false, true)
            .redirect_to_https
    );
    assert!(is_no_log_credential_url(
        "/api/on-call-calendar/user/secret-tok"
    ));
    assert!(!is_no_log_credential_url("/api/incident"));
    assert!(is_valid_request_id("0123abcd-trace-1"));
    assert!(!is_valid_request_id("short"));
    assert!(is_primary_host(None, "oneuptime.test"));
    assert!(is_primary_host(Some("localhost"), "oneuptime.test"));
    assert!(is_primary_host(Some("ingress"), "oneuptime.test"));

    // Realtime WS stateless vs sticky polling routing
    let empty_hdrs = HeaderMap::new();
    assert_eq!(
        classify_realtime_routing(
            &Uri::from_static("/realtime?transport=websocket"),
            &empty_hdrs
        ),
        RealtimeRouting::AnyReplica
    );
    let mut sticky_hdrs = HeaderMap::new();
    sticky_hdrs.insert(
        header::COOKIE,
        HeaderValue::from_static("oneuptime_realtime_route=pod-2"),
    );
    assert!(matches!(
        classify_realtime_routing(
            &Uri::from_static("/realtime?transport=polling&sid=abc"),
            &sticky_hdrs
        ),
        RealtimeRouting::StickyReplica {
            cookie_value: Some(ref v),
            ..
        } if v == "pod-2"
    ));

    // 2. StatusPageMicroCache (HIT, MISS, BYPASS Authorization, STALE on error/5xx, EXPIRED)
    assert!(is_status_page_micro_cache_eligible(
        &Method::GET,
        "/status-page-api/overview/1"
    ));
    assert!(!is_status_page_micro_cache_eligible(
        &Method::POST,
        "/status-page-api/overview/1"
    ));
    assert!(!is_status_page_micro_cache_eligible(
        &Method::GET,
        "/api/incident"
    ));

    let mut cc_hdr = HeaderMap::new();
    cc_hdr.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, s-maxage=30, max-age=10"),
    );
    assert_eq!(
        parse_upstream_cache_ttl(&cc_hdr),
        Some(Duration::from_secs(30))
    );
    cc_hdr.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=60"),
    );
    assert_eq!(parse_upstream_cache_ttl(&cc_hdr), None);
    cc_hdr.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=0"),
    );
    assert_eq!(parse_upstream_cache_ttl(&cc_hdr), None);

    let mc = StatusPageMicroCache::default();
    let key = MicroCacheKey {
        scheme: "https".to_string(),
        host: "status.acme.test".to_string(),
        request_uri: "/status-page-api/overview/1".to_string(),
    };
    let t0 = Instant::now();
    // Miss + populate
    let r_miss = mc
        .get_or_fetch(key.clone(), false, "00000001-req", t0, || async {
            let mut h = HeaderMap::new();
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=10"),
            );
            Ok((StatusCode::OK, h, Bytes::from_static(b"{\"ok\":true}")))
        })
        .await;
    assert_eq!(
        r_miss
            .headers()
            .get("x-cache-status")
            .and_then(|v| v.to_str().ok()),
        Some(CacheStatus::Miss.as_str())
    );
    // Fresh Hit with rewritten X-Request-Id
    let r_hit = mc
        .get_or_fetch(
            key.clone(),
            false,
            "00000002-req",
            t0 + Duration::from_secs(1),
            || async { Err("should not fetch".to_string()) },
        )
        .await;
    assert_eq!(
        r_hit
            .headers()
            .get("x-cache-status")
            .and_then(|v| v.to_str().ok()),
        Some("HIT")
    );
    assert_eq!(
        r_hit
            .headers()
            .get("x-request-id")
            .and_then(|v| v.to_str().ok()),
        Some("00000002-req")
    );
    // Authorization bypass
    let r_byp = mc
        .get_or_fetch(
            key.clone(),
            true,
            "00000003-req",
            t0 + Duration::from_secs(2),
            || async {
                Ok((
                    StatusCode::OK,
                    HeaderMap::new(),
                    Bytes::from_static(b"auth"),
                ))
            },
        )
        .await;
    assert_eq!(
        r_byp
            .headers()
            .get("x-cache-status")
            .and_then(|v| v.to_str().ok()),
        Some("BYPASS")
    );
    // Expired + upstream 5xx -> STALE
    let r_stale = mc
        .get_or_fetch(
            key.clone(),
            false,
            "00000004-req",
            t0 + Duration::from_secs(20),
            || async {
                Ok((
                    StatusCode::SERVICE_UNAVAILABLE,
                    HeaderMap::new(),
                    Bytes::from_static(b"down"),
                ))
            },
        )
        .await;
    assert_eq!(
        r_stale
            .headers()
            .get("x-cache-status")
            .and_then(|v| v.to_str().ok()),
        Some("STALE")
    );
    // Expired + upstream transport error -> STALE
    let r_stale2 = mc
        .get_or_fetch(
            key.clone(),
            false,
            "00000005-req",
            t0 + Duration::from_secs(25),
            || async { Err("timeout".to_string()) },
        )
        .await;
    assert_eq!(
        r_stale2
            .headers()
            .get("x-cache-status")
            .and_then(|v| v.to_str().ok()),
        Some("STALE")
    );
    // Expired + upstream 200 -> EXPIRED refreshed
    let r_exp = mc
        .get_or_fetch(
            key,
            false,
            "00000006-req",
            t0 + Duration::from_secs(30),
            || async {
                let mut h = HeaderMap::new();
                h.insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=10"),
                );
                Ok((StatusCode::OK, h, Bytes::from_static(b"fresh")))
            },
        )
        .await;
    assert_eq!(
        r_exp
            .headers()
            .get("x-cache-status")
            .and_then(|v| v.to_str().ok()),
        Some("EXPIRED")
    );

    // 3. StaticAssetCache & precompressed files & gzip fallback
    assert!(static_asset_cache_key("oneuptime.test", "/dashboard/dist/app-ABCD1234.js").is_some());
    assert!(
        static_asset_cache_key("oneuptime.test", "/dashboard/assets/js/tailwind-3.4.1.js")
            .is_some()
    );
    assert!(
        static_asset_cache_key("oneuptime.test", "/dashboard/assets/fonts/inter.woff2").is_some()
    );
    assert_eq!(
        static_asset_cache_key(
            "any-host.test",
            "/oneuptime-assets/fonts/inter/inter-regular.0123456789.woff2"
        )
        .as_deref(),
        Some("/oneuptime-assets/fonts/inter/inter-regular.0123456789.woff2")
    );
    assert!(static_asset_cache_key("oneuptime.test", "/dashboard/dist/unhashed.js").is_none());

    let mut sa_hdrs = HeaderMap::new();
    apply_static_asset_headers(StatusCode::OK, &mut sa_hdrs, true);
    assert!(sa_hdrs.contains_key(header::CACHE_CONTROL));
    assert!(sa_hdrs.contains_key(header::X_FRAME_OPTIONS));
    let mut sa_404 = HeaderMap::new();
    apply_static_asset_headers(StatusCode::NOT_FOUND, &mut sa_404, false);
    assert!(!sa_404.contains_key(header::CACHE_CONTROL));

    let sc = StaticAssetCache::default();
    sc.insert(
        "k1".to_string(),
        CachedStaticAsset {
            content_type: "application/javascript".to_string(),
            content_encoding: None,
            body: Bytes::from_static(b"js"),
        },
    )
    .await;
    assert!(sc.get("k1").await.is_some());

    assert_eq!(
        accepted_encodings(Some("gzip;q=0.8, br;q=0.8")),
        vec![PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
    );
    assert_eq!(
        accepted_encodings(Some("x-gzip;q=1.0, br;q=0")),
        vec![PrecompressedEncoding::Gzip]
    );
    assert!(accepted_encodings(Some("gzip;q=0, br;q=0")).is_empty());

    let tmp = tempdir()?;
    let big_js = "console.log('hello');\n".repeat(100);
    std::fs::write(tmp.path().join("bundle.js"), &big_js)?;
    let r_otf =
        serve_precompressed_file(tmp.path(), "bundle.js", Some("gzip"), "public, max-age=60")
            .ok_or("expected on-the-fly gzip")?;
    assert_eq!(
        r_otf
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    // Write .br sibling -> br served
    std::fs::write(tmp.path().join("bundle.js.br"), b"fake-brotli-bytes")?;
    let r_br = serve_precompressed_file(
        tmp.path(),
        "bundle.js",
        Some("gzip, br"),
        "public, max-age=60",
    )
    .ok_or("expected br")?;
    assert_eq!(
        r_br.headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("br")
    );
    assert!(resolve_compressible_file(tmp.path(), ".hidden.js").is_none());
    assert!(resolve_compressible_file(tmp.path(), "img.png").is_none());
    assert_eq!(content_type_for_path(Path::new("a.woff2")), "font/woff2");
    assert_eq!(content_type_for_path(Path::new("a.svg")), "image/svg+xml");

    let mut gz_hdrs = HeaderMap::new();
    let gz_body = maybe_gzip_response_body(&mut gz_hdrs, Bytes::from(big_js.clone()), Some("gzip"));
    assert!(gz_body.len() < big_js.len());
    assert!(gzip_bytes_level5(b"hello world").is_some());

    // 4. Live FrontendHostServer HTTP + HTTPS (real TLS 1.3 handshake!) + OTLP gRPC h2c
    let env = EnvSource::from_pairs([
        ("HOST", "localhost"),
        ("HTTP_PROTOCOL", "https"),
        ("BILLING_ENABLED", "true"),
        ("NGINX_EDGE_RATE_LIMIT", "true"),
        ("NGINX_OTLP_GRPC", "true"),
    ]);
    let cfg = IngressConfig::from_env(&env);
    let state = Arc::new(FrontendHostState::new(cfg)?);
    state.acme_challenges.set("tok-live", "tok-live.keyauth");
    state.sni_resolver.readiness().mark_synced();

    // Direct router calls: ACME challenge, healthz, sitemaps, custom-domain 301 redirect, OTLP h2c
    let http_router = build_ingress_router(Arc::clone(&state), false);
    for (uri, expected) in [
        ("/.well-known/acme-challenge/tok-live", StatusCode::OK),
        ("/.well-known/acme-challenge/missing", StatusCode::NOT_FOUND),
        ("/healthz/live", StatusCode::OK),
        ("/healthz/ready", StatusCode::OK),
        ("/nginx_status", StatusCode::OK),
        ("/sitemap-docs.xml", StatusCode::OK),
        ("/sitemap-reference.xml", StatusCode::OK),
    ] {
        let mut req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())?;
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
        let resp = http_router.clone().oneshot(req).await?;
        assert_eq!(resp.status(), expected, "route {uri} mismatch");
    }

    // Custom-domain HTTP -> 301 HTTPS redirect when billing_enabled=true
    let redir_req = Request::builder()
        .method(Method::GET)
        .uri("/incidents?page=2")
        .header(header::HOST, "status.customer.test")
        .body(Body::empty())?;
    let redir_resp = http_router.clone().oneshot(redir_req).await?;
    assert_eq!(redir_resp.status(), StatusCode::MOVED_PERMANENTLY);

    // OTLP gRPC h2c router
    let grpc = build_otlp_grpc_h2c_router();
    let ok_grpc = grpc
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/opentelemetry.proto.collector.trace.v1.TraceService/Export")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(ok_grpc.status(), StatusCode::OK);
    let big_grpc = grpc
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/opentelemetry.proto.collector.logs.v1.LogsService/Export")
                .header(header::CONTENT_LENGTH, "99999999")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(big_grpc.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let miss_grpc = grpc
        .oneshot(Request::builder().uri("/other").body(Body::empty())?)
        .await?;
    assert_eq!(miss_grpc.status(), StatusCode::NOT_FOUND);

    // Live TCP HTTP server + graceful shutdown
    let server = FrontendHostServer::new(Arc::clone(&state));
    let _ = server.state();
    let http_ln = TcpListener::bind("127.0.0.1:0").await?;
    let http_addr = http_ln.local_addr()?;
    let (http_tx, http_rx) = oneshot::channel();
    let http_srv = server.clone();
    let http_handle = tokio::spawn(async move { http_srv.serve_http_on(http_ln, http_rx).await });
    let mut tcp = TcpStream::connect(http_addr).await?;
    tcp.write_all(b"GET /healthz/live HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut http_buf = Vec::new();
    tcp.read_to_end(&mut http_buf).await?;
    assert!(String::from_utf8_lossy(&http_buf).contains("200 OK"));
    let _ = http_tx.send(());
    http_handle.await??;

    // Live TCP HTTPS server with real rustls TLS 1.3 handshake!
    let https_ln = TcpListener::bind("127.0.0.1:0").await?;
    let https_addr = https_ln.local_addr()?;
    let (https_tx, https_rx) = oneshot::channel();
    let https_srv = server.clone();
    let https_handle =
        tokio::spawn(async move { https_srv.serve_https_on(https_ln, https_rx).await });

    let client_provider = Arc::new(state.config.tls_policy.build_crypto_provider());
    let client_cfg = ClientConfig::builder_with_provider(client_provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCertForTest))
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(client_cfg));
    let raw_stream = TcpStream::connect(https_addr).await?;
    let mut tls_stream = connector
        .connect(ServerName::try_from("localhost")?, raw_stream)
        .await?;
    tls_stream
        .write_all(b"GET /healthz/ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut tls_buf = Vec::new();
    tls_stream.read_to_end(&mut tls_buf).await?;
    assert!(String::from_utf8_lossy(&tls_buf).contains("200 OK"));
    drop(tls_stream);

    let _ = https_tx.send(());
    let handshakes = https_handle.await??;
    assert_eq!(handshakes.len(), 1);
    assert!(handshakes[0].tls_proto.starts_with("TLS"));
    assert_ne!(handshakes[0].tls_cipher, "-");
    let _ = upstream_unavailable_response(StatusCode::GATEWAY_TIMEOUT, None)
        .into_body()
        .collect()
        .await?;

    Ok(())
}
