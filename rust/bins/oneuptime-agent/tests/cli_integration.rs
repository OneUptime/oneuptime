//! Integration tests for `oneuptime-agent`.

#[cfg(target_os = "linux")]
use std::io::Write;
use std::io::{BufRead, BufReader, Lines};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};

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

/// Help and version are what somebody asked for: a script, or the check of a released package
/// (`Scripts/PackageManagers`), reads them from standard output and goes by the exit code
/// (#22168). A wrong option is an error.
#[test]
fn help_and_version_are_answers_and_a_wrong_option_is_an_error() -> TestResult {
    for (asked, said) in [
        (
            &["--help"][..],
            "Usage: oneuptime-agent [OPTIONS] [COMMAND]",
        ),
        (&["help"], "Usage: oneuptime-agent [OPTIONS] [COMMAND]"),
        (&["status", "--help"], "Usage: oneuptime-agent status"),
        (
            &["--version"],
            concat!("oneuptime-agent ", env!("CARGO_PKG_VERSION")),
        ),
    ] {
        let answer = Command::new(BIN).args(asked).output()?;
        assert_eq!(answer.status.code(), Some(0), "{asked:?}: {answer:?}");
        assert!(answer.stderr.is_empty(), "{asked:?}: {answer:?}");
        let printed = String::from_utf8(answer.stdout)?;
        assert!(printed.contains(said), "{asked:?} says {printed}");
    }
    let wrong = Command::new(BIN).arg("--no-such-option").output()?;
    assert_eq!(wrong.status.code(), Some(1), "{wrong:?}");
    assert!(wrong.stdout.is_empty(), "{wrong:?}");
    assert!(String::from_utf8(wrong.stderr)?.contains("--no-such-option"));
    Ok(())
}

/// The agent's log file, in the test's directory next to its `config.json`.
/// Where no certificate is checked, the agent says so at each start (#17957).
#[test]
fn the_agent_says_that_it_checks_no_certificate() -> TestResult {
    let checked = Command::new(BIN)
        .env("NODE_TLS_REJECT_UNAUTHORIZED", "0")
        .arg("--check-config")
        .output()?;
    let errors = String::from_utf8(checked.stderr)?;
    let said = errors.matches(ou_http_kit::CHECKS_NOTHING).count();
    assert_eq!(said, 1, "{errors}");
    Ok(())
}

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

/// A running daemon and the rest of its log (emitted on stderr).
type Daemon = (Child, Lines<BufReader<ChildStderr>>);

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
        .stderr(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(child.stderr.take().ok_or("stderr is piped")?).lines();
    let ready = lines
        .by_ref()
        .map_while(Result::ok)
        .any(|line| line.contains("started oneuptime-agent health HTTP server"));
    assert!(ready, "the daemon exited before its health server started");
    Ok((child, lines))
}

/// What the agent `collector` logs, with a proxy nobody can use and `LOG_LEVEL` at `level`, until
/// it has said `last`. It is still up then, and ends when it is told to stop.
fn said_by_an_agent(
    collector: &str,
    level: &str,
    last: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut agent = Command::new(BIN)
        .env("LOG_LEVEL", level)
        .env("HTTPS_PROXY", "://bad proxy")
        .env_remove("RUST_LOG")
        .args(["--collector", collector, "--no-health-server"])
        .stderr(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(agent.stderr.take().ok_or("stderr is piped")?).lines();
    let mut log = String::new();
    for line in lines.by_ref().map_while(Result::ok) {
        log.push_str(&line);
        log.push('\n');
        if line.contains(last) {
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let is_up = agent.try_wait()?.is_none();
    let told = Command::new("kill")
        .args(["-TERM", &agent.id().to_string()])
        .status()?;
    lines.for_each(drop);
    let ended = agent.wait()?;
    assert!(is_up && told.success() && ended.success(), "{ended}: {log}");
    Ok(log)
}

/// An AI agent nobody set up stays up, so that its container does not start over and over again,
/// and says what to set, a proxy nobody can use included. `LOG_LEVEL` says how much it logs
/// besides.
#[test]
fn an_ai_agent_nobody_set_up_stays_up_and_says_what_to_set() -> TestResult {
    for (collector, starts, stays, missing) in [
        (
            "resource-ai",
            "Starting the resource AI agent",
            "It stays up (so the container does not restart in a loop)",
            [
                "ONEUPTIME_URL is not set. Set it",
                "ONEUPTIME_SERVICE_TOKEN is set. Set one of them",
                "ONEUPTIME_AI_AGENT_RESOURCE_TYPE is not set. Set it",
            ],
        ),
        (
            "k8s-ai",
            "Starting the Kubernetes AI agent",
            "It stays up (so the chart's rollout does not fail)",
            [
                "ONEUPTIME_URL is not set. Set oneuptime.url",
                "ONEUPTIME_INGESTION_KEY (or legacy ONEUPTIME_API_KEY) is not set.",
                "ONEUPTIME_KUBERNETES_CLUSTER_NAME is not set. Set clusterName",
            ],
        ),
    ] {
        for (level, says_more) in [("INFO", true), ("error", false), ("loud", true)] {
            let log = said_by_an_agent(collector, level, stays)?;
            let proxy =
                "The proxy settings are not valid, so the agent connects to OneUptime directly.";
            for said in missing.into_iter().chain([proxy]) {
                assert!(log.contains(said), "{said}: {log}");
            }
            assert_eq!(log.contains(starts), says_more, "{log}");
            let is_wrong = log.contains("Invalid environment variable LOG_LEVEL=\"loud\"");
            assert_eq!(is_wrong, level == "loud", "{log}");
        }
    }
    Ok(())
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
    // Drain the log until the daemon closes stderr on exit.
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

/// Nobody reads the log of a container while its node is too busy to keep it. Neither the health
/// check nor the end waits for that (#18362).
#[test]
fn the_agent_answers_and_stops_while_nobody_reads_its_log() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.json");
    configure(&config, &dir.path().join("systemd"))?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let mut agent = Command::new(BIN);
    agent
        .env("ONEUPTIME_AGENT_CONFIG_PATH", &config)
        .env("ONEUPTIME_AGENT_LOG_PATH", log_file(&config))
        .args(["--collector", "host", "--health-host", "127.0.0.1"])
        .args(["--health-port", &port.to_string()]);
    let ended = ou_runtime::testing::run_unread(agent, port, "/livez")?;
    assert!(ended.success(), "{ended}");
    Ok(())
}

/// `configure`, then `start`, on a Linux with NO supported init system (neither
/// systemd, OpenRC, nor SysV init): each says so, naming the system, and fails;
/// neither saves the configuration, writes a unit or writes the agent's log (#14712, #14713).
#[cfg(target_os = "linux")]
#[test]
fn configure_on_a_linux_without_any_init_system_says_so_and_changes_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.json");
    let unit_dir = dir.path().join("systemd");
    let os_release = dir.path().join("os-release");
    std::fs::write(
        &os_release,
        "NAME=\"Minimal Linux\"\nID=minimal\nPRETTY_NAME=\"Minimal Linux\"\n",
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
            .env(
                "ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR",
                dir.path().join("no-run-openrc"),
            )
            .env(
                "ONEUPTIME_AGENT_OPENRC_RUN_BIN",
                dir.path().join("no-openrc-run"),
            )
            .env(
                "ONEUPTIME_AGENT_SYSV_INIT_DIR",
                dir.path().join("no-sysv-init-d"),
            )
            .env("ONEUPTIME_AGENT_OS_RELEASE", &os_release)
            .env(
                "ONEUPTIME_AGENT_SYSTEMCTL_BIN",
                dir.path().join("no-systemctl"),
            )
            .args(args)
            .output()
    };
    let expected = "This system (Minimal Linux) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems";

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

/// On Alpine Linux running OpenRC (no systemd), `configure` auto-selects the
/// OpenRC service controller and installs `/etc/init.d/oneuptime-infrastructure-agent` (#14713).
#[cfg(target_os = "linux")]
#[test]
fn configure_on_alpine_with_openrc_installs_openrc_service() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.json");
    let openrc_run_dir = dir.path().join("run-openrc");
    let init_dir = dir.path().join("etc-init-d");
    let os_release = dir.path().join("os-release");
    std::fs::create_dir_all(&openrc_run_dir)?;
    std::fs::write(
        &os_release,
        "NAME=\"Alpine Linux\"\nID=alpine\nPRETTY_NAME=\"Alpine Linux v3.20\"\n",
    )?;
    let out = Command::new(BIN)
        .env("ONEUPTIME_AGENT_CONFIG_PATH", &config)
        .env("ONEUPTIME_AGENT_LOG_PATH", log_file(&config))
        .env(
            "ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR",
            dir.path().join("no-run-systemd-system"),
        )
        .env("ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR", &openrc_run_dir)
        .env("ONEUPTIME_AGENT_OPENRC_INIT_DIR", &init_dir)
        .env("ONEUPTIME_AGENT_RC_UPDATE_BIN", "echo")
        .env("ONEUPTIME_AGENT_RC_SERVICE_BIN", "echo")
        .env("ONEUPTIME_AGENT_OS_RELEASE", &os_release)
        .args([
            "configure",
            "--secret-key",
            "alpine-test-key",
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
        "{stdout}"
    );
    assert!(config.exists());
    let script = init_dir.join("oneuptime-infrastructure-agent");
    assert!(script.exists(), "OpenRC script must be created");
    let text = std::fs::read_to_string(&script)?;
    assert!(text.starts_with("#!/sbin/openrc-run\n"), "{text}");
    assert!(text.contains("respawn_delay=120"), "{text}");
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

#[cfg(target_os = "linux")]
#[test]
fn service_lifecycle_logging_and_resource_ai_parse_reach_via_binary() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("config.json");
    let unit_dir = dir.path().join("systemd");
    let systemd_runs = dir.path().join("run-systemd-system");
    std::fs::create_dir_all(&systemd_runs)?;
    configure(&config, &unit_dir)?;

    let run = |systemctl: &str, args: &[&str]| {
        Command::new(BIN)
            .env("ONEUPTIME_AGENT_CONFIG_PATH", &config)
            .env("ONEUPTIME_AGENT_LOG_PATH", log_file(&config))
            .env("ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR", &unit_dir)
            .env("ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR", &systemd_runs)
            .env("ONEUPTIME_AGENT_SYSTEMCTL_BIN", systemctl)
            .args(args)
            .output()
    };

    for sub in [
        &["start"][..],
        &["stop"][..],
        &["restart"][..],
        &["status"][..],
        &["logs", "-n", "5"][..],
    ] {
        let out = run("echo", sub)?;
        assert!(out.status.success(), "{sub:?}: {out:?}");
    }

    // Failing service command writes a `<cmd> failed:` line to the agent log.
    let fail = run("false", &["stop"])?;
    assert!(!fail.status.success());
    let log_text = std::fs::read_to_string(log_file(&config))?;
    assert!(log_text.contains("stop failed:"), "{log_text}");

    let uninstall = run("echo", &["uninstall"])?;
    assert!(uninstall.status.success(), "{uninstall:?}");
    assert!(!config.exists());

    // `resource-ai parse-reach` reads stdin and prints JSON reach output.
    let mut child = Command::new(BIN)
        .args(["resource-ai", "parse-reach"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(
            b"oneuptime-openstack-reach route server reboot\noneuptime-openstack-reach kind changes\noneuptime-openstack-reach complete yes\n",
        )?;
    }
    let out = child.wait_with_output()?;
    assert!(out.status.success(), "{out:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(parsed["route"], "server reboot", "{parsed}");
    assert_eq!(parsed["kind"], "changes", "{parsed}");
    assert_eq!(parsed["isComplete"], true, "{parsed}");
    Ok(())
}

#[test]
fn resource_ai_stdout_is_pure_json_even_when_tracing_logs_emit() -> TestResult {
    // Setting an invalid ONEUPTIME_AI_INVESTIGATION value causes ResourceAiConfig::from_env
    // to emit a `tracing::warn!` record. Diagnostic logs must go to stderr, never stdout,
    // so callers such as `Tests/Ops/openstack-e2e/ai-agent-read.js` can `JSON.parse(stdout)`.
    let out = Command::new(BIN)
        .env("RUST_LOG", "info")
        .env("ONEUPTIME_AI_INVESTIGATION", "not-a-bool")
        .args([
            "resource-ai",
            "exec",
            "--origin",
            "AiInvestigation",
            "--tier",
            "Read",
            "--resource-id",
            "99999999-9999-4999-8999-999999999999",
            "--prepare-only",
            "--",
            "openstack",
            "server",
            "list",
        ])
        .output()?;
    assert!(out.status.success(), "{out:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert!(parsed.get("allowWrites").is_some(), "{parsed}");
    assert!(parsed.get("refusal").is_some(), "{parsed}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ONEUPTIME_AI_INVESTIGATION"),
        "expected tracing warning on stderr, got: {stderr:?}"
    );
    Ok(())
}

/// How an AI agent stops, with a OneUptime of the test's own.
#[cfg(unix)]
mod stopping {
    use super::{log_file, TestResult, BIN};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    /// The paths a OneUptime of the test's own was asked for.
    type Asked = Arc<Mutex<Vec<String>>>;

    fn asked(asked: &Asked) -> Vec<String> {
        let asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.clone()
    }

    /// Answers one request of an AI agent as OneUptime does: it registers the agent, and holds a
    /// request for work for 25 seconds.
    fn answer(stream: TcpStream, asked: &Asked) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let path = line.split(' ').nth(1).unwrap_or_default().to_string();
        let mut length = 0;
        loop {
            line.clear();
            reader.read_line(&mut line)?;
            let header = line.trim_end().to_ascii_lowercase();
            if let Some(value) = header.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
            if header.is_empty() {
                break;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let path = path.trim_start_matches("/resource-ai-agent-ingest");
        asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(path.to_string());
        if path == "/claim-next-job" {
            std::thread::sleep(Duration::from_secs(25));
        }
        let answer = r#"{"agentId":"agent-1","agentKey":"key-1","job":null}"#;
        write!(
            reader.get_mut(),
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
            answer.len()
        )
    }

    /// `docker stop`, and Ctrl-C, for an AI agent that waits for work: it signs off and ends long
    /// before the 10 seconds a container is given.
    #[test]
    fn an_ai_agent_that_waits_for_work_signs_off_and_ends_when_it_is_stopped() -> TestResult {
        for signal in ["-TERM", "-INT"] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let url = format!("http://{}", listener.local_addr()?);
            let seen = Asked::default();
            let answering = Arc::clone(&seen);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let seen = Arc::clone(&answering);
                    std::thread::spawn(move || answer(stream, &seen));
                }
            });
            let mut agent = Command::new(BIN)
                .env("ONEUPTIME_URL", &url)
                .env("ONEUPTIME_INGESTION_KEY", "key")
                .env("HOST_NAME", "web-01")
                .args(["--collector", "host-ai", "--no-health-server"])
                .stderr(Stdio::null())
                .spawn()?;
            let deadline = Instant::now() + Duration::from_secs(60);
            while !asked(&seen).iter().any(|path| path == "/claim-next-job") {
                assert!(Instant::now() < deadline, "no request for work");
                std::thread::sleep(Duration::from_millis(20));
            }
            let told = Instant::now();
            let killed = Command::new("kill")
                .args([signal, &agent.id().to_string()])
                .status()?;
            assert!(killed.success());
            let status = agent.wait()?;
            assert!(status.success(), "{signal}: {status}");
            assert!(told.elapsed() < Duration::from_secs(8), "{signal}");
            assert_eq!(asked(&seen).last().map(String::as_str), Some("/disconnect"));
        }
        Ok(())
    }

    #[test]
    fn configure_accepts_secrets_via_env_and_stdin_without_cli_args() -> TestResult {
        let dir = tempfile::tempdir()?;
        let systemd_runs = dir.path().join("run-systemd-system");
        let unit_dir = dir.path().join("units");
        std::fs::create_dir_all(&systemd_runs)?;
        std::fs::create_dir_all(&unit_dir)?;

        // 1. Environment variables (ONEUPTIME_SECRET_KEY + ONEUPTIME_PROXY_PASSWORD)
        let cfg_env = dir.path().join("config-env.json");
        let out = Command::new(BIN)
            .env("ONEUPTIME_AGENT_CONFIG_PATH", &cfg_env)
            .env("ONEUPTIME_AGENT_LOG_PATH", log_file(&cfg_env))
            .env("ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR", &unit_dir)
            .env("ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR", &systemd_runs)
            .env("ONEUPTIME_AGENT_SYSTEMCTL_BIN", "echo")
            .env("ONEUPTIME_SECRET_KEY", "env-secret-key-12345")
            .env("ONEUPTIME_PROXY_PASSWORD", "env-proxy-pw-67890")
            .args([
                "configure",
                "--oneuptime-url",
                "https://oneuptime.example.com",
                "--proxy-url",
                "http://proxy.internal",
                "--proxy-port",
                "3128",
                "--proxy-username",
                "proxyuser",
            ])
            .output()?;
        assert!(out.status.success(), "{out:?}");
        let saved = std::fs::read_to_string(&cfg_env)?;
        assert!(saved.contains("env-secret-key-12345"));
        assert!(saved.contains("env-proxy-pw-67890"));
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains("Warning: passing --secret-key"),
            "env-based configure should not warn about CLI argv exposure"
        );

        // 2. --secret-key-stdin
        let cfg_stdin = dir.path().join("config-stdin.json");
        let mut child = Command::new(BIN)
            .env("ONEUPTIME_AGENT_CONFIG_PATH", &cfg_stdin)
            .env("ONEUPTIME_AGENT_LOG_PATH", log_file(&cfg_stdin))
            .env("ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR", &unit_dir)
            .env("ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR", &systemd_runs)
            .env("ONEUPTIME_AGENT_SYSTEMCTL_BIN", "echo")
            .args([
                "configure",
                "--secret-key-stdin",
                "--oneuptime-url",
                "https://oneuptime.example.com",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(b"stdin-secret-key-abcde\n")?;
        }
        let out_stdin = child.wait_with_output()?;
        assert!(out_stdin.status.success(), "{out_stdin:?}");
        let saved_stdin = std::fs::read_to_string(&cfg_stdin)?;
        assert!(saved_stdin.contains("stdin-secret-key-abcde"));
        Ok(())
    }
}
