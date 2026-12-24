//! What is sent to an address somebody typed goes through the outbound proxy the environment
//! names, also when it names it by its host name (#17202). Each test runs itself again as a
//! child process behind such a proxy, which then tells what it was asked for.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use ou_cache::LocalCacheBackend;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::{
    project_call_sms_config_to_alternative_config, send_signed_webhook, send_unified_push,
    AlternativeTelephonyDispatcher, PushEndpointOutcome, SmtpOAuthConfig, SmtpOAuthGrant,
    SmtpOAuthService, UnifiedPushDeviceKeys, UnifiedPushSubscription,
};
use serde_json::json;

use crate::telephony_support::project_config;

type TestResult = Result<(), TestError>;

/// Where the check of the test's hosts found them.
const FOUND: IpAddr = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));

fn allowing_localhost() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("localhost".to_owned())],
        ..SsrfPolicy::default()
    }
}

#[tokio::test]
async fn a_webhook_goes_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let sent = send_signed_webhook(
            &SsrfPolicy::default(),
            "http://hooks.example.com/alert",
            vec![FOUND],
            None,
            None,
            &json!({ "text": "Checkout is down" }),
            [Duration::ZERO; 2],
        )
        .await?;
        assert!(sent.delivered, "{sent:?}");
        return Ok(());
    }
    let asked = run_behind_a_proxy("behind_a_proxy::a_webhook_goes_through_the_proxy", "").await?;
    assert_eq!(asked, ["POST http://hooks.example.com/alert"]);
    Ok(())
}

#[tokio::test]
async fn a_push_message_through_unified_push_goes_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let device = UnifiedPushDeviceKeys::generate()?;
        let subscription = UnifiedPushSubscription {
            endpoint: "http://push.example.com/up/abc".to_owned(),
            p256dh: device.p256dh.clone(),
            auth: device.auth.clone(),
            distributor: None,
        };
        let policy = SsrfPolicy::default();
        let sent = send_unified_push(&policy, &subscription, vec![FOUND], b"{}", "high").await?;
        assert_eq!(sent, PushEndpointOutcome::Delivered);
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "behind_a_proxy::a_push_message_through_unified_push_goes_through_the_proxy",
        "",
    )
    .await?;
    assert_eq!(asked, ["POST http://push.example.com/up/abc"]);
    Ok(())
}

#[tokio::test]
async fn a_text_through_a_project_s_own_provider_goes_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let settings = json!({ "url": "http://localhost:8090/send" });
        let saved = project_config("HTTP Template", settings, &json!({}));
        let provider =
            project_call_sms_config_to_alternative_config(&saved).ok_or("no provider")?;
        let _ = AlternativeTelephonyDispatcher::new()
            .with_ssrf_policy(allowing_localhost())
            .dispatch(&provider, "+15551112222", "Checkout is down", false)
            .await;
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "behind_a_proxy::a_text_through_a_project_s_own_provider_goes_through_the_proxy",
        "",
    )
    .await?;
    assert_eq!(asked, ["POST http://localhost:8090/send"]);
    Ok(())
}

#[tokio::test]
async fn an_smtp_server_s_token_is_fetched_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let answered = SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(10)))
            .with_ssrf_policy(allowing_localhost())
            .get_access_token(&SmtpOAuthConfig {
                token_url: "http://localhost:8091/token".to_owned(),
                client_id: "client".to_owned(),
                scope: "mail".to_owned(),
                grant: SmtpOAuthGrant::ClientCredentials {
                    client_secret: "secret".to_owned(),
                },
            })
            .await;
        // The proxy's own answer, which holds no token.
        assert!(answered.is_err());
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "behind_a_proxy::an_smtp_server_s_token_is_fetched_through_the_proxy",
        "",
    )
    .await?;
    assert_eq!(asked, ["POST http://localhost:8091/token"]);
    Ok(())
}
