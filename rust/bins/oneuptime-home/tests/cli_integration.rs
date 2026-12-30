//! Integration tests for the `oneuptime-home` binary.

#[test]
fn oneuptime_home_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-home");
    assert!(std::process::Command::new(bin)
        .arg("--check-config")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .arg("--unknown")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("--check-config")
        .output()?
        .status
        .success());
    Ok(())
}

/// Help and version are what somebody asked for, and a wrong option is an error (#22168).
#[test]
fn help_and_version_are_answers_and_a_wrong_option_is_an_error(
) -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-home");
    for (asked, said) in [
        ("--help", "Usage: oneuptime-home [OPTIONS]"),
        (
            "--version",
            concat!("oneuptime-home ", env!("CARGO_PKG_VERSION")),
        ),
    ] {
        let answer = std::process::Command::new(bin).arg(asked).output()?;
        assert_eq!(answer.status.code(), Some(0), "{asked}: {answer:?}");
        assert!(answer.stderr.is_empty(), "{asked}: {answer:?}");
        let printed = String::from_utf8(answer.stdout)?;
        assert!(printed.contains(said), "{asked} says {printed}");
    }
    let wrong = std::process::Command::new(bin)
        .arg("--no-such-option")
        .output()?;
    assert_eq!(wrong.status.code(), Some(1), "{wrong:?}");
    assert!(wrong.stdout.is_empty(), "{wrong:?}");
    assert!(String::from_utf8(wrong.stderr)?.contains("--no-such-option"));
    Ok(())
}

#[test]
fn check_config_reads_the_env_file() -> Result<(), Box<dyn std::error::Error>> {
    let env_file =
        std::env::temp_dir().join(format!("oneuptime-home-{}-config.env", std::process::id()));
    // The second is read from the environment itself.
    std::fs::write(
        &env_file,
        "# local overrides\nHOME_PORT=1555\nLOG_LEVEL=loud\n",
    )?;
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime-home"))
        .arg("--env-file")
        .arg(&env_file)
        .arg("--check-config")
        .env_remove("PORT")
        .env_remove("HOME_PORT")
        .env_remove("RUST_LOG")
        .env_remove("LOG_LEVEL")
        .output();
    std::fs::remove_file(&env_file)?;
    let out = out?;
    assert!(out.status.success(), "{out:?}");
    let printed = String::from_utf8(out.stdout)?;
    assert!(printed.contains("\"port\":1555"), "{printed}");
    assert!(printed.contains("LOG_LEVEL=\"loud\""), "{printed}");
    Ok(())
}

/// Nobody reads the log of a container while its node is too busy to keep it. Neither the health
/// check nor the end waits for that (#18362).
#[cfg(unix)]
#[test]
fn it_answers_and_stops_while_nobody_reads_its_log() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime-home"));
    server
        .args(["--port", &port.to_string(), "--disable-background-jobs"])
        .env("BIND_HOST", "127.0.0.1");
    let ended = ou_runtime::testing::run_unread(server, port, "/status/live")?;
    assert!(ended.success(), "{ended}");
    Ok(())
}

/// Kills the server if a test gives up on it, so a failure never leaves it running.
#[cfg(unix)]
struct Server(std::process::Child);

#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Serves on a free loopback port, with `extra_env` set, until listening, sends `signal`, and
/// returns the exit status and everything the server printed.
#[cfg(unix)]
fn serve_until_signalled(
    signal: &str,
    extra_env: &[(&str, &str)],
) -> Result<(std::process::ExitStatus, String), Box<dyn std::error::Error>> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_oneuptime-home"))
            .args(["--port", &port.to_string(), "--disable-background-jobs"])
            .env("BIND_HOST", "127.0.0.1")
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .env_remove("TRUSTED_PROXY_HOPS")
            .envs(extra_env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let stdout = server.0.stdout.take().ok_or("no stdout")?;
    let (lines_tx, lines) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = lines_tx.send(line);
        }
    });

    let mut printed = String::new();
    while !printed.contains("oneuptime-home listening") {
        printed.push_str(&lines.recv_timeout(Duration::from_secs(60))?);
        printed.push('\n');
    }
    let pid = server.0.id().to_string();
    assert!(Command::new("kill")
        .args([format!("-{signal}").as_str(), pid.as_str()])
        .status()?
        .success());

    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = server.0.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            return Err(format!("still running 60s after {signal}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    reader.join().map_err(|_| "stdout reader panicked")?;
    for line in lines.try_iter() {
        printed.push_str(&line);
        printed.push('\n');
    }
    Ok((status, printed))
}

#[cfg(unix)]
#[test]
fn sigterm_drains_the_server_and_exits_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let (status, printed) = serve_until_signalled("TERM", &[])?;
    assert!(status.success(), "{status}: {printed}");
    assert!(
        printed.contains("received SIGTERM; draining oneuptime-home"),
        "{printed}"
    );
    assert!(printed.contains("stopped 127.0.0.1:"), "{printed}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn sigint_drains_the_server_and_exits_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let (status, printed) = serve_until_signalled("INT", &[])?;
    assert!(status.success(), "{status}: {printed}");
    assert!(
        printed.contains("received SIGINT; draining oneuptime-home"),
        "{printed}"
    );
    assert!(printed.contains("stopped 127.0.0.1:"), "{printed}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn boot_says_each_setting_that_fell_back_to_its_default() -> Result<(), Box<dyn std::error::Error>>
{
    let (status, printed) = serve_until_signalled(
        "TERM",
        &[
            ("TRUSTED_PROXY_HOPS", "two"),
            ("IS_DEVELOPMENT", "maybe"),
            ("LOG_FORMAT", "yaml"),
        ],
    )?;
    assert!(status.success(), "{status}: {printed}");
    for said in [
        "TRUSTED_PROXY_HOPS: invalid proxy hop count 'two'",
        "IS_DEVELOPMENT: Invalid environment variable IS_DEVELOPMENT=\"maybe\" (expected true or false). Falling back to default false.",
        "LOG_FORMAT: ",
    ] {
        assert!(printed.contains(said), "{said:?} missing from {printed}");
    }
    Ok(())
}

/// An installation on which no certificate is checked is told so at each start (#17957).
#[cfg(unix)]
#[test]
fn boot_says_that_no_certificate_is_checked() -> Result<(), Box<dyn std::error::Error>> {
    let (_, printed) = serve_until_signalled("TERM", &[("NODE_TLS_REJECT_UNAUTHORIZED", "0")])?;
    let said = printed.matches(ou_http_kit::CHECKS_NOTHING).count();
    assert_eq!(said, 1, "{printed}");
    Ok(())
}
