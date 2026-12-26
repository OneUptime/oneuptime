//! A custom channel is the installation's own service, and often how a page reaches a phone at
//! all. One that is away is asked again after a second and after four more, whatever kept it from
//! answering, as Node's `SignedWebhookPost` and `MqttCustomChannelSender` do (#17524).

use crate::custom_channel_mqtt::{certificates, Certificates};
use crate::support::{hang_up_server, Answer, FakeServer};
use axum::http::StatusCode;
use axum::Router;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::custom_channel::{
    send_custom_channel, CustomChannelConfig, CustomChannelDeliveryOutcome, CustomChannelFailure,
    MqttChannelConfig,
};
use ou_notifications::mqtt_broker::{AskedForFive, Broker};
use ou_runtime::job_places::JobPlaces;
use serde_json::json;
use std::future::pending;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const QUICK: [Duration; 2] = [Duration::from_millis(1), Duration::from_millis(1)];

fn over_http(url: &str) -> CustomChannelConfig {
    CustomChannelConfig {
        id: None,
        name: "Pager".to_string(),
        transport: "http".to_string(),
        webhook_url: Some(url.to_string()),
        secret: None,
        delivery_health: None,
        mqtt: None,
    }
}

fn over_mqtt(broker_url: String, certificates: Option<&Certificates>) -> CustomChannelConfig {
    CustomChannelConfig {
        transport: "mqtt".to_string(),
        webhook_url: None,
        mqtt: Some(MqttChannelConfig {
            broker_url,
            topic_template: "pages/{{user.id}}".to_string(),
            qos: 1,
            retain: false,
            client_id_prefix: "oneuptime".to_string(),
            username: None,
            password: None,
            ca_cert_pem: certificates.map(|it| it.authority.clone()),
            client_cert_pem: certificates.map(|it| it.own.clone()),
            client_key_pem: certificates.map(|it| it.own_key.clone()),
        }),
        ..over_http("")
    }
}

/// Pages somebody through `channel`, with the waits of a page when `delays` is none.
async fn page(
    channel: CustomChannelConfig,
    delays: Option<[Duration; 2]>,
) -> CustomChannelDeliveryOutcome {
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let payload = json!({ "event": "page", "user": { "id": "user-1" } });
    send_custom_channel(&policy, &channel, "page", &payload, delays).await
}

/// An HTTP server that answers each request with what `answer` makes of how many came before.
async fn answering<F, Fut>(answer: F) -> TestResult<(String, Arc<AtomicUsize>)>
where
    F: Fn(usize) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = StatusCode> + Send + 'static,
{
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let routes = Router::new().fallback(move || answer(count.fetch_add(1, Ordering::SeqCst)));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, routes).await;
    });
    Ok((url, asked))
}

/// A load balancer in front of `broker`, which is being restarted: it breaks off every
/// connection until `away` after the first.
async fn load_balancer(broker: SocketAddr, away: Duration) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let mut first = None;
        while let Ok((mut client, _)) = listener.accept().await {
            if first.get_or_insert_with(Instant::now).elapsed() < away {
                continue;
            }
            if let Ok(mut broker) = TcpStream::connect(broker).await {
                let _ = copy_bidirectional(&mut client, &mut broker).await;
            }
        }
    });
    Ok(address)
}

#[tokio::test]
async fn a_page_reaches_a_channel_that_is_away_for_four_seconds() -> TestResult {
    let away = Duration::from_secs(4);
    let first = Arc::new(OnceLock::new());
    let (http, _) = answering(move |_| {
        let is_away = first.get_or_init(Instant::now).elapsed() < away;
        async move {
            if is_away {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            }
        }
    })
    .await?;
    let broker = Broker::start(AskedForFive::SpeaksIt).await?;
    let mqtt = load_balancer(broker.address, away).await?;
    let certificates = certificates()?;
    let behind_tls = Broker::behind_tls(certificates.broker.clone()).await?;
    let mqtts = load_balancer(behind_tls.address, away).await?;
    let (http, mqtt, mqtts) = tokio::join!(
        page(over_http(&http), None),
        page(over_mqtt(format!("mqtt://{mqtt}"), None), None),
        page(
            over_mqtt(format!("mqtts://{mqtts}"), Some(&certificates)),
            None
        ),
    );
    for outcome in [http, mqtt, mqtts] {
        assert!(outcome.delivered, "{outcome:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_channel_is_asked_again_unless_it_refused_the_page() -> TestResult {
    for (status, attempts) in [
        (408, 3),
        (429, 3),
        (500, 3),
        (503, 3),
        (301, 1),
        (400, 1),
        (401, 1),
        (404, 1),
    ] {
        let server = FakeServer::start(vec![Answer::new(status, "")]).await?;
        let outcome = page(over_http(&server.base), Some(QUICK)).await;
        assert!(!outcome.delivered, "HTTP {status}");
        assert_eq!(outcome.status_code, Some(status));
        assert_eq!(outcome.attempts, attempts, "HTTP {status}");
        assert_eq!(server.hits(), usize::try_from(attempts)?, "HTTP {status}");
    }

    let (hangs_up, connections) = hang_up_server().await?;
    let outcome = page(over_http(&hangs_up), Some(QUICK)).await;
    assert_eq!(outcome.failure, Some(CustomChannelFailure::NoAnswer));
    assert_eq!(
        (outcome.attempts, connections.load(Ordering::SeqCst)),
        (3, 3)
    );
    Ok(())
}

#[tokio::test]
async fn a_channel_that_does_not_answer_in_time_is_asked_again() -> TestResult {
    let (url, asked) = answering(|before| async move {
        if before == 0 {
            pending::<()>().await;
        }
        StatusCode::OK
    })
    .await?;
    let outcome = page(over_http(&url), Some(QUICK)).await;
    assert!(outcome.delivered, "{outcome:?}");
    assert_eq!((outcome.attempts, asked.load(Ordering::SeqCst)), (2, 2));
    Ok(())
}

#[tokio::test]
async fn a_channel_is_left_alone_for_as_long_as_it_asks_and_no_shorter_than_the_waits() -> TestResult
{
    for (asked_for, delay, at_least) in [
        ("1", Duration::ZERO, Duration::from_secs(1)),
        ("0", Duration::from_millis(300), Duration::from_millis(300)),
    ] {
        let server = FakeServer::start(vec![
            Answer::new(503, "").with_header("retry-after", asked_for),
            Answer::new(200, ""),
        ])
        .await?;
        let begun = Instant::now();
        let outcome = page(over_http(&server.base), Some([delay, delay])).await;
        assert!(outcome.delivered, "{outcome:?}");
        assert!(begun.elapsed() >= at_least, "Retry-After: {asked_for}");
    }
    Ok(())
}

#[tokio::test]
async fn another_job_runs_while_a_channel_that_is_away_is_left_alone() -> TestResult {
    let places = Arc::new(JobPlaces::new(1, &[]));
    let (url, asked) = answering(|_| async { StatusCode::SERVICE_UNAVAILABLE }).await?;
    let paging = tokio::spawn(places.take("Pages").await.hold_while(async move {
        let long = Duration::from_secs(60);
        page(over_http(&url), Some([long, long])).await
    }));
    timeout(Duration::from_secs(20), async {
        while asked.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    // The answer has come, or comes any moment, and the channel is left alone for a minute.
    tokio::time::sleep(Duration::from_millis(200)).await;
    timeout(Duration::from_secs(20), places.take("Pages")).await?;
    paging.abort();
    Ok(())
}
