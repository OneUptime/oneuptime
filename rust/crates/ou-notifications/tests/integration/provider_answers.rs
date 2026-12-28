//! What is made of what a provider of SMS and calls answers: one that is busy or breaks off is
//! asked again, one that refuses is not, and nobody is called a second time because an answer was
//! lost. What each provider is asked for is held against Node in `provider_requests.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::routing::any;
use axum::{Json, Router};
use ou_notifications::{AlternativeProviderConfig, TelephonyError};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Barrier;

use crate::support::{hang_up_server, Answer, FakeServer, TestResult};
use crate::telephony_support::{dispatcher_asking, provider_accounts, ready_for_message};

const TO: &str = "+15552223333";
/// The providers that know a call they were asked for before.
const KNOWS_A_REPEATED_CALL: [&str; 1] = ["Azure Communication Services"];

fn telnyx(is_call: bool) -> Result<AlternativeProviderConfig, String> {
    let settings = json!({ "fromNumber": "+15550001111", "texmlApplicationId": "app-1" });
    ready_for_message("Telnyx", settings, &json!({ "apiKey": "key-1" }), is_call)
}

fn accepted() -> Answer {
    Answer::json(200, &json!({ "data": { "id": "message-1" } }))
}

#[tokio::test]
async fn a_busy_provider_is_asked_again_after_the_time_it_asks_for() -> TestResult {
    let a_second = Answer::new(429, "slow down").with_header("retry-after", "1");
    for is_call in [false, true] {
        for (busy, wait) in [
            (a_second.clone(), Duration::from_secs(1)),
            (Answer::new(503, "busy"), Duration::ZERO),
        ] {
            let server = FakeServer::start(vec![busy, accepted()]).await?;
            let began = Instant::now();
            let sent = dispatcher_asking(&server.base)?
                .dispatch(&telnyx(is_call)?, TO, "Disk full", is_call)
                .await?;
            assert_eq!(sent.external_id.as_deref(), Some("message-1"));
            assert!(began.elapsed() >= wait);
            assert_eq!(server.hits(), 2);
            assert_eq!(server.request(0)?.body, server.request(1)?.body);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_provider_that_refuses_is_not_asked_again() -> TestResult {
    for (status, is_call) in [(400, false), (401, false), (400, true), (401, true)] {
        let server = FakeServer::start(vec![Answer::new(status, "no"), accepted()]).await?;
        let refused = dispatcher_asking(&server.base)?
            .dispatch(&telnyx(is_call)?, TO, "Disk full", is_call)
            .await;
        assert!(
            matches!(&refused, Err(TelephonyError::Provider { status_code, .. }) if *status_code == status),
            "{refused:?}"
        );
        assert_eq!(server.hits(), 1);
    }
    Ok(())
}

/// An SMS that may have been taken is sent again: it may come twice, which is better than not at
/// all. Nobody is called twice: a call is asked for again only where the provider knows it by the
/// ID of the request.
#[tokio::test]
async fn nobody_is_called_twice_because_an_answer_was_lost() -> TestResult {
    for account in provider_accounts()? {
        for &is_call in account.channels {
            let name = format!("{}, a call: {is_call}", account.provider);
            let config = account.ready_for_message(is_call)?;
            let is_repeated = !is_call || KNOWS_A_REPEATED_CALL.contains(&account.provider);

            // The provider hangs up before it answers.
            let (url, asked) = hang_up_server().await?;
            let lost = dispatcher_asking(&url)?
                .dispatch(&config, TO, "Disk full", is_call)
                .await;
            assert!(
                matches!(lost, Err(TelephonyError::Transport(_))),
                "{name}: {lost:?}"
            );
            let times = if is_repeated { 3 } else { 1 };
            assert_eq!(asked.load(Ordering::SeqCst), times, "{name}");

            // What stands before it gives up waiting for the answer.
            let answer = json!({ "messages": [{ "status": "0" }] });
            let server =
                FakeServer::start(vec![Answer::new(504, ""), Answer::json(200, &answer)]).await?;
            let sent = dispatcher_asking(&server.base)?
                .dispatch(&config, TO, "Disk full", is_call)
                .await;
            assert_eq!(sent.is_ok(), is_repeated, "{name}: {sent:?}");
            assert_eq!(server.hits(), if is_repeated { 2 } else { 1 }, "{name}");
            if is_call && is_repeated {
                let id = "repeatability-request-id";
                let first = server.request(0)?;
                assert!(!first.header(id).is_empty(), "{name}");
                assert_eq!(first.header(id), server.request(1)?.header(id), "{name}");
            }
        }
    }
    Ok(())
}

/// Thirty people are paged at once through one account: no more than ten requests are open.
#[tokio::test]
async fn an_account_has_ten_requests_open_at_most() -> TestResult {
    let open = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let ten = Arc::new(Barrier::new(10));
    let app = {
        let (open, most, ten) = (Arc::clone(&open), Arc::clone(&most), Arc::clone(&ten));
        Router::new().fallback(any(move || {
            let (open, most, ten) = (Arc::clone(&open), Arc::clone(&most), Arc::clone(&ten));
            async move {
                most.fetch_max(open.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                // Answered when ten are open, and after the time an eleventh would take to come.
                ten.wait().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                open.fetch_sub(1, Ordering::SeqCst);
                Json(json!({ "data": { "id": "message-1" } }))
            }
        }))
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let serving = tokio::spawn(async move { axum::serve(listener, app).await });

    let dispatcher = Arc::new(dispatcher_asking(&base)?);
    let mut pages = tokio::task::JoinSet::new();
    for _ in 0..30 {
        let (dispatcher, config) = (Arc::clone(&dispatcher), telnyx(false)?);
        pages.spawn(async move { dispatcher.dispatch(&config, TO, "Disk full", false).await });
    }
    let mut sent = 0;
    while let Some(page) = pages.join_next().await {
        page??;
        sent += 1;
    }
    assert_eq!(sent, 30);
    assert_eq!(most.load(Ordering::SeqCst), 10);
    serving.abort();
    Ok(())
}

/// A gateway that gives a token to `client`, which it says ends after `seconds`.
fn signing_in(client: &str) -> Result<AlternativeProviderConfig, String> {
    ready_for_message(
        "HTTP Template",
        json!({
            "url": "https://sms.example.com/send",
            "fromNumber": "+15550001111",
            "tokenAuthMode": "oauth2-client-credentials",
            "tokenUrl": "https://sms.example.com/token",
            "oauth2ClientId": client,
        }),
        &json!({ "oauth2ClientSecret": "client-secret" }),
        false,
    )
}

fn paths(server: &FakeServer) -> Vec<String> {
    let requests = server.requests();
    requests.into_iter().map(|request| request.path).collect()
}

#[tokio::test]
async fn a_gateway_s_token_is_used_until_it_ends() -> TestResult {
    let token = |seconds: u32| {
        Answer::json(
            200,
            &json!({ "access_token": "token-1", "expires_in": seconds }),
        )
    };
    let taken = || Answer::json(200, &json!({ "id": "message-1" }));

    let lasting = FakeServer::start(vec![token(3600), taken()]).await?;
    let config = signing_in("client-of-a-lasting-token")?;
    for _ in 0..2 {
        dispatcher_asking(&lasting.base)?
            .dispatch(&config, TO, "Disk full", false)
            .await?;
    }
    assert_eq!(paths(&lasting), ["/token", "/send", "/send"]);
    assert_eq!(
        lasting.request(2)?.header("authorization"),
        "Bearer token-1"
    );

    let short = FakeServer::start(vec![token(1), taken(), token(1), taken()]).await?;
    let config = signing_in("client-of-a-short-token")?;
    for _ in 0..2 {
        dispatcher_asking(&short.base)?
            .dispatch(&config, TO, "Disk full", false)
            .await?;
        // It is renewed after half its time.
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    assert_eq!(paths(&short), ["/token", "/send", "/token", "/send"]);
    Ok(())
}

/// A token the gateway takes no longer is fetched once more, and not for as long as it refuses.
#[tokio::test]
async fn a_refused_token_is_fetched_once_more() -> TestResult {
    let token = |name: &str| Answer::json(200, &json!({ "access_token": name }));
    let server = FakeServer::start(vec![
        token("token-1"),
        Answer::new(401, "unknown token-1"),
        token("token-2"),
        Answer::new(401, "unknown token-2"),
    ])
    .await?;
    let refused = dispatcher_asking(&server.base)?
        .dispatch(
            &signing_in("client-that-is-refused")?,
            TO,
            "Disk full",
            false,
        )
        .await;
    assert_eq!(paths(&server), ["/token", "/send", "/token", "/send"]);
    assert_eq!(server.request(3)?.header("authorization"), "Bearer token-2");
    let told = refused.err().ok_or("it was sent")?.to_string();
    for secret in ["token-1", "token-2", "client-secret"] {
        assert!(!told.contains(secret), "{told}");
    }
    Ok(())
}
