//! Website and API monitors of a site that has several addresses, of which one does not answer
//! (#17559).

use super::*;
use crate::monitors::network::PinnedHostResolver;
use crate::test_support::BoxError;
use axum::routing::get;
use axum::Router;
use ou_http_kit::testing::SilentAddress;
use ou_http_kit::AllowlistEntry;
use std::future::IntoFuture;
use tokio::net::TcpListener;

type TestResult = Result<(), BoxError>;

/// What the two kinds of monitor say of a site on `port` with these `addresses`, after one attempt
/// that has `timeout`.
async fn checked(
    port: u16,
    addresses: [SocketAddr; 2],
    timeout: Duration,
) -> [HttpMonitorOutcome; 2] {
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let url = format!("http://shop.example.com:{port}/");
    let website = HttpMonitorRequestConfig::website(&url, false, policy.clone());
    let (none, no_body) = (BTreeMap::new(), ApiRequestBody::None);
    let api = HttpMonitorRequestConfig::api(&url, Method::GET, none, no_body, policy);
    let [website, api] = [website, api].map(|mut config| {
        config.timeout = timeout;
        config.resolver = Arc::new(PinnedHostResolver(addresses.map(|to| to.ip()).to_vec()));
        config
    });
    tokio::join!(execute_http_monitor(&website), execute_http_monitor(&api)).into()
}

#[tokio::test]
async fn a_site_is_online_when_one_of_its_addresses_answers() -> TestResult {
    let site = TcpListener::bind(("127.0.0.1", 0)).await?;
    let alive = site.local_addr()?;
    let app = Router::new().route("/", get(|| async { "open" }));
    let serving = tokio::spawn(axum::serve(site, app).into_future());
    let silent = SilentAddress::on(alive.port()).await?;
    let addresses = [silent.address(), alive];
    for outcome in checked(alive.port(), addresses, Duration::from_secs(10)).await {
        assert!(outcome.is_online, "{outcome:?}");
        assert_eq!(outcome.response_body.as_deref(), Some("open"));
        assert!(outcome.response_time_in_ms < 5_000.0, "{outcome:?}");
    }
    serving.abort();
    Ok(())
}

/// Whoever reads why a site is offline learns of each address what it said.
#[tokio::test]
async fn an_offline_site_s_addresses_are_all_named() -> TestResult {
    let closed = TcpListener::bind(("127.0.0.1", 0)).await?;
    let refusing = closed.local_addr()?;
    drop(closed);
    let silent = SilentAddress::on(refusing.port()).await?;
    let addresses = [silent.address(), refusing];
    let timeout = Duration::from_millis(1500);
    for outcome in checked(refusing.port(), addresses, timeout).await {
        assert!(!outcome.is_online && !outcome.is_timeout, "{outcome:?}");
        assert_eq!(outcome.failure_cause, "Connection Refused.");
        let details = outcome.request_failed_details.ok_or("no details")?;
        assert_eq!(details.error_code.as_deref(), Some("ECONNREFUSED"));
        assert_eq!(
            details.raw_error_message,
            Some(format!(
                "connect ETIMEDOUT {}; connect ECONNREFUSED {refusing}",
                silent.address()
            ))
        );
    }

    // Nobody answered: the check ran out of its time.
    let addresses = [silent.address(), silent.address()];
    for outcome in checked(refusing.port(), addresses, timeout).await {
        assert!(outcome.is_timeout, "{outcome:?}");
        assert_eq!(outcome.failure_cause, "Timeout Error.");
    }
    Ok(())
}
