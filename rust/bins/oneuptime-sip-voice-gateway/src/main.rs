//! `oneuptime-sip-voice-gateway`, the program of the `oneuptime/sip-voice-gateway`
//! image: the SIP voice gateway, configured by its environment
//! (`ou_sip_gateway::config`).
//!
//! `oneuptime-sip-voice-gateway healthcheck` is the image's health check:
//! the image has no shell or curl, so it asks the gateway on this
//! container's `PORT` for `/healthz` itself, and succeeds on a 2xx answer
//! (a gateway whose registration has failed answers 503).
//!
//! With `--help` or `--version` it answers and starts no gateway.

use std::process::ExitCode;
use std::time::Duration;

use ou_config::EnvSource;
use ou_runtime::printing::{self, print_last, Printer};
use ou_runtime::{help_or_version, LogStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// What `oneuptime-sip-voice-gateway --help` says.
const HELP: &str = "\
OneUptime's SIP voice gateway: on-call phone calls over your own phone system. Its settings are
environment variables: https://oneuptime.com/docs/self-hosted/air-gapped-sms-and-calls

Usage: oneuptime-sip-voice-gateway [COMMAND]

Commands:
  healthcheck  Ask the gateway that runs in this container whether it is healthy

Options:
  -h, --help     Print help
  -V, --version  Print version
";

/// How long the health check's answer may take (the image's `--timeout`).
const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    ou_runtime::start_program();
    let args: Vec<String> = std::env::args().collect();
    run_process(
        &args,
        EnvSource::from_process_env().map_err(|e| e.to_string()),
    )
}

fn run_process(args: &[String], env: Result<EnvSource, String>) -> ExitCode {
    if let Some(answer) = help_or_version("oneuptime-sip-voice-gateway", HELP, args) {
        print_last(LogStream::Stdout, &answer);
        return ExitCode::SUCCESS;
    }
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
    let env = match env {
        Ok(env) => env,
        Err(error) => {
            eprintln!("The SIP voice gateway could not read its environment: {error}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(run_command(args, &env))
}

/// Runs either the `healthcheck` subcommand or the SIP voice gateway server.
async fn run_command(args: &[String], env: &EnvSource) -> ExitCode {
    if args.get(1).map(String::as_str) == Some("healthcheck") {
        return match healthcheck(env).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }

    // What runs on does not wait for whoever reads its log.
    printing::start_thread();
    // Warnings (a NODE_EXTRA_CA_CERTS file that cannot be read) go to stderr,
    // as Node printed them; RUST_LOG says more when it is set.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        // No colours in a container's log.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(|| Printer(LogStream::Stderr))
        .try_init();
    ou_http_kit::warn_if_nothing_is_checked();

    match ou_sip_gateway::run(env).await {
        Ok(()) => {
            printing::finish();
            ExitCode::SUCCESS
        }
        Err(error) => {
            let said = format!("The SIP voice gateway stopped: {error}");
            print_last(LogStream::Stderr, &said);
            ExitCode::FAILURE
        }
    }
}

/// Asks the gateway on `PORT` for `/healthz`: `Ok` when it answers 2xx.
async fn healthcheck(env: &EnvSource) -> Result<(), String> {
    let port = ou_sip_gateway::config::control_port(env).map_err(|error| error.to_string())?;
    let address = format!("127.0.0.1:{port}");
    healthcheck_at(&address, HEALTHCHECK_TIMEOUT).await
}

/// Connects to `address`, requests `GET /healthz`, and succeeds only on a valid 2xx HTTP status.
async fn healthcheck_at(address: &str, timeout: Duration) -> Result<(), String> {
    let ask = async {
        let mut stream = TcpStream::connect(address).await?;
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
    let head = tokio::time::timeout(timeout, ask)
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
    let Some((version, rest)) = first_line.split_once(' ') else {
        return false;
    };
    let code_str = rest.split(' ').next().unwrap_or_default();
    version.starts_with("HTTP/")
        && code_str.len() == 3
        && code_str.bytes().all(|b| b.is_ascii_digit())
        && code_str
            .parse::<u16>()
            .is_ok_and(|code| (200..300).contains(&code))
}

#[cfg(test)]
mod tests {
    use super::{healthcheck, healthcheck_at, is_healthcheck_status_ok, run_command, run_process};
    use ou_config::EnvSource;
    use std::process::ExitCode;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn spawn_canned_http(response: &'static [u8]) -> Result<u16, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0_u8; 512];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(response).await;
                let _ = socket.shutdown().await;
            }
        });
        Ok(port)
    }

    #[test]
    fn healthcheck_status_parser_accepts_only_three_digit_2xx_http_responses() {
        assert!(is_healthcheck_status_ok("HTTP/1.1 200 OK\r\n"));
        assert!(is_healthcheck_status_ok("HTTP/1.0 204 No Content\r\n"));
        assert!(is_healthcheck_status_ok("HTTP/1.1 299 Custom\r\n"));

        assert!(!is_healthcheck_status_ok(
            "HTTP/1.1 503 Service Unavailable\r\n"
        ));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 302 Found\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2ab Bogus\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2xx Bogus\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2 OK\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1 2000 OK\r\n"));
        assert!(!is_healthcheck_status_ok("HTTP/1.1"));
        assert!(!is_healthcheck_status_ok("GARBAGE 200 OK\r\n"));
        assert!(!is_healthcheck_status_ok(""));
    }

    #[tokio::test]
    async fn healthcheck_handles_200_503_malformed_eof_refused_timeout_and_invalid_port(
    ) -> TestResult {
        let ok_port = spawn_canned_http(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await?;
        let ok_env = EnvSource::from_pairs([("PORT", ok_port.to_string())]);
        assert_eq!(healthcheck(&ok_env).await, Ok(()));

        let degraded_port =
            spawn_canned_http(b"HTTP/1.1 503 Service Unavailable\r\n\r\ndegraded").await?;
        let degraded_env = EnvSource::from_pairs([("PORT", degraded_port.to_string())]);
        let err = healthcheck(&degraded_env)
            .await
            .err()
            .ok_or("expected 503 error")?;
        assert!(err.contains("answered 503"), "{err}");

        let bogus_port = spawn_canned_http(b"HTTP/1.1 2ab Bogus\r\n\r\n").await?;
        let bogus_env = EnvSource::from_pairs([("PORT", bogus_port.to_string())]);
        let err = healthcheck(&bogus_env)
            .await
            .err()
            .ok_or("expected malformed status error")?;
        assert!(err.contains("answered 2ab"), "{err}");

        // Immediate EOF with empty response before CRLF must fail.
        let eof_port = spawn_canned_http(b"").await?;
        assert!(
            healthcheck_at(&format!("127.0.0.1:{eof_port}"), Duration::from_secs(2))
                .await
                .is_err()
        );

        // Connection refused on an unbound port.
        let closed = TcpListener::bind("127.0.0.1:0").await?;
        let closed_port = closed.local_addr()?.port();
        drop(closed);
        let err = healthcheck_at(&format!("127.0.0.1:{closed_port}"), Duration::from_secs(2))
            .await
            .err()
            .ok_or("expected connection refused")?;
        assert!(err.contains("could not be asked"), "{err}");

        // Timeout when peer accepts TCP connection but never writes.
        let silent = TcpListener::bind("127.0.0.1:0").await?;
        let silent_port = silent.local_addr()?.port();
        let hold = tokio::spawn(async move {
            let _accepted = silent.accept().await;
            tokio::time::sleep(Duration::from_millis(120)).await;
        });
        let err = healthcheck_at(
            &format!("127.0.0.1:{silent_port}"),
            Duration::from_millis(40),
        )
        .await
        .err()
        .ok_or("expected timeout")?;
        assert!(err.contains("did not answer in time"), "{err}");
        let _ = hold.await;

        // Invalid PORT env (> 65535) fails before connecting.
        let bad_port_env = EnvSource::from_pairs([("PORT", "70000")]);
        assert!(healthcheck(&bad_port_env).await.is_err());

        Ok(())
    }

    #[tokio::test]
    async fn run_command_dispatches_healthcheck_and_serve_error_exit_codes() -> TestResult {
        let ok_port = spawn_canned_http(b"HTTP/1.1 204 No Content\r\n\r\n").await?;
        let ok_env = EnvSource::from_pairs([("PORT", ok_port.to_string())]);
        let hc_args = vec![
            "oneuptime-sip-voice-gateway".to_string(),
            "healthcheck".to_string(),
        ];
        assert_eq!(run_command(&hc_args, &ok_env).await, ExitCode::SUCCESS);

        let err_port = spawn_canned_http(b"HTTP/1.1 503 Degraded\r\n\r\n").await?;
        let err_env = EnvSource::from_pairs([("PORT", err_port.to_string())]);
        assert_eq!(run_command(&hc_args, &err_env).await, ExitCode::FAILURE);

        // Serve mode with an invalid PORT fails cleanly instead of blocking.
        let bad_env = EnvSource::from_pairs([("PORT", "999999")]);
        let serve_args = vec!["oneuptime-sip-voice-gateway".to_string()];
        assert_eq!(run_command(&serve_args, &bad_env).await, ExitCode::FAILURE);

        Ok(())
    }

    #[test]
    fn run_process_handles_env_error_and_healthcheck_dispatch() {
        let hc_args = vec![
            "oneuptime-sip-voice-gateway".to_string(),
            "healthcheck".to_string(),
        ];
        assert_eq!(
            run_process(&hc_args, Err("bad env".to_string())),
            ExitCode::FAILURE
        );
        assert_eq!(
            run_process(&hc_args, Ok(EnvSource::from_pairs([("PORT", "70000")])),),
            ExitCode::FAILURE
        );
    }
}
