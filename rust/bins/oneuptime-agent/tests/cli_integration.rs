//! Integration tests for `oneuptime-agent`.

use std::io::{BufRead, BufReader, Lines};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BIN: &str = env!("CARGO_BIN_EXE_oneuptime-agent");

#[test]
fn check_config_succeeds_and_bad_input_fails() -> TestResult {
    assert!(Command::new(BIN)
        .arg("--check-config")
        .output()?
        .status
        .success());
    assert!(!Command::new(BIN)
        .args(["--collector", "bad"])
        .output()?
        .status
        .success());
    assert!(!Command::new(BIN)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("--check-config")
        .output()?
        .status
        .success());
    Ok(())
}

/// The agent's log file, in the test's directory next to its `config.json`.
fn log_file(config: &Path) -> PathBuf {
    config.with_file_name("agent.log")
}

/// Writes a host `config.json` at `path` and installs the systemd unit through `configure`.
fn configure(path: &Path, unit_dir: &Path) -> TestResult {
    // The folder systemd makes where it runs the system, whatever the
    // machine running the tests runs.
    let systemd_runs = path.with_file_name("run-systemd-system");
    std::fs::create_dir_all(&systemd_runs)?;
    let out = Command::new(BIN)
        .env("ONEUPTIME_AGENT_CONFIG_PATH", path)
        .env("ONEUPTIME_AGENT_LOG_PATH", log_file(path))
        .env("ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR", unit_dir)
        .env("ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR", &systemd_runs)
        .env("ONEUPTIME_AGENT_SYSTEMCTL_BIN", "echo")
        .args([
            "configure",
            "--secret-key",
            "binary-test-key",
            "--oneuptime-url",
            "http://127.0.0.1:1",
        ])
        .output()?;
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "Service installed. Run the service using 'oneuptime-infrastructure-agent start'"
        ),
        "unexpected configure output: {stdout}"
    );
    assert!(path.exists());
    let unit_file = unit_dir.join("oneuptime-infrastructure-agent.service");
    assert!(
        unit_file.exists(),
        "systemd unit file must be created by configure"
    );
    let unit_text = std::fs::read_to_string(&unit_file)?;
    assert!(unit_text.contains("WantedBy=multi-user.target"));
    assert!(unit_text.contains("RestartSec=120s"));
    // What the command printed, the agent's log has too.
    let log = std::fs::read_to_string(log_file(path))?;
    assert!(
        log.contains(
            "configure: Service installed. Run the service using 'oneuptime-infrastructure-agent start'"
        ),
        "{log}"
    );
    Ok(())
}

/// A running daemon and the rest of its log.
type Daemon = (Child, Lines<BufReader<ChildStdout>>);

/// Starts the host daemon and returns once its health server is up. The signal
/// handlers are installed before that, so the daemon can be signalled right away.
fn start_daemon(config: &Path) -> Result<Daemon, Box<dyn std::error::Error>> {
    let mut child = Command::new(BIN)
        .env("ONEUPTIME_AGENT_CONFIG_PATH", config)
        .env("ONEUPTIME_AGENT_LOG_PATH", log_file(config))
        .env("RUST_LOG", "info")
        .args([
            "--collector",
            "host",
            "--health-host",
            "127.0.0.1",
            "--health-port",
            "0",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("stdout is piped")?).lines();
    let ready = lines
        .by_ref()
        .map_while(Result::ok)
        .any(|line| line.contains("started oneuptime-agent health HTTP server"));
    assert!(ready, "the daemon exited before its health server started");
    Ok((child, lines))
}

/// Sends `signal` to a daemon and asserts it exits successfully.
fn stop_daemon_with(signal: &str) -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.json");
    let unit_dir = dir.path().join("systemd");
    configure(&config, &unit_dir)?;
    let (mut child, lines) = start_daemon(&config)?;
    assert!(Command::new("kill")
        .args([signal, &child.id().to_string()])
        .status()?
        .success());
    // Drain the log until the daemon closes stdout on exit.
    lines.for_each(drop);
    let status = child.wait()?;
    assert!(status.success(), "{signal}: {status}");
    // The daemon's log file has what it logged after it started, as `logs`
    // shows it: the console is the journal's, or no one's.
    let log = std::fs::read_to_string(log_file(&config))?;
    assert!(log.contains("starting oneuptime-agent version="), "{log}");
    assert!(
        log.contains("started oneuptime-agent health HTTP server"),
        "{log}"
    );
    assert!(
        !log.contains('\u{1b}'),
        "no terminal colours in the log: {log}"
    );
    Ok(())
}

/// `configure`, then `start`, on a Linux that does not run systemd, such as
/// Alpine Linux: each says so, naming the system, and fails; neither saves
/// the configuration, writes a unit or writes the agent's log (#14712).
#[cfg(target_os = "linux")]
#[test]
fn configure_on_a_linux_without_systemd_says_so_and_changes_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.json");
    let unit_dir = dir.path().join("systemd");
    let os_release = dir.path().join("os-release");
    std::fs::write(
        &os_release,
        "NAME=\"Alpine Linux\"\nID=alpine\nPRETTY_NAME=\"Alpine Linux v3.20\"\n",
    )?;
    let run = |args: &[&str]| {
        Command::new(BIN)
            .env("ONEUPTIME_AGENT_CONFIG_PATH", &config)
            .env("ONEUPTIME_AGENT_LOG_PATH", log_file(&config))
            .env("ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR", &unit_dir)
            .env(
                "ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR",
                dir.path().join("no-run-systemd-system"),
            )
            .env("ONEUPTIME_AGENT_OS_RELEASE", &os_release)
            .env(
                "ONEUPTIME_AGENT_SYSTEMCTL_BIN",
                dir.path().join("no-systemctl"),
            )
            .args(args)
            .output()
    };
    let expected = "This system (Alpine Linux v3.20) does not run systemd, and on Linux the OneUptime infrastructure agent runs only as a systemd service. The agent runs on Linux with systemd, macOS and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems";

    for args in [
        &[
            "configure",
            "--secret-key",
            "binary-test-key",
            "--oneuptime-url",
            "http://127.0.0.1:1",
        ][..],
        &["start"][..],
    ] {
        let out = run(args)?;
        assert!(!out.status.success(), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(stderr.trim_end(), expected, "{args:?}");
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("failed to run"),
            "{args:?}: {out:?}"
        );
    }
    assert!(!config.exists());
    assert!(!unit_dir.exists());
    assert!(!log_file(&config).exists());
    Ok(())
}

#[test]
fn daemon_exits_cleanly_on_sigterm() -> TestResult {
    stop_daemon_with("-TERM")
}

#[test]
fn daemon_exits_cleanly_on_sigint() -> TestResult {
    stop_daemon_with("-INT")
}
