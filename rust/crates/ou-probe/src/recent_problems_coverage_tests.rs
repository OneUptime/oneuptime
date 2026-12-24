use super::*;
use crate::test_support::self_signed_localhost_leaf;
use chrono::Duration as ChronoDuration;
use rustls_pki_types::CertificateDer;
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing_subscriber::layer::SubscriberExt;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn recent_problems_covers_self_test_tee_subscriber_fleet_logs_and_resends() -> TestResult {
    let tracker = ProbeRecentProblemsTracker::new(true, Some("super-secret-key".to_string()));
    assert!(tracker.is_enabled());
    assert_eq!(tracker.next_seq(), 0);

    // 1. Startup settings + redaction + 1-hour resend window
    tracker.record_startup_settings(&json!({
        "probeKey": "super-secret-key",
        "nested": [{"token": "super-secret-key", "safe": 42}]
    }));
    let t0 = Utc::now();
    let rep1 = tracker
        .read_for_check_in("inst-1", "probe-1", t0)
        .ok_or("expected initial report")?;
    assert!(rep1
        .startup_settings
        .as_deref()
        .is_some_and(|s| !s.contains("super-secret-key")));
    tracker.mark_check_in_answered();
    assert!(tracker.read_for_check_in("inst-1", "probe-1", t0).is_none());
    let rep_resend = tracker
        .read_for_check_in("inst-1", "probe-1", t0 + ChronoDuration::hours(2))
        .ok_or("expected startup settings resend after >1h")?;
    assert!(rep_resend.startup_settings.is_some());
    tracker.mark_check_in_answered();

    // 2. Tracing layer + TeeLogSubscriber (covers all Subscriber trait methods!)
    let layer_sub = tracing_subscriber::registry().with(tracker.tracing_layer());
    tracing::subscriber::with_default(layer_sub, || {
        tracing::warn!(code = 429, "rate limited with super-secret-key");
        tracing::error!("boom error");
        tracing::info!("ignored info");
    });
    let tee_sub = tracker.tee_current_subscriber();
    tracing::subscriber::with_default(tee_sub, || {
        let span = tracing::info_span!("probe_tick", tick = tracing::field::Empty);
        span.record("tick", 7u64);
        let span2 = tracing::info_span!("child_tick");
        span2.follows_from(&span);
        let _e = span.enter();
        tracing::warn!("tee warning");
    });

    // Global probe fleet log lines
    let fleet = tracker
        .read_fleet_log_lines_for_check_in("probe-1")
        .ok_or("expected fleet log lines")?;
    assert!(fleet.lines.len() >= 3);
    assert!(fleet
        .lines
        .iter()
        .all(|l| !l.message.contains("super-secret-key")));
    tracker.mark_check_in_answered();
    assert!(tracker
        .read_fleet_log_lines_for_check_in("probe-1")
        .is_none());

    // 3. Disconnection recording + self_test attachment + recovery
    let t1 = t0 + ChronoDuration::seconds(10);
    assert!(!tracker.record_request_failure(t1, STALL_TCP_CONNECT, Some("err1")));
    assert!(!tracker.record_request_failure(t1, STALL_TLS_HANDSHAKE, Some("err2")));
    assert!(tracker.record_request_failure(t1, STALL_TCP_CONNECT, Some("err3 super-secret-key")));
    assert!(!tracker.record_request_failure(t1, STALL_REQUEST_SEND, Some("err4")));
    tracker.record_self_test(&ProbeSelfTest {
        tested_at: t1.to_rfc3339(),
        through_proxy: false,
        stages: vec![ProbeSelfTestStage {
            stage: "dns".into(),
            outcome: "passed".into(),
            elapsed_in_ms: Some(1),
            error: Some("super-secret-key".into()),
        }],
    });
    tracker.record_server_contact(t1 + ChronoDuration::seconds(30));
    let rep_disc = tracker
        .read_for_check_in("inst-1", "probe-1", t1 + ChronoDuration::seconds(31))
        .ok_or("expected disconnection report")?;
    assert_eq!(rep_disc.disconnections.len(), 1);
    assert_eq!(rep_disc.disconnections[0].stalled_at, STALL_TCP_CONNECT);
    tracker.mark_check_in_answered();

    // 4. run_connectivity_self_test: invalid URL, HTTP OK on local TCP, closed port TCP fail,
    // DNS localhost -> HTTPS self-signed TLS fail + trusted CA TLS pass!
    let cas = TrustedCas::default();
    let proxy = ProbeProxy::default();

    let bad_url = run_connectivity_self_test("not a url", &cas, &proxy, "").await;
    assert_eq!(bad_url.stages[0].outcome, "failed");

    // Local HTTP listener
    let http_l = TcpListener::bind("127.0.0.1:0").await?;
    let http_p = http_l.local_addr()?.port();
    let http_srv = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((mut s, _)) = http_l.accept().await {
                let mut b = [0u8; 512];
                let _ = s.read(&mut b).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
                let _ = s.shutdown().await;
            }
        }
    });
    let st_http = run_connectivity_self_test(
        &format!("http://127.0.0.1:{http_p}/alive"),
        &cas,
        &proxy,
        "",
    )
    .await;
    assert_eq!(st_http.stages[0].outcome, "skipped"); // literal IP
    assert_eq!(st_http.stages[1].outcome, "passed"); // tcp
    assert_eq!(st_http.stages[2].outcome, "skipped"); // non-https
    assert_eq!(st_http.stages[3].outcome, "passed"); // http
    http_srv.abort();

    // Closed port -> TCP failed, TLS & HTTP skipped
    let closed_l = TcpListener::bind("127.0.0.1:0").await?;
    let closed_p = closed_l.local_addr()?.port();
    drop(closed_l);
    let st_closed = run_connectivity_self_test(
        &format!("http://localhost:{closed_p}/alive"),
        &cas,
        &proxy,
        "",
    )
    .await;
    assert_eq!(st_closed.stages[0].outcome, "passed"); // DNS localhost
    assert_eq!(st_closed.stages[1].outcome, "failed"); // TCP refused
    assert_eq!(st_closed.stages[2].outcome, "skipped");
    assert_eq!(st_closed.stages[3].outcome, "skipped");

    // Local HTTPS listener (self-signed -> TLS fail, HTTP fail)
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let srv_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?,
    );
    let acceptor = TlsAcceptor::from(srv_cfg);
    let tls_l = TcpListener::bind("127.0.0.1:0").await?;
    let tls_p = tls_l.local_addr()?.port();
    let tls_srv = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((st, _)) = tls_l.accept().await {
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut t) = acc.accept(st).await {
                        let mut b = [0u8; 512];
                        let _ = t.read(&mut b).await;
                        let _ = t
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                            .await;
                        let _ = t.shutdown().await;
                    }
                });
            }
        }
    });
    let st_tls = run_connectivity_self_test(
        &format!("https://127.0.0.1:{tls_p}/alive"),
        &cas,
        &proxy,
        "",
    )
    .await;
    assert_eq!(st_tls.stages[1].outcome, "passed");
    assert_eq!(st_tls.stages[2].outcome, "failed");
    assert_eq!(st_tls.stages[3].outcome, "failed");
    tls_srv.abort();

    // Unresolvable DNS name -> DNS failed, TCP/TLS/HTTP skipped!
    let st_nx =
        run_connectivity_self_test("https://nxdomain.invalid.example/alive", &cas, &proxy, "")
            .await;
    assert_eq!(st_nx.stages[0].outcome, "failed");
    assert_eq!(st_nx.stages[1].outcome, "skipped");
    assert_eq!(st_nx.stages[2].outcome, "skipped");
    assert_eq!(st_nx.stages[3].outcome, "skipped");

    // Raw TCP server that immediately drops connection -> TCP passes, HTTP fails!
    let drop_l = TcpListener::bind("127.0.0.1:0").await?;
    let drop_p = drop_l.local_addr()?.port();
    let drop_srv = tokio::spawn(async move {
        for _ in 0..3 {
            if let Ok((s, _)) = drop_l.accept().await {
                drop(s);
            }
        }
    });
    let st_drop = run_connectivity_self_test(
        &format!("http://127.0.0.1:{drop_p}/alive"),
        &cas,
        &proxy,
        "",
    )
    .await;
    assert_eq!(st_drop.stages[1].outcome, "passed");
    assert_eq!(st_drop.stages[3].outcome, "failed");
    drop_srv.abort();
    Ok(())
}
