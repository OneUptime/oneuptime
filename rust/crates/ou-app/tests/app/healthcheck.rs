//! The image's health check: the server on this container's `PORT` answers
//! `/status/ready` with 2xx.

use std::net::SocketAddr;
use std::time::Duration;

use ou_app::healthcheck::{address, check, run, DEFAULT_PORT, READY_PATH};
use ou_config::EnvSource;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;

use crate::support::{closed_port, TestResult, LIMIT};

/// A server on this machine that answers every connection with `answer`.
async fn answering(answer: &'static [u8]) -> TestResult<(SocketAddr, JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await;
            let _ = stream.write_all(answer).await;
        }
    });
    Ok((address, server))
}

#[test]
fn the_port_is_the_container_s() {
    assert_eq!(
        address(&EnvSource::new()),
        format!("127.0.0.1:{DEFAULT_PORT}")
    );
    assert_eq!(
        address(&EnvSource::from_pairs([("PORT", " 4000 ")])),
        "127.0.0.1:4000"
    );
    assert_eq!(
        address(&EnvSource::from_pairs([("PORT", "not-a-port")])),
        format!("127.0.0.1:{DEFAULT_PORT}")
    );
}

#[tokio::test]
async fn ready_is_a_2xx_answer() -> TestResult {
    let (ok, ok_server) = answering(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await?;
    let (busy, busy_server) = answering(b"HTTP/1.1 503 Service Unavailable\r\n\r\n").await?;
    let (silent, silent_server) = answering(b"").await?;
    let limit = Duration::from_secs(5);
    assert_eq!(check(&ok.to_string(), READY_PATH, limit).await, Ok(()));
    let refused = check(&busy.to_string(), READY_PATH, limit).await;
    assert!(refused.is_err_and(|error| error.contains("503")));
    let closed = check(&silent.to_string(), READY_PATH, limit).await;
    assert!(closed.is_err_and(|error| error.ends_with("answered \"\"")));
    let nobody = format!("127.0.0.1:{}", closed_port()?);
    let unasked = check(&nobody, READY_PATH, limit).await;
    assert!(unasked.is_err_and(|error| error.contains("could not be asked")));

    let env = EnvSource::from_pairs([("PORT", ok.port().to_string())]);
    assert_eq!(run(&env).await, Ok(()));

    let binary = env!("CARGO_BIN_EXE_oneuptime-healthcheck");
    let healthy = tokio::time::timeout(
        LIMIT,
        tokio::process::Command::new(binary)
            .env("PORT", ok.port().to_string())
            .status(),
    )
    .await??;
    assert!(healthy.success());
    let unhealthy = tokio::time::timeout(
        LIMIT,
        tokio::process::Command::new(binary)
            .env("PORT", busy.port().to_string())
            .output(),
    )
    .await??;
    assert!(!unhealthy.status.success());
    assert!(String::from_utf8_lossy(&unhealthy.stderr).contains("503"));
    for server in [ok_server, busy_server, silent_server] {
        server.abort();
    }
    Ok(())
}
