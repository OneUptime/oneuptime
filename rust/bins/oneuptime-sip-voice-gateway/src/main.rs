//! `oneuptime-sip-voice-gateway`, the program of the `oneuptime/sip-voice-gateway`
//! image: the SIP voice gateway, configured by its environment
//! (`ou_sip_gateway::config`).
//!
//! `oneuptime-sip-voice-gateway healthcheck` is the image's health check:
//! the image has no shell or curl, so it asks the gateway on this
//! container's `PORT` for `/healthz` itself, and succeeds on a 2xx answer
//! (a gateway whose registration has failed answers 503).

use std::process::ExitCode;
use std::time::Duration;

use ou_config::EnvSource;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// How long the health check's answer may take (the image's `--timeout`).
const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("The SIP voice gateway could not start its runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(error) => {
            eprintln!("The SIP voice gateway could not read its environment: {error}");
            return ExitCode::FAILURE;
        }
    };

    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return match runtime.block_on(healthcheck(&env)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }

    // Warnings (a NODE_EXTRA_CA_CERTS file that cannot be read) go to stderr,
    // as Node printed them; RUST_LOG says more when it is set.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();

    match runtime.block_on(ou_sip_gateway::run(&env)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("The SIP voice gateway stopped: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Asks the gateway on `PORT` for `/healthz`: `Ok` when it answers 2xx.
async fn healthcheck(env: &EnvSource) -> Result<(), String> {
    let port = ou_sip_gateway::config::control_port(env).map_err(|error| error.to_string())?;
    let address = format!("127.0.0.1:{port}");
    let ask = async {
        let mut stream = TcpStream::connect(&address).await?;
        let request =
            format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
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
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&head).into_owned())
    };
    let head = tokio::time::timeout(HEALTHCHECK_TIMEOUT, ask)
        .await
        .map_err(|_| format!("http://{address}/healthz did not answer in time"))?
        .map_err(|error| format!("http://{address}/healthz could not be asked: {error}"))?;
    if is_healthcheck_status_ok(&head) {
        Ok(())
    } else {
        let status = head
            .lines()
            .next()
            .unwrap_or_default()
            .split(' ')
            .nth(1)
            .unwrap_or_default();
        Err(format!("http://{address}/healthz answered {status}"))
    }
}

/// Returns whether an HTTP response head begins with an `HTTP/...` status line whose
/// 3-digit status code is strictly in `200..300`.
fn is_healthcheck_status_ok(head: &str) -> bool {
    let Some(first_line) = head.lines().next() else {
        return false;
    };
    let mut parts = first_line.split(' ');
    let Some(version) = parts.next() else {
        return false;
    };
    let Some(code_str) = parts.next() else {
        return false;
    };
    version.starts_with("HTTP/")
        && code_str.len() == 3
        && code_str.bytes().all(|b| b.is_ascii_digit())
        && code_str
            .parse::<u16>()
            .is_ok_and(|code| (200..300).contains(&code))
}

#[cfg(test)]
mod tests {
    use super::is_healthcheck_status_ok;

    #[test]
    fn healthcheck_status_parser_accepts_only_three_digit_2xx_http_responses() {
        assert!(is_healthcheck_status_ok("HTTP/1.1 200 OK\r\n"));
        assert!(is_healthcheck_status_ok("HTTP/1.0 204 No Content\r\n"));
        assert!(is_healthcheck_status_ok("HTTP/1.1 299 Custom\r\n"));

        assert!(!is_healthcheck_status_ok(
            "HTTP/1.1 503 Service Unavailable\r\n"
        ));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 302 Found\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2xx Bogus\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2 OK\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2000 OK\r\n"));
        assert!(!is_healthcheck_status_ok("GARBAGE 200 OK\r\n"));
        assert!(!is_healthcheck_status_ok(""));
    }
}
