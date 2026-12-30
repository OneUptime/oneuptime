//! Integration tests for the `oneuptime-ingress` binary, as run.sh starts it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BIN: &str = env!("CARGO_BIN_EXE_oneuptime-ingress");

/// The longest a test waits for anything.
const BOUND: Duration = Duration::from_secs(60);

/// Stops the sidecar if a test gives up on it, so a failure never leaves it
/// running.
struct Sidecar(Child);

impl Drop for Sidecar {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// The sidecar, with nothing of this process's environment but `PATH`, and
/// the coverage tools' `LLVM_PROFILE_FILE` when set, so the run is still
/// measured.
fn sidecar(args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| name == "PATH" || name == "LLVM_PROFILE_FILE"))
        .envs(env.iter().copied());
    command
}

/// Asked for its help or its version it answers, and copies no certificate (#22168).
#[test]
fn help_and_version_are_answers() -> TestResult {
    for (asked, said) in [
        (
            &["--help"][..],
            "Usage: oneuptime-ingress [--once | --from-database]",
        ),
        (
            &["host-certificate", "-h"],
            "host-certificate --check | --install",
        ),
        (
            &["--version"],
            concat!("oneuptime-ingress ", env!("CARGO_PKG_VERSION"), "\n"),
        ),
    ] {
        let answer = sidecar(asked, &[]).output()?;
        assert_eq!(answer.status.code(), Some(0), "{asked:?}: {answer:?}");
        assert!(answer.stderr.is_empty(), "{asked:?}: {answer:?}");
        let printed = String::from_utf8(answer.stdout)?;
        assert!(printed.contains(said), "{asked:?} says {printed}");
    }
    Ok(())
}

#[test]
fn anything_but_check_or_install_is_a_usage_error() -> TestResult {
    let out = sidecar(&["host-certificate"], &[]).output()?;
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr)?
        .starts_with("Usage: oneuptime-ingress host-certificate --check | --install"));
    Ok(())
}

#[test]
fn a_shipped_oneuptime_secret_hands_the_certificates_to_the_database_sidecar_with_78() -> TestResult
{
    let port = free_port()?.to_string();
    let out = sidecar(
        &[],
        &[("PORT", &port), ("ONEUPTIME_SECRET", "please-change-this")],
    )
    .output()?;
    assert_eq!(out.status.code(), Some(78), "{out:?}");
    assert!(String::from_utf8(out.stdout)?.contains(
        "[ingress] Copying the TLS certificates from the app at http://app:3002/api/ingress/certificates."
    ));
    assert!(String::from_utf8(out.stderr)?.contains(
        "[ingress] Cannot ask the app for the certificates: ONEUPTIME_SECRET is unset or still a value this repository ships, which the app refuses from every caller. The ingress copies them from the database instead."
    ));
    Ok(())
}

/// An installation on which no certificate is checked is told so at each start (#17957).
#[test]
fn it_says_that_it_checks_no_certificate() -> TestResult {
    let port = free_port()?.to_string();
    let env = [
        ("PORT", port.as_str()),
        ("ONEUPTIME_SECRET", "please-change-this"),
        ("NODE_TLS_REJECT_UNAUTHORIZED", "0"),
    ];
    let errors = String::from_utf8(sidecar(&[], &env).output()?.stderr)?;
    let said = errors.matches(ou_http_kit::CHECKS_NOTHING).count();
    assert_eq!(said, 1, "{errors}");
    Ok(())
}

/// A stand-in for the app's route: every set answered with its last line
/// alone, as when the installation has no certificate yet.
fn app() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let _ = answer(stream);
        }
    });
    Ok(port)
}

fn answer(mut stream: TcpStream) -> std::io::Result<()> {
    let mut received = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !received.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        received.extend_from_slice(&chunk[..read]);
    }
    let body = "{\"end\":true,\"etag\":\"etag-1\",\"unchanged\":false,\"count\":0}\n";
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// What a status route answers: its status line.
fn status_line(port: u16, route: &str) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "GET {route} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer.lines().next().unwrap_or_default().to_string())
}

/// Runs the sidecar as run.sh starts it, against a stand-in for the app,
/// until it is ready, then sends `signal`: its exit status, and what it
/// printed.
fn ready_until_signalled(signal: &str) -> Result<(ExitStatus, String), Box<dyn std::error::Error>> {
    let app_port = app()?.to_string();
    let status_port = free_port()?;
    let pid_file = std::env::temp_dir().join(format!(
        "oneuptime-ingress-{}-{signal}.pid",
        std::process::id()
    ));
    std::fs::write(&pid_file, format!("{}\n", std::process::id()))?;
    let key = ["Ab+c/d=e@f&g%h", "3b9f1c7e5a2d"].join("-");
    let spawned = sidecar(
        &[],
        &[
            ("SERVER_APP_HOSTNAME", "127.0.0.1"),
            ("APP_PORT", &app_port),
            ("ONEUPTIME_SECRET", &key),
            ("PORT", &status_port.to_string()),
            ("NGINX_PID_FILE", &pid_file.display().to_string()),
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn();
    let mut running = Sidecar(spawned?);
    let stdout = running.0.stdout.take().ok_or("no stdout")?;
    let (lines_tx, lines) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = lines_tx.send(line);
        }
    });
    let mut printed = String::new();
    while !printed.contains("Every TLS certificate has been copied from the app to disk.") {
        printed.push_str(&lines.recv_timeout(BOUND)?);
        printed.push('\n');
    }
    assert_eq!(
        status_line(status_port, "/status/ready")?,
        "HTTP/1.1 200 OK"
    );
    assert_eq!(status_line(status_port, "/status/live")?, "HTTP/1.1 200 OK");
    let pid = running.0.id().to_string();
    assert!(Command::new("kill")
        .args([format!("-{signal}").as_str(), pid.as_str()])
        .status()?
        .success());
    let deadline = Instant::now() + BOUND;
    let status = loop {
        if let Some(status) = running.0.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            return Err(format!("still running a minute after SIG{signal}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    reader.join().map_err(|_| "stdout reader panicked")?;
    printed.extend(lines.try_iter().map(|line| format!("{line}\n")));
    std::fs::remove_file(&pid_file)?;
    Ok((status, printed))
}

#[test]
fn as_run_sh_starts_it_it_is_ready_once_each_set_is_copied_and_sigterm_stops_it_with_0(
) -> TestResult {
    let (status, printed) = ready_until_signalled("TERM")?;
    assert!(status.success(), "{status}: {printed}");
    assert!(
        printed.starts_with(
            "[ingress] Copying the TLS certificates from the app at http://127.0.0.1:"
        ),
        "{printed}"
    );
    assert!(
        printed.contains(
            "[ingress] Copied the custom domains' certificates from the app: 0 certificates, 0 files written."
        ),
        "{printed}"
    );
    Ok(())
}

#[test]
fn sigint_stops_it_with_0_too() -> TestResult {
    let (status, printed) = ready_until_signalled("INT")?;
    assert!(status.success(), "{status}: {printed}");
    Ok(())
}

/// Nobody reads the log of a container while its node is too busy to keep it. Neither the health
/// check nor the end waits for that (#18362).
#[test]
fn it_answers_and_stops_while_nobody_reads_its_log() -> TestResult {
    let port = free_port()?;
    let app_port = app()?.to_string();
    let key = ["Ab+c/d=e@f&g%h", "3b9f1c7e5a2d"].join("-");
    // Nothing runs under this process id: no nginx is told of a certificate.
    let pid_file = std::env::temp_dir().join("oneuptime-ingress-no-nginx.pid");
    let sidecar = sidecar(
        &[],
        &[
            ("SERVER_APP_HOSTNAME", "127.0.0.1"),
            ("APP_PORT", &app_port),
            ("ONEUPTIME_SECRET", &key),
            ("PORT", &port.to_string()),
            ("NGINX_PID_FILE", &pid_file.display().to_string()),
        ],
    );
    let ended = ou_runtime::testing::run_unread(sidecar, port, "/status/live")?;
    assert!(ended.success(), "{ended}");
    Ok(())
}
