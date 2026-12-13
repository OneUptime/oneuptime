//! The image's health check, `oneuptime-healthcheck`. The image has no
//! shell and no curl, so Docker's `HEALTHCHECK` runs this in place of the
//! compose file's `curl -fsS http://127.0.0.1:$PORT/status/ready`: it asks
//! the server on this container's `PORT` for `/status/ready` and succeeds
//! on a 2xx answer.

use std::time::Duration;

use ou_config::EnvSource;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The port the server listens on when `PORT` names none (the image's `PORT`).
pub const DEFAULT_PORT: u16 = 3002;

/// What is asked for: Node's readiness check.
pub const READY_PATH: &str = "/status/ready";

/// How long the answer may take (the compose file's `timeout`, less a margin).
pub const TIMEOUT: Duration = Duration::from_secs(8);

/// Where the server is: this container's loopback address, on `PORT`.
pub fn address(env: &EnvSource) -> String {
    let port = env
        .get_non_empty("PORT")
        .and_then(|port| port.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);
    format!("127.0.0.1:{port}")
}

/// Asks the server at `address` for `path`: `Ok` when it answers 2xx.
pub async fn check(address: &str, path: &str, limit: Duration) -> Result<(), String> {
    let status_line = crate::health::within(limit, async {
        let mut stream = TcpStream::connect(address).await?;
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut head = Vec::new();
        let mut chunk = [0_u8; 256];
        while !head.windows(2).any(|pair| pair == b"\r\n") && head.len() < 4096 {
            let read = stream.read(&mut chunk).await?;
            if read == 0 {
                break;
            }
            head.extend_from_slice(chunk.get(..read).unwrap_or_default());
        }
        Ok::<_, std::io::Error>(
            String::from_utf8_lossy(&head)
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
        )
    })
    .await
    .map_err(|error| format!("{address}{path} could not be asked: {error}"))?;
    let status = status_line.split(' ').nth(1).unwrap_or_default();
    if status.len() == 3 && status.starts_with('2') {
        Ok(())
    } else {
        Err(format!("{address}{path} answered \"{status_line}\""))
    }
}

/// The health check: `/status/ready` on this container's `PORT`.
pub async fn run(env: &EnvSource) -> Result<(), String> {
    check(&address(env), READY_PATH, TIMEOUT).await
}
