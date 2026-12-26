//! What an install tool's request trusts (`http::exchange`): this process's
//! roots, the certificates of the file `NODE_EXTRA_CA_CERTS` names among
//! them, unless it is given a CA of its own, which it trusts alone, as Node
//! trusts a request's own `ca`.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::testing::{run_again, TestCa, TestError};
use ou_ops::http::{exchange, Request};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// Set in the child: the port of the server it asks.
const CHILD_PORT: &str = "OU_OPS_TRUST_ROOTS_CHILD_PORT";
/// Set in the child: a CA that signed nothing it is shown, as PEM.
const CHILD_OTHER_CA: &str = "OU_OPS_TRUST_ROOTS_CHILD_OTHER_CA";

/// A request for `https://127.0.0.1:{port}/`, given `ca` as its own.
fn asking(port: u16, ca: Option<String>) -> Request {
    Request {
        method: reqwest::Method::GET,
        url: format!("https://127.0.0.1:{port}/"),
        host: format!("127.0.0.1:{port}"),
        headers: Vec::new(),
        body: None,
        limit: 1024,
        timeout: Duration::from_secs(10),
        ca,
    }
}

/// Serves `connections` HTTPS connections at 127.0.0.1 in turn, presenting
/// a certificate `ca` signed, each answered "trusted". A client that refuses
/// the certificate is let go.
async fn serve(
    ca: &TestCa,
    connections: usize,
) -> Result<(u16, tokio::task::JoinHandle<()>), TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&["127.0.0.1"])?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let served = tokio::spawn(async move {
        for _ in 0..connections {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            if let Ok(mut tls) = acceptor.accept(tcp).await {
                // A client takes an answer that comes before its request for a broken one.
                let _ = tls.read(&mut [0; 1024]).await;
                let answer =
                    "HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\ntrusted";
                let _ = tls.write_all(answer.as_bytes()).await;
                let _ = tls.shutdown().await;
            }
        }
    });
    Ok((port, served))
}

#[tokio::test]
async fn an_install_tools_request_trusts_node_extra_ca_certs_unless_given_a_ca_of_its_own(
) -> Result<(), TestError> {
    if let Ok(port) = std::env::var(CHILD_PORT) {
        let port: u16 = port.parse()?;
        let said = |why| format!("{why:?}");
        // Without a CA of its own: this process's roots, the certificates
        // NODE_EXTRA_CA_CERTS names among them.
        let answer = exchange(&asking(port, None)).await.map_err(said)?;
        assert_eq!((answer.status, answer.body.as_str()), (200, "trusted"));
        // Given one: that CA alone, NODE_EXTRA_CA_CERTS's certificates left
        // out, whether it signed the server's or not.
        let own = std::fs::read_to_string(std::env::var("NODE_EXTRA_CA_CERTS")?)?;
        let answer = exchange(&asking(port, Some(own))).await.map_err(said)?;
        assert_eq!((answer.status, answer.body.as_str()), (200, "trusted"));
        let other = std::env::var(CHILD_OTHER_CA)?;
        assert!(exchange(&asking(port, Some(other))).await.is_err());
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let other = TestCa::new("Cluster Root")?;
    let file = ca.pem_file()?;
    let (port, served) = serve(&ca, 3).await?;
    run_again(
        "trust_roots::an_install_tools_request_trusts_node_extra_ca_certs_unless_given_a_ca_of_its_own",
        &[
            ("NODE_EXTRA_CA_CERTS", file.path().into()),
            (CHILD_PORT, OsString::from(port.to_string())),
            (CHILD_OTHER_CA, OsString::from(other.pem())),
        ],
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"],
    )
    .await?;
    served.await?;
    Ok(())
}
