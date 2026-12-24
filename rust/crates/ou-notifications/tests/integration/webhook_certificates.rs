//! A webhook's receiver's certificate, checked as a playbook's Send Webhook step says (#10440): as
//! every request checks one, by the step's CA certificate alone, or not at all - against a local
//! HTTPS receiver presenting a certificate a CA made for the test signed, and nothing sent where
//! the certificate is refused, which says why.

use ou_http_kit::testing::{run_again, TestCa};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::messaging_push::{
    send_signed_webhook_checked, CertificateRefusal, CheckedWebhookDelivery,
    WebhookCertificateCheck,
};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::support::https_server;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), TestError>;

const QUICK: [Duration; 2] = [Duration::from_millis(1), Duration::from_millis(1)];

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
    let (base, taken) = https_server(&ca, &["127.0.0.1"]).await?;
    let url = format!("{base}/hooks");

    // As every request checks one: nobody this process trusts signed it.
    let refused = send(&url, &WebhookCertificateCheck::AsEveryRequest).await?;
    assert!(!refused.delivery.delivered);
    assert_eq!(refused.delivery.status_code, None);
    assert_eq!(
        refused.certificate_refusal(),
        Some(&CertificateRefusal::Untrusted),
        "{:?}",
        refused.delivery.error
    );
    // By another CA alone: not that one either.
    let other = TestCa::new("Another CA")?;
    let refused = send(&url, &WebhookCertificateCheck::ByCaCertificate(other.pem())).await?;
    assert_eq!(
        refused.certificate_refusal(),
        Some(&CertificateRefusal::Untrusted)
    );
    assert_eq!(taken.load(Ordering::SeqCst), 0, "nothing was sent");

    // By the CA that signed it: sent.
    let sent = send(&url, &WebhookCertificateCheck::ByCaCertificate(ca.pem())).await?;
    assert!(sent.delivery.delivered);
    assert_eq!(sent.delivery.status_code, Some(200));
    assert_eq!(sent.no_answer, None);
    // Not checked at all: sent.
    let sent = send(&url, &WebhookCertificateCheck::Skipped).await?;
    assert!(sent.delivery.delivered);
    assert_eq!(taken.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn a_certificate_for_another_host_is_refused_whoever_signed_it() -> TestResult {
    let ca = TestCa::new("Webhook Receivers CA")?;
    let (base, taken) = https_server(&ca, &["hooks.example.com"]).await?;
    let url = format!("{base}/hooks");

    let refused = send(&url, &WebhookCertificateCheck::ByCaCertificate(ca.pem())).await?;
    assert!(!refused.delivery.delivered);
    assert_eq!(
        refused.certificate_refusal(),
        Some(&CertificateRefusal::ForAnotherHost),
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

/// Set in the child: where the receiver takes webhooks.
const RECEIVER: &str = "OU_TEST_WEBHOOK_RECEIVER";

/// With `NODE_TLS_REJECT_UNAUTHORIZED=0` an on-call rule's webhook goes to a receiver with any
/// certificate, and so does one of a step that names a CA (#17957).
#[tokio::test]
async fn where_no_certificate_is_checked_every_receiver_gets_its_webhook() -> TestResult {
    let ca = TestCa::new("Webhook Receivers CA")?;
    if let Ok(url) = std::env::var(RECEIVER) {
        let by_another = WebhookCertificateCheck::ByCaCertificate(ca.pem());
        for check in [WebhookCertificateCheck::AsEveryRequest, by_another] {
            let sent = send(&url, &check).await?;
            assert!(sent.delivery.delivered, "{:?}", sent.delivery.error);
        }
        return Ok(());
    }
    let (base, taken) = https_server(&ca, &["hooks.example.com"]).await?;
    let set = [
        (RECEIVER, format!("{base}/hooks").into()),
        ("NODE_TLS_REJECT_UNAUTHORIZED", "0".into()),
    ];
    let test =
        "webhook_certificates::where_no_certificate_is_checked_every_receiver_gets_its_webhook";
    run_again(test, &set, &[]).await?;
    assert_eq!(taken.load(Ordering::SeqCst), 2);
    Ok(())
}
