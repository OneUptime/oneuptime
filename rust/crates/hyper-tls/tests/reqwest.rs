//! reqwest over this crate: how it goes through a server's addresses, and what it says of them.

use ou_connect::{addresses_for, BoxError, NotConnected, TunnelRefused, Whose};
use ou_tls::testing::{Certificate, Server, Speaks, TestError, Wanted, HOST};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, Proxy};
use std::error::Error;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), TestError>;

const ANSWER: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

/// A resolver as the clients of the server and the probe have, which finds these addresses for
/// every name.
struct Finds(Vec<SocketAddr>);

impl Resolve for Finds {
    fn resolve(&self, _: Name) -> Resolving {
        let found = self.0.clone();
        Box::pin(async move {
            let found = async { Ok::<_, BoxError>(found) };
            let answer = addresses_for(Whose::Server, found).await?;
            Ok(Box::new(answer.into_iter()) as Addrs)
        })
    }
}

/// What a client gets from `scheme://tls.example.com:port`, whose addresses are 127.0.0.`last`.
async fn get(
    scheme: &str,
    port: u16,
    last: &[u8],
    root: &Certificate,
) -> Result<String, TestError> {
    let addresses = last
        .iter()
        .map(|&last| SocketAddr::from(([127, 0, 0, last], 0)));
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .add_root_certificate(reqwest::Certificate::from_der(&root.der()?)?)
        .dns_resolver(Arc::new(Finds(addresses.collect())))
        .build()?;
    let url = format!("{scheme}://{HOST}:{port}/");
    Ok(client.get(url).send().await?.text().await?)
}

/// `error` with every cause below it.
fn causes<'a>(error: &'a (dyn Error + 'static)) -> Vec<&'a (dyn Error + 'static)> {
    std::iter::successors(Some(error), |&error| {
        let inside = error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref);
        inside.map(|error| error as _).or_else(|| error.source())
    })
    .collect()
}

#[tokio::test]
async fn a_client_goes_on_to_the_next_address() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    let site = Server::answering(Speaks::Tls13.server(&certificate, None)?, ANSWER).await?;
    // Nothing listens on 127.0.0.9 and 127.0.0.8.
    assert_eq!(get("https", site.port(), &[9, 8, 1], &root).await?, "ok");

    let plain = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = plain.local_addr()?.port();
    let answering = tokio::spawn(async move {
        let (mut client, _) = plain.accept().await?;
        let _ = client.read(&mut [0; 1024]).await?;
        client.write_all(ANSWER.as_bytes()).await
    });
    assert_eq!(get("http", port, &[9, 1], &root).await?, "ok");
    answering.await??;
    Ok(())
}

#[tokio::test]
async fn the_error_of_a_client_names_every_address() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let closed = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = closed.local_addr()?.port();
    drop(closed);
    for scheme in ["http", "https"] {
        let error = get(scheme, port, &[9, 1], &root).await.err();
        let error = error.ok_or("connected")?;
        let error = error
            .downcast_ref::<reqwest::Error>()
            .ok_or("not reqwest's")?;
        assert!(error.is_connect(), "{error:?}");
        let named = causes(error).into_iter().find_map(NotConnected::inside);
        let words =
            format!("127.0.0.9:{port}: Connection refused; 127.0.0.1:{port}: Connection refused");
        assert_eq!(named.map(ToString::to_string), Some(words), "{error:?}");

        // Of a server with one address it is what it always was.
        let error = get(scheme, port, &[1], &root).await.err();
        let error = error.ok_or("connected")?;
        let causes = causes(&*error);
        assert!(!causes
            .iter()
            .any(|cause| NotConnected::inside(*cause).is_some()));
        assert!(
            causes
                .iter()
                .any(|cause| cause.to_string() == "tcp connect error"),
            "{causes:?}"
        );
    }
    Ok(())
}

/// A client with a resolver that knows nothing of this, or an address in its URL, connects as
/// reqwest does.
#[tokio::test]
async fn a_client_finds_a_server_without_our_resolver() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    let site = Server::answering(Speaks::Tls13.server(&certificate, None)?, ANSWER).await?;
    let trusted = reqwest::Certificate::from_der(&root.der()?)?;
    let client = Client::builder()
        .add_root_certificate(trusted)
        .resolve(HOST, site.address)
        .build()?;
    let url = format!("https://{HOST}:{}/", site.port());
    assert_eq!(client.get(url).send().await?.text().await?, "ok");
    let unchecked = Client::builder()
        .danger_accept_invalid_certs(true)
        .build()?;
    let url = format!("https://{}/", site.address);
    assert_eq!(unchecked.get(url).send().await?.text().await?, "ok");
    Ok(())
}

/// A proxy over plain HTTP, which sends its answer in two pieces, and one over HTTPS.
#[tokio::test]
async fn a_client_tells_what_a_proxy_answered_that_opened_no_connection() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    let refusal = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
    let over_tls = Server::answering(Speaks::Tls13.server(&certificate, None)?, refusal).await?;
    let plain = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = plain.local_addr()?.port();
    let answering = tokio::spawn(async move {
        let (mut client, _) = plain.accept().await?;
        client.set_nodelay(true)?;
        let _ = client.read(&mut [0; 1024]).await?;
        let (first, rest) = refusal.split_at(10);
        client.write_all(first.as_bytes()).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        client.write_all(rest.as_bytes()).await
    });
    for proxy in [
        format!("http://{HOST}:{port}"),
        format!("https://{HOST}:{}", over_tls.port()),
    ] {
        let here = SocketAddr::from(([127, 0, 0, 1], 0));
        let client = Client::builder()
            .proxy(Proxy::https(&proxy)?)
            .add_root_certificate(reqwest::Certificate::from_der(&root.der()?)?)
            .dns_resolver(Arc::new(Finds(vec![here])))
            .timeout(Duration::from_secs(20))
            .build()?;
        let error = client.get("https://api.example.com/").send().await.err();
        let error = error.ok_or("the proxy opened a connection")?;
        assert!(error.is_connect(), "{error:?}");
        let refused = causes(&error).into_iter().find_map(TunnelRefused::inside);
        let answer = refused.map(TunnelRefused::answer);
        assert_eq!(answer.as_deref(), Some("403 Forbidden"), "{error:?}");
    }
    answering.await??;
    Ok(())
}
