//! Where a client for a checked URL connects (`pinned_client`): to the addresses its check
//! approved, or to the outbound proxy the environment names (#17202).

use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{pinned_client, pinned_client_direct};
use reqwest::Client;
use tokio::net::TcpListener;
use url::Url;

type TestResult = Result<(), TestError>;

/// Where the check found a name, which leads somewhere else by now.
const APPROVED: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

async fn answer_of(client: Client, url: &Url) -> Result<String, reqwest::Error> {
    client.get(url.clone()).send().await?.text().await
}

fn builder() -> reqwest::ClientBuilder {
    Client::builder().timeout(Duration::from_secs(10))
}

/// A server at the approved address, and another at the address its name has now, on one port.
async fn servers() -> Result<(Url, [tokio::task::JoinHandle<std::io::Result<()>>; 2]), TestError> {
    let approved = TcpListener::bind((APPROVED, 0)).await?;
    let port = approved.local_addr()?.port();
    let elsewhere = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let serve = |listener, said: &'static str| {
        let app = Router::new().route("/", get(move || async move { said }));
        tokio::spawn(axum::serve(listener, app).into_future())
    };
    Ok((
        Url::parse(&format!("http://localhost:{port}/"))?,
        [serve(approved, "approved"), serve(elsewhere, "elsewhere")],
    ))
}

#[tokio::test]
async fn a_client_goes_through_a_proxy_that_is_named_by_its_host_name() -> TestResult {
    if is_behind_a_proxy() {
        let approved = vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7))];
        let through_a_tunnel = Url::parse("https://hooks.example.com/alert")?;
        let client = pinned_client(builder(), &through_a_tunnel, approved.clone()).build()?;
        let refused = answer_of(client, &through_a_tunnel).await;
        assert!(refused.is_err(), "the proxy refuses it: {refused:?}");
        let forwarded = Url::parse("http://hooks.example.com:8080/alert")?;
        let client = pinned_client(builder(), &forwarded, approved).build()?;
        assert_eq!(answer_of(client, &forwarded).await?, "{}");
        // A URL that holds an address goes through it as well.
        let by_address = Url::parse("http://203.0.113.7/alert")?;
        let client = pinned_client(builder(), &by_address, Vec::new()).build()?;
        assert_eq!(answer_of(client, &by_address).await?, "{}");
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "pinned_clients::a_client_goes_through_a_proxy_that_is_named_by_its_host_name",
        "",
    )
    .await?;
    assert_eq!(
        asked,
        [
            "CONNECT hooks.example.com:443",
            "GET http://hooks.example.com:8080/alert",
            "GET http://203.0.113.7/alert",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_name_that_leads_elsewhere_after_its_check_is_not_followed_there() -> TestResult {
    let (url, _servers) = servers().await?;
    let approved = vec![IpAddr::V4(APPROVED)];
    let plain = builder().build()?;
    assert_eq!(answer_of(plain, &url).await?, "elsewhere");
    let pinned = pinned_client(builder(), &url, approved.clone()).build()?;
    assert_eq!(answer_of(pinned, &url).await?, "approved");
    let direct = pinned_client_direct(builder(), "localhost", approved).build()?;
    assert_eq!(answer_of(direct, &url).await?, "approved");
    Ok(())
}

#[tokio::test]
async fn a_host_in_no_proxy_is_reached_directly_at_the_checked_address() -> TestResult {
    if is_behind_a_proxy() {
        let (url, _servers) = servers().await?;
        let approved = vec![IpAddr::V4(APPROVED)];
        let pinned = pinned_client(builder(), &url, approved.clone()).build()?;
        assert_eq!(answer_of(pinned, &url).await?, "approved");
        // Another name is not looked up, whatever the environment's proxy is called.
        let other = Url::parse("http://other.localhost/")?;
        let pinned = pinned_client(builder(), &url, approved).build()?;
        let refused = answer_of(pinned, &other).await;
        assert!(refused.is_err_and(|error| error.is_connect()));
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "pinned_clients::a_host_in_no_proxy_is_reached_directly_at_the_checked_address",
        "localhost,other.localhost",
    )
    .await?;
    assert!(asked.is_empty(), "the proxy was asked: {asked:?}");
    Ok(())
}
