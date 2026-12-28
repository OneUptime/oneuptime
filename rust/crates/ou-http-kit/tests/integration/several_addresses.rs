//! Requests to a server that has several addresses, of which one does not answer, or none
//! (#17559).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use http::{HeaderMap, Method};
use ou_http_kit::testing::{SilentAddress, TestError};
use ou_http_kit::{
    AllowlistEntry, CertificateCheck, PinnedRequest, PinnedRequestError, RetryConfig, SsrfPolicy,
    TlsOptions,
};
use tokio::net::TcpListener;

/// Where nothing listens, at the port the silent address has too.
struct Dead {
    silent: SilentAddress,
    refusing: SocketAddr,
}

impl Dead {
    async fn server() -> Result<Self, TestError> {
        let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let refusing = closed.local_addr()?;
        drop(closed);
        let silent = SilentAddress::on(refusing.port()).await?;
        Ok(Self { silent, refusing })
    }

    fn url(&self) -> String {
        format!("http://hooks.example.com:{}/", self.refusing.port())
    }
}

/// Why a request to `url` that has `limit` got no answer, and how long that took.
async fn failure(
    url: &str,
    addresses: Vec<IpAddr>,
    limit: Duration,
) -> Result<(String, Duration), TestError> {
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let retry = RetryConfig {
        request_timeout: limit,
        max_attempts: 1,
        ..RetryConfig::default()
    };
    let began = Instant::now();
    let request = PinnedRequest {
        method: Method::GET,
        url,
        resolved_ips: addresses,
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::Required,
        tls_options: TlsOptions::default(),
    };
    match request.send_direct(&policy, &retry).await {
        Err(PinnedRequestError::Unanswered { reason }) => Ok((reason.to_string(), began.elapsed())),
        other => Err(format!("{other:?}").into()),
    }
}

/// Whoever reads the error learns of each address why it was not reached, before the request's
/// own time is over.
#[tokio::test]
async fn a_request_names_each_address_and_what_it_said() -> Result<(), TestError> {
    let dead = Dead::server().await?;
    let (silent, refusing) = (dead.silent.address(), dead.refusing);
    let limit = Duration::from_millis(1500);
    let no_answer = format!("connect ETIMEDOUT {silent}");
    let refusal = format!("connect ECONNREFUSED {refusing}");
    for (addresses, words) in [
        ([silent, refusing], [&no_answer, &refusal]),
        ([refusing, silent], [&refusal, &no_answer]),
    ] {
        let addresses = addresses.map(|address| address.ip()).to_vec();
        let (told, took) = failure(&dead.url(), addresses, limit).await?;
        assert_eq!(told, format!("{}; {}", words[0], words[1]));
        assert!(took < limit, "{took:?}");
    }
    // Nothing said anything: the request's time is over, and that is all there is to tell.
    let (told, took) = failure(&dead.url(), vec![silent.ip()], limit).await?;
    assert!(told.contains("timed out"), "{told}");
    assert!(took >= limit, "{took:?}");
    Ok(())
}

/// The clients of the server and the probe open a connection to the first address that answers.
#[cfg(feature = "openssl")]
mod of_a_client {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use ou_http_kit::{given_up_after, pinned_client, trusting_process_roots, unanswered_reason};
    use reqwest::Client;
    use std::future::IntoFuture;
    use url::Url;

    /// The request of a client for a checked URL whose host has `addresses`.
    async fn answer(url: &str, addresses: [SocketAddr; 2]) -> Result<String, TestError> {
        let url = Url::parse(url)?;
        let addresses = addresses.map(|address| address.ip()).to_vec();
        let builder = trusting_process_roots(Client::builder());
        let client = pinned_client(builder, &url, addresses).build()?;
        Ok(client.get(url).send().await?.text().await?)
    }

    #[tokio::test]
    async fn the_next_address_is_taken_when_one_does_not_answer() -> Result<(), TestError> {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let alive = server.local_addr()?;
        let app = Router::new().route("/", get(|| async { "hello" }));
        let serving = tokio::spawn(axum::serve(server, app).into_future());
        let silent = SilentAddress::on(alive.port()).await?;
        let url = format!("http://hooks.example.com:{}/", alive.port());
        let began = Instant::now();
        assert_eq!(answer(&url, [silent.address(), alive]).await?, "hello");
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        serving.abort();
        Ok(())
    }

    #[tokio::test]
    async fn an_error_names_each_address() -> Result<(), TestError> {
        let dead = Dead::server().await?;
        let (silent, refusing) = (dead.silent.address(), dead.refusing);
        let limit = Duration::from_secs(1);
        let url = dead.url();
        let asked = given_up_after(limit, answer(&url, [silent, refusing]));
        let error = tokio::time::timeout(limit, asked).await?;
        let error = error.err().ok_or("connected")?;
        let error = error.downcast_ref().ok_or("not a client's")?;
        assert_eq!(
            unanswered_reason(error, &[]).to_string(),
            format!("connect ETIMEDOUT {silent}; connect ECONNREFUSED {refusing}")
        );

        // They refuse at once, and are not asked again.
        let other = SocketAddr::from(([127, 0, 0, 3], refusing.port()));
        let began = Instant::now();
        let error = answer(&url, [other, refusing]).await;
        let error = error.err().ok_or("connected")?;
        let error = error.downcast_ref().ok_or("not a client's")?;
        assert_eq!(
            unanswered_reason(error, &[]).to_string(),
            format!("connect ECONNREFUSED {other}; connect ECONNREFUSED {refusing}")
        );
        assert!(began.elapsed() < limit, "{:?}", began.elapsed());
        Ok(())
    }
}
