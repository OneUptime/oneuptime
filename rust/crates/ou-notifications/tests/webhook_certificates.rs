//! A webhook's receiver's certificate, checked as a playbook's Send Webhook step says (#10440): as
//! every request checks one, by the step's CA certificate alone, or not at all - against a local
//! HTTPS receiver presenting a certificate a CA made for the test signed, and nothing sent where
//! the certificate is refused, which says why.

use ou_http_kit::testing::TestCa;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::messaging_push::{
    send_signed_webhook_checked, CertificateRefusal, CheckedWebhookDelivery,
    WebhookCertificateCheck,
};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), TestError>;

const QUICK: [Duration; 2] = [Duration::from_millis(1), Duration::from_millis(1)];

/// Where `bytes` holds `needle` first.
fn find(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

/// An HTTPS receiver on 127.0.0.1 presenting a certificate `ca` signed for `names`, answering
/// every webhook it reads in full 200: its address, and how many it took.
async fn receiver(ca: &TestCa, names: &[&str]) -> Result<(String, Arc<AtomicUsize>), TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(names)?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://127.0.0.1:{}/hooks", listener.local_addr()?.port());
    let taken = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&taken);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let (acceptor, counted) = (acceptor.clone(), Arc::clone(&counted));
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                let mut read = Vec::new();
                let mut chunk = [0_u8; 4096];
                // The request's head, then as much body as it says it has.
                loop {
                    let Ok(count) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if count == 0 {
                        return;
                    }
                    read.extend_from_slice(&chunk[..count]);
                    let Some(end) = find(&read, b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&read[..end]).to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if read.len() >= end + 4 + length {
                        break;
                    }
                }
                counted.fetch_add(1, Ordering::SeqCst);
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                let _ = stream.write_all(answer).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((url, taken))
}

/// A webhook to `url`, which may be at 127.0.0.1, its receiver's certificate checked so.
async fn send(
    url: &str,
    check: &WebhookCertificateCheck,
) -> Result<CheckedWebhookDelivery, TestError> {
    let mut policy = SsrfPolicy::default();
    policy.allowlist.extend(AllowlistEntry::parse("127.0.0.1"));
    Ok(send_signed_webhook_checked(
        &policy,
        url,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        None,
        Some("security.case.playbook"),
        &json!({ "case": { "number": "SEC-1" } }),
        QUICK,
        check,
    )
    .await?)
}

#[tokio::test]
async fn a_receiver_s_certificate_is_checked_as_the_step_says() -> TestResult {
    let ca = TestCa::new("Webhook Receivers CA")?;
    let (url, taken) = receiver(&ca, &["127.0.0.1"]).await?;

    // As every request checks one: nobody this process trusts signed it.
    let refused = send(&url, &WebhookCertificateCheck::AsEveryRequest).await?;
    assert!(!refused.delivery.delivered);
    assert_eq!(refused.delivery.status_code, None);
    assert_eq!(
        refused.certificate_refusal,
        Some(CertificateRefusal::Untrusted),
        "{:?}",
        refused.delivery.error
    );
    // By another CA alone: not that one either.
    let other = TestCa::new("Another CA")?;
    let refused = send(&url, &WebhookCertificateCheck::ByCaCertificate(other.pem())).await?;
    assert_eq!(
        refused.certificate_refusal,
        Some(CertificateRefusal::Untrusted)
    );
    assert_eq!(taken.load(Ordering::SeqCst), 0, "nothing was sent");

    // By the CA that signed it: sent.
    let sent = send(&url, &WebhookCertificateCheck::ByCaCertificate(ca.pem())).await?;
    assert!(sent.delivery.delivered);
    assert_eq!(sent.delivery.status_code, Some(200));
    assert_eq!(sent.certificate_refusal, None);
    // Not checked at all: sent.
    let sent = send(&url, &WebhookCertificateCheck::Skipped).await?;
    assert!(sent.delivery.delivered);
    assert_eq!(taken.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn a_certificate_for_another_host_is_refused_whoever_signed_it() -> TestResult {
    let ca = TestCa::new("Webhook Receivers CA")?;
    let (url, taken) = receiver(&ca, &["hooks.example.com"]).await?;

    let refused = send(&url, &WebhookCertificateCheck::ByCaCertificate(ca.pem())).await?;
    assert!(!refused.delivery.delivered);
    assert_eq!(
        refused.certificate_refusal,
        Some(CertificateRefusal::ForAnotherHost),
        "{:?}",
        refused.delivery.error
    );
    assert_eq!(taken.load(Ordering::SeqCst), 0);
    // A step that checks no certificate sends it all the same.
    let sent = send(&url, &WebhookCertificateCheck::Skipped).await?;
    assert!(sent.delivery.delivered);
    assert_eq!(taken.load(Ordering::SeqCst), 1);
    Ok(())
}
