//! `MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG`: the requests of one mail config an
//! HTTP mail API (SES, SendGrid, Postmark and the like) has in flight at
//! once, as Node's `HttpMailApi.withSendSlot` held them (#14400). A suite of
//! its own: it sets what the whole process goes by.

mod email_support;

use axum::routing::post;
use axum::Router;
use email_support::{serve, TestResult};
use http::HeaderMap;
use ou_notifications::email::{
    max_in_flight_per_config, set_max_in_flight_per_config, EmailError, HttpMailApi, MailApiAnswer,
    DEFAULT_MAX_IN_FLIGHT_PER_CONFIG,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn read_answer(answer: &MailApiAnswer<'_>) -> Result<String, EmailError> {
    Ok(answer.body.to_owned())
}

/// A provider that answers after a while, counting the requests it holds at
/// once and the most it ever held.
async fn slow_provider() -> Result<(String, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let holding = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let (held, highest) = (Arc::clone(&holding), Arc::clone(&most));
    let app = Router::new().route(
        "/send",
        post(move || {
            let (held, highest) = (Arc::clone(&held), Arc::clone(&highest));
            async move {
                let now = held.fetch_add(1, Ordering::SeqCst) + 1;
                highest.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
                held.fetch_sub(1, Ordering::SeqCst);
                "sent"
            }
        }),
    );
    Ok((format!("{}/send", serve(app).await?), most))
}

async fn send(api: HttpMailApi, url: String) -> Result<String, EmailError> {
    api.send(
        "Fake",
        "one-config",
        &url,
        HeaderMap::new(),
        b"{}".to_vec(),
        &[],
        read_answer,
    )
    .await
}

#[tokio::test]
async fn one_config_has_as_many_requests_in_flight_as_the_setting_says() -> TestResult {
    // Node's ten, until the server sets what it read.
    assert_eq!(max_in_flight_per_config(), DEFAULT_MAX_IN_FLIGHT_PER_CONFIG);
    assert_eq!(HttpMailApi::default().max_in_flight_per_config, 10);
    set_max_in_flight_per_config(2);
    let api = HttpMailApi::new(Duration::from_secs(5));
    assert_eq!(api.max_in_flight_per_config, 2);

    let (url, most) = slow_provider().await?;
    // Six sends of one config at once, some with a deadline of their own:
    // never more than two reach the provider together.
    let sends: Vec<_> = (0..6)
        .map(|n| {
            let api = if n % 2 == 0 {
                api.clone()
            } else {
                api.with_timeout(Duration::from_secs(4))
            };
            tokio::spawn(send(api, url.clone()))
        })
        .collect();
    for sent in sends {
        assert_eq!(sent.await??, "sent");
    }
    assert_eq!(most.load(Ordering::SeqCst), 2);

    // At least one is always let through.
    set_max_in_flight_per_config(0);
    assert_eq!(max_in_flight_per_config(), 1);
    Ok(())
}
