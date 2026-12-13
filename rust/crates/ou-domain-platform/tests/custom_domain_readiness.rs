//! A custom domain's readiness check (#13962): a proof the installation
//! signed, Node's server or this one, is answered as Node's
//! `StatusPageAPI` answers it; any other is refused.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use common::{send, TestResult};
use ou_domain_platform::custom_domain_readiness::{
    answer_to, create_proof, is_fresh_proof, is_valid_proof, LARGE_REQUEST_BODY_BYTES,
};
use ou_domain_platform::request_transport::{hostname_of, is_https_request};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryImporterClient, InMemoryOAuthProvider,
    InMemoryPlatformStore, PlatformConfig, PlatformDomainState,
};
use ou_security::ClientIpResolver;
use serde_json::json;
use std::sync::Arc;

/// The installation key Node's `TokenSigningKey.useInstallationKey` was
/// given for the fixture below: 256 bits of hex, made at run time.
fn installation_key() -> String {
    "ab".repeat(32)
}

/// When the fixture was made.
fn made_at() -> TestResult<DateTime<Utc>> {
    Utc.with_ymd_and_hms(2026, 12, 13, 9, 30, 0)
        .single()
        .ok_or_else(|| "no such instant".into())
}

/// What Node's `CustomDomainServerReadiness.createProof(made_at)` gave under
/// that key, run with ts-node.
const NODE_PROOF: &str = "01a26ebcd9c0e318cb3ed45e7fa8ea0f.ca63d5661defadce861307932d6ddcce97a1be7186a8517156c72730176f8136";

fn state_with(config: PlatformConfig) -> Arc<PlatformDomainState> {
    Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
        Arc::new(InMemoryImporterClient::default()),
    ))
}

fn installation() -> Arc<PlatformDomainState> {
    state_with(PlatformConfig {
        token_signing_key: installation_key(),
        ..PlatformConfig::default()
    })
}

#[test]
fn a_proof_nodes_server_made_is_checked_here_and_one_made_here_has_its_shape() -> TestResult {
    let key = installation_key();
    let at = made_at()?;
    assert!(is_valid_proof(&key, NODE_PROOF));
    assert!(is_fresh_proof(&key, NODE_PROOF, at));
    assert!(is_fresh_proof(&key, NODE_PROOF, at + Duration::minutes(15)));
    assert!(!is_fresh_proof(
        &key,
        NODE_PROOF,
        at + Duration::minutes(16)
    ));
    // Made by a clock up to a minute ahead of this one, and no more.
    assert!(is_fresh_proof(&key, NODE_PROOF, at - Duration::minutes(1)));
    assert!(!is_fresh_proof(
        &key,
        NODE_PROOF,
        at - Duration::minutes(1) - Duration::milliseconds(1)
    ));
    // Under another key, the same proof is nobody's.
    assert!(!is_valid_proof("another-installation", NODE_PROOF));
    assert!(!is_fresh_proof("another-installation", NODE_PROOF, at));

    let made_here = create_proof(&key, at);
    let (nonce, signature) = made_here.split_once('.').ok_or("no signature")?;
    assert_eq!(nonce.len(), 32);
    assert_eq!(&nonce[..12], &NODE_PROOF[..12], "the time it was made");
    assert_eq!(signature.len(), 64);
    assert!(is_valid_proof(&key, &made_here));
    assert!(is_fresh_proof(&key, &made_here, at));
    assert_ne!(create_proof(&key, at), made_here, "a nonce is random");
    // Before 1970, the time is 0.
    let early = Utc
        .timestamp_millis_opt(-5)
        .single()
        .ok_or("no such instant")?;
    assert!(create_proof(&key, early).starts_with("000000000000"));
    Ok(())
}

#[test]
fn only_a_nonce_and_its_signature_are_a_proof() {
    let key = installation_key();
    let (nonce, signature) = NODE_PROOF.split_at(32);
    let signature = &signature[1..];
    let upper_nonce = format!("{}.{signature}", nonce.to_uppercase());
    let short_nonce = format!("{}.{signature}", &nonce[1..]);
    let non_hex_nonce = format!("{}g.{signature}", &nonce[1..]);
    let three_parts = format!("{NODE_PROOF}.extra");
    let other_signature = format!("{nonce}.{}", "0".repeat(64));
    let short_signature = format!("{nonce}.{}", &signature[1..]);
    let upper_signature = format!("{nonce}.{}", signature.to_uppercase());
    let too_long = format!("{NODE_PROOF}{}", "0".repeat(200));
    for proof in [
        "",
        "proof-ok",
        nonce,
        upper_nonce.as_str(),
        short_nonce.as_str(),
        non_hex_nonce.as_str(),
        three_parts.as_str(),
        other_signature.as_str(),
        short_signature.as_str(),
        upper_signature.as_str(),
        too_long.as_str(),
    ] {
        assert!(!is_valid_proof(&key, proof), "{proof}");
    }
}

#[tokio::test]
async fn a_valid_proof_is_answered_with_what_its_request_arrived_with() -> TestResult {
    let router = common::router(installation());
    let path = format!("/api/status-page/custom-domain-readiness/{NODE_PROOF}");
    let long_via = "1.1 ".to_string() + &"v".repeat(300);
    let answered = send(
        &router,
        Method::GET,
        &path,
        &[
            ("host", "Status.Acme.Test.:8443"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-for", "203.0.113.9, , 10.0.0.2"),
            ("x-forwarded-for", "10.0.0.3"),
            ("cf-ray", ""),
            ("x-amzn-trace-id", "Root=1"),
            ("via", &long_via),
        ],
        None,
    )
    .await?;
    assert_eq!(answered.status, StatusCode::OK);
    assert_eq!(
        answered.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(answered.header("pragma"), Some("no-cache"));
    assert_eq!(answered.header("expires"), Some("0"));
    assert_eq!(
        answered.json()?,
        json!({
            "proof": NODE_PROOF,
            "request": {
                "host": "status.acme.test",
                "isHttps": true,
                "forwardedFor": 3,
                "proxyHeaders": ["cf-ray", "x-amzn-trace-id", "via"],
                "via": long_via.chars().take(200).collect::<String>(),
            },
        })
    );

    // Nothing in front: no host it can name, plain HTTP, no proxy.
    let bare = send(&router, Method::GET, &path, &[("host", "a b")], None).await?;
    assert_eq!(
        bare.json()?,
        json!({
            "proof": NODE_PROOF,
            "request": {
                "host": null,
                "isHttps": false,
                "forwardedFor": 0,
                "proxyHeaders": [],
                "via": null,
            },
        })
    );

    // A proof of another installation's, or none, is refused.
    let foreign = create_proof("another-installation", Utc::now());
    for proof in [foreign.as_str(), "proof-ok"] {
        let refused = send(
            &router,
            Method::GET,
            &format!("/api/status-page/custom-domain-readiness/{proof}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert_eq!(refused.json()?["message"], "Invalid proof.");
        assert_eq!(refused.header("cache-control"), None);
    }
    Ok(())
}

#[tokio::test]
async fn a_fresh_proof_counts_what_was_sent_up_to_fifty_megabytes() -> TestResult {
    let state = installation();
    let router = common::router(state.clone());
    let fresh = create_proof(&installation_key(), state.config.now());
    let path = format!("/api/status-page/custom-domain-readiness/{fresh}");
    let counted = send(&router, Method::POST, &path, &[], Some(vec![7u8; 1234])).await?;
    assert_eq!(counted.status, StatusCode::OK);
    assert_eq!(counted.json()?, json!({ "proof": fresh, "received": 1234 }));
    assert_eq!(
        counted.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );

    let all = send(
        &router,
        Method::POST,
        &path,
        &[],
        Some(vec![0u8; LARGE_REQUEST_BODY_BYTES]),
    )
    .await?;
    assert_eq!(
        all.json()?,
        json!({ "proof": fresh, "received": LARGE_REQUEST_BODY_BYTES })
    );

    let over = send(
        &router,
        Method::POST,
        &path,
        &[],
        Some(vec![0u8; LARGE_REQUEST_BODY_BYTES + 1]),
    )
    .await?;
    assert_eq!(over.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        over.json()?["message"],
        "What was sent is larger than the 50 MB OneUptime takes in one request."
    );
    assert_eq!(over.header("connection"), Some("close"));

    // Valid but made more than fifteen minutes ago: not taken with a body.
    let stale = send(
        &router,
        Method::POST,
        &format!("/api/status-page/custom-domain-readiness/{NODE_PROOF}"),
        &[],
        Some(b"body".to_vec()),
    )
    .await?;
    assert_eq!(stale.status, StatusCode::BAD_REQUEST);
    assert_eq!(stale.json()?["message"], "Invalid proof.");
    assert_eq!(stale.header("connection"), Some("close"));
    Ok(())
}

#[tokio::test]
async fn a_body_that_breaks_off_is_refused_as_too_large() -> TestResult {
    let state = installation();
    let router = common::router(state.clone());
    let fresh = create_proof(&installation_key(), state.config.now());
    // A body whose first read fails, as one cut off mid-way does.
    let broken = axum::body::Body::from_stream(futures::stream::iter([Err::<Vec<u8>, _>(
        std::io::Error::other("cut off"),
    )]));
    let request = axum::http::Request::builder()
        .method(Method::POST)
        .uri(format!("/api/status-page/custom-domain-readiness/{fresh}"))
        .body(broken)?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}

#[test]
fn a_host_is_read_as_node_reads_one() {
    for (authority, host) in [
        ("Status.Acme.Test", Some("status.acme.test")),
        ("status.acme.test.", Some("status.acme.test")),
        ("status.acme.test:8443", Some("status.acme.test")),
        ("status.acme.test:", None),
        ("status.acme.test:65536", None),
        ("status.acme.test:123456", None),
        ("under_score.test", Some("under_score.test")),
        ("-bad.test", None),
        ("bad-.test", None),
        ("a..b", None),
        ("[::1]", Some("[::1]")),
        ("[::1]:8080", Some("[::1]")),
        ("[::1]x", None),
        ("[::1]:", None),
        ("[zz::1]", None),
        ("[]", None),
        ("[1::2::3]", None),
        ("2001:DB8::1", Some("2001:db8::1")),
        ("1::2::3", None),
        ("user@host.test", None),
        ("host.test/path", None),
        ("a,b", None),
        ("  ", None),
        ("", None),
        (".", None),
    ] {
        assert_eq!(hostname_of(authority).as_deref(), host, "{authority}");
    }
    assert_eq!(hostname_of(&"a".repeat(513)), None);
    assert_eq!(hostname_of(&"a".repeat(64)), None);
    assert_eq!(
        hostname_of(&"a".repeat(63)).as_deref(),
        Some("a".repeat(63).as_str())
    );
}

#[test]
fn a_request_is_https_when_it_came_over_https_or_to_an_https_installations_own_address() {
    let headers = |pairs: &[(&'static str, &'static str)]| {
        let mut map = axum::http::HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, axum::http::HeaderValue::from_static(value));
        }
        map
    };
    let https_installation = PlatformConfig {
        host: "OneUptime.Example:443".to_string(),
        ..PlatformConfig::default()
    };
    // Over HTTPS, through the trusted proxy: always.
    assert!(is_https_request(
        &headers(&[("x-forwarded-proto", "https, http"), ("host", "other.test")]),
        &https_installation
    ));
    // To the installation's own address, served over HTTPS.
    assert!(is_https_request(
        &headers(&[("host", "oneuptime.example")]),
        &https_installation
    ));
    // A custom domain reached over plain HTTP is not.
    assert!(!is_https_request(
        &headers(&[("host", "status.acme.test")]),
        &https_installation
    ));
    assert!(!is_https_request(&headers(&[]), &https_installation));
    assert!(!is_https_request(
        &headers(&[("x-forwarded-proto", "HTTPS"), ("host", "status.acme.test")]),
        &https_installation
    ));
    // An HTTP installation's own address is not, unless the request was.
    let http_installation = PlatformConfig {
        http_protocol: "http".to_string(),
        host: "oneuptime.example".to_string(),
        ..PlatformConfig::default()
    };
    assert!(!is_https_request(
        &headers(&[("host", "oneuptime.example")]),
        &http_installation
    ));
    // With no proxy trusted, what a request says it came over is not read.
    let no_proxy = PlatformConfig {
        http_protocol: "http".to_string(),
        client_ip: ClientIpResolver::new(0),
        ..PlatformConfig::default()
    };
    assert!(!is_https_request(
        &headers(&[("x-forwarded-proto", "https")]),
        &no_proxy
    ));
    let answer = answer_to("p", &headers(&[("x-forwarded-proto", "https")]), 0);
    assert_eq!(answer["request"]["isHttps"], false);
}
